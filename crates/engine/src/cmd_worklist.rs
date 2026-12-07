//! `wsp worklist` — composing a queue of groups, running it, and the barrier
//! between the two.
//!
//! The record is [`crate::model::Worklist`] and where it is up to is
//! [`crate::worklist`]; this is the noun in between, with the same shape as
//! `project` and `machine` — a subcommand, a slug, and `ls` when nothing else
//! is said. Two halves, and the line between them is the barrier: **composing**
//! is `new`, `add`, `rm`, `mv`, `group`, `edit` and the two reading verbs;
//! **running** is `next`, `go`, `hold`, `followup`, `done`.
//!
//! # The barrier, which is what the second half is
//!
//! A queue of groups has a barrier between every pair of groups, and a run is
//! the sequence of them being passed. [`next`] says which of four things is
//! true of the one in front — members may start, members are going, the barrier
//! is shut, or there is nothing left — and each answer names the one command to
//! run next. [`go`] passes a barrier. [`hold`] stops the queue handing out any
//! more work, and takes nothing back. [`done`] closes the list.
//!
//! **Nothing spawns.** `next` names what may start and the governor runs `wsp
//! spawn` per member: the moment the queue spawns it needs a spawn policy —
//! kind, tier, machine, mandate — and every one of those was a judgement in all
//! three real runs.
//!
//! Two facts are written by the running half and neither is a position. The
//! list's `status` is one — to start, to stop, to be finished with it — and
//! [`crate::model::Group::verdict`] is the other, which is the sentence
//! somebody wrote to pass a barrier. Both are *decisions*; where the run has
//! got to is still derived and still never written.
//!
//! # The write-ahead-only window, and why it needs no field
//!
//! A worklist is composed by an agent and read by a person, and a person may
//! edit it **only ahead of the work**. That is not a permission model. Editing
//! a group that has already run rewrites history; editing the group being run
//! changes the membership of a barrier that is already being waited on, which
//! is the `batch` handbook failure — the written plan disagreeing with what is
//! actually happening — with the disagreement now inside one record instead of
//! between two.
//!
//! So a running list is not read-only, it is **write-ahead-only**, and the line
//! falls out of the derived position rather than being stored: frozen is
//! *ordinal at or behind the position*, and it moves on its own as the run
//! advances. Every one of `add`, `rm`, `mv` and `group` asks [`Window`] first.
//!
//! Two fields of the group being run are not yet in flight, and stay open:
//! a member's own line until that member starts ([`member`]), and the stop
//! until its barrier row opens ([`amend_running_stop`], which takes a logged
//! reason). Each one is read once, at a moment the run has not reached yet.
//!
//! And the group being run may be taken out whole, with a logged reason,
//! until its barrier row opens ([`drop_group`], `wsp-232`): there is then no
//! barrier left to disagree with, and the run stands at the group after it.
//!
//! One more edit reaches the running group, and it is not a person's. The
//! group's own barrier check may add rows to it with `followup --blocking`
//! (and a hand with `add --start-now`, `wsp-979`)
//! ([`followup`], `wsp-210`). The window protects the barrier being waited on,
//! and here the barrier is the one doing the adding.
//!
//! Read with [`Reading::Settled`], never with `Landed`. The window is decided
//! on a path a person types at interactively, and the landed reading is a git
//! process per member; the settled reading is free, and being one group out at
//! the moment somebody is composing group 5 costs nothing that matters. The
//! barrier is the caller that has to be right, and it pays for that itself.
//!
//! **A refusal that only says no is the notification failure again**, so
//! [`Window::refuse`] names which group the list is up to, what is holding it,
//! and which groups may be edited instead. A person told "no" goes and edits
//! the file by hand; a person told "groups 3 to 5 are still ahead of the work"
//! does the thing that was wanted.
//!
//! # What the reading verbs cost
//!
//! `ls` and `show` are what an agent runs repeatedly, and everything an agent
//! runs repeatedly is paid for in context on every request of every session. So
//! both print ids and status words and nothing else — no titles, since the
//! caller is about to run `wsp spawn <id>`, which prints the title itself — and
//! `--json` carries the rest for whatever would rather parse it.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;

// The same fold, and not a second copy of it: this is one act — prose arriving
// on several lines and being stored on one — and `## Groups` and `## Log` are
// both parsed line by line, so a divergence between two implementations would
// be a divergence in what each section can hold. `worklist-045` made it
// `pub(crate)` for its second caller; this is the third.
use crate::util::fold;
use crate::history::{self, History};
use crate::model::{Group, Landed, Status, Worklist, WorklistStatus, DEFAULT_POLICY, MANUAL};
use crate::store::Store;
use crate::util::{self, Paint};
use crate::worklist::{self, Landing, Position, Reading, Segment, Standing};
use crate::base::args::Args;

/// What `next` says of the starts its list has waiting at the seat cap (`wsp-550`):
/// `room::waiting_lines_of`, which `main` installs ([`install_cap_waits`]) because
/// room is above this module and it may not name it.
static CAP_WAITS: std::sync::OnceLock<fn(&Store, &str) -> Vec<String>> = std::sync::OnceLock::new();

pub fn install_cap_waits(f: fn(&Store, &str) -> Vec<String>) {
    let _ = CAP_WAITS.set(f);
}

/// The lines for one list, or none in a process that installed no reader.
fn cap_waits_of(store: &Store, list: &str) -> Vec<String> {
    CAP_WAITS.get().map(|f| f(store, list)).unwrap_or_default()
}

pub fn dispatch(store: &Store, args: &Args) -> i32 {
    match args.rest.first().map(|s| s.as_str()).unwrap_or("ls") {
        // `new` and `add` are two verbs here where `project` has one, because a
        // worklist has two things to add to: itself, and the list inside it.
        // `wsp worklist add batch` with nothing after it is the mistake that
        // makes, and it is answered by name below.
        "new" | "create" => new(store, args),
        "add" => add(store, args),
        "rm" | "remove" => rm(store, args),
        "mv" | "move" => mv(store, args),
        "group" => group(store, args),
        "cut" => cut_verb(store, args),
        "stop-checks" => stop_checks(store, args),
        // What an automatic pass would have done to the barriers on record.
        "replay" => crate::barrier_replay::run(store, args),
        "member" => member(store, args),
        "edit" => edit(store, args),
        "ls" | "list" => list(store, args),
        "show" | "get" => show(store, args),
        // wsp-264: what the list spent, by group and member.
        "cost" => match args.rest.get(1) {
            Some(slug) => crate::outputs::cost(store, args, slug),
            None => {
                eprintln!("wsp worklist cost: which list? `wsp worklist cost <slug> [--json]`");
                2
            }
        },
        // wsp-375: what the list hands back, and the effort report wsp writes.
        "output" | "outputs" => crate::outputs::output(store, args),
        "report" => crate::outputs::report(store, args),
        // Running it, which is the barrier. Everything above composes a plan.
        "next" => next(store, args),
        "go" | "start" => go(store, args),
        "hold" | "stop" => hold(store, args),
        // A barrier check's third answer: go or hold, with a short tail of
        // rows attached to the run. `wsp-210`.
        "followup" | "follow-up" => followup(store, args),
        // A person's pause, and its way back. Not `hold`/`go`: those are the
        // barrier's "does not pass" and its pass — see [`park`].
        "park" | "pause" => park(store, args),
        "resume" | "unpark" => resume(store, args),
        "done" | "finish" => done(store, args),
        // wsp-382: the status field, and the three words a hand may set.
        "status" => status(store, args),
        // wsp-499: the size check's mode, and what it has caught.
        "size-check" => size_check_verb(store, args),
        // wsp-383: what a planned list waits on.
        "after" => after(store, args),
        // wsp-384: the daemon's pickup of planned lists, once, by hand.
        "pickup" => pickup(store),
        // `wsp-134`: the steps wsp takes itself. Started by the verbs that
        // make one due, and by hand to repair a trigger that was lost.
        "advance" => crate::cycle::advance(store, args),
        other => {
            eprintln!("wsp worklist: unknown subcommand `{other}`");
            2
        }
    }
}

/// Resolve a typed slug: exact, then unique prefix. No fuzzy title match — a
/// worklist is named by whoever made it and a guess here ends up editing the
/// wrong plan.
pub fn find(store: &Store, needle: &str) -> Option<Worklist> {
    if let Some(w) = store.worklist(needle) {
        return Some(w);
    }
    let all = store.worklists();
    let mut hits = all.iter().filter(|w| w.id.starts_with(needle));
    let first = hits.next()?.clone();
    hits.next().is_none().then_some(first)
}

/// The worklist a needle names, or the sentence saying why it named none.
fn worklist_or_why(store: &Store, needle: &str) -> Result<Worklist, String> {
    if let Some(w) = find(store, needle) {
        return Ok(w);
    }
    let names: Vec<String> = store.worklists().into_iter().map(|w| w.id).collect();
    if names.is_empty() {
        return Err(format!("wsp: no worklist `{needle}` — there are none yet, and `wsp worklist new {needle} \"title\"` makes one"));
    }
    // Named rather than counted, and truncated rather than wrapped: with three
    // lists the names *are* the answer, and with thirty the first few plus
    // `worklist ls` is.
    Err(format!(
        "wsp: no worklist matching `{needle}` — there is {}",
        util::truncate(&names.join(", "), 60)
    ))
}

// ---- the window -------------------------------------------------------

/// Where the line between what has run and what has not sits, right now.
///
/// Nothing here is stored and nothing here is a permission. It is the derived
/// position with one question asked of it — *may a hand still change this
/// group* — and it moves on its own as the run advances.
struct Window {
    /// The list, as this window was read for it.
    id: String,
    /// Has the run begun at all? A `draft` list is entirely ahead of the work
    /// by definition, whatever its members' statuses happen to say.
    ///
    /// This is the one thing the position alone gets wrong, and it is worth the
    /// exception. A governor composes a plan out of the backlog, and the
    /// backlog legitimately holds work already at `review` — design-only tasks
    /// reach it before anything is spawned at all. Under a status-blind rule
    /// the person reading that plan would be refused on group 1 *because it is
    /// finished*, on a list that has never been started, which is a false
    /// refusal on exactly the reading pass the design exists to invite. The
    /// window protects a barrier being waited on; a draft has no barrier.
    started: bool,
    /// The first group not finished, 1-based, under [`Reading::Settled`].
    at: Option<usize>,
    of: usize,
    /// The members of the group at `at`, so a refusal can name what is holding
    /// it without asking the store a second time.
    members: Vec<Standing>,
}

/// The window, through [`worklist::reached`] rather than off the raw position, and that
/// matters in the one direction that loses something. A position that has
/// slipped back onto a group already passed reports a *smaller* ordinal, which
/// makes `first_open` smaller, which unfreezes the group actually being run —
/// the frozen-window failure arrived at from underneath. The verdict floor
/// stops it, and the reading is free either way.
fn window(store: &Store, w: &Worklist) -> Window {
    let p: Position = worklist::position(store, w, Reading::Settled);
    Window {
        id: w.id.clone(),
        started: w.status() != WorklistStatus::Draft,
        at: p.at,
        of: p.of,
        members: p.members,
    }
}

/// How many of a list's groups its run has started: every group before the
/// first a hand may still edit. [`crate::after`] asks it, because a same-group
/// `after:` edge is a hold the run has already read in each of them.
pub fn started_groups(store: &Store, w: &Worklist) -> usize {
    window(store, w).first_open() - 1
}

impl Window {
    /// The lowest ordinal a hand may still edit. Groups at or behind the
    /// position are frozen, and a group one past the end is always open —
    /// appending is the one edit that can never disagree with anything.
    fn first_open(&self) -> usize {
        if !self.started {
            return 1;
        }
        match self.at {
            Some(at) => at + 1,
            None => self.of + 1,
        }
    }

    fn allows(&self, ordinal: usize) -> bool {
        ordinal >= self.first_open()
    }

    /// Say no, and say what may be done instead.
    ///
    /// Three lines at most: what the refusal is about, what the list is
    /// actually waiting on, and which groups are still open. The second line is
    /// the one that stops this being a wall — somebody refused on group 2 wants
    /// to know whether group 2 is nearly done or stuck on a member nobody has
    /// started, and the answer is already in hand.
    fn refuse(&self, ordinal: usize, what: &str) -> i32 {
        let behind = self.at.is_some_and(|at| ordinal < at) || self.at.is_none();
        if behind {
            eprintln!(
                "wsp: {what} group {ordinal} of `{}` — it is behind the run, and editing it rewrites what has already happened",
                self.id
            );
        } else {
            eprintln!(
                "wsp: {what} group {ordinal} of `{}` — it is the group being run, and its membership is what the barrier is waiting on",
                self.id
            );
        }

        match self.at {
            Some(at) => {
                let holding: Vec<String> = self
                    .members
                    .iter()
                    .filter(|s| !s.finished())
                    .map(|s| format!("{} {}", s.id, s.settlement.word()))
                    .collect();
                if holding.is_empty() {
                    // Nothing holding it and still the position: its work is
                    // done and its barrier has not been passed, which is a
                    // better answer than "where it is up to" for somebody who
                    // has just been refused an edit to the group behind it.
                    eprintln!(
                        "     group {at} of {} is settled and its barrier has not been passed",
                        self.of
                    );
                } else {
                    // Truncated rather than wrapped: a group of eleven is a
                    // group whose count is the useful part, and the first few
                    // ids are what somebody goes and looks at.
                    eprintln!(
                        "     group {at} of {} is waiting on {}",
                        self.of,
                        util::truncate(&holding.join(" · "), 88)
                    );
                }
            }
            None => eprintln!("     every one of its {} groups has finished", self.of),
        }

        // The one row the running group takes without a hand (`wsp-495`), said
        // where somebody is refused for trying to add another.
        if !behind {
            eprintln!(
                "     a row one of its members rests on (`wsp after <member> <row>`) is added by the run itself when no list holds it — nothing else joins a group being run without `wsp worklist add --start-now`"
            );
        }

        let first = self.first_open();
        if first < self.of {
            eprintln!(
                "     groups {first} to {} are still ahead of the work — wsp worklist show {}",
                self.of, self.id
            );
        } else if first == self.of {
            eprintln!("     group {first} is still ahead of the work — wsp worklist show {}", self.id);
        } else {
            eprintln!(
                "     nothing in it is still ahead of the work — `wsp worklist add {} <task>…` puts a new group at the end",
                self.id
            );
        }
        1
    }
}

// ---- new --------------------------------------------------------------

pub fn new(store: &Store, args: &Args) -> i32 {
    let Some(raw) = args.rest.get(1).cloned() else {
        eprintln!("usage: wsp worklist new <slug> \"title\" [--initiative init-N]");
        return 2;
    };
    // Slugified on the way in, exactly as `project add` does it. The two share
    // one key space, and a key space where one side can name something the
    // other cannot is not one key space.
    let slug = util::slugify(&raw);
    if slug.is_empty() {
        eprintln!("wsp: `{raw}` does not reduce to a usable slug");
        return 2;
    }
    if let Some(why) = store.scope_taken(&slug, None) {
        eprintln!("wsp: `{slug}` is not free: {why}");
        eprintln!("     a worklist slug and a project id are one name, because a governor seat is keyed on it");
        return 1;
    }

    let title = match args.text(2) {
        t if t.trim().is_empty() => raw.clone(),
        t => t,
    };
    // Frontmatter, so the check is not about taste: a control byte on a
    // `title:` line is not an ugly title, it is a file the parser reads
    // differently.
    if let Some(why) = util::terminal_output(&title) {
        eprintln!("wsp: {why}");
        return 2;
    }
    let caption = match crate::caption::flag(args, true) {
        Ok(c) => c.filter(|c| !c.is_empty()),
        Err(code) => return code,
    };

    // Where it stands (`wsp-263`): `-p`, or nothing stated and the seat that
    // made it remembered, since at `new` there are no members to ask.
    let index = crate::resolve::Index::new(store.projects());
    let (project, made_in) = match crate::resolve::named_project(args, &index) {
        Some(Ok(p)) => (p, None),
        Some(Err(said)) => {
            eprintln!("{said}");
            return 1;
        }
        None => (None, maker(store)),
    };

    // `--initiative`: linked as it is made (`wsp-731`), so the initiative is
    // asked for before anything is written.
    let initiative = match args.get("initiative").filter(|v| v != "true") {
        Some(n) => match crate::cmd_initiative::find(store, &n) {
            Some(i) => Some(i),
            None => {
                eprintln!("wsp: no initiative `{n}`");
                return 1;
            }
        },
        None => None,
    };

    let workspace = match crate::record_workspace::of_new(store, args.get("workspace").as_deref(), None) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("wsp: {why}");
            return 1;
        }
    };

    let mut w = Worklist::new(&slug, &title);
    w.workspace = workspace;
    w.caption = caption;
    w.project = project;
    w.made_in = made_in;
    if let Err(code) = set_queue_flags(args, &mut w) {
        return code;
    }
    if let Err(e) = store.save_worklist(&w) {
        eprintln!("wsp: write failed: {e}");
        return 1;
    }
    store.log_event("worklist-added", json!({ "id": w.id }));
    if let Some(mut i) = initiative {
        if !i.worklists.contains(&w.id) {
            i.worklists.push(w.id.clone());
        }
        if let Err(e) = crate::cmd_initiative::save(store, &i) {
            eprintln!("wsp: write failed: {e}");
            return 1;
        }
        store.log_event("initiative-changed", json!({ "id": i.id, "what": "linked" }));
    }
    store.git_commit(&format!("wsp: add worklist {}", w.id));

    if args.json() {
        println!("{}", worklist_json(store, &w));
    } else {
        println!("added worklist {} ({})", w.id, w.title);
        if let Some(p) = &w.project {
            println!("under {p} — its seat answers to that project's governor");
        }
        println!("next: wsp worklist add {} <task>…   each call is one group", w.id);
    }
    0
}

/// The project the seat running `new` stands in: the one it governs, or the
/// home of the list it governs, or the project of the task it holds. The seat's
/// and not the shell's — no cwd and no workspace label, which are guesses about
/// a person, and a person who means a project says `-p`.
///
/// Read off the environment in `my_pane()`'s order rather than through it, as
/// `cmd_message::caller` does: building its backends opens the default store,
/// and `new` has no other reason to touch one but its own.
fn maker(store: &Store) -> Option<String> {
    let pane = crate::place::seat_from_env()
        .map(|s| s.to_string())?;
    if let Some(scope) = crate::place::governs(&store.governors(), &crate::place::Seat::new(&pane)) {
        return match store.worklist(&scope) {
            Some(list) => worklist::home(store, &list).map(|h| h.project),
            None => Some(scope),
        };
    }
    let bound = store.bindings().get(&pane)?.get("task_id")?.as_str()?.to_string();
    store.task(&bound)?.project
}

// ---- add --------------------------------------------------------------

pub fn add(store: &Store, args: &Args) -> i32 {
    const USAGE: &str = "usage: wsp worklist add <slug> <task>… [--group N] [--start-now] [--agent \"kind [model] [effort]\"] [--move | --also --why \"…\"]\n       wsp worklist add <slug> <parent> --sub";
    let Some(needle) = args.rest.get(1).cloned() else {
        eprintln!("{USAGE}");
        eprintln!("       (`wsp worklist new <slug> \"title\"` makes the list itself)");
        return 2;
    };
    let mut w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };

    let typed: Vec<String> = args.rest.iter().skip(2).cloned().collect();
    if typed.is_empty() {
        eprintln!("{USAGE}");
        return 2;
    }
    let members = if args.has("sub") { match sub_tasks(store, &typed) {
            Ok(m) => m,
            Err(code) => return code,
        }
    } else {
        match resolve_members(store, &typed) {
            Ok(m) => m,
            Err(code) => return code,
        }
    };

    let mut groups = w.groups();
    if let Some(code) = already_in(&groups, &members, &w.id) {
        return code;
    }

    // Where it lands. No `--group` means a group of its own at the end, which
    // is how a list is composed: one call, one group, in the order they were
    // typed. `--group N` reaches into an existing group, and `N` one past the
    // end is the same thing as no flag at all.
    let win = window(store, &w);
    // The group being run, on a list whose run has started: a row joins it
    // only with `--start-now` (`wsp-979`).
    let current = win.at.filter(|at| win.started && *at <= groups.len());
    let start_now = args.has("start-now");
    let mut ordinal = match args.get("group") {
        Some(v) => match ordinal_of(&v, groups.len() + 1) {
            Ok(n) => n,
            Err(code) => return code,
        },
        None => current.filter(|_| start_now).unwrap_or(groups.len() + 1),
    };
    if start_now && (w.status() != WorklistStatus::Running || current != Some(ordinal)) {
        eprintln!("wsp: --start-now joins the group a running list is on, and nothing else — `{}` is {}{}", w.id, w.status().as_str(), current.map(|at| format!(", at group {at}")).unwrap_or_default());
        return 2;
    }
    // `wsp-530`: a held group is not being waited on by a running barrier, so
    // a person or the primary may attach a row to it.
    let to_held = !win.allows(ordinal)
        && w.status() == WorklistStatus::Held
        && win.at == Some(ordinal)
        && ordinal <= groups.len()
        && {
            // Read lazily: the seat's own pane is only looked up for an edit
            // that would otherwise be refused.
            let mut here = rows_here(store);
            here.extend(crate::place::my_pane());
            may_edit_held(store, &here)
        };
    // Without the flag, rows meant for the group being run are a group of
    // their own straight after it: they start once its barrier is passed.
    let after_current = current.filter(|at| *at == ordinal && !to_held && !start_now);
    if let Some(at) = after_current {
        ordinal = at + 1;
    }
    if !win.allows(ordinal) && !to_held && !start_now {
        return win.refuse(ordinal, "will not add to");
    }

    let new_group = after_current.is_some() || ordinal > groups.len();
    // A caption names a group, so it is given where the group is made; one
    // that exists is captioned by `group`, which says which group it means.
    if !new_group && args.has("caption") {
        eprintln!("wsp: --caption names a new group — `wsp worklist group {} {ordinal} --caption \"…\"` captions this one", w.id);
        return 2;
    }
    let caption = match crate::caption::flag(args, true) {
        Ok(c) => c.unwrap_or_default(),
        Err(code) => return code,
    };
    if new_group {
        let agent = match agent_for_new(args, &groups, ordinal - 1) {
            Ok(a) => a,
            Err(code) => return code,
        };
        groups.insert(ordinal - 1, Group { members: members.clone(), agent, caption, ..Group::default() });
    } else {
        groups[ordinal - 1].members.extend(members.iter().cloned());
        // Joining a group, `--agent` is who runs what was just added — its
        // members' own lines, `wsp-150` — since the group already has one.
        if let Some(v) = args.get("agent") {
            match policy_word(&v) {
                Ok(a) if a == MANUAL => {
                    eprintln!("wsp: a member is not run by hand on its own — whether wsp runs a group is the group's line: `wsp worklist group {} {ordinal} --agent {MANUAL}`", w.id);
                    return 2;
                }
                Ok(a) => join_with_agent(&mut groups[ordinal - 1], &members, &a),
                Err(code) => return code,
            }
        }
    }

    // The log names the members and the ordinal names itself. Ordinals are
    // positions, rewritten on every write, so "added to group 3" is a sentence
    // that stops being true the moment a group is inserted above it — the ids
    // are the half that stays true, and they lead. Who ran it is the `by` of
    // a group made or a member joined while the run stands (`wsp-254`): Ed's
    // group 13 of gpui-migration, put in at barrier 12's hold, said nothing of
    // who put it there.
    w.log(&format!(
        "{} → group {ordinal}{} · by {}",
        members.join(" "),
        if new_group { " (new)" } else { "" },
        crate::cmd_message::caller(store)
    ));
    if to_held && !win.allows(ordinal) {
        let why = args.get("why").filter(|v| !matches!(v.trim(), "-" | "true" | ""));
        w.log(&format!(
            "attached to held group {ordinal} · {}{}",
            "the list is held, and no running barrier is waiting on its membership",
            why.map(|v| format!(" · {v}")).unwrap_or_default()
        ));
    }
    if start_now {
        w.log(&format!("{} start now in the running group {ordinal} (--start-now)", members.join(" ")));
    }
    if args.has("sub") {
        // Said out loud because `--sub` is a resolution and not a rule: what
        // went in is what was open when it was typed, and a sub-task added
        // under that parent tomorrow is not in this list. A group that grows
        // under a governor at 3am is the stale-plan failure inverted.
        w.log(&format!("--sub {} resolved to the {} open now, not live", typed[0], members.len()));
    }
    // With `--move` the rows leave their other lists in the same edit.
    let left = if args.has("move") { without(store, &w.id, &members) } else { Vec::new() };
    if let Some(code) = refuse_edges_with(store, &w, &groups, left) {
        return code;
    }
    if let Some(code) = size_gate(store, args, &members, "add") {
        return code;
    }
    // Last of the refusals and first of the writes: another list's rows are
    // only touched once everything that could refuse this one has said so.
    let why = match reason(args) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if let Some(code) = settle_other_lists(store, args, &mut w, &members, ordinal, why.as_deref()) {
        return code;
    }
    // `wsp-859`: said, and logged where the barrier and the governor read.
    let same_file = same_file_pairs(store, &groups[ordinal - 1].members, &members);
    for line in same_file_lines(&same_file) {
        w.log(&format!("same file in group {ordinal}: {line}"));
    }
    save(store, &mut w, &groups, "add", &format!("add {}", members.join(" ")));
    warn_same_file(&w.id, ordinal, &same_file);
    warn_merge_rows(store, &w, &members);
    if let Some(at) = after_current {
        eprintln!("note: group {at} is being run, so these start after its barrier; `--start-now` joins it and starts them at once");
    }
    // `wsp-981`: a row that starts now is trust-checked as `go` would.
    if start_now && !park_if_untrusted(store, &w) {
        crate::cycle::poke_list(store, &w.id, "add", None);
    }

    if args.json() {
        println!("{}", worklist_json(store, &w));
    } else {
        println!(
            "{} → {} group {ordinal} of {}",
            members.join("  "),
            w.id,
            w.groups().len()
        );
        if new_group {
            println!("  {}", Paint::new().dim(&agent_line(&groups[ordinal - 1])));
        }
    }
    0
}

/// The `agent:` line a group created now is given — `wsp-134`, and Ed's
/// "configured at the creation of the group, with a sensible default".
///
/// `--agent` when it is said. Otherwise the group before it, so a list
/// running on opencode goes on running on opencode without anybody having to
/// remember to say so each time; and only when there is no group before it,
/// [`DEFAULT_POLICY`].
///
/// **A group before it with no line is inherited too, as no line.** That is a
/// list composed before `wsp-134`, run by a governor spawning by hand under
/// rules its prose carries and this file does not — ux-revamp's opencode-only
/// floor was one. Defaulting its next group to `claude` would have wsp start
/// claude agents in the middle of that run. Such a list turns wsp on with
/// `--agent`, said once.
fn agent_for_new(args: &Args, groups: &[Group], at: usize) -> Result<String, i32> {
    if let Some(v) = args.get("agent") {
        return policy_word(&v);
    }
    // A group put in front of all the others (`mv --after 0`) has none before
    // it, and takes the line of the group it now stands in front of: the list
    // is the same list, and on one from before this that line is none.
    let neighbour = at.checked_sub(1).and_then(|i| groups.get(i)).or_else(|| groups.get(at));
    Ok(match neighbour {
        Some(g) => g.agent.trim().to_string(),
        None => DEFAULT_POLICY.to_string(),
    })
}

/// A typed `--agent`: `manual`, or a kind followed by a model and an effort
/// in either order. The kind is not checked against a list here, for
/// [`crate::agent_commands::of`]'s reason: the backend refuses an unknown kind
/// with its whole catalogue, which is a better list than one kept in wsp.
fn policy_word(v: &str) -> Result<String, i32> {
    let v = v.trim();
    if v.is_empty() || v == "true" {
        eprintln!("wsp: --agent names who runs the group — `claude`, `opencode <model>`, `claude sonnet medium`, or `{MANUAL}`");
        return Err(2);
    }
    Ok(v.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// A group's member ids, each with its own agent line beside it where it has
/// one — `wsp-150`. Beside the id rather than on a line of its own, because
/// the override is a fact about that member and a reader scanning the group
/// for who runs on what is reading the ids.
fn member_ids(p: &Paint, g: &Group) -> String {
    g.members
        .iter()
        .map(|m| match g.member_agents.get(m) {
            Some(a) => format!("{m} {}", p.dim(&format!("({a})"))),
            None => m.clone(),
        })
        .collect::<Vec<_>>()
        .join("  ")
}

/// What a reader is told about who runs a group, in one line.
fn agent_line(g: &Group) -> String {
    match g.policy() {
        Some(_) if !g.member_agents.is_empty() => format!(
            "agent: {} — wsp spawns its members, verifies each on the kind it ran on, and checks the barrier; a member marked beside its id runs on its own",
            g.agent
        ),
        Some(_) => format!("agent: {} — wsp spawns its members, verifies each, and checks the barrier", g.agent),
        None => "agent: manual — the governor spawns this group by hand".to_string(),
    }
}

/// `--sub <parent>`: the parent's **open** sub-tasks, as they stand at the
/// moment the flag is typed.
///
/// One parent, because the flag names a piece of work that was already
/// decomposed — two of the three hand-run groups were exactly that — and a list
/// of parents would be a different verb wearing this one's name.
///
/// Direct children only. `descendants_of` would drag a grandchild into a group
/// beside its own parent, which is two tasks that certainly touch the same
/// files, and that is the one composition rule the whole design rests on.
fn sub_tasks(store: &Store, typed: &[String]) -> Result<Vec<String>, i32> {
    if typed.len() != 1 {
        eprintln!("wsp: --sub takes one parent — its open sub-tasks are the group");
        return Err(2);
    }
    let parent = match store.task_or_why(&typed[0]) {
        Ok(t) => t,
        Err(why) => {
            eprintln!("{why}");
            return Err(1);
        }
    };
    let tasks = store.tasks();
    let kids: Vec<String> = crate::resolve::children_of(&tasks, &parent.id)
        .into_iter()
        .filter(|t| t.status().is_open())
        .map(|t| t.id.clone())
        .collect();
    if kids.is_empty() {
        // Named rather than silently adding nothing: an empty group is a
        // barrier that opens on the first look, and a decomposition that has
        // not happened yet is worth being told about while there is time.
        eprintln!("wsp: `{}` has no open sub-tasks — nothing to make a group of", parent.id);
        return Err(1);
    }
    Ok(kids)
}

/// Typed references to the ids the record holds.
///
/// Resolved here and stored resolved, because a worklist references tasks by id
/// and every reader of it — the position, the barrier, the panel — looks them up
/// by exactly that. A suffix or a title fragment that resolves today is a
/// dangling member the day somebody files a second task the words fit.
fn resolve_members(store: &Store, typed: &[String]) -> Result<Vec<String>, i32> {
    let mut out: Vec<String> = Vec::new();
    for needle in typed {
        match store.task_or_why(needle) {
            Ok(t) => {
                if out.contains(&t.id) {
                    eprintln!("wsp: `{needle}` names {}, which is already in this call", t.id);
                    return Err(2);
                }
                out.push(t.id);
            }
            Err(why) => {
                eprintln!("{why}");
                return Err(1);
            }
        }
    }
    Ok(out)
}

/// `wsp-859`, the plan-side half of `wsp-068`'s rule: members of one group
/// touch disjoint files. A pair in `group` with at least one of `incoming`,
/// each with the files both rows name ([`crate::duplicate::shared_files`], the
/// same reading of a row's prose as a follow-up's "covers <file>"). A pair
/// that was in the group already is not said again.
///
/// A warning and not a refusal: a file named is a file the row expects to
/// touch, not one it will, and two rows may name one file and edit far parts
/// of it. The second to land is what pays, with a rebase.
fn same_file_pairs(store: &Store, group: &[String], incoming: &[String]) -> Vec<(String, String, Vec<String>)> {
    let tasks: Vec<crate::model::Task> = group.iter().filter_map(|m| store.task(m)).collect();
    let mut out = Vec::new();
    for (i, a) in tasks.iter().enumerate() {
        for b in &tasks[i + 1..] {
            if !incoming.contains(&a.id) && !incoming.contains(&b.id) {
                continue;
            }
            let files = crate::duplicate::shared_files(a, b);
            if !files.is_empty() {
                out.push((a.id.clone(), b.id.clone(), files));
            }
        }
    }
    out
}

/// What [`same_file_pairs`] found, a line a pair: `a ~ b both name f`.
fn same_file_lines(pairs: &[(String, String, Vec<String>)]) -> Vec<String> {
    pairs.iter().map(|(a, b, files)| format!("{a} ~ {b} both name {}", files.join(", "))).collect()
}

/// The warning's lines: which pair and which file, and the two moves that keep
/// the rule. Chaining the pair comes first (`wsp-1165`): `wsp after <b> <a>`
/// holds only `b` until `a` has landed, so the rest of the group still runs
/// side by side and the group's wall is not the sum of its rows. Moving `b` to
/// a group after holds everything behind the barrier.
fn same_file_warning(list: &str, ordinal: usize, pairs: &[(String, String, Vec<String>)]) -> Vec<String> {
    if pairs.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!("wsp: warning — group {ordinal} of `{list}` has rows naming one file; members of one group touch disjoint files (wsp-068):")];
    out.extend(same_file_lines(pairs).into_iter().map(|l| format!("     {l}")));
    out.push("     the second to land is sent back on a rebase conflict — order only the pair, and the rest of the group still runs together:".into());
    for (a, b, _) in pairs {
        out.push(format!("       `wsp after {b} {a}`   {b} starts once {a} has landed"));
    }
    let (_, second, _) = &pairs[0];
    out.push(format!("     or `wsp worklist mv {list} {second} --after {ordinal}` runs it in the group after (everything in the group waits for the barrier)"));
    out
}

/// The warning, on stderr, once the edit is saved.
fn warn_same_file(list: &str, ordinal: usize, pairs: &[(String, String, Vec<String>)]) {
    for line in same_file_warning(list, ordinal, pairs) {
        eprintln!("{line}");
    }
}

/// Refuse a member the list already holds, naming where it is.
///
/// A task in two groups of one list holds two barriers, which cannot both be
/// what anybody meant, and the second one would never open on work that landed
/// for the first. `mv` is how a member changes group.
fn already_in(groups: &[Group], members: &[String], id: &str) -> Option<i32> {
    for m in members {
        if let Some((i, _)) = groups.iter().enumerate().find(|(_, g)| g.members.contains(m)) {
            eprintln!("wsp: {m} is already in group {} of `{id}` — wsp worklist mv {id} {m} --group N", i + 1);
            return Some(1);
        }
    }
    None
}

/// A row some other open list already holds, and where.
struct Holder {
    row: String,
    list: Worklist,
    /// 1-based, in that list.
    ordinal: usize,
}

/// Does `list` still hold `row`, for the rule that a row is in one open list?
///
/// Open means anything but `closed` or `cancelled`, `wsp-381`'s words. A
/// cancelled list holds nothing: the plan was dropped. A list that is over
/// (`done`) holds a row only while the row is unfinished there — a complete
/// list with something standing still has that row's work owed — and a row it
/// finished is free for a follow-up list to take. Every other list holds its
/// rows, whether it has started or not: a draft is exactly where a primary
/// seat's earlier filing lives.
fn holds_row(store: &Store, list: &Worklist, row: &str) -> bool {
    if list.status() != WorklistStatus::Done {
        return true;
    }
    if list.is_cancelled() {
        return false;
    }
    match store.task_now(&store.renamed_ids(), row) {
        Some(t) => !worklist::Settlement::of(&t).settled(),
        None => false,
    }
}

/// The open lists other than `this` that hold any of `members`.
fn held_elsewhere(store: &Store, this: &str, members: &[String]) -> Vec<Holder> {
    let mut out = Vec::new();
    for list in store.worklists() {
        if list.id == this {
            continue;
        }
        let groups = list.groups();
        for row in members {
            let Some(i) = groups.iter().position(|g| g.members.contains(row)) else { continue };
            if holds_row(store, &list, row) {
                out.push(Holder { row: row.clone(), list: list.clone(), ordinal: i + 1 });
            }
        }
    }
    out
}

/// What `add` does about a row another open list already holds: nothing but
/// say so, unless the caller chose how.
///
/// `--move` takes the row out of the other list in the same step, refused when
/// that list's group has started, since the row's history is there. `--also`
/// keeps it in both and writes `--why` into both logs. Neither flag and the
/// row goes in no list at all — Ed, 2026-11-05: delivery-fixes was built over
/// six rows `delivery-time-cut` held, and compound's sidebar showed each
/// twice until somebody removed them by hand.
///
/// Everything is checked before anything is written. `None` means this list
/// may go on to its own save.
fn settle_other_lists(store: &Store, args: &Args, w: &mut Worklist, members: &[String], ordinal: usize, why: Option<&str>) -> Option<i32> {
    let held = held_elsewhere(store, &w.id, members);
    let (moving, also) = (args.has("move"), args.has("also"));
    if moving && also {
        eprintln!("wsp: --move takes a row out of the other list and --also keeps it in both — not both");
        return Some(2);
    }
    if held.is_empty() {
        return None;
    }
    if !moving && !also {
        for h in &held {
            eprintln!(
                "wsp: {} is already in group {} of `{}` ({}) — not added to `{}`, and nothing changed",
                h.row, h.ordinal, h.list.id, h.list.status_raw.trim(), w.id
            );
        }
        eprintln!("     `--move` takes it out of there first · `--also --why \"…\"` keeps it in both and logs why in both lists");
        return Some(1);
    }
    if also {
        if why.is_none() {
            eprintln!("wsp: --also keeps a row in two lists and says why in both logs — `--why \"…\"` (or `--why -` on stdin)");
            return Some(2);
        }
    }

    // Rewrite each other list once, however many of the rows it holds.
    let by = crate::cmd_message::caller(store);
    let mut ids: Vec<&str> = held.iter().map(|h| h.list.id.as_str()).collect();
    ids.dedup();
    let mut edits: Vec<(Worklist, Vec<Group>, Vec<String>)> = Vec::new();
    for id in ids {
        let other = held.iter().find(|h| h.list.id == id).map(|h| h.list.clone()).unwrap();
        let mut groups = other.groups();
        let win = window(store, &other);
        let mut lines = Vec::new();
        for h in held.iter().filter(|h| h.list.id == id) {
            let Some(gi) = groups.iter().position(|g| g.members.contains(&h.row)) else { continue };
            let there = ordinal;
            if also {
                lines.push(format!(
                    "{} also in {} group {there} · by {by} · {}",
                    h.row,
                    w.id,
                    why.unwrap_or_default()
                ));
                w.log(&format!(
                    "{} also in {} group {} · by {by} · {}",
                    h.row,
                    other.id,
                    h.ordinal,
                    why.unwrap_or_default()
                ));
                continue;
            }
            if !win.allows(gi + 1) {
                eprintln!(
                    "wsp: {} is in group {} of `{}`, which its run has started — `--move` will not take a row out of a group with history",
                    h.row, gi + 1, other.id
                );
                eprintln!("     `--also --why \"…\"` keeps it in both lists instead");
                return Some(1);
            }
            groups[gi].members.retain(|m| m != &h.row);
            groups[gi].member_agents.remove(&h.row);
            if groups[gi].members.is_empty() {
                groups.remove(gi);
            }
            lines.push(format!(
                "{} moved to {} group {there} · by {by}{}",
                h.row,
                w.id,
                why.map(|y| format!(" · {y}")).unwrap_or_default()
            ));
            w.log(&format!("{} moved here from {} group {} · by {by}", h.row, other.id, h.ordinal));
        }
        if moving {
            if let Some(code) = refuse_edges(store, &other, &groups) {
                return Some(code);
            }
        }
        edits.push((other, groups, lines));
    }
    for (mut other, groups, lines) in edits {
        for l in &lines {
            other.log(l);
        }
        let what = if moving { "move-out" } else { "also" };
        if save(store, &mut other, &groups, what, &format!("{what} {}", lines.len())) != 0 {
            return Some(1);
        }
    }
    None
}

/// Each other list holding any of `members`, as it reads without them.
fn without(store: &Store, this: &str, members: &[String]) -> Vec<Worklist> {
    let mut out: Vec<Worklist> = held_elsewhere(store, this, members).into_iter().map(|h| h.list).collect();
    out.dedup_by(|a, b| a.id == b.id);
    for w in &mut out {
        let mut groups = w.groups();
        for g in &mut groups {
            g.members.retain(|m| !members.contains(m));
        }
        groups.retain(|g| !g.members.is_empty());
        w.set_groups(&groups);
    }
    out
}

/// A typed group number, against how far the list reaches.
fn ordinal_of(v: &str, max: usize) -> Result<usize, i32> {
    match v.trim().parse::<usize>() {
        Ok(n) if n >= 1 && n <= max => Ok(n),
        Ok(_) => {
            eprintln!("wsp: there is no group {v} — the list reaches {max}");
            Err(2)
        }
        Err(_) => {
            eprintln!("wsp: a group is a number, not `{v}`");
            Err(2)
        }
    }
}

// ---- rm ---------------------------------------------------------------

pub fn rm(store: &Store, args: &Args) -> i32 {
    let Some(needle) = args.rest.get(1).cloned() else {
        eprintln!("usage: wsp worklist rm <slug> <task>…");
        return 2;
    };
    let mut w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let typed: Vec<String> = args.rest.iter().skip(2).cloned().collect();
    if typed.is_empty() {
        eprintln!("usage: wsp worklist rm <slug> <task>…");
        return 2;
    }

    // `-n`, and this verb is the cheapest real dry run in wsp: the loop below
    // touches nothing but `groups`, which is a copy, and the single `save`
    // after it is the whole act. So the preview is this function with one call
    // skipped, rather than a second account of what it would have done — which
    // is the arrangement `checkout --rm -n` had to build machinery to get.
    let dry = args.has("dry-run");
    let mut groups = w.groups();
    let win = window(store, &w);
    let mut gone: Vec<String> = Vec::new();
    // The 1-based position each group had *before* any of this, carried in
    // lockstep so a dropped group can be named by the number the reader can see
    // in `wsp worklist show`. The live ordinals shift as groups go, which is
    // exactly why the reported one must not be read off the mutated list.
    let mut ordinal: Vec<usize> = (1..=groups.len()).collect();
    let mut emptied: Vec<usize> = Vec::new();
    let mut from_running: Vec<String> = Vec::new();
    // The window is read once and the ordinals shift underneath it, which is
    // safe rather than lucky: a group is only ever dropped after it has passed
    // the check, so every drop is ahead of the position, and dropping a group
    // ahead of the position renumbers only the groups after it — which are
    // ahead of it too. Nothing frozen can be pulled into reach.
    for needle in &typed {
        // Against the membership rather than against the store, and the store
        // second. A member the store has never heard of is exactly the one this
        // has to be able to remove — an archived task is a dangling id nothing
        // else here is allowed to take out.
        let id = member_named(&groups, needle, store);
        let Some((gi, id)) = id else {
            eprintln!("wsp: `{needle}` is not in `{}` — wsp worklist show {}", w.id, w.id);
            return 1;
        };
        // The group being run gives up a member nobody has started (`wsp-979`).
        let running = win.started && win.at == Some(gi + 1);
        if running {
            if let Some(why) = stays_in_running(store, &groups[gi], &id) {
                eprintln!("wsp: will not remove {id} from group {} of `{}`, the group being run — {why}", gi + 1, w.id);
                // `wsp-232`: a group made in error is dropped whole.
                eprintln!("     a group that should not be there at all: `wsp worklist group {} {} --drop --why -`", w.id, gi + 1);
                return 1;
            }
            from_running.push(id.clone());
        } else if !win.allows(gi + 1) {
            return win.refuse(gi + 1, "will not remove from");
        }
        groups[gi].members.retain(|m| m != &id);
        groups[gi].member_agents.remove(&id);
        // A group emptied by hand is a barrier that opens on the first look,
        // which is a group that no longer means anything. It goes, and it is
        // said so rather than left as a numbered blank.
        if groups[gi].members.is_empty() {
            groups.remove(gi);
            emptied.push(ordinal.remove(gi));
        }
        gone.push(id);
    }

    if !dry {
        w.log(&format!("removed {} · by {}", gone.join(" "), crate::cmd_message::caller(store)));
        if from_running.is_empty() {
            save(store, &mut w, &groups, "rm", &format!("rm {}", gone.join(" ")));
        } else {
            // Checked again under the lock the run takes a member's start in.
            let saved = store.locked(|| {
                if let Some(id) = from_running.iter().find(|id| member_started(store, id).is_some() || crate::starts::under_way(store, id)) {
                    eprintln!("wsp: {id} was started while this was being read — nothing was removed");
                    return false;
                }
                w.set_groups(&groups);
                store.save_worklist(&w).map_err(|e| eprintln!("wsp: write failed: {e}")).is_ok()
            });
            if !saved {
                return 1;
            }
            store.log_event("worklist-edited", json!({ "id": w.id, "what": "rm" }));
            store.git_commit(&format!("wsp: worklist {} rm {}", w.id, gone.join(" ")));
            // What is left may be all landed, which opens the barrier.
            crate::cycle::poke_list(store, &w.id, "rm", None);
        }
    }

    if args.json() {
        // The list as it stands, which under `-n` is the list as it stands
        // *unchanged* — the preview's answer is the two fields beside it, and
        // reporting the groups this call computed but did not save would be a
        // record of a list that does not exist.
        let mut out = worklist_json(store, &w);
        if let Some(o) = out.as_object_mut() {
            o.insert("removed".into(), json!(gone));
            o.insert("groups_dropped".into(), json!(emptied));
            o.insert("dry_run".into(), json!(dry));
        }
        println!("{}", out);
    } else {
        // Named rather than counted, because a group number is what the reader
        // then has to type — `worklist mv --group N`, `worklist group <slug> N`
        // — and because dropping group 2 of 4 is what renumbers 3 and 4. A
        // count says something went and leaves the renumbering to be
        // discovered.
        let did = if dry { "would remove" } else { "removed" };
        let left = if dry { "would be left empty and dropped" } else { "left empty and dropped" };
        let tail = match emptied.as_slice() {
            [] => String::new(),
            [n] => format!(" · group {n} {left}"),
            ns => {
                let ns = ns.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
                format!(" · groups {ns} {left}")
            }
        };
        println!("{did} {} from {}{tail}", gone.join("  "), w.id);
    }
    0
}

/// Why `id` may not leave `g`, the group being run, or `None` when nobody has
/// started it and nothing left in the group would be undone by its going.
fn stays_in_running(store: &Store, g: &Group, id: &str) -> Option<String> {
    if let Some(how) = member_started(store, id) {
        return Some(format!("it has started ({how}); `wsp worklist cut` takes it out into a group of its own"));
    }
    if crate::starts::under_way(store, id) {
        return Some("it is being started".into());
    }
    if let Some(m) = g.members.iter().find(|m| *m != id && store.find_task(m).is_some_and(|t| t.after.iter().any(|a| a == id))) {
        return Some(format!("{m} rests on it (`after:`), so the run would add it back"));
    }
    (g.members.len() == 1).then(|| "it is the only member, and an emptied group would start the next one".into())
}

/// Which group a typed reference names a member of, and the id it is stored
/// under.
///
/// Two passes, and the order is the point. An id written in the file matches
/// first, so a member the store has forgotten is still removable; only then is
/// the store asked to turn a suffix or a title fragment into an id.
fn member_named(groups: &[Group], needle: &str, store: &Store) -> Option<(usize, String)> {
    for (i, g) in groups.iter().enumerate() {
        if g.members.iter().any(|m| m == needle) {
            return Some((i, needle.to_string()));
        }
    }
    let id = store.find_task(needle)?.id;
    groups.iter().position(|g| g.members.contains(&id)).map(|i| (i, id))
}

// ---- mv ---------------------------------------------------------------

pub fn mv(store: &Store, args: &Args) -> i32 {
    const USAGE: &str = "usage: wsp worklist mv <slug> <task> --group N   (or --after N for a new group)";
    let (Some(needle), Some(who)) = (args.rest.get(1).cloned(), args.rest.get(2).cloned()) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let mut w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };

    let mut groups = w.groups();
    let Some((from, id)) = member_named(&groups, &who, store) else {
        eprintln!("wsp: `{who}` is not in `{}` — wsp worklist show {}", w.id, w.id);
        return 1;
    };

    let win = window(store, &w);
    if !win.allows(from + 1) {
        return win.refuse(from + 1, "will not take a member out of");
    }

    // `--group` joins a group that exists; `--after` makes one that does not.
    // `--after 0` is the only way to put a group in front of everything, and it
    // is refused by the window on any list that has started, which is correct.
    let (mut at, fresh) = match (args.get("group"), args.get("after")) {
        (Some(_), Some(_)) => {
            eprintln!("wsp: --group joins a group and --after makes one — not both");
            return 2;
        }
        (Some(v), None) => match ordinal_of(&v, groups.len() + 1) {
            Ok(n) => (n, n > groups.len()),
            Err(code) => return code,
        },
        (None, Some(v)) => match v.trim().parse::<usize>() {
            Ok(n) if n <= groups.len() => (n + 1, true),
            Ok(_) => {
                eprintln!("wsp: there is no group {v} to go after — the list reaches {}", groups.len());
                return 2;
            }
            Err(_) => {
                eprintln!("wsp: a group is a number, not `{v}`");
                return 2;
            }
        },
        (None, None) => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    if !win.allows(at) {
        return win.refuse(at, "will not move a member into");
    }
    if !fresh && at == from + 1 {
        println!("{id} is already in group {at} of {}", w.id);
        return 0;
    }

    // What the row leaves behind it, read before it goes: a row taken out of a
    // `manual` group is a person's, and the group made for it is too (`wsp-629`).
    let from_manual = groups[from].agent.trim() == MANUAL;
    let from_stop = groups[from].stop.clone();
    groups[from].members.retain(|m| m != &id);
    // A member's own line goes where it goes: it is about the member, and the
    // group it lands in has no opinion on it.
    let own = groups[from].member_agents.remove(&id);
    let left_behind = groups[from].members.clone();
    // The source emptying shifts everything after it up one, including the
    // destination that was just named. Corrected here rather than by refusing
    // the move: a group with one member in it is the ordinary case for the
    // serial half of a list, and moving that member is the ordinary edit.
    let mut emptied = false;
    if groups[from].members.is_empty() {
        groups.remove(from);
        emptied = true;
        if at > from + 1 {
            at -= 1;
        }
    }

    if fresh {
        // `manual` stays with the row, and its person's stop with it, rather
        // than the new group taking the list's line and starting an agent on
        // a person's row. An `--agent` said is still what is said.
        let keeps_manual = !args.has("agent") && (from_manual || own.as_deref().map(str::trim) == Some(MANUAL));
        let (agent, stop) = if keeps_manual {
            (MANUAL.to_string(), if from_manual { from_stop.clone() } else { String::new() })
        } else {
            match agent_for_new(args, &groups, at - 1) {
                Ok(a) => (a, String::new()),
                Err(code) => return code,
            }
        };
        groups.insert(at - 1, Group { members: vec![id.clone()], agent, stop, ..Group::default() });
    } else {
        groups[at - 1].members.push(id.clone());
    }
    if let Some(a) = own.filter(|a| *a != groups[at - 1].agent.trim()) {
        groups[at - 1].member_agents.insert(id.clone(), a);
    }

    if let Some(code) = refuse_edges(store, &w, &groups) {
        return code;
    }
    w.log(&format!("{id} → group {at}{} · by {}", if fresh { " (new)" } else { "" }, crate::cmd_message::caller(store)));
    // `wsp-859`: a fresh group holds only this row, so only a join can pair.
    let same_file = if fresh { Vec::new() } else { same_file_pairs(store, &groups[at - 1].members, std::slice::from_ref(&id)) };
    for line in same_file_lines(&same_file) {
        w.log(&format!("same file in group {at}: {line}"));
    }
    save(store, &mut w, &groups, "mv", &format!("mv {id} to group {at}"));
    warn_same_file(&w.id, at, &same_file);

    if args.json() {
        println!("{}", worklist_json(store, &w));
    } else {
        let tail = if emptied { " · the group it left was emptied and dropped" } else { "" };
        println!("{id} → {} group {at} of {}{tail}", w.id, groups.len());
        if from_manual && !emptied {
            // The group it left, where it stands now: a group made ahead of it
            // pushed it down one.
            let now = if fresh && at - 1 <= from { from + 2 } else { from + 1 };
            let usual = crate::cycle::usual_line(&groups, now);
            for line in manual_left_lines(&w.id, now, &left_behind, &usual, false) {
                println!("{line}");
            }
        }
    }
    0
}

// ---- stop-checks ------------------------------------------------------

/// `wsp worklist stop-checks <slug> N [--from FILE|-] [--drop]` — the
/// mechanical half of a group's stop condition (`wsp-326`): one `name (limit):
/// command` item to a line, run by wsp at the barrier beside the suite. The
/// list given replaces the one there; `--drop` takes it away.
///
/// A verb of its own and not a flag on `group`, whose checks are about prose
/// and a window these items need none of. They may be set until the barrier's
/// check is open, as the stop may, because after that wsp has read them.
pub fn stop_checks(store: &Store, args: &Args) -> i32 {
    const USAGE: &str = "usage: wsp worklist stop-checks <slug> N --from FILE|-   (one `- name (limit): command` per line) · --drop clears";
    let (Some(needle), Some(n)) = (args.rest.get(1).cloned(), args.rest.get(2).cloned()) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let mut w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let mut groups = w.groups();
    let ordinal = match ordinal_of(&n, groups.len()) {
        Ok(n) => n,
        Err(code) => return code,
    };
    let items = if args.has("drop") {
        Vec::new()
    } else {
        let Some(src) = args.get("from") else {
            eprintln!("{USAGE}");
            return 2;
        };
        let text = if matches!(src.as_str(), "-" | "true") {
            std::io::read_to_string(std::io::stdin()).unwrap_or_default()
        } else {
            match std::fs::read_to_string(util::expand(&src)) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("wsp: {src}: {e}");
                    return 1;
                }
            }
        };
        // A bare command is a step in a project's list, so prose handed here
        // would be run as one: the first line has to say it is an item.
        if text.lines().map(str::trim).find(|l| !l.is_empty()).is_some_and(|l| !l.starts_with("- ") && !l.starts_with("* ")) {
            eprintln!("wsp: the list starts with a line that is not an item — one `- name (limit): command` per line");
            return 2;
        }
        let items = crate::model::parse_stop_checks(&text);
        if let Some(bad) = items.iter().find(|i| crate::check::step_of(i, crate::check::Of::Project).is_none()) {
            eprintln!("wsp: `{bad}` is not a check — one `- name (limit): command` per line");
            return 2;
        }
        // `wsp-609`: a line wsp would not run as written — a label it could not
        // read, left at the front of the command — is refused here, not at the
        // barrier, where its label's first word would have run as the program.
        let steps: Vec<_> = items.iter().filter_map(|i| crate::check::step_of(i, crate::check::Of::Project)).collect();
        let refused = crate::check::refused_in(&steps);
        if !refused.is_empty() {
            eprintln!("wsp: not written — {} stop check line(s) cannot start:", refused.len());
            for r in &refused {
                eprintln!("  - {r}");
            }
            eprintln!("  one `- name (limit): command` per line, the limit in s, m or h");
            return 2;
        }
        items
    };
    if let Some(open) = open_check(store, &w, ordinal) {
        eprintln!("wsp: will not change group {ordinal}'s stop checks — its barrier is open on {open}, which was handed them as they stand");
        return 1;
    }
    groups[ordinal - 1].stop_checks = items.clone();
    let said = if items.is_empty() { "no stop checks".to_string() } else { format!("{} stop check(s)", items.len()) };
    w.log(&format!("group {ordinal} — {said} · by {}", crate::cmd_message::caller(store)));
    let code = save(store, &mut w, &groups, "stop-checks", &format!("group {ordinal} {said}"));
    if code == 0 {
        println!("{} group {ordinal}: {said}", w.id);
        // The barrier runs a stop line in a member's project, or the list's.
        let members = groups[ordinal - 1].members.iter().filter_map(|m| store.find_task(m));
        let mut dirs: Vec<_> = members.flat_map(|t| crate::check::line_dirs(store, None, crate::check::project_of(&t).as_deref())).collect();
        dirs.extend(crate::check::line_dirs(store, None, w.project.as_deref()));
        let lines = || items.iter().map(String::as_str);
        for line in crate::check::measurement_warnings(lines()).into_iter().chain(crate::check::line_warnings(lines(), &dirs)) {
            println!("  warning: {line}");
        }
    }
    code
}

// ---- group ------------------------------------------------------------

pub fn group(store: &Store, args: &Args) -> i32 {
    const USAGE: &str =
        "usage: wsp worklist group <slug> N [--parallel N|none] [--agent \"kind [model] [effort]\"|manual] [--stop \"…\"|-|--stop --from FILE] [--caption \"…\"|none] [--kind contract|components|wiring|insitu|none] [--together|--no-together] [--weight light|heavy|none] [--drop] [--why \"…\"|-]";
    let (Some(needle), Some(n)) = (args.rest.get(1).cloned(), args.rest.get(2).cloned()) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let mut w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let mut groups = w.groups();
    if groups.is_empty() {
        eprintln!("wsp: `{}` has no groups yet — wsp worklist add {} <task>…", w.id, w.id);
        return 1;
    }
    let ordinal = match ordinal_of(&n, groups.len()) {
        Ok(n) => n,
        Err(code) => return code,
    };
    // `--from` is where a `--stop` is read from and it is nothing else here.
    // The verb sets two fields and the check below already refuses to run
    // without being told which, so a `--from` naming no field is answered with
    // the shape rather than guessed at. The guess is cheap to make today, while
    // `--stop` is the only prose on this verb; it is a reading that would have
    // to be taken back the first time there is a second sentence to give.
    //
    // `--caption` is the second sentence, and the reading is the narrow one:
    // `--from` is the stop's whenever `--stop` is given, and the caption's
    // only when it is the one prose flag here.
    if args.has("from") && !args.has("stop") && !args.has("caption") {
        eprintln!("wsp: --from is where a stop condition is read from — `wsp worklist group <slug> N --stop --from FILE`");
        return 2;
    }
    let drop = args.has("drop");
    let set_together = args.has("together") || args.has("no-together");
    if args.has("together") && args.has("no-together") {
        eprintln!("wsp: --together and --no-together say opposite things — give one");
        return 2;
    }
    if !drop && !set_together && !args.has("parallel") && !args.has("stop") && !args.has("agent") && !args.has("caption") && !args.has("kind") && !args.has("weight") {
        eprintln!("{USAGE}");
        eprintln!("       --weight light|heavy says what each member counts as under the seat's cap, over the project's `light:` (a light row is half a place)");
        eprintln!("       --parallel caps the work; --agent says who runs it; --stop is the prose read at the barrier after it");
        eprintln!("       the group being run takes --agent (and --stop) alone, with --why: a member started keeps its agent, the rest and the barrier use the new line");
        eprintln!("       --caption is the line a glance reads for it; --drop takes the group out whole");
        eprintln!("       --kind says what the group is for, which scopes its barrier's run (docs/scoped-barriers.md)");
        eprintln!("       --together keeps the list from starting until the group's whole width and a verifier are free, so its");
        eprintln!("       members are seated at once: for work that must be compared like for like (a trial's twins, remote and");
        eprintln!("       local twins). Without it a planned list starts when one place is free and its members start as places");
        eprintln!("       free, up to the xN; --no-together takes it off");
        return 2;
    }
    if drop && (set_together || args.has("parallel") || args.has("stop") || args.has("agent") || args.has("caption") || args.has("kind") || args.has("weight")) {
        eprintln!("wsp: --drop takes the group out whole, so there is nothing of it left to set");
        return 2;
    }
    let streams = |name: &str| args.get(name).is_some_and(|v| matches!(v.trim(), "-" | "true"));
    if streams("caption") && (args.has("stop") || streams("why")) {
        eprintln!("wsp: one stream per call, and a caption is the short sentence — type it, or give it a call of its own");
        return 2;
    }
    // A caption alone is the one edit any group takes, run or not: it is
    // what the group is called, and nothing a member, a verifier or the
    // barrier reads. The window guards what is in flight.
    let caption_only = args.has("caption") && !set_together && !args.has("parallel") && !args.has("stop") && !args.has("agent") && !args.has("kind") && !args.has("weight");
    // A kind alone is read at the barrier and by nothing in flight, so it is
    // the other edit a group takes while it runs.
    let kind_only = args.has("kind") && !set_together && !args.has("parallel") && !args.has("stop") && !args.has("agent") && !args.has("caption") && !args.has("weight");
    // A weight alone is read by the seat's count and by nothing in flight, so
    // it is the third edit a group takes while it runs (`wsp-601`).
    let weight_only = args.has("weight") && !set_together && !args.has("parallel") && !args.has("stop") && !args.has("agent") && !args.has("caption") && !args.has("kind");
    let weight = match weight_arg(args) {
        Ok(w) => w,
        Err(code) => return code,
    };
    let kind = match args.get("kind").map(|k| k.trim().to_string()) {
        None => None,
        Some(k) if matches!(k.as_str(), "" | "none" | "-" | "true") => Some(String::new()),
        Some(k) => match crate::scope::GroupKind::parse(&k) {
            Some(kind) => Some(kind.word().to_string()),
            None => {
                eprintln!("wsp: a group's kind is contract, components, wiring or insitu — `none` takes it off, not `{k}`");
                return 2;
            }
        },
    };

    // The reason is settled before any prose is read, since both may want the
    // stream and only one of them can have it.
    let why = match reason(args) {
        Ok(why) => why,
        Err(code) => return code,
    };
    if drop {
        return drop_group(store, args, &w.id, ordinal, why);
    }
    let caption = match crate::caption::flag(args, !args.has("stop")) {
        Ok(c) => c,
        Err(code) => return code,
    };

    let win = window(store, &w);
    if !caption_only && !kind_only && !weight_only && !win.allows(ordinal) {
        // The one edit the group being run still takes: its stop, which
        // nothing has read as a barrier yet. See [`amend_running_stop`].
        let only_stop = args.has("stop") && !set_together && !args.has("parallel") && !args.has("agent");
        let live = win.started && win.at == Some(ordinal);
        if live && only_stop {
            let Some(why) = why else {
                eprintln!("wsp: group {ordinal} of `{}` is being run, so its stop is corrected with a reason, which is logged", w.id);
                eprintln!("     `wsp worklist group {} {ordinal} --stop --from FILE --why -` — the reason on stdin, the stop from the file", w.id);
                return 2;
            };
            return match stop_prose(args) {
                Ok(text) => amend_running_stop(store, args, &w.id, ordinal, text, &why),
                Err(code) => code,
            };
        }
        // The line alone is the other edit the group being run takes
        // (`wsp-629`), for the same reason and on the same terms: a reason,
        // logged. A member already started keeps the agent it has; the ones
        // not yet started, the verifiers and the barrier read the new line.
        let only_agent = args.has("agent") && !set_together && !args.has("parallel") && !args.has("stop") && !args.has("kind") && !args.has("weight");
        if live && only_agent {
            let Some(why) = why else {
                eprintln!("wsp: group {ordinal} of `{}` is being run, so its agent line is changed with a reason, which is logged", w.id);
                eprintln!("     `wsp worklist group {} {ordinal} --agent \"…\" --why \"…\"`", w.id);
                return 2;
            };
            let line = match policy_word(&args.get("agent").unwrap_or_default()) {
                Ok(a) => a,
                Err(code) => return code,
            };
            return amend_running_agent(store, args, &w.id, ordinal, line, caption, &why);
        }
        let code = win.refuse(ordinal, "will not change");
        if live {
            eprintln!("     its stop alone may still be corrected, with a reason: `--stop --from FILE --why -`");
            eprintln!("     and its agent line, with a reason: `--agent \"claude sonnet high\"|manual --why \"…\"`");
        }
        return code;
    }

    let mut said: Vec<String> = Vec::new();
    if let Some(v) = args.get("parallel") {
        match v.trim() {
            // `--parallel none` takes the cap off. Absent is a real state: as
            // many as the machine allows, which is what every group in all
            // three hand-run lists actually wanted.
            "" | "none" | "-" | "true" => {
                groups[ordinal - 1].cap = None;
                said.push("no cap".into());
            }
            // Refused rather than read as either of its meanings. "hold this
            // group" and "no cap" are both plausible readings of zero, and a
            // group silently taking one of them is how you find out at 3am
            // which one this build chose.
            "0" => {
                eprintln!("wsp: x0 would mean either `run nothing` or `no cap`, so it means neither — `--parallel none` takes the cap off");
                return 2;
            }
            other => match other.parse::<usize>() {
                Ok(n) => {
                    groups[ordinal - 1].cap = Some(n);
                    said.push(format!("x{n}"));
                }
                Err(_) => {
                    eprintln!("wsp: --parallel is a count, not `{other}`");
                    return 2;
                }
            },
        }
    }
    if let Some(v) = args.get("agent") {
        match policy_word(&v) {
            Ok(a) => {
                said.push(format!("agent: {a}"));
                groups[ordinal - 1].agent = a;
            }
            Err(code) => return code,
        }
    }
    if args.has("stop") {
        match stop_prose(args) {
            Ok(text) => {
                said.push(if text.is_empty() {
                    "no stop condition".into()
                } else {
                    format!("stop: {}", util::truncate(&text, 48))
                });
                groups[ordinal - 1].stop = text;
            }
            Err(code) => return code,
        }
    }
    if set_together {
        groups[ordinal - 1].together = args.has("together");
        said.push(if args.has("together") { "together".into() } else { "not together".into() });
    }
    if let Some(k) = kind {
        said.push(if k.is_empty() { "no kind".into() } else { format!("kind: {k}") });
        groups[ordinal - 1].kind = k;
    }
    if let Some(wt) = weight {
        said.push(if wt.is_empty() { "the project's weight".into() } else { format!("weight: {wt}") });
        groups[ordinal - 1].weight = wt;
    }
    if let Some(c) = caption {
        said.push(if c.is_empty() { "no caption".into() } else { format!("caption: {c}") });
        groups[ordinal - 1].caption = c;
    }

    let because = why.map(|y| format!(" — why: {y}")).unwrap_or_default();
    w.log(&format!("group {ordinal} — {} · {}{because}", groups[ordinal - 1].members.join(" "), said.join(", ")));
    save(store, &mut w, &groups, "group", &format!("group {ordinal} {}", said.join(", ")));

    if args.json() {
        println!("{}", worklist_json(store, &w));
    } else {
        println!("{} group {ordinal}: {}", w.id, said.join(" · "));
    }
    0
}

/// Correct the stop of the group being run, before its barrier is checked.
/// `wsp-206`.
///
/// **The stop is the one field of a live group nothing has read as a barrier
/// yet.** Membership, cap and line are what is in flight — members started on
/// them — so they stay frozen. The stop is read once, as a barrier, by the agent
/// [`crate::cycle`] starts when every member holds; until then it is a sentence
/// about the future. In `wsp-unattended` a verifier found that group 2's stop
/// asserted a price the vendor had cancelled. Refused here, the correction went
/// on the member as a decision. The barrier agent was then handed the false stop
/// whole and trusted to read past it, and the governor sent a hand `tell` to make
/// sure, which a run is not allowed.
///
/// So the window opens for the stop alone, on two terms:
///
/// - **A reason, logged.** The stop is still the plan, and an edit to it after
///   the run has started is a decision about the run. The list's log is where
///   such a decision is recorded, beside `go`'s and `hold`'s.
/// - **Only until the barrier row is open.** [`crate::cycle`] composes the
///   barrier agent's work order with the stop in it when it opens the row. After
///   that the stop has been read, and changing the record would make it disagree
///   with what the agent was given. A `hold` settles that row, and the recheck
///   is composed again from the list, so it reads the corrected stop.
///
/// The check and the write happen under the store lock, which is also where
/// `open_barrier` creates the row. The two are ordered, so an accepted amendment
/// is the stop the barrier is handed.
fn amend_running_stop(store: &Store, args: &Args, id: &str, ordinal: usize, text: String, why: &str) -> i32 {
    let outcome = store.locked(|| -> Result<(Worklist, bool), i32> {
        // Read again inside the lock: a `go` in another process may have
        // passed this barrier since the window was first read.
        let mut w = store.worklist(id).ok_or(1)?;
        let mut groups = w.groups();
        let win = window(store, &w);
        if win.at != Some(ordinal) {
            return Err(win.refuse(ordinal, "will not amend the stop of"));
        }
        if let Some(b) = open_check(store, &w, ordinal) {
            eprintln!(
                "wsp: will not amend group {ordinal}'s stop — its barrier is open on {b}, which was handed the stop as it stands"
            );
            eprintln!("     if that stop is wrong, the barrier holds; its recheck is handed the stop as amended then");
            return Err(1);
        }
        let g = &mut groups[ordinal - 1];
        if g.stop == text {
            return Ok((w, false));
        }
        g.stop = text;
        w.log(&format!(
            "group {ordinal} stop amended while it runs — why: {why} · now: {}",
            if g.stop.is_empty() { "none" } else { &g.stop }
        ));
        w.set_groups(&groups);
        if let Err(e) = store.save_worklist(&w) {
            eprintln!("wsp: write failed: {e}");
            return Err(1);
        }
        Ok((w, true))
    });
    let (w, changed) = match outcome {
        Ok(o) => o,
        Err(code) => return code,
    };
    // Committed outside the lock, as `member` does: the lock orders the edit
    // against the barrier opening, and a commit is seconds nobody should wait
    // behind.
    if changed {
        store.log_event("worklist-edited", json!({ "id": w.id, "what": "stop", "why": why }));
        store.git_commit(&format!("wsp: worklist {} group {ordinal} stop amended while it runs", w.id));
    }

    if args.json() {
        println!("{}", worklist_json(store, &w));
    } else {
        let stop = &w.groups()[ordinal - 1].stop;
        let said = if stop.is_empty() { "no stop condition".to_string() } else { util::truncate(stop, 60) };
        if !changed {
            println!("{} group {ordinal}: the stop already reads that, so nothing was amended · {said}", w.id);
            return 0;
        }
        println!("{} group {ordinal}: stop amended while it runs · {said}", w.id);
        println!(
            "  {}",
            Paint::new().dim(&format!(
                "why: {} · the barrier is handed this one; an agent already started was handed the one before",
                util::truncate(why, 60)
            ))
        );
    }
    0
}

/// Change the agent line of the group being run. `wsp-629`.
///
/// **The line is read afresh on every pass of the run** (`crate::cycle`), so
/// the edit is the whole change: `manual` to an agent kind makes the next pass
/// start the group's unstarted members, and an agent kind to `manual` stops new
/// starts. A member already started is a seat with its agent and is not touched;
/// a member's own line (`agent <member>:`) is not either. A group left `manual`
/// after its person's row moved out (react-pass-5-plan's group 9) stood 80
/// minutes with nothing in it for the person, because this edit was refused.
///
/// A reason, logged, as the stop's amendment has. Read again inside the lock,
/// so a `go` in another process that passed the group first is not edited.
fn amend_running_agent(store: &Store, args: &Args, id: &str, ordinal: usize, line: String, caption: Option<String>, why: &str) -> i32 {
    let outcome = store.locked(|| -> Result<(Worklist, Option<String>), i32> {
        let mut w = store.worklist(id).ok_or(1)?;
        let mut groups = w.groups();
        let win = window(store, &w);
        if win.at != Some(ordinal) {
            return Err(win.refuse(ordinal, "will not change the agent line of"));
        }
        let before = std::mem::replace(&mut groups[ordinal - 1].agent, line.clone());
        if let Some(c) = &caption {
            groups[ordinal - 1].caption = c.clone();
        }
        if before == line && caption.is_none() {
            return Ok((w, None));
        }
        w.log(&format!(
            "group {ordinal} agent line changed while it runs — why: {why} · was: {} · now: {line}",
            if before.trim().is_empty() { MANUAL } else { before.trim() }
        ));
        w.set_groups(&groups);
        if let Err(e) = store.save_worklist(&w) {
            eprintln!("wsp: write failed: {e}");
            return Err(1);
        }
        Ok((w, Some(before)))
    });
    let (w, before) = match outcome {
        Ok(o) => o,
        Err(code) => return code,
    };
    if before.is_some() {
        store.log_event("worklist-edited", json!({ "id": w.id, "what": "agent", "group": ordinal, "why": why }));
        store.git_commit(&format!("wsp: worklist {} group {ordinal} agent line changed while it runs", w.id));
    }
    if args.json() {
        println!("{}", worklist_json(store, &w));
        return 0;
    }
    let g = &w.groups()[ordinal - 1];
    if before.is_none() {
        println!("{} group {ordinal}: the line already reads {}, so nothing was changed", w.id, g.agent);
        return 0;
    }
    println!("{} group {ordinal}: agent: {} while it runs", w.id, g.agent);
    let tail = if g.policy().is_some() {
        "members not yet started, the verifiers and the barrier use it; one already started keeps the agent it has"
    } else {
        "no new member is started; one already started goes on as it is, and the group is run by hand"
    };
    println!("  {}", Paint::new().dim(&format!("why: {} · {tail}", util::truncate(why, 60))));
    0
}

/// Take group `ordinal` out of the list whole. `wsp-232`.
///
/// **The way out of a group that should never have been there.** A parser bug
/// made gpui-migration's group 11 out of a verdict's words, and the run stood
/// at it: nothing ran it, it waited on a row only Ed may close, and `rm` of
/// its members was refused because it was the group being run. The window is
/// right to freeze a running group's membership *one member at a time* — that
/// is a barrier being edited while it is waited on. Taking the group out whole
/// is a different act: there is no barrier left to disagree with, and the run
/// stands at the group after it, which is the one the plan said came next.
///
/// So the running group may go, on the terms [`amend_running_stop`] set for
/// its stop, and one more:
///
/// - **A reason, logged.** Dropping the group being run is a decision about the
///   run.
/// - **Only until its barrier row opens.** After that an agent is checking
///   this group, and it would be checking a group the list no longer has.
/// - **No member in flight is left outside the list.** A member that is
///   doing, in review or claimed, and in no other group, is work the run would
///   stop verifying and landing. `mv` it first, and it is said so. A member in
///   a later group as well — compound-357, in the phantom and in the group
///   after it — is still the run's. A `done` one is not in flight: the
///   phantom's compound-196 was closed as superseded, and asked nothing more of
///   the run.
///
/// Behind the run is still history and still refused. Ahead of it this is the
/// same edit as `rm` of every member, and wants no reason.
fn drop_group(store: &Store, args: &Args, id: &str, ordinal: usize, why: Option<String>) -> i32 {
    let dry = args.has("dry-run");
    let outcome = store.locked(|| -> Result<(Worklist, Group, bool), i32> {
        // Read again inside the lock, as the stop's amendment does: a `go`
        // in another process may have passed this barrier since.
        let mut w = store.worklist(id).ok_or(1)?;
        let mut groups = w.groups();
        if ordinal > groups.len() {
            eprintln!("wsp: there is no group {ordinal} — the list reaches {}", groups.len());
            return Err(2);
        }
        let win = window(store, &w);
        let live = win.started && win.at == Some(ordinal);
        if !live && !win.allows(ordinal) {
            return Err(win.refuse(ordinal, "will not drop"));
        }
        if live {
            if why.is_none() {
                eprintln!("wsp: group {ordinal} of `{}` is being run, so it is dropped with a reason, which is logged", w.id);
                eprintln!("     `wsp worklist group {} {ordinal} --drop --why -` — the reason on stdin", w.id);
                return Err(2);
            }
            if let Some(b) = open_check(store, &w, ordinal) {
                eprintln!("wsp: will not drop group {ordinal} — its barrier is open on {b}, which is checking it");
                eprintln!("     the barrier holds or passes it; a group that should not be there is a hold, then a drop");
                return Err(1);
            }
            let tasks = store.tasks();
            let claims = store.claims();
            let in_flight = |m: &String| {
                claims.contains_key(m)
                    || tasks.iter().find(|t| &t.id == m).is_some_and(|t| {
                        matches!(t.status(), crate::model::Status::Doing | crate::model::Status::Review)
                    })
            };
            let elsewhere =
                |m: &String| groups.iter().enumerate().any(|(i, g)| i != ordinal - 1 && g.members.contains(m));
            let left: Vec<&String> =
                groups[ordinal - 1].members.iter().filter(|m| in_flight(m) && !elsewhere(m)).collect();
            if let Some(first) = left.first() {
                let names: Vec<&str> = left.iter().map(|m| m.as_str()).collect();
                eprintln!(
                    "wsp: will not drop group {ordinal} — {} in flight and in no other group, so the run would stop accounting for it",
                    names.join(" ")
                );
                eprintln!("     wsp worklist mv {} {first} --group N, then drop", w.id);
                return Err(1);
            }
        }
        let g = groups.remove(ordinal - 1);
        let because = why.as_deref().map(|y| format!(" — why: {y}")).unwrap_or_default();
        let members = if g.members.is_empty() { "no members".to_string() } else { g.members.join(" ") };
        w.log(&format!("group {ordinal} dropped{} — {members}{because}", if live { " while it runs" } else { "" }));
        if !dry {
            w.set_groups(&groups);
            if let Err(e) = store.save_worklist(&w) {
                eprintln!("wsp: write failed: {e}");
                return Err(1);
            }
        }
        Ok((w, g, live))
    });
    let (w, g, live) = match outcome {
        Ok(o) => o,
        Err(code) => return code,
    };
    if !dry {
        store.log_event("worklist-edited", json!({ "id": w.id, "what": "drop", "group": ordinal, "why": why }));
        store.git_commit(&format!("wsp: worklist {} group {ordinal} dropped{}", w.id, if live { " while it runs" } else { "" }));
        // The run stands at the group after it now, and whatever that group
        // owes — its members started, or its barrier checked — is the cycle's
        // to take, exactly as after a `go`.
        if live {
            crate::cycle::poke_list(store, &w.id, "drop", None);
        }
    }

    let left = w.groups().len() - usize::from(dry);
    if args.json() {
        let mut out = worklist_json(store, &w);
        if let Some(o) = out.as_object_mut() {
            o.insert("dropped".into(), json!({ "group": ordinal, "members": g.members, "while_running": live }));
            o.insert("dry_run".into(), json!(dry));
        }
        println!("{}", out);
    } else {
        let verb = if dry { "would drop" } else { "dropped" };
        let members = if g.members.is_empty() { "no members".to_string() } else { g.members.join(" ") };
        println!("{} group {ordinal} {verb} — {members} · {left} groups left", w.id);
        if live && !dry {
            println!("  {}", Paint::new().dim(&format!("the run stands at group {ordinal} now: wsp worklist next {}", w.id)));
        }
    }
    0
}

/// What a cut is decided on besides the list: the facts the verb reads from
/// the store, so [`cut`] itself reads nothing and writes nothing. `wsp-514`.
#[derive(Debug, Clone, Default)]
pub struct CutReading {
    /// Each member's `after:` list ([`crate::model::Task::after`]). A member
    /// with no entry rests on nothing.
    pub after: BTreeMap<String, Vec<String>>,
    /// The members that have landed ([`crate::after::landed`]).
    pub landed: BTreeSet<String>,
    /// The running group's barrier, when its row has opened or its check is
    /// running: what [`open_check`] names.
    pub barrier: Option<String>,
}

/// What a cut takes out of the running group, and what it leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    /// The group being cut from, 1-based.
    pub group: usize,
    /// The row asked for first, then every member of the same group resting
    /// on it through `after:`, transitively, in the group's order.
    pub takes: Vec<String>,
    /// The members the group keeps, in its order. The group stays: a cut is
    /// never the group dropped.
    pub stays: Vec<String>,
}

/// Why a cut is refused. Each one says what to do instead, as
/// [`Window::refuse`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CutRefusal {
    /// The row is not a member of the group being run (or nothing is run).
    NotRunning { row: String, group: usize },
    /// The running group's barrier has opened: a check is reading the group
    /// the cut would change.
    BarrierOpen { group: usize, barrier: String },
    /// The row, or a member the cut would take with it, has landed.
    Landed { group: usize, landed: Vec<String> },
    /// The cut would take every member: that is the group dropped, `wsp-232`.
    Whole { group: usize, takes: Vec<String> },
}

impl CutRefusal {
    /// The refusal in the two lines a verb prints: what, then what instead.
    pub fn lines(&self, list: &str) -> [String; 2] {
        match self {
            CutRefusal::NotRunning { row, group } => [
                format!("wsp: will not cut {row} — it is not a member of group {group} of `{list}`, the group being run"),
                format!("     ahead of the run it is an edit: wsp worklist rm {list} {row}"),
            ],
            CutRefusal::BarrierOpen { group, barrier } => [
                format!("wsp: will not cut from group {group} of `{list}` — its barrier is open on {barrier}, which is checking it"),
                "     the barrier holds or passes it; a member that should not be there is a hold, then a follow-up".to_string(),
            ],
            CutRefusal::Landed { group, landed } => [
                format!(
                    "wsp: will not cut from group {group} of `{list}` — {} landed, and a cut takes back nothing on the trunk",
                    landed.join(" ")
                ),
                "     the barrier reads what landed; what is wrong with it is a follow-up row, or a block at the barrier".to_string(),
            ],
            CutRefusal::Whole { group, takes } => [
                format!(
                    "wsp: will not cut {} — that is every member of group {group} of `{list}`, so it is the group dropped",
                    takes.join(" ")
                ),
                format!("     wsp worklist group {list} {group} --drop --why -"),
            ],
        }
    }
}

/// What cutting `row` out of group `at`, the group being run, takes: the row
/// and every member of that group resting on it through `after:`,
/// transitively. `wsp-514`, wsp-513's first part; the verb, the write and the
/// barrier's account of it are the parts after.
///
/// Only a same-group edge counts, as only a same-group edge holds anything
/// ([`crate::after`]). A member resting on the row from a later group is the
/// barrier's to hold, and a sibling resting on nothing cut stays.
///
/// Refused, in this order: the row not in the running group; the group's
/// barrier opened; the row or anything it would take landed; the cut taking
/// every member, which is `group N --drop`.
pub fn cut(w: &Worklist, at: Option<usize>, row: &str, reading: &CutReading) -> Result<Cut, CutRefusal> {
    let groups = w.groups();
    let not_running = || CutRefusal::NotRunning { row: row.to_string(), group: at.unwrap_or(0) };
    let at = at.ok_or_else(not_running)?;
    let members = match at.checked_sub(1).and_then(|i| groups.get(i)) {
        Some(g) if g.members.iter().any(|m| m == row) => &g.members,
        _ => return Err(not_running()),
    };
    if let Some(b) = &reading.barrier {
        return Err(CutRefusal::BarrierOpen { group: at, barrier: b.clone() });
    }
    let mut taken: BTreeSet<&str> = BTreeSet::from([row]);
    loop {
        let more: Vec<&str> = members
            .iter()
            .map(String::as_str)
            .filter(|m| !taken.contains(m))
            .filter(|m| reading.after.get(*m).is_some_and(|on| on.iter().any(|o| taken.contains(o.as_str()))))
            .collect();
        if more.is_empty() {
            break;
        }
        taken.extend(more);
    }
    let mut takes = vec![row.to_string()];
    takes.extend(members.iter().filter(|m| m.as_str() != row && taken.contains(m.as_str())).cloned());
    let landed: Vec<String> = takes.iter().filter(|m| reading.landed.contains(*m)).cloned().collect();
    if !landed.is_empty() {
        return Err(CutRefusal::Landed { group: at, landed });
    }
    let stays: Vec<String> = members.iter().filter(|m| !taken.contains(m.as_str())).cloned().collect();
    if stays.is_empty() {
        return Err(CutRefusal::Whole { group: at, takes });
    }
    Ok(Cut { group: at, takes, stays })
}

/// `wsp worklist cut <slug> <task> --why "…"|-|--from FILE`: apply [`cut`]. `wsp-515`,
/// wsp-513's second part; the barrier passing on what is left and the
/// governor's brief are the parts after.
///
/// **One store commit, and nothing despawned.** The cut rows go into a new
/// group straight after the running one, on its agent line, cap and stop (the
/// new group has not started, so all three can still be edited), and the
/// later groups renumber. The rows are still the same rows: their claim, seat,
/// attempts, verdicts and branch are on the task and are not touched. A person
/// item about one follows without being written, because where it unblocks is
/// derived from the group the row is in ([`crate::cmd_message`]).
///
/// The reason is required and logged. A person, the primary or the list's
/// governor may cut; a seat on a row or on a barrier may not, since a member
/// that edits the plan it is judged by is the thing the window exists to
/// stop.
///
/// [`crate::after::refuse_membership`] is not asked: it refuses any change to
/// a started group's same-group holds, and a cut moves exactly those, together,
/// to a group that has not started. [`crate::after::refuse_stuck`] is.
fn cut_verb(store: &Store, args: &Args) -> i32 {
    let (here, governs) = cut_caller(store, crate::place::my_pane().as_deref());
    cut_by(store, args, &here, governs)
}

/// What [`cut_by`] is told of a caller in `pane`: the rows it holds and the
/// seat itself, and the scope it governs.
///
/// A seat the governors' record names by its pane is the governor and holds no
/// row (`wsp-1128`): a binding a handover's successor carries is not its row,
/// and read as one it refused the governor its own list's cut. A record that
/// matches only by room leaves the bound row standing, so a member in a
/// governed room is still refused.
pub fn cut_caller(store: &Store, pane: Option<&str>) -> (Vec<String>, Option<String>) {
    let Some(pane) = pane else { return (Vec::new(), None) };
    let governs = crate::room::governs_now(store, pane);
    let mut here = match crate::room::governs_by_name(store, pane) {
        Some(_) => Vec::new(),
        None => rows_of(store, pane),
    };
    here.push(pane.to_string());
    (here, governs)
}

/// [`cut_verb`] with the caller given — the rows and seat it holds, and the
/// scope it governs — which is what makes "a member seat may not" testable.
pub fn cut_by(store: &Store, args: &Args, here: &[String], governs: Option<String>) -> i32 {
    cut_by_reading(store, args, here, governs, &piped_stdin)
}

/// The stream, refused before it is read when there is nobody on the other
/// end: reading a terminal is a command that stops and swallows the keys.
fn piped_stdin() -> Result<String, String> {
    if util::stdin_is_tty() {
        return Err("nothing is piped in — `--why -` reads the reason from a stream".into());
    }
    crate::util::read_source("-").map_err(|e| format!("cannot read stdin: {e}"))
}

/// [`cut_by`] with stdin given, which is what makes `--why -` testable.
fn cut_by_reading(store: &Store, args: &Args, here: &[String], governs: Option<String>, stdin: &dyn Fn() -> Result<String, String>) -> i32 {
    const USAGE: &str = "usage: wsp worklist cut <slug> <task> --why \"…\"|-|--from FILE   (-n says what would move)";
    // `--why -` reaches here as `--why` standing for itself and a bare `-`
    // among the positionals — the parser gives a dash to a flag only on
    // `STREAM_VALUED` — so the dash is the reason's, not a fourth word. The
    // reading `cmd_install::reason_given` gives the same two tokens. wsp-553.
    let took_dash = args.get("why").as_deref() == Some("true") && args.rest.get(3).is_some_and(|a| a == "-");
    let words = args.rest.len() - usize::from(took_dash);
    let (Some(needle), Some(row)) = (args.rest.get(1).cloned(), args.rest.get(2).cloned()) else {
        eprintln!("{USAGE}");
        return 2;
    };
    if words > 3 {
        eprintln!("{USAGE}");
        eprintln!("       one row: what rests on it goes with it, and `cut` says which");
        return 2;
    }
    let dry = args.has("dry-run");
    // A dry run decides nothing, so it is not made to give the reason a cut
    // is logged with; given one, it reads it, so a refusal of the reason
    // arrives before the real cut rather than at it.
    let why = match cut_reason(args, stdin) {
        Ok(Some(why)) => why,
        Ok(None) if dry => String::new(),
        Ok(None) => {
            eprintln!("wsp: a cut is a decision about the run, so it is made with a reason, which is logged");
            eprintln!("     `wsp worklist cut {needle} {row} --why -` — the reason on stdin, or `--why --from FILE`");
            return 2;
        }
        Err(code) => return code,
    };
    let w0 = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    if !may_edit_held(store, here) {
        eprintln!("wsp: a seat on a row or a barrier does not cut — it is the plan that seat is judged by");
        eprintln!("     the person, the primary or `{}`'s governor cuts: `wsp ask {} -`", w0.id, w0.id);
        return 1;
    }
    // Who may cut is the person, the primary and the list's governor
    // (wsp-513). The primary is a seat in the governors' record under the
    // reserved scope, so it arrives here as a governor of `primary`, and was
    // refused as one of another list until wsp-553.
    let by = match &governs {
        Some(scope) if crate::governors::is_primary(scope) => "the primary".to_string(),
        Some(scope) => {
            if !crate::room::covers_list(store, scope, &w0.id) {
                eprintln!("wsp: this seat governs `{scope}`, not `{}`, and does not cut from it", w0.id);
                eprintln!("     the person, the primary or `{}`'s governor cuts: `wsp ask {} -`", w0.id, w0.id);
                return 1;
            }
            format!("`{scope}`'s governor")
        }
        None => "the person".to_string(),
    };
    let row = store.find_task(&row).map(|t| t.id).unwrap_or(row);

    let outcome = store.locked(|| -> Result<(Worklist, Cut, usize, Option<String>), i32> {
        // Read again inside the lock: a `go` in another process may have
        // passed this barrier since.
        let mut w = store.worklist(&w0.id).ok_or(1)?;
        let mut groups = w.groups();
        let win = window(store, &w);
        let at = win.at.filter(|_| win.started);
        let mut reading = CutReading::default();
        if let Some(g) = at.and_then(|a| groups.get(a - 1)) {
            let tasks = store.tasks();
            for m in &g.members {
                if let Some(t) = tasks.iter().find(|t| &t.id == m) {
                    reading.after.insert(m.clone(), t.after.clone());
                }
            }
            let mut repos = None;
            for m in &g.members {
                if crate::after::landed(store, &mut repos, m) {
                    reading.landed.insert(m.clone());
                }
            }
            reading.barrier = open_check(store, &w, at.unwrap_or(1));
        }
        let got = match cut(&w, at, &row, &reading) {
            Ok(c) => c,
            Err(refusal) => {
                for line in refusal.lines(&w.id) {
                    eprintln!("{line}");
                }
                return Err(1);
            }
        };
        // A group left `manual` with rows in it after its person's row went
        // out (`wsp-629`): the line the run would use if it were turned on.
        let left_manual = (groups[got.group - 1].agent.trim() == MANUAL).then(|| crate::cycle::usual_line(&groups, got.group));
        let running = &mut groups[got.group - 1];
        let (agent, cap, stop) = (running.agent.clone(), running.cap, running.stop.clone());
        running.members.retain(|m| !got.takes.contains(m));
        let lines: BTreeMap<String, String> = got.takes.iter().filter_map(|m| running.member_agents.remove(m).map(|l| (m.clone(), l))).collect();
        groups.insert(
            got.group,
            Group { members: got.takes.clone(), agent, cap, stop, member_agents: lines, ..Group::default() },
        );
        w.log(&format!(
            "cut {} from group {} into group {} (new), ahead of {} planned, by {by} — why: {why}",
            got.takes.join(" "),
            got.group,
            got.group + 1,
            groups.len() - got.group - 1
        ));
        let count = groups.len();
        let mut next = w.clone();
        next.set_groups(&groups);
        if let Err(why) = crate::after::refuse_stuck(store, &[next]) {
            eprintln!("wsp: {why}");
            return Err(1);
        }
        if !dry {
            w.set_groups(&groups);
            if let Err(e) = store.save_worklist(&w) {
                eprintln!("wsp: write failed: {e}");
                return Err(1);
            }
            store.log_event("worklist-edited", json!({ "id": w.id, "what": "cut", "group": got.group, "rows": got.takes, "why": why, "by": by }));
            store.git_commit(&format!("wsp: worklist {} cut {} from group {} into group {}", w.id, got.takes.join(" "), got.group, got.group + 1));
        }
        Ok((w, got, count, left_manual))
    });
    let (w, got, count, left_manual) = match outcome {
        Ok(o) => o,
        Err(code) => return code,
    };
    if args.json() {
        let mut out = worklist_json(store, &w);
        if let Some(o) = out.as_object_mut() {
            o.insert("cut".into(), json!({ "from": got.group, "into": got.group + 1, "rows": got.takes, "stays": got.stays, "why": why, "by": by }));
            o.insert("dry_run".into(), json!(dry));
            o.insert("stays_manual".into(), json!(left_manual.is_some()));
        }
        println!("{}", out);
    } else {
        for line in cut_lines(&w.id, &got, count, dry) {
            println!("{line}");
        }
        if let Some(usual) = &left_manual {
            for line in manual_left_lines(&w.id, got.group, &got.stays, usual, dry) {
                println!("{line}");
            }
        }
    }
    0
}

/// What `cut` and `mv` say of a group that is `manual` and still holds rows
/// once a row has gone out of it: it is left manual with nobody to run it
/// unless it is turned on. `wsp-629`. Said, and not done, because the rows
/// left may be a person's too: nothing on a row says it is.
fn manual_left_lines(list: &str, group: usize, stays: &[String], usual: &str, dry: bool) -> Vec<String> {
    let verb = if dry { "would stay" } else { "stays" };
    vec![
        format!("  group {group} {verb} `manual` with {} in it — nothing starts them", stays.join(" ")),
        format!(
            "  if none of them is a person's row, hand it to the run: `wsp worklist group {list} {group} --agent \"{usual}\" --why \"…\"` — it starts the rows not yet started, and a barrier whose stop names no person is checked"
        ),
    ]
}

/// What [`cut_by`] prints, held apart so "`-n` names what would move" is a
/// test of sentences rather than of stdout. The row is named first and what
/// rests on it after, because the second half is the part nobody typed.
fn cut_lines(list: &str, got: &Cut, count: usize, dry: bool) -> Vec<String> {
    let verb = if dry { "would cut" } else { "cut" };
    let (row, rest) = got.takes.split_first().map(|(r, rest)| (r.as_str(), rest)).unwrap_or(("", &[]));
    let resting = if rest.is_empty() { String::new() } else { format!(", and {} resting on it,", rest.join(" ")) };
    let stays = if got.stays.is_empty() { "none stay".to_string() } else { format!("{} stay", got.stays.join(" ")) };
    let mut out = vec![format!(
        "{list} {verb} {row}{resting} from group {} into group {} (new) · {count} groups · {stays}",
        got.group,
        got.group + 1,
    )];
    if dry {
        out.push(format!("  nothing was written — `wsp worklist cut {list} {row} --why -` makes it"));
    }
    out
}

/// `--why`, the reason an edit is logged with. Optional ahead of the run, and
/// required by [`amend_running_stop`].
///
/// It takes a typed sentence or the stream. It does not take `--from`, which on
/// this verb is already the stop's source. So the stop comes from a file and
/// the reason from stdin, or one of them is typed, and both on stdin is refused
/// before either is read. The typed sentence gets the check [`typed_stop`] makes,
/// since a reason for a corrected stop is written in the same vocabulary.
/// The reason a [`cut_by`] is logged with: `--why "…"`, `--why -` off stdin,
/// or `--why --from FILE`. wsp-553.
///
/// Not [`reason`], because that one refuses `--from`, which on the verbs it
/// serves is the stop's source. A cut has no stop to read, so `--from` is free
/// to be where the reason is — the spelling `wsp install --why --from FILE`
/// already has, and the one the memory *prose goes through a file* asks for.
fn cut_reason(args: &Args, stdin: &dyn Fn() -> Result<String, String>) -> Result<Option<String>, i32> {
    let typed = args.get("why");
    let asked_for_prose = matches!(typed.as_deref().map(str::trim), Some("true" | "-"));
    let source = match (args.get("from"), typed) {
        (None, None) => return Ok(None),
        (Some(_), Some(t)) if !asked_for_prose && !t.trim().is_empty() => {
            eprintln!("wsp: a sentence and --from are two reasons — give one");
            return Err(2);
        }
        (Some(_), None) => {
            eprintln!("wsp: --from is where a --why is read from — `wsp worklist cut <slug> <task> --why --from FILE`");
            return Err(2);
        }
        (Some(path), Some(_)) if !matches!(path.trim(), "true" | "-") => path,
        (_, Some(t)) if !asked_for_prose => {
            if let Some(bad) = util::terminal_output(&t) {
                eprintln!("wsp: {bad}");
                eprintln!("     a backtick inside double quotes runs a command. `--why -` reads the reason from stdin, where a shell never sees it");
                return Err(2);
            }
            return Ok(Some(fold(&t)).filter(|s| !s.is_empty()));
        }
        _ => "-".to_string(),
    };
    let read = if source == "-" { stdin() } else { crate::util::read_source(&source).map_err(|e| format!("cannot read {source}: {e}")) };
    match read {
        Ok(text) => match fold(&text) {
            t if t.is_empty() => {
                let place = if source == "-" { "stdin".to_string() } else { util::contract(&util::expand(&source)) };
                eprintln!("wsp: nothing in {place} — the reason for a cut goes there");
                Err(2)
            }
            t => Ok(Some(t)),
        },
        Err(e) => {
            eprintln!("wsp: {e}");
            Err(2)
        }
    }
}

fn reason(args: &Args) -> Result<Option<String>, i32> {
    let Some(raw) = args.get("why") else { return Ok(None) };
    if !matches!(raw.trim(), "-" | "true") {
        if let Some(bad) = util::terminal_output(&raw) {
            eprintln!("wsp: {bad}");
            eprintln!("     a backtick inside double quotes runs a command. `--why -` reads the reason from stdin, where a shell never sees it");
            return Err(2);
        }
        return Ok(Some(fold(&raw)).filter(|s| !s.is_empty()));
    }
    let stop_streams = match args.get("from") {
        Some(f) => matches!(f.trim(), "-" | "true"),
        None => matches!(args.get("stop").as_deref().map(str::trim), Some("-" | "true")),
    };
    if stop_streams {
        eprintln!("wsp: the stop and its reason cannot both come from stdin — `--stop --from FILE --why -`");
        return Err(2);
    }
    if util::stdin_is_tty() {
        eprintln!("wsp: nothing is piped in — `--why -` reads the reason from a stream");
        return Err(2);
    }
    match crate::util::read_source("-") {
        Ok(text) => match fold(&text) {
            t if t.is_empty() => {
                eprintln!("wsp: nothing on stdin — `--why -` wants the reason there");
                Err(2)
            }
            t => Ok(Some(t)),
        },
        Err(e) => {
            eprintln!("wsp: cannot read stdin: {e}");
            Err(1)
        }
    }
}

// ---- member -----------------------------------------------------------

/// `wsp worklist member <slug> <task> --agent "kind [model] [effort]"|none`:
/// who runs one member, where that is not the group's line. `wsp-150`.
///
/// **Its window is the member's, not the group's.** A group's line is frozen
/// with its membership once the run reaches it, because the barrier and every
/// member still to start run on it. A member's line is about one spawn and
/// its verifier, and nothing has read it until that spawn: so it may change
/// inside the group being run, for a member still at `todo` that nobody has
/// claimed. That is the edit `wsp-runs-itself` needed on 2026-10-04, and the
/// only way to it was to retire the list. A member that has started is
/// refused, because its agent is already running on the line it started with
/// and its verifier is chosen by that line — changing it would make the record
/// say one kind ran and start the verifier on another.
///
/// The check and the write are under the store lock, which is the lock
/// `cycle::take_member` reads the line under when it starts the member: the
/// two are ordered, so an edit that is accepted is the line that runs.
///
/// `none` takes the member's line away, and it runs on the group's again.
/// `manual` is refused: whether wsp runs a group is the group's line, and a
/// member wsp skipped would be a barrier waiting on something nobody starts.
/// `--weight light|heavy|none`: what a row counts as under the seat's cap
/// (`wsp-601`). `Some("")` is `none`, the override taken off.
fn weight_arg(args: &Args) -> Result<Option<String>, i32> {
    match args.get("weight").map(|v| v.trim().to_string()) {
        None => Ok(None),
        Some(v) if matches!(v.as_str(), "none" | "-" | "") => Ok(Some(String::new())),
        Some(v) if crate::model::weight_word(&v).is_some() => Ok(Some(v)),
        Some(v) => {
            eprintln!("wsp: a weight is light or heavy — `none` takes the override off, not `{v}`");
            Err(2)
        }
    }
}

/// `wsp worklist member <slug> <task> --weight light|heavy|none`: one member's
/// own weight under the seat's cap, over its group's and its project's. Read by
/// the count and by nothing in flight, so a started member may change it too.
fn member_weight(store: &Store, args: &Args) -> i32 {
    let (Some(needle), Some(who)) = (args.rest.get(1).cloned(), args.rest.get(2).cloned()) else {
        eprintln!("usage: wsp worklist member <slug> <task> --weight light|heavy|none");
        return 2;
    };
    let word = match weight_arg(args) {
        Ok(Some(w)) => w,
        _ => return 2,
    };
    let w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let Some((_, id)) = member_named(&w.groups(), &who, store) else {
        eprintln!("wsp: `{who}` is not in `{}` — wsp worklist show {}", w.id, w.id);
        return 1;
    };
    let outcome = store.locked(|| -> Result<Worklist, i32> {
        let mut w = store.worklist(&w.id).ok_or(1)?;
        let mut groups = w.groups();
        let Some(gi) = groups.iter().position(|g| g.members.contains(&id)) else { return Err(1) };
        match word.is_empty() {
            true => groups[gi].member_weights.remove(&id),
            false => groups[gi].member_weights.insert(id.clone(), word.clone()),
        };
        w.log(&format!("{id} counts as {} under the seat's cap", if word.is_empty() { "its group's or its project's" } else { &word }));
        w.set_groups(&groups);
        if let Err(e) = store.save_worklist(&w) {
            eprintln!("wsp: write failed: {e}");
            return Err(1);
        }
        Ok(w)
    });
    let w = match outcome {
        Ok(w) => w,
        Err(code) => return code,
    };
    store.log_event("worklist-edited", json!({ "id": w.id, "what": "member" }));
    store.git_commit(&format!("wsp: worklist {} member {id} weight {}", w.id, if word.is_empty() { "none" } else { &word }));
    if args.json() {
        println!("{}", worklist_json(store, &w));
    } else if word.is_empty() {
        println!("{id} in {}: the weight of its group, else its project", w.id);
    } else {
        println!("{id} in {}: {word} under the seat's cap", w.id);
    }
    0
}

pub fn member(store: &Store, args: &Args) -> i32 {
    if args.has("weight") && !args.has("agent") {
        return member_weight(store, args);
    }
    const USAGE: &str = "usage: wsp worklist member <slug> <task> --agent \"kind [model] [effort]\"|none";
    let (Some(needle), Some(who), Some(raw)) = (args.rest.get(1).cloned(), args.rest.get(2).cloned(), args.get("agent"))
    else {
        eprintln!("{USAGE}");
        eprintln!("       a member's own line overrides its group's for its spawn and its verifier; none takes it away");
        return 2;
    };
    let line = match raw.trim() {
        "none" | "-" => None,
        MANUAL => {
            eprintln!("wsp: a member is not run by hand on its own — whether wsp runs a group is the group's line: `wsp worklist group <slug> N --agent {MANUAL}`");
            return 2;
        }
        _ => match policy_word(&raw) {
            Ok(a) => Some(a),
            Err(code) => return code,
        },
    };
    let w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let Some((_, id)) = member_named(&w.groups(), &who, store) else {
        eprintln!("wsp: `{who}` is not in `{}` — wsp worklist show {}", w.id, w.id);
        return 1;
    };

    let outcome = store.locked(|| -> Result<(Worklist, usize, Option<String>, bool), i32> {
        // Read again inside the lock: the list, the window and the member's
        // standing are all things a start in another process may have changed.
        let mut w = store.worklist(&w.id).ok_or(1)?;
        let mut groups = w.groups();
        let Some(gi) = groups.iter().position(|g| g.members.contains(&id)) else {
            eprintln!("wsp: `{id}` is no longer in `{}` — wsp worklist show {}", w.id, w.id);
            return Err(1);
        };
        let win = window(store, &w);
        if win.started {
            if win.at.map_or(true, |at| gi + 1 < at) {
                return Err(win.refuse(gi + 1, &format!("will not change {id}'s agent line in")));
            }
            if let Some(why) = member_started(store, &id) {
                eprintln!("wsp: will not change {id}'s agent line — it has started ({why}), and runs on the line it started with");
                eprintln!("     its verifier follows that line too; a member still at todo with no claim may change");
                return Err(1);
            }
        }
        let was = groups[gi].member_agents.get(&id).cloned();
        match &line {
            // The group's own line said again is no override, and storing it
            // as one would keep this member on it after the group's changes.
            Some(a) if *a != groups[gi].agent.trim() => {
                groups[gi].member_agents.insert(id.clone(), a.clone());
            }
            _ => {
                groups[gi].member_agents.remove(&id);
            }
        }
        if groups[gi].member_agents.get(&id) == was.as_ref() {
            return Ok((w, gi + 1, was, false));
        }
        let said = groups[gi].member_agents.get(&id).cloned().unwrap_or_else(|| "the group's".into());
        w.log(&format!("{id} runs on {said}"));
        // Written in the lock and committed outside it, as `take_member` does:
        // the lock orders the edit against a start, and a commit is seconds
        // nobody else should wait behind.
        w.set_groups(&groups);
        if let Err(e) = store.save_worklist(&w) {
            eprintln!("wsp: write failed: {e}");
            return Err(1);
        }
        Ok((w, gi + 1, groups[gi].member_agents.get(&id).cloned(), true))
    });
    let (w, ordinal, now, changed) = match outcome {
        Ok(o) => o,
        Err(code) => return code,
    };
    if changed {
        store.log_event("worklist-edited", json!({ "id": w.id, "what": "member" }));
        let said = now.as_deref().unwrap_or("the group's");
        store.git_commit(&format!("wsp: worklist {} member {id} agent {said}", w.id));
    }

    if args.json() {
        println!("{}", worklist_json(store, &w));
    } else {
        let g = &w.groups()[ordinal - 1];
        match now {
            Some(a) => println!("{id} in {} group {ordinal}: agent {a}", w.id),
            None => println!("{id} in {} group {ordinal}: the group's agent, {}", w.id, group_agent_word(g)),
        }
        if g.policy().is_none() {
            println!("  {}", Paint::new().dim("the group is run by hand, so nothing starts on it until the group has an agent: line"));
        }
    }
    0
}

/// Whether a member has started, and the words for how, or `None` when it is
/// still a `todo` nobody has claimed — the one standing in which its line has
/// not been read yet.
fn member_started(store: &Store, id: &str) -> Option<String> {
    let t = store.find_task(id)?;
    let claim = store.claims().get(id).map(crate::claims::claim_where);
    match (t.status(), claim) {
        (crate::model::Status::Todo, None) => None,
        (s, None) => Some(s.as_str().to_string()),
        (s, Some(c)) => Some(format!("{} · claimed in {c}", s.as_str())),
    }
}

/// A group's line as a word, `manual` when there is none.
fn group_agent_word(g: &Group) -> String {
    match g.agent.trim() {
        "" => MANUAL.to_string(),
        a => a.to_string(),
    }
}

/// `--agent` on `add` into a group that exists: the members' own lines.
/// Nothing when it names the group's line, which is what they run on anyway.
fn join_with_agent(g: &mut Group, members: &[String], line: &str) {
    if line == g.agent.trim() {
        return;
    }
    for m in members {
        g.member_agents.insert(m.clone(), line.to_string());
    }
}

/// The prose read at a barrier: the text as typed, the stream, or the file
/// `--stop --from` names.
///
/// `-` because this is the sentence a shell is worst at carrying. Stop prose is
/// the reason a night stopped — *"if any of the three goes badly, flag and stop
/// rather than push through"* — and it is written in the vocabulary of the
/// work, which means backticks and identifiers, and every backtick inside
/// double quotes runs a command. `-` is the path that never meets a shell.
///
/// **And a file, which is the spelling this field is actually reached for by.**
/// A stop condition is written *ahead* of the run, by whoever is composing the
/// list, and it is written in a file — so `-` alone means `cat`ing that file
/// into a pipe in order to name it, and that friction is what ends with
/// somebody typing the sentence between double quotes after all. Every other
/// prose intake in the CLI takes both spellings — [`crate::cmd_task`]'s
/// `payload_source` and `prose_source`, [`crate::cmd_agent::from_source`] — and
/// this one took one. A lesser gap than `install --why`'s, since the safe form
/// worked here and nobody was returned to the unsafe one, and still the half
/// that gets used. `worklist-047`.
///
/// `--from` is read only once `--stop` has asked for it. This verb sets two
/// fields and already refuses to run without being told which — `--parallel`
/// and `--stop` with neither given is a usage error — so a `--from` naming no
/// field would be the first thing here that guesses. See [`group`], which
/// answers a bare `--from` with the shape rather than obeying it.
///
/// Folded to one paragraph, and that is not tidying. `## Groups` is a structure
/// parsed line by line: a blank line inside a `stop:` block ends it, so prose
/// stored with one would come back next read as prose that stops at the gap.
fn stop_prose(args: &Args) -> Result<String, i32> {
    let raw = args.get("stop").unwrap_or_default();
    // `--stop` with nothing usable after it names the stream, on the same
    // reading `edit --from` gives it: a missing argument is a mistake worth
    // answering, not an editor session nobody asked for.
    let asked_for_prose = matches!(raw.trim(), "-" | "true");
    let (src, named) = match args.get("from") {
        // Two sources for one sentence, refused rather than resolved: a caller
        // who gave both does not know which is being recorded, and picking
        // either is the same silent loss in a smaller hat. The reading
        // `cmd_agent::from_source` gives the same collision.
        Some(_) if !asked_for_prose => {
            eprintln!("wsp: a sentence and --from are two stop conditions — give one");
            return Err(2);
        }
        // A lone `--from`, or `--from -`: a dash is not a path, it is the
        // conventional name for the stream.
        Some(path) if matches!(path.as_str(), "true" | "-") => ("-".into(), "stdin".to_string()),
        // Named the way the rest of the CLI names a path, so the receipt says
        // `~/lists/phase-five/g2.md` and not an absolute one nobody typed.
        Some(path) => {
            let named = util::contract(&util::expand(&path));
            (path, named)
        }
        None => match raw.trim() {
            "-" | "true" => ("-".to_string(), "stdin".to_string()),
            "" | "none" => return Ok(String::new()),
            // Not `raw.trim()`: see [`typed_stop`], which has to see the
            // whitespace before anything trims or folds it away.
            _ => return typed_stop(&raw),
        },
    };
    if src == "-" && util::stdin_is_tty() {
        eprintln!("wsp: nothing is piped in — `--stop -` reads the prose from a stream");
        return Err(2);
    }
    match crate::util::read_source(&src) {
        Ok(text) => {
            let text = fold(&text);
            if text.is_empty() {
                // An empty stream reads exactly like "take the stop condition
                // off", and the two want different things done about them.
                eprintln!("wsp: nothing on {named} — `--stop none` is how a stop condition is taken off");
                return Err(2);
            }
            Ok(text)
        }
        Err(e) => {
            eprintln!("wsp: cannot read {named}: {e}");
            Err(1)
        }
    }
}

/// A stop condition typed on the command line, checked for the one thing that
/// says it is not one.
///
/// Every other typed intake makes this check — `add`, `rename`, `say`, `flag`'s
/// row text, `project set`, `note` and its neighbours — and these two did not.
/// It is what catches the substitution the caller cannot see: the backticks a
/// stop condition is full of ran before wsp was handed anything, and what
/// arrives is fluent prose with the load-bearing nouns replaced by a command's
/// output. See [`crate::util::terminal_output`].
///
/// Before the fold, because folding collapses runs of whitespace and a carriage
/// return is whitespace: the evidence that this came off a terminal is the
/// first thing `fold` would destroy.
fn typed_stop(raw: &str) -> Result<String, i32> {
    if let Some(why) = util::terminal_output(raw) {
        eprintln!("wsp: {why}");
        // Names the cause, because the shape of the mistake is not visible in
        // what arrived.
        eprintln!("     a backtick inside double quotes runs a command. `--stop --from FILE` reads the prose out of a file, where a shell never sees it");
        return Err(2);
    }
    Ok(fold(raw))
}

/// [`crate::after::refuse_membership`] and [`crate::after::refuse_stuck`],
/// said: `None` when the edit keeps every `after:` edge its members carry in
/// order, every started group's holds as they were read, and every wait able
/// to finish.
fn refuse_edges(store: &Store, w: &Worklist, groups: &[Group]) -> Option<i32> {
    refuse_edges_with(store, w, groups, Vec::new())
}

/// [`refuse_edges`] for an edit that writes the lists in `others` as well.
fn refuse_edges_with(store: &Store, w: &Worklist, groups: &[Group], mut others: Vec<Worklist>) -> Option<i32> {
    let mut next = w.clone();
    next.set_groups(groups);
    others.push(next);
    let why = crate::after::refuse_membership(store, w, groups).and_then(|()| crate::after::refuse_stuck(store, &others)).err()?;
    eprintln!("wsp: {why}");
    Some(1)
}

/// Write the queue back and record it: the file, the event, the commit.
///
/// One place, because every editing verb owes the same four things and a verb
/// that forgets the commit leaves the store's history disagreeing with the
/// store — which is the failure this record exists to be immune to.
fn save(store: &Store, w: &mut Worklist, groups: &[Group], what: &str, msg: &str) -> i32 {
    w.set_groups(groups);
    if let Err(e) = store.save_worklist(w) {
        eprintln!("wsp: write failed: {e}");
        return 1;
    }
    store.log_event("worklist-edited", json!({ "id": w.id, "what": what }));
    store.git_commit(&format!("wsp: worklist {} {msg}", w.id));
    for line in crate::after::chains(store, w, None) {
        eprintln!("note: {line}");
    }
    0
}

// ---- ls ---------------------------------------------------------------
//
// Three segments, newest first, and the closed ones behind a count. The
// predicate and the ordering are `worklist::listing` — the panel's
// `worklists` section draws the same answer at both sidebar widths, and a
// segment worked out twice is two segments by the end of the month.
//
// **This verb is on the expensive side of the context line.** A person opening
// a panel pays nothing; `wsp worklist ls` is run by every governor at every
// barrier and lands in a transcript that is re-read on every later request. So
// what is added here is one column and at most three heading lines, and what
// is taken away grows: the closed segment is one line however many worklists
// are in it, and at roughly one new worklist a night that is the half of this
// change that pays.

pub fn list(store: &Store, args: &Args) -> i32 {
    if args.json() {
        // No collapse and no `--all` here: an abridgement is a thing done for
        // a reader, and a parser is not one. The heads alone: `ls` prints no
        // list's show facts (wsp-766).
        let out = wsp_view::worklist::ls_of_state(&crate::mirror::lists_state(store, crate::mirror::Shown::Heads), wsp_base::util::epoch_secs());
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return 0;
    }
    // Read once, whatever is drawn: `--all` reveals rows this already holds
    // rather than asking a second question of the store.
    let listed = worklist::listing(store, store.worklists());
    let all = args.has("all");
    if listed.is_empty() {
        println!("no worklists yet — wsp worklist new <slug> \"title\"");
        return 0;
    }
    for line in list_lines(store, &Paint::new(), &listed, all) {
        println!("{line}");
    }
    0
}

/// The table: a heading per segment that has anything in it, its rows newest
/// first, and the closed ones counted rather than drawn.
///
/// Built rather than printed so the segmenting can be asserted on. The width
/// of the id column follows the widest slug drawn, so hiding the closed
/// segment does not leave the table indented for a name that is not on it.
fn list_lines(store: &Store, p: &Paint, listed: &[worklist::Listed], all: bool) -> Vec<String> {
    let drawn: Vec<&worklist::Listed> =
        listed.iter().filter(|l| all || l.segment != Segment::Closed).collect();
    let hidden = listed.len() - drawn.len();

    let w_id = drawn.iter().map(|l| l.list.id.chars().count()).max().unwrap_or(8).max(8);
    let mut out = vec![format!(
        "{}  {}  {}  {}  {}  {}",
        p.dim(&util::pad("WORKLIST", w_id)),
        p.dim(&util::pad("STATUS", 9)),
        p.dim("GROUPS"),
        p.dim("AT"),
        p.dim("OPEN"),
        p.dim("TITLE")
    )];

    // The planned lists are drawn as a segment of their own, in queue order
    // and each with what it waits on (`wsp-383`), straight after the running
    // ones they are queued behind. They are `running` to everything that
    // reads a [`Segment`]; this is the one place they are told apart.
    let waits = crate::waits::read(store, listed);
    let planned_pos = |l: &worklist::Listed| waits.iter().position(|(id, _)| *id == l.list.id);
    let (mut planned, rest): (Vec<&worklist::Listed>, Vec<&worklist::Listed>) =
        drawn.iter().copied().partition(|l| planned_pos(l).is_some());
    planned.sort_by_key(|l| planned_pos(l));
    let at_running_end = rest.iter().position(|l| l.segment != Segment::Running).unwrap_or(rest.len());
    let mut shown: Vec<(&worklist::Listed, bool)> = rest.iter().map(|l| (*l, false)).collect();
    for (i, l) in planned.into_iter().enumerate() {
        shown.insert(at_running_end + i, (l, true));
    }

    let mut segment = None;
    let mut in_planned = false;
    for (l, is_planned) in shown {
        if is_planned {
            if !in_planned {
                in_planned = true;
                segment = None;
                out.push(p.dim("planned — in queue order, with what each waits on"));
            }
        } else if segment != Some(l.segment) {
            segment = Some(l.segment);
            out.push(p.dim(heading(l.segment)));
        }
        let phase = l.phase(store);
        // What an executing list is stood still for follows the title, so the
        // columns before it keep their widths.
        let flags = match (is_planned, phase.flags.words()) {
            (true, _) => {
                let wait = waits.iter().find(|(id, _)| *id == l.list.id).map(|(_, w)| w.clone()).unwrap_or(None);
                p.dim(&format!("  · {}", crate::waits::line(&wait)))
            }
            (false, w) if w.is_empty() => String::new(),
            (false, w) => p.dim(&format!("  · {}", w.join(" · "))),
        };
        out.push(format!(
            "{}  {}  {}  {}  {}  {}{flags}",
            util::pad(&l.list.id, w_id),
            util::pad(phase.status.word(), 9),
            util::pad(&l.at.of.to_string(), 6),
            util::pad(&at_mark(l), 2),
            util::pad(&count(l.open), 4),
            p.dim(&util::truncate(&l.list.title, 40))
        ));
    }

    // Never hide quietly: a list with the closed segment taken out of it reads
    // exactly like a list that has none, and the difference is a worklist
    // somebody may still want to look at. `cmd_project.rs`'s abridged-decision
    // line is the shape.
    if hidden > 0 {
        out.push(p.dim(&format!("⋯ {hidden} closed · wsp worklist ls --all")));
    }
    out
}

/// The segment heading, and the one place the axis is named.
///
/// `unjudged` carries its gloss because the word is doing the arguing: the
/// rows under it are on worklists whose `status` says `done`, and a reader who
/// takes the heading for a status reads the list as broken. `running` and
/// `closed` say what they are.
fn heading(s: Segment) -> &'static str {
    match s {
        Segment::Unjudged => "unjudged — the run is over, the rows are not",
        Segment::Parked => "parked — paused by somebody, and only `resume` moves it",
        other => other.word(),
    }
}

/// Where the run is up to, in one column.
///
/// The four answers and their argument live on [`worklist::at_mark`], which is
/// where they moved when the panel's section became the second caller: two
/// surfaces drawing the same mark from two spellings of the question is how
/// `ls` and a panel come to disagree about one run.
fn at_mark(l: &worklist::Listed) -> String {
    worklist::at_mark(l).text()
}

/// A count, or the mark for none.
///
/// Zero is drawn as `·` rather than `0` for the reason the `AT` column takes
/// one: a column of numbers with a `0` in it is read as a small number, and
/// what is meant is that there is nothing there.
fn count(n: usize) -> String {
    match n {
        0 => "·".to_string(),
        n => n.to_string(),
    }
}

/// The rows of `worklist ls --json`, read: each list's head, the facts the
/// listing adds, and the queue place of a planned one. `wsp-view` draws them.
/// `worklist ls --json`'s input, as `wsp-view` takes it (wsp-743: the daemon's
/// `worklists` reading).
pub fn listings(store: &Store) -> Vec<wsp_view::worklist::Listing> {
    listings_of(store, &worklist::listing(store, store.worklists()))
}

fn listings_of(store: &Store, listed: &[worklist::Listed]) -> Vec<wsp_view::worklist::Listing> {
    listing_of(store, listed, &crate::waits::read(store, listed))
}

fn listing_of(store: &Store, listed: &[worklist::Listed], waits: &[(String, Option<crate::waits::Wait>)]) -> Vec<wsp_view::worklist::Listing> {
    listed
        .iter()
        .map(|l| wsp_view::worklist::Listing {
            head: head_of(&l.list, &l.at, l.phase(store)),
            segment: l.segment.word().to_string(),
            open: l.open,
            gone: l.gone.clone(),
            unwritten: l.at.unwritten.clone(),
            activity: l.activity,
            prio: crate::waits::Prio::of(&l.list).word().to_string(),
            after: Some(l.list.after.join(", ")).filter(|a| !a.is_empty()),
            queue: waits.iter().position(|(id, _)| *id == l.list.id).map(|n| wsp_view::worklist::Queue {
                n: n + 1,
                waits: waits[n].1.as_ref().map(|w| w.text()),
            }),
        })
        .collect()
}

// ---- what a passed group left behind ----------------------------------
//
// `Position::slipped` is the verdict floor's receipt: a member of a group the
// run has already passed that does not read as finished. Its own doc comment
// ends *"a caller that prints nothing about it is the floor quietly covering
// the thing it was put in to survive"* — and for a while `report` was the only
// caller that printed anything, so `show`, `next` on a finished list, `done`
// and every `--json` object between them covered it. That is why the words and
// the mark live here instead of at one call site: a block one caller in four
// prints is how this happened, and a block nothing can assert on is why it went
// unnoticed.
//
// [`Position::unwritten`] is the same receipt one level up, and it gets the
// same treatment for the same reason: it was born because `ls` drew `!` on
// `phase-two` while `show` drew the group as an ordinary passed tick.

/// What being behind means, in the words a reader can act on.
const BEHIND: &str = "in a group already passed, and not finished — the run does not go back for them";

/// What an unwritten barrier means, likewise. There is no verb that fills one
/// after the fact — `go` passes only the barrier the position stands at, and
/// the floor has walked past this one — so the sentence stops at what is true:
/// nothing was asked, and nothing records what was decided.
const UNWRITTEN: &str =
    "a barrier somebody crossed without writing at it — no stop condition was read, and nothing records what was decided";

/// The run's holds on group `ordinal` (`wsp-256`): only on the group a live
/// run stands at, which is the only group whose holds are anybody's now. Not
/// on a draft, which holds nothing, nor on a closed list.
fn holds(store: &Store, w: &Worklist, pos: &Position, ordinal: usize, g: &Group) -> BTreeMap<String, Vec<String>> {
    let live = !matches!(w.status(), WorklistStatus::Draft | WorklistStatus::Done);
    match live && pos.at == Some(ordinal) {
        true => crate::after::waiting(store, g),
        false => BTreeMap::new(),
    }
}

/// A passed barrier's caption: `Passed — <tail>`, or with no tail its date
/// and how many lines `show` draws the verdict in. `None` on a barrier nobody
/// has passed — a stage is `wsp-242`'s, and this is the verdict's own line.
fn verdict_caption(g: &Group, groups: usize) -> Option<crate::caption::Told> {
    let v = g.verdict.trim();
    if v.is_empty() {
        return None;
    }
    let (at, said) = match v.split_once(' ') {
        Some((at, said)) if util::is_stamp(at) => (at, said),
        _ => ("", v),
    };
    let lines = util::wrap(said.trim(), prose_width(groups)).len();
    let tail = Some(g.verdict_caption.as_str());
    Some(crate::caption::of_barrier("passed", tail, at, lines, "verdict"))
}

/// The group's hold, when the newest thing that happened at its barrier is
/// one: §17.5's `held` is "the last barrier event", so a hold the run has
/// since started again from, or passed, is not. An amended stop is not a
/// barrier event — it is the question being rewritten, not answered.
fn held_caption(of: &history::Of, groups: usize) -> Option<crate::caption::Told> {
    let e = of.events.iter().rev().find(|e| e.kind != "stop_amended")?;
    (e.kind == "held").then(|| {
        let lines = util::wrap(e.why.trim(), prose_width(groups)).len();
        crate::caption::of_barrier("held", e.caption.as_deref(), &e.at, lines, "hold")
    })
}

/// Every member's stage, by id, for `worklist show --json` — the live tasks
/// and, for a member somebody has since archived, the archive, read once and
/// only if a member is not live.
fn member_stages<'a>(store: &Store, ids: impl IntoIterator<Item = &'a String>, tasks: &[crate::model::Task], archive: &std::cell::OnceCell<Vec<crate::model::Task>>) -> BTreeMap<String, (crate::caption::Told, Vec<crate::stage::Step>, Status)> {
    let mut found: Vec<crate::model::Task> = Vec::new();
    for id in ids {
        let t = tasks.iter().find(|t| &t.id == id).cloned().or_else(|| {
            archive.get_or_init(|| store.archived_tasks()).iter().rev().find(|t: &&crate::model::Task| &t.id == id).cloned()
        });
        found.extend(t);
    }
    let asked: Vec<&crate::model::Task> = found.iter().collect();
    let status: BTreeMap<&str, Status> = found.iter().map(|t| (t.id.as_str(), t.status())).collect();
    crate::stage::with_history(store, &asked)
        .into_iter()
        .map(|(id, (now, steps))| {
            let s = status.get(id.as_str()).copied().unwrap_or(Status::Todo);
            (id, (now, steps, s))
        })
        .collect()
}

/// The instant a group's verdict opens with: when its barrier was passed.
fn passed_at(g: &Group) -> Option<&str> {
    g.verdict.split_whitespace().next().filter(|t| util::is_stamp(t))
}

/// A group's [`crate::stage::Times`], off what `groups_json` already holds.
fn group_times(groups: &[Group], i: usize, h: &History, stages: &BTreeMap<String, (crate::caption::Told, Vec<crate::stage::Step>, Status)>) -> crate::stage::Times {
    let g = &groups[i];
    let of = h.groups.get(i);
    // The first group is reached by the list's start: the oldest `started`
    // line wherever the replay placed it, since a group put in front of the
    // first since then was reached by the same start.
    let arrived = match i {
        0 => h.groups.iter().flat_map(|o| &o.events).filter(|e| e.kind == "started").map(|e| e.at.as_str()).min(),
        _ => passed_at(&groups[i - 1]),
    };
    let made = of.and_then(|o| o.made.as_ref()).map(|m| m.maker.at.as_str());
    let members: Vec<Option<(Status, &[crate::stage::Step])>> =
        g.members.iter().map(|m| stages.get(m).map(|(_, steps, s)| (*s, steps.as_slice()))).collect();
    let held = of.and_then(|o| o.events.iter().rev().find(|e| e.kind != "stop_amended")).filter(|e| e.kind == "held");
    let decided = passed_at(g).or_else(|| held.map(|e| e.at.as_str()));
    crate::stage::times(arrived, made, &members, decided)
}

/// The newest hold's caption, the same way: `Held — <tail>`, or its date and
/// length. `None` for a list never held.
fn hold_caption(w: &Worklist) -> Option<crate::caption::Told> {
    let (date, why, caption) = last_entry(w, HELD)?;
    let lines = util::wrap(&why, prose_width(w.groups().len())).len();
    Some(crate::caption::of_barrier("held", caption.as_deref(), &date, lines, "hold"))
}

/// `worklist show --json`'s groups.
/// The verbs this module answers to, each with the help it carries. `main` and
/// the help text are assembled from these; nothing in `main.rs` names them.
pub const VERBS: &[crate::verbs::Verb] = &[
    // The verbs that compose a list. Running one — `next`, `go`, `hold`,
    // `done` — extends this same dispatch and lands after it.
    crate::verbs::Verb {
        names: &["worklist", "wl"],
        run: dispatch,
        help: &[
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 10,
                text: r##"  wsp worklist new <slug> "title"   a queue of groups of tasks, run in order,
                                    outside the projects its members live in —
                                    it references them, nothing moves.
                                    --caption "…" is its line for a glance;
                                    -p <project> is where it stands, whose
                                    governor its seat answers to — unsaid,
                                    the project its members share;
                                    --initiative init-N links it as it's made;
                                    --workspace shared:<name> files it shared, as `wsp add`;
                                    `wsp rename <slug> "title"` retitles it"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 20,
                text: r##"  wsp worklist add <slug> <task>…   one call, one group; its members run at
                                    the same time. --group N joins a group
                                    that exists instead of making one; the
                                    group being run it joins only with
                                    --start-now, and otherwise the rows are a
                                    new group after it;
                                    --agent "kind [model] [effort]" says who
                                    runs a new group, and it is otherwise the
                                    group before's, or claude. Joining one,
                                    it is those members' own line instead.
                                    --caption "…" names a new group; without
                                    one, its first member's caption names it.
                                    A step only the person can do is its own
                                    row, in a `--agent manual` group closing the
                                    list, never part of a row a seat works"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 30,
                text: r##"  wsp worklist add <slug> <parent> --sub   …or that parent's open sub-tasks as
                                    one group, resolved now and not live
                                    A row another open list holds is refused,
                                    naming that list. --move takes it out of
                                    there first (not once its group has
                                    started); --also --why "…" keeps it in
                                    both and logs why in both"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 40,
                text: r##"  wsp worklist rm <slug> <task>… [-n]
                                    take members out; a group left empty goes,
                                    and -n says which before anything moves.
                                    The group being run gives up only a member
                                    nobody has started, and not its last"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 50,
                text: r##"  wsp worklist mv <slug> <task> --group N   between groups, or --after N for a
                                    new one between two that exist"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 60,
                text: r##"  wsp worklist group <slug> N [--parallel N|none] [--agent "kind [model] [effort]"|manual] [--stop "…"|-] [--drop] [--why "…"|-]
                                    a cap on the work, and the prose read at
                                    the barrier after that group — `-` reads it
                                    from a stream and --stop --from FILE out of
                                    a file, where a shell never sees it. --why
                                    is logged with the edit. --drop [-n] takes
                                    the group out whole: the running one too,
                                    with --why, until its barrier opens.
                                    --caption "…"|none renames it, run or not"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 65,
                text: r##"  wsp worklist cut <slug> <task> --why "…"|-|--from FILE
                                    take a blocked row, and the members of its
                                    group resting on it (after:), out of the
                                    group being run into a new group straight
                                    after it, on the same agent line, cap and
                                    stop; later groups renumber. Until its
                                    barrier opens, and not a row that landed;
                                    -n says what moves first. By the person,
                                    the primary or the list's governor, logged
                                    with who. Nothing is despawned and the
                                    rows keep their history"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 70,
                text: r##"  wsp worklist member <slug> <task> --agent "kind [model] [effort]"|none
                                    one member on its own line beside the
                                    group's — its spawn and its verifier run
                                    on it. Editable until that member starts,
                                    even in the group being run"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 80,
                text: r##"  wsp worklist edit <slug> --overview -    what has to be true before group 1
                                    starts — there is no barrier in front of it
                                    to carry a stop condition, so the list does"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 90,
                text: r##"  wsp worklist edit <slug> --project <p>|none
                                    move where it stands, at any point in the
                                    run; none goes back to its members' answer"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 100,
                text: r##"  wsp worklist ls [--all]           every list, most recently active first, in
                                    three segments: running, unjudged — the run
                                    is over and its rows are not — and closed,
                                    which is counted rather than drawn. --all
                                    draws the closed ones too"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 110,
                text: r##"  wsp worklist show <slug> [--verdicts|--stops]
                                    one list: the groups, where it is up to, and
                                    which of them may still be edited. A verdict
                                    past a few lines is counted rather than
                                    drawn; --verdicts draws them whole. Behind
                                    where it is up to a long stop condition is
                                    counted the same way — the one at the live
                                    barrier always reads whole; --stops draws
                                    every block back. --json gives each group
                                    an id no renumbering changes, and the
                                    history the log holds: made, checks,
                                    events, joined, follow_up_of, and the
                                    list's dropped groups. A check that held
                                    says `hold` there, never `holds`, which in
                                    a member's verification means it passes
  Editing is write-ahead-only: a group at or behind where the list is up to has
  either run or is running, and is refused with what may be edited instead. Two
  exceptions: a member's own agent line may change until that member starts,
  and the running group's stop may be corrected with a --why until its barrier
  row opens.
"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 120,
                text: r##"  wsp worklist next [<slug>]        what may start now, what is holding it, or
                                    the prose to read at a barrier — with what
                                    the group behind it landed and which of its
                                    members touched one file. No slug when the
                                    workspace holds the seat"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 130,
                text: r##"  wsp worklist go [<slug>] ["…"|-|--from FILE]   start the list, or pass a
                                    barrier: records the verdict, sweeps the
                                    trees of the groups behind it, and says
                                    which members of the group that just landed
                                    touched one file. --caption "…" is required
                                    on a verdict, unless it is one sentence
                                    under 60 and so its own; hold and followup
                                    take it the same way. --keep leaves the
                                    trees standing for this barrier, and the
                                    next one takes them; -n is a dry run, with
                                    nothing written or removed"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 140,
                text: r##"  wsp worklist hold [<slug>] "why"|-|--from FILE   the barrier's "does not
                                    pass": start nothing more. What is already
                                    running is left to finish — work in flight
                                    cannot be unwound. `go` is one way back, and
                                    `go` passes the barrier; `wsp reopen` of a
                                    member the check held on is the other: the
                                    run goes back to that group, reseats the
                                    member and checks the barrier afresh.
                                    --until WHEN (a time, or 24h/2d from now),
                                    --on <row>… and --for "the person's act"
                                    say what the hold waits on, so it is not
                                    shown as needing the person before that is
                                    all that is left; on a held list they
                                    re-describe the wait, with no reason"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 150,
                text: r##"  wsp worklist followup <slug> <task>… --blocking|--next|--after-plan --from FILE
                                    the barrier check's verdict with up to four
                                    rows attached: --blocking holds, and they
                                    join the group, started at once with
                                    --start-now, else at the next `go` of the
                                    held list; --next passes, and they join
                                    the next planned group; --after-plan
                                    passes, and they are a group after the
                                    plan (not the group's work). One round, and only the
                                    check's own seat may run it. A row an open
                                    one, or one landed since the check's tree
                                    was cut, already covers is refused and the
                                    other named; `--anyway "why"` goes ahead
                                    and logs the why"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 160,
                text: r##"  wsp worklist park [<slug>] "why"|-|--from FILE   a person's pause: nothing
                                    starts, no barrier is checked, its seat is
                                    not refilled, nothing is ended. `go` and
                                    `hold` refuse it"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 170,
                text: r##"  wsp worklist resume [<slug>] ["…"]  back to where it was parked, at the same
                                    group or barrier and with the same check
                                    owed. Records no verdict and passes nothing"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 180,
                text: r##"  wsp worklist status <slug> [init|planned|cancelled] [--why "…"]
                                    the list's status: init, planned, executing,
                                    complete, closed or cancelled (executing
                                    flags: held, waiting on Ed, parked). A hand
                                    sets only init, planned and cancelled: the
                                    run makes it executing, its end complete,
                                    `done` closed. cancelled puts the open rows
                                    back to todo, unclaimed. No word: say it"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 185,
                text: r##"  wsp worklist size-check [warn|refuse|off]
                                    the size check run at `add` and at `planned`:
                                    a row with a many-observation done-when, a
                                    build over ~5 min before a drive, or an
                                    exception-to-the-small-row wording needs
                                    legs, pieces or sub-tasks, or `--whole --why
                                    "…"` on the add. No word: the mode and hits"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 190,
                text: r##"  wsp worklist after <slug> <other>[,<other>…]|none
                                    start <slug> only once every <other> is
                                    complete (several: commas or more words)"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 200,
                text: r##"  wsp worklist edit <slug> [--prio high|normal|low] [--alone|--no-alone] [--no-retro]
                                    where a planned list queues (high first, then
                                    the earlier planned) and whether it waits for
                                    any executing list on its project (default on
                                    for wsp's own source). `--no-retro` gives the list no
                                    timing retro when it clears. `--lands by-merge|direct|project`
                                    says how its members reach the trunk, over the
                                    project's `lands:` (by-merge: only a PR's merge).
                                    `new` takes them too.
                                    `ls` and `next <slug>` say what a planned list
                                    waits on: room, throttle, after, alone, manual"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 210,
                text: r##"  wsp worklist pickup               the daemon's pass over the planned lists, once:
                                    starts the first that may start (one per tick)
                                    and says why then. The daemon does this itself
                                    every minute; `wsp wip` shows the day's starts"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 220,
                text: r##"  wsp worklist done <slug> [--force why…]
                                    nothing left to want from it. Refused while
                                    a declared output is missing; --force and
                                    a why goes past it, logged"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 230,
                text: r##"  wsp worklist output <slug> [add <name> [--from <member>|--barrier|--wsp] [--kind html|md|json|png]|rm <name>|--none]
                                    what the list hands back, in ~/.compound/
                                    artefacts/<slug>/: work and effort unless
                                    --none takes them off"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 240,
                text: r##"  wsp worklist report <slug> [--baseline <slug>]
                                    (re)write effort.html and effort.json from
                                    cost, timeline and attempts, any time"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Worklists,
                order: 250,
                text: r##"  wsp worklist advance [<slug>]     take the steps a run owes now: spawn its
                                    members, a read-only verifier on each that
                                    has landed, and an agent to check the
                                    barrier. The verbs that make a step due run
                                    it for you; by hand it repairs a lost one
  A barrier with prose at it will not pass until `go` is given a sentence, and
  the sentence is dated onto the group. A group with an `agent:` line — every new
  one, set by `add --agent` or inherited from the group before — is run by wsp:
  members, verifiers and the barrier check are spawned on it, a pass starts the
  next group and rotates the seat, and the governor is told. `manual` or no line
  is run by hand: `next` names the members and the governor spawns them.
  Every sentence here — a stop condition, a verdict, a reason to hold — takes
  `-` for a stream and `--from FILE` for a file, because a shell runs every
  backtick inside the double quotes a paragraph needs."##,
            },
        ],
    },
];

#[cfg(test)]
fn groups_json(store: &Store, w: &Worklist, pos: &Position, tasks: &[crate::model::Task], h: &History) -> serde_json::Value {
    let archive = std::cell::OnceCell::new();
    let stages = member_stages(store, w.groups().iter().flat_map(|g| &g.members), tasks, &archive);
    groups_json_with(store, w, pos, tasks, h, &archive, &stages)
}

/// [`groups_json`] with the archive in hand: `--all` reads it once for every list.
fn groups_json_with(store: &Store, w: &Worklist, pos: &Position, tasks: &[crate::model::Task], h: &History, archive: &std::cell::OnceCell<Vec<crate::model::Task>>, stages: &BTreeMap<String, (crate::caption::Told, Vec<crate::stage::Step>, Status)>) -> serde_json::Value {
    let groups = w.groups();
    json!(groups
        .iter()
        .zip(group_captions(store, &groups, archive))
        .enumerate()
        .map(|(i, (g, caption))| {
            let of: Vec<Option<&crate::caption::Told>> = g.members.iter().map(|m| stages.get(m).map(|(s, _, _)| s)).collect();
            let stage = crate::stage::of_group(&crate::stage::Group {
                ordinal: i + 1,
                pos,
                draft: w.status() == WorklistStatus::Draft,
                checking: crate::barrier::running(g).is_some(),
                died: crate::barrier::run_died(g),
                held: h.groups.get(i).and_then(|of| held_caption(of, groups.len())),
                verdict: verdict_caption(g, groups.len()),
                members: of.iter().map(|s| s.map(|s| s.word)).collect(),
            });
            let mut v = json!({
            "id": g.id,
            "ordinal": i + 1,
            "caption": caption.json(),
            // `wsp-242`: where the group and its barrier are, and where each
            // member is, so a graph reads every node in one call. A member no
            // task answers to has no stage, and is the group's `gone` instead.
            "stage": stage.json(),
            "stages": g.members.iter().filter_map(|m| stages.get(m).map(|(s, h, _)| (m.clone(), crate::stage::json(s, h)))).collect::<serde_json::Map<_, _>>(),
            // `wsp-255`: when each member entered each stage, and when the
            // group started, settled and was decided.
            "member_stages": g.members.iter().filter_map(|m| Some((m.clone(), json!(stages.get(m)?.1.iter().map(|s| s.json()).collect::<Vec<_>>())))).collect::<serde_json::Map<_, _>>(),
            "parallel": g.cap,
            "agent": g.agent,
            "member_agents": g.member_agents,
            "stop": g.stop,
            // Still the string it always was, so no reader of it breaks; the
            // caption is beside it (`wsp-241`), null until the barrier passes.
            "verdict": g.verdict,
            "verdict_caption": verdict_caption(g, groups.len()).map(|c| c.json()),
            "members": g.members,
            // Whole, where the plan drawing draws a count: an
            // abridgement is a thing done for a reader, and a parser
            // is not one.
            "landed": landed_json(&g.landed),
            // Every edge of every member that has one, on the list or off
            // it (`wsp-256`): a client draws the off-list ones as such.
            "after": crate::after::of_group(tasks, g),
            "waiting": holds(store, w, pos, i + 1, g),
            });
            // The barrier's history and the list's edits, `wsp-254`: `made`,
            // `checks`, `events`, `joined` and `follow_up_of`.
            if let (serde_json::Value::Object(o), serde_json::Value::Object(t)) = (&mut v, group_times(&groups, i, h, &stages).json()) {
                o.extend(t);
            }
            if let (Some(of), serde_json::Value::Object(o)) = (h.groups.get(i), &mut v) {
                if let serde_json::Value::Object(more) = history::group_json(g, of, &h.filed, tasks) {
                    o.extend(more);
                }
            }
            v
        })
        .collect::<Vec<_>>())
}

/// ` · after 351 · waiting on 357`, or nothing for a member with no edge.
fn edge_note(edges: Option<&Vec<String>>, waits: Option<&Vec<String>>) -> String {
    let mut out = String::new();
    if let Some(e) = edges.filter(|e| !e.is_empty()) {
        out.push_str(&format!(" · after {}", e.join(" ")));
    }
    if let Some(w) = waits.filter(|w| !w.is_empty()) {
        out.push_str(&format!(" · waiting on {}", w.join(" ")));
    }
    out
}

/// The `behind` block, in the caller's own label column.
///
/// `head` is the label already painted and `indent` the column the sentence
/// under it hangs from — the running verbs put a bold word at the margin and
/// `show` has an eight-wide dim column — and both of them put two spaces after
/// the head, which is the only thing this needs to know about either.
///
/// Empty in every ordinary run, which is what makes it affordable on a verb a
/// governor types at every barrier.
fn behind_lines(p: &Paint, slipped: &[Standing], head: &str, indent: usize) -> Vec<String> {
    if slipped.is_empty() {
        return Vec::new();
    }
    let ids: Vec<&str> = slipped.iter().map(|s| s.id.as_str()).collect();
    let mut out = vec![format!("{head}  {}", ids.join("  "))];
    out.extend(
        util::wrap(BEHIND, 78usize.saturating_sub(indent))
            .iter()
            .map(|line| format!("{}{}", " ".repeat(indent), p.dim(line))),
    );
    out
}

/// The same shape for the barriers crossed without a verdict, off
/// [`Position::unwritten`].
fn unwritten_lines(p: &Paint, ordinals: &[usize], head: &str, indent: usize) -> Vec<String> {
    if ordinals.is_empty() {
        return Vec::new();
    }
    let named = match ordinals {
        [one] => format!("group {one}"),
        many => format!("groups {}", many.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")),
    };
    let mut out = vec![format!("{head}  {named}")];
    out.extend(
        util::wrap(UNWRITTEN, 78usize.saturating_sub(indent))
            .iter()
            .map(|line| format!("{}{}", " ".repeat(indent), p.dim(line))),
    );
    out
}

/// The same members, for a `--json` object: the id and the word the store holds
/// for it, which together are the disagreement.
fn behind_json(slipped: &[Standing]) -> serde_json::Value {
    json!(slipped
        .iter()
        .map(|s| json!({ "id": s.id, "status": s.settlement.word() }))
        .collect::<Vec<_>>())
}

/// The mark in front of a group in the plan: where the run is, and the one
/// case where "passed" is not the whole truth.
///
/// A group behind the position drew `✓` whatever its members now say, which is
/// exactly the same glyph as one that genuinely landed — so the plan, which is
/// where somebody is looking, was the surface that said least about it. `!` is
/// the mark a panel row already uses for something that wants a person.
fn group_mark(p: &Paint, at: Option<usize>, ordinal: usize, slipped_in: &BTreeSet<usize>) -> String {
    match at {
        Some(a) if a == ordinal => p.cyan("→"),
        _ if slipped_in.contains(&ordinal) => p.yellow("!"),
        Some(a) if a > ordinal => p.dim("✓"),
        None => p.dim("✓"),
        _ => " ".to_string(),
    }
}

/// Which groups the plan marks `!`, off the shared reading — see
/// [`crate::worklist::flagged_groups`].
fn flagged_in(pos: &Position) -> BTreeSet<usize> {
    worklist::flagged_groups(pos)
}

// ---- show -------------------------------------------------------------

/// The object `show --json` prints for one list, plus its `## Overview`.
///
/// One function so `show <slug>` and `show --all` cannot drift: the window
/// reads every open list in one process, and each must equal what asking for
/// it alone would have given. The CLI prints [`wsp_view::worklist::show_of_state`]
/// now (wsp-308); this is the oracle its tests hold that to.
#[cfg(test)]
fn show_json(store: &Store, w: &Worklist, shared: &ShowShared, pos: &Position) -> serde_json::Value {
    let tasks = &shared.tasks;
    let groups = w.groups();
    let dangling = worklist::dangling(store, w);
    let past = history::of(w, &groups);
    let mut head = worklist_json_at(w, pos, worklist::phase(store, w, pos));
    head["project"] = home_json(shared.home(store, w).as_ref());
    let mut v = json!({
                "worklist": head,
                "groups": groups_json_with(store, w, pos, tasks, &past, &shared.archive, &shared.stages),
                // One per group dropped while the run stood at it, which the
                // graph draws as a cut branch under the gate it left from.
                "dropped": past.dropped.iter().map(history::dropped_json).collect::<Vec<_>>(),
                "at": pos.at,
                // The third state, for the reader that cannot see the `at`
                // line. `waiting_on` being empty is the same fact only if you
                // already know `at` stops at an unpassed barrier, which is the
                // knowledge every reader of this object was missing.
                "barrier": pos.at_barrier(),
                "waiting_on": pos.holding().iter().map(|s| json!({
                    "id": s.id,
                    "status": s.settlement.word(),
                })).collect::<Vec<_>>(),
                // Carried in the settled reading's object because the settled
                // reading is where it was invisible: this object said `at`,
                // `dangling`, `groups`, `waiting_on` and `worklist`, and a
                // member the floor stepped over is in none of those.
                "behind": behind_json(&pos.slipped),
                "unwritten": pos.unwritten,
                "dangling": dangling,
                // The newest hold's caption, whether or not the list is still
                // held: it is the last thing said about why it stopped.
                "hold_caption": hold_caption(w).map(|c| c.json()),
                // Members split into sub-tasks no run starts (`wsp-311`).
                "unrun": crate::split::json(&crate::split::on_list(tasks, w, &shared.running)),
    });
    v["overview"] = json!(w.section("Overview").unwrap_or_default());
    v
}

/// What `worklist show --json` draws beside each list's head, for the mirror
/// to write into the list's fields ([`crate::mirror::LIST_SHOW`], wsp-308):
/// every value is JSON text under its [`wsp_view::worklist::key`] but the
/// overview, which is its prose. [`wsp_view::worklist::show_of_list`] puts
/// them back together; the position is `listed`'s own, as `show --all`'s was.
pub fn show_facts(store: &Store, listed: &[worklist::Listed]) -> Vec<Vec<(&'static str, String)>> {
    use wsp_view::worklist::key as k;
    SHOW_FACTS.with(|n| n.set(n.get() + listed.len() as u64));
    let shared = ShowShared::read(store, &listed.iter().map(|l| &l.list).collect::<Vec<_>>());
    listed
        .iter()
        .map(|l| {
            let (w, pos) = (&l.list, &l.at);
            let groups = w.groups();
            let past = history::of(w, &groups);
            let waiting_on: Vec<serde_json::Value> = pos.holding().iter().map(|s| json!({ "id": s.id, "status": s.settlement.word() })).collect();
            vec![
                (k::SHOW_HOME, home_json(shared.home(store, w).as_ref()).to_string()),
                (k::SHOW_GROUPS, groups_json_with(store, w, pos, &shared.tasks, &past, &shared.archive, &shared.stages).to_string()),
                (k::SHOW_DROPPED, json!(past.dropped.iter().map(history::dropped_json).collect::<Vec<_>>()).to_string()),
                (k::SHOW_BARRIER, json!(pos.at_barrier()).to_string()),
                (k::SHOW_WAITING_ON, json!(waiting_on).to_string()),
                (k::SHOW_BEHIND, behind_json(&pos.slipped).to_string()),
                (k::SHOW_DANGLING, json!(worklist::dangling(store, w)).to_string()),
                (k::SHOW_HOLD_CAPTION, json!(hold_caption(w).map(|c| c.json())).to_string()),
                (k::SHOW_UNRUN, crate::split::json(&crate::split::on_list(&shared.tasks, w, &shared.running)).to_string()),
                (k::OVERVIEW, w.section("Overview").unwrap_or_default()),
            ]
        })
        .collect()
}

thread_local! {
    static SHOW_FACTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many lists this thread has built [`show_facts`] for, ever. A test reads
/// it before and after a read to hold that `show <slug> --json` builds one
/// list's, not every list's (wsp-766).
pub fn show_facts_built() -> u64 {
    SHOW_FACTS.with(|n| n.get())
}

/// What `show --json` reads that is the same for every list, read once: `--all`
/// asks for dozens of lists, and each of these costs a pass over the store.
struct ShowShared {
    tasks: Vec<crate::model::Task>,
    running: worklist::Running,
    index: crate::resolve::Index,
    archive: std::cell::OnceCell<Vec<crate::model::Task>>,
    store_tasks: BTreeMap<String, Option<String>>,
    stages: BTreeMap<String, (crate::caption::Told, Vec<crate::stage::Step>, Status)>,
}

impl ShowShared {
    fn read(store: &Store, lists: &[&Worklist]) -> ShowShared {
        let tasks = store.tasks();
        let archive = std::cell::OnceCell::new();
        // One `stage::with_history` for every member of every list asked
        // about: it re-reads the store's claims, sayings and lists on each call.
        let groups: Vec<Vec<Group>> = lists.iter().map(|w| w.groups()).collect();
        let stages = member_stages(store, groups.iter().flatten().flat_map(|g| &g.members), &tasks, &archive);
        let store_tasks = tasks.iter().map(|t| (t.id.clone(), t.project.clone())).collect();
        ShowShared {
            tasks,
            running: worklist::Running::read(store).as_ref().clone(),
            index: crate::resolve::Index::new(store.projects()),
            archive,
            store_tasks,
            stages,
        }
    }

    /// [`worklist::home`], off the reads already in hand: a member's live
    /// task, else the archive, read once however many lists need it.
    fn home(&self, store: &Store, w: &Worklist) -> Option<worklist::Home> {
        worklist::home_with(w, &self.index, |id| {
            if let Some(p) = self.store_tasks.get(id) {
                return Some(p.clone());
            }
            let archived = self.archive.get_or_init(|| store.archived_tasks());
            archived.iter().rev().find(|t| t.id == id).map(|t| t.project.clone())
        })
    }
}

/// Whether `show --all --json` reads through the API: unless `WSP_READ=files`
/// (wsp-375). Its read is the lists alone, cheap where `wip`'s is not.
fn show_reads_api() -> bool {
    !std::env::var("WSP_READ").is_ok_and(|v| v.trim() == "files")
}

/// How long `show --all` waits for the API before it reads the files: `wip`'s
/// 200 ms (`docs/state-core.md` 4.6 (c)), its own here, as `cmd_agent` is a
/// layer above this one.
const SHOW_API_BUDGET: std::time::Duration = std::time::Duration::from_millis(200);

/// Every list as the daemon's mirror holds it, in a `State` of its own:
/// `lists {heads: true}`, each list's fields without its text but with what
/// `show --json` draws beside its head (`mirror::LIST_SHOW`, the overview
/// among it), dialled within [`SHOW_API_BUDGET`]. `Err(None)` where nothing serves
/// this store (no `api.json`), which is the files' read and says nothing;
/// `Err(Some(why))` where a dial or a request failed.
fn lists_from_api(store: &Store) -> Result<wsp_store_contract::State, Option<String>> {
    use wsp_store_contract::{ListFilter, Principal, State};
    let by = Principal::Wsp("worklist".into());
    let mut client = match wsp_client::Client::dial(&store.state, by, SHOW_API_BUDGET) {
        Ok(c) => c,
        Err(wsp_client::Silent::NoListenFile(_)) => return Err(None),
        Err(e) => return Err(Some(e.to_string())),
    };
    let lists = client.lists(ListFilter { heads: true }).map_err(|e| Some(format!("`lists` got no answer: {e}")))?;
    let mut state = State::default();
    state.lists = lists.into_iter().map(|l| (l.id.clone(), l)).collect();
    Ok(state)
}

/// `wsp worklist show --all --json` — every list not closed, each as `show
/// <slug> --json` gives it, in one process (`--include-closed` for the rest).
fn show_all(store: &Store, args: &Args) -> i32 {
    if !args.json() {
        eprintln!("usage: wsp worklist show --all --json [--include-closed]");
        return 2;
    }
    // Printed by `wsp-view` over a `State` (wsp-308): the daemon's lists, read
    // through the API (wsp-375), else the one the files make, where only the
    // lists it prints carry their show facts (wsp-766). Only the lists:
    // `show_all_of_state` reads nothing else.
    let state = match show_reads_api() {
        false => None,
        true => match lists_from_api(store) {
            Ok(state) => Some(state),
            Err(None) => None,
            Err(Some(why)) => {
                eprintln!("wsp: worklist show --all reads the files: {why}");
                None
            }
        },
    };
    let state = state.unwrap_or_else(|| {
        let shown = if args.has("include-closed") { crate::mirror::Shown::Every } else { crate::mirror::Shown::Open };
        crate::mirror::lists_state(store, shown)
    });
    let out = wsp_view::worklist::show_all_of_state(&state, util::epoch_secs(), args.has("include-closed"));
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    0
}

/// Each member's pieces, folded, under the member's id: `wsp-501  2 pieces · …`
/// would say less than the table does, so it is the table, one line a piece.
fn piece_lines(p: &Paint, tasks: &[crate::model::Task], g: &Group) -> Vec<String> {
    let mut out = Vec::new();
    for m in &g.members {
        let Some(t) = tasks.iter().find(|t| &t.id == m) else { continue };
        let Some(table) = crate::pieces::section_for_show(t, false) else { continue };
        out.push(p.dim(&format!("{m}  pieces")));
        out.extend(table.lines().filter(|l| l.starts_with("- ")).map(|l| format!("  {}", p.dim(l))));
    }
    out
}

pub fn show(store: &Store, args: &Args) -> i32 {
    if args.has("all") {
        return show_all(store, args);
    }
    let Some(needle) = args.rest.get(1).cloned() else {
        eprintln!("usage: wsp worklist show <slug> [--log]");
        return 2;
    };
    let w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };

    if args.json() {
        // The lists' heads, and this one's show facts alone (wsp-766).
        let state = crate::mirror::lists_state(store, crate::mirror::Shown::One(&w.id));
        let mut out = wsp_view::worklist::show_of_state(&state, &w.id, util::epoch_secs()).unwrap_or_default();
        // Only where allocated (`wsp allocate`), as the file carries it.
        if let (Some(u), Some(head)) = (&w.for_user, out.get_mut("worklist")) {
            head["for"] = serde_json::Value::String(u.clone());
        }
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return 0;
    }

    // Settled, and only settled. This is a reading verb somebody runs while
    // composing, and the landed reading is a git process per member; the two
    // disagreeing is itself worth seeing, and the barrier is where that is
    // paid for.
    let pos = worklist::position(store, &w, Reading::Settled);
    let groups = w.groups();
    let dangling = worklist::dangling(store, &w);
    // `after:` edges, read off the members' tasks, and the run's holds.
    let tasks = store.tasks();
    let held = |ordinal: usize, g: &Group| holds(store, &w, &pos, ordinal, g);

    let p = Paint::new();
    println!("{}  {}", p.bold(&w.id), p.dim(&w.title));
    println!();
    let phase = worklist::phase(store, &w, &pos);
    println!("{}  {}", p.dim(&util::pad("status", 8)), phase.text());
    // Where its seat stands (`wsp-263`): the project whose governor it answers
    // to, and which of the three answers that is — a home read off the members
    // moves when they do, and the reader deciding whether to state one wants to
    // know it was never stated.
    println!("{}  {}", p.dim(&util::pad("under", 8)), home_line(&p, &w.id, worklist::home(store, &w).as_ref()));
    println!("{}  {}", p.dim(&util::pad("outputs", 8)), crate::outputs::line(&w));
    // `wsp-866`: where a merge row reads the push go it must not ask for.
    if let Some(said) = crate::merge_row::push_line(&w.section("Overview").unwrap_or_default()) {
        println!("{}  {said}", p.dim(&util::pad("push", 8)));
    }
    if let Some(u) = &w.for_user {
        println!("{}  for {u}", p.dim(&util::pad("for", 8)));
    }
    // A shared list moves on one spoke, its driver's (wsp-467).
    if let Some(u) = crate::addon::get().driven_by(store, &w) {
        println!("{}  driven by {u}", p.dim(&util::pad("driven", 8)));
    }
    // Where it is up to, and — on a list nobody has started — the fact that
    // this is where it *would* start. A plan has no barriers behind its groups
    // and its position says where the run would begin, which is a different
    // sentence from where a run has got to; the suffix is what keeps the two
    // apart on one line.
    //
    // The middle arm is the third state, and it is why this row used to lie.
    // A group with nothing holding it and no verdict was drawn as a group the
    // run had gone past, so `show` said `at group 3 of 3` while `next` was
    // asking for a sentence about group 2. It says **settled** and not
    // *finished* on purpose: this is the free reading, which is a task's
    // status and arrives before the commit is on the trunk, and only the
    // barrier's own reading may promise that it will open.
    let draft = w.status() == WorklistStatus::Draft;
    println!(
        "{}  {}",
        p.dim(&util::pad("at", 8)),
        match pos.at {
            Some(n) if draft => format!("group {n} of {} · nothing started", pos.of),
            Some(n) if pos.at_barrier() => format!(
                "group {n} of {} · every member settled — its barrier has not been passed",
                pos.of
            ),
            Some(n) => format!("group {n} of {}", pos.of),
            None if pos.of == 0 => "no groups yet".to_string(),
            None => format!("every one of {} finished", pos.of),
        }
    );
    // The window, printed unasked. It is the answer to the question the next
    // command is going to ask, and one line here is cheaper than a refusal
    // after somebody has typed the edit.
    let win = window(store, &w);
    let first = win.first_open();
    println!(
        "{}  {}",
        p.dim(&util::pad("edit", 8)),
        match () {
            _ if pos.of == 0 => "anything — there is nothing in it yet".to_string(),
            _ if first == 1 => "every group — it has not been started".to_string(),
            _ if first > pos.of => "nothing but a new group at the end".to_string(),
            _ if first == pos.of => format!("group {}", pos.of),
            _ => format!("groups {first} to {}", pos.of),
        }
    );

    if !groups.is_empty() {
        println!();
        let tasks_now = if args.has("verdicts") { store.tasks() } else { Vec::new() };
        let behind_at = flagged_in(&pos);
        let w_ord = groups.len().to_string().chars().count();
        // Where the ids begin: the mark, the ordinal and the cap column, each
        // with its two spaces. Everything written under a group hangs off this,
        // so a stop condition and a member's status word both read as belonging
        // to the ids above them rather than to the margin.
        let members_at = w_ord + 9;
        for (i, g) in groups.iter().enumerate() {
            let ordinal = i + 1;
            let mark = group_mark(&p, pos.at, ordinal, &behind_at);
            let cap = match g.cap {
                Some(n) => format!("x{n}"),
                None => String::new(),
            };
            println!(
                "{mark}  {}  {}  {}",
                util::pad(&ordinal.to_string(), w_ord),
                util::pad(&cap, 2),
                member_ids(&p, g)
            );
            // Only the group being waited on gets its members named again with
            // a word each, because that is the only group anybody is standing
            // in front of. Doing it for all of them is 26 lines of a list read
            // several times a session.
            //
            // And a member that rests on another gets its line wherever it is,
            // because an edge is a fact about the plan and not only about the
            // group being run; `waiting on` is the run's hold, said while it is.
            let edges = crate::after::of_group(&tasks, g);
            let waits = held(ordinal, g);
            let mut named = BTreeSet::new();
            if pos.at == Some(ordinal) {
                for s in pos.holding() {
                    let mut note = edge_note(edges.get(&s.id), waits.get(&s.id));
                    if let Some(user) = crate::addon::get().running_elsewhere(store, &s.id) {
                        note.push_str(&format!(" · running on {user}'s wsp"));
                    }
                    println!("{}{}  {}", " ".repeat(members_at), s.id, p.dim(&format!("{}{note}", s.settlement.word())));
                    named.insert(s.id.clone());
                }
            }
            for m in g.members.iter().filter(|m| edges.contains_key(*m) && !named.contains(*m)) {
                let note = edge_note(edges.get(m), waits.get(m));
                println!("{}{m}  {}", " ".repeat(members_at), p.dim(note.trim_start_matches(" · ")));
            }
            let indent = " ".repeat(members_at);
            // Only where it was written: a group from before `wsp-134` has no
            // line, and saying `manual` under each of twenty of them is noise.
            if !g.agent.trim().is_empty() {
                println!("{indent}{}", p.dim(&agent_line(g)));
            }
            // Wrapped against the column it starts in, so the whole block
            // sits inside 80 however deep the ordinals go.
            let width = prose_width(groups.len());
            for line in stop_lines(&p, g, &w.id, pos.at, ordinal, width, args.has("stops")) {
                println!("{indent}{line}");
            }
            // The verdict under the stop condition it answers. A group with a
            // stop condition and no verdict under it is a barrier that has not
            // been passed, which is a thing worth being able to see in the plan
            // rather than only at `next`.
            for line in verdict_lines(&p, g, &w.id, width, args.has("verdicts")) {
                println!("{indent}{line}");
            }
            // And each member's own, under `--verdicts`: the newest pass on the
            // member's row, which is what the barrier is gated on (`wsp-188`).
            if args.has("verdicts") {
                for line in pass_lines(&p, &tasks_now, g) {
                    println!("{indent}{line}");
                }
                // And each check of the barrier after it, which has no row of
                // its own to be read from (`wsp-230`).
                for line in crate::barrier::lines(&p, g) {
                    println!("{indent}{line}");
                }
            }
            for line in landed_lines(&p, g) {
                println!("{indent}{line}");
            }
            // A member's pieces under it, folded: one line a piece, as `wsp show`
            // draws them (`docs/pieces.md`, *Seen and told*).
            for line in piece_lines(&p, &tasks, g) {
                println!("{indent}{line}");
            }
        }
    }

    if !dangling.is_empty() {
        // Named, never removed. A machine quietly editing the membership is the
        // stale-plan failure with nobody left to notice it, so the record keeps
        // saying the id it was given and this line says nothing answers to it.
        println!();
        println!("{}  {}", p.dim(&util::pad("gone", 8)), dangling.join("  "));
        println!("{}  {}", util::pad("", 8), p.dim("no task answers to these — nothing here removes them"));
    }

    // Beside `gone`, in the same column and for the same reason: both are about
    // a member the run will never mention again, and neither is anything the
    // position line above says. The `!` marks in the plan say which groups;
    // this says which members, because a mark with no legend is not evidence.
    if !pos.slipped.is_empty() {
        println!();
        for line in behind_lines(&p, &pos.slipped, &p.dim(&util::pad("behind", 8)), 10) {
            println!("{line}");
        }
    }

    // And the barrier half of the same receipt, off `Position::unwritten`: a
    // group below the floor carrying no verdict drew an ordinary passed tick
    // here while `ls` drew `!` on the row — the two surfaces disagreeing about
    // one group. The mark on it now has its legend.
    if !pos.unwritten.is_empty() {
        println!();
        for line in unwritten_lines(&p, &pos.unwritten, &p.dim(&util::pad("unwritten", 8)), 10) {
            println!("{line}");
        }
    }

    // A member whose seat split it into sub-tasks the run will never start
    // (`wsp-311`, compound-758). Said while the member is worked, which is
    // while there is still time to stage the rest as legs, and while it waits
    // on its verdict.
    let unrun = unrun_lines(&p, &crate::split::on_list(&tasks, &w, &worklist::Running::read(store)));
    if !unrun.is_empty() {
        println!();
        for line in unrun {
            println!("{line}");
        }
    }

    // The prose, minus the two sections that are not prose: `Groups` is drawn
    // above and `Log` grows for ever, so it is named and counted rather than
    // printed into every reading of the plan.
    let mut rest = crate::model::localise_dates(&w.body);
    crate::model::set_section_in(&mut rest, "Groups", "");
    let log = crate::model::section_of(&rest, "Log").unwrap_or_default();
    if !args.has("log") {
        crate::model::set_section_in(&mut rest, "Log", "");
    }
    if !rest.trim().is_empty() {
        println!("\n{}", rest.trim());
    }
    if !args.has("log") && !log.trim().is_empty() {
        println!(
            "\n{}",
            p.dim(&format!("log  {} entries · wsp worklist show {} --log", log.trim().lines().count(), w.id))
        );
    }
    0
}

/// `show`'s block for members split into sub-tasks no run starts
/// ([`crate::split`]): a line a member, and what to do about it. Empty when
/// there are none.
pub fn unrun_lines(p: &Paint, found: &[(&crate::model::Task, Vec<&crate::model::Task>)]) -> Vec<String> {
    if found.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = found
        .iter()
        .enumerate()
        .map(|(i, (m, subs))| {
            format!("{}  {}", p.dim(&util::pad(if i == 0 { "unrun" } else { "" }, 8)), p.yellow(&crate::split::line(m, subs)))
        })
        .collect();
    out.push(format!(
        "{}  {}",
        util::pad("", 8),
        p.dim("not members, so nothing starts or verifies them · stage the rest as legs: docs/legs.md")
    ));
    out
}

// ---- running it: the barrier ------------------------------------------
//
// `next`, `go`, `hold`, `done`. Everything above this line composes a plan;
// everything below it runs one, and the line between the two is the barrier.

/// Which barrier is shut, when one is.
///
/// There is one in front of every group, including the first, and a run is the
/// sequence of them being passed. What differs is where the prose to read at it
/// lives and what passing it means.
#[derive(Debug)]
enum Gate {
    /// **Barrier zero.** The list has not been started, and the prose is its own
    /// `## Overview` — per `wsp-092`, a start condition on group N is stop
    /// prose on group N−1, and group 1 has no group before it, so the list
    /// carries it.
    ///
    /// This is the start condition nobody is made to read, because there is no
    /// barrier in front of it — `worklist-004` found that and named it rather
    /// than inventing a verb outside its brief. It is a barrier here, which is
    /// what makes the overview load-bearing rather than decorative.
    ///
    /// It needs no verdict field: the decision to pass it is the status moving
    /// off `draft`, which is already written. One written fact per barrier and
    /// no barrier with two.
    Start,
    /// The barrier behind group `n`, which has finished and has not been
    /// passed. [`Group::verdict`] is what says whether it has.
    After(usize),
    /// Somebody said stop. Nothing more starts until a `go` reopens it, and the
    /// prose is the sentence they wrote.
    Held,
    /// A person paused the list. Nothing starts, no barrier is checked, and
    /// the only way past it is `resume`, which lands on whatever gate the
    /// position stands at — never through it. The prose is their reason.
    Parked,
}

/// The front of the run: what may be started now, and what is already going.
#[derive(Debug)]
struct Front {
    /// The members `wsp spawn` may be run on, in the order the group names
    /// them, with the cap already applied.
    ready: Vec<String>,
    /// The members something is already doing, and the one thing worth saying
    /// about each — who is holding it, or what git says is outstanding.
    waiting: Vec<(Standing, String)>,
    /// The members nothing is doing because the run holds them: an `after:`
    /// edge on a member of their own group that has not landed (`wsp-256`).
    /// Kept apart from `waiting` because every other reader of a front means
    /// that field as *in flight* — `hold` and `park` name it as work that will
    /// land anyway, and the cap counts it as a slot taken — and a held member
    /// is neither. `next` is the one place both are printed as waiting.
    held: Vec<(Standing, String)>,
    /// How many more would be ready but for the cap. Reported because a
    /// governor told "2 may start now" about a group of five otherwise goes
    /// looking for the three that are missing.
    capped: usize,
    cap: Option<usize>,
    /// The cap is the seat's and not the group's `xN` (`wsp-231`), so it is
    /// said as the seat's: an `x4` on a group nobody wrote one on reads as a
    /// typo in the list.
    by_seat: bool,
}

impl Front {
    /// What holds the rest back, in the words `next` says it in.
    fn holder(&self) -> Option<String> {
        let cap = self.cap?;
        Some(match self.by_seat {
            true => format!("the seat's cap of {cap}"),
            false => format!("x{cap}"),
        })
    }
}

/// What `next` has to say, which is one of four things and never a fifth.
///
/// The whole design of this verb is that a governor runs it on repeat and
/// each answer names the one command to run next: spawn, wait, `go`/`hold`,
/// `done`. Everything an agent runs repeatedly is paid for in context on every
/// request of every session, so a state that does not fit on two lines is a
/// state that has to earn it.
#[derive(Debug)]
enum State {
    /// Members may start. `wsp spawn <id>` each.
    Ready(Front),
    /// Nothing may start and the group is not finished. Wait.
    Waiting(Front),
    /// A barrier that has not been passed. `wsp worklist go` or `hold`.
    ///
    /// `flight` is how many members are still going despite it, which is only
    /// ever non-zero for [`Gate::Held`]: holding stops the queue handing out
    /// work and leaves what is already in a tree to land, and a reader of a
    /// held list has to be told that rather than left to assume it stopped.
    Shut { gate: Gate, prose: String, flight: usize },
    /// Every group finished. `wsp worklist done`.
    Nothing,
}

/// The mark a held list's reason is logged under, and the thing that reads it
/// back.
///
/// Archaeology over the log, and it is worth saying why rather than hiding it.
/// `hold` writes a sentence and `next` has to be able to show it — somebody
/// walking up to a stopped list wants to know why it stopped, and the
/// alternative is a second place for the same sentence to live on a record
/// whose entire design is that nothing is written twice. The log is where the
/// sentence already goes, one function writes the mark, and a line nobody can
/// parse costs the reason and nothing else.
const HELD: &str = "held —";

/// The same, for a pause. Its own mark, so a hold written before a park reads
/// back as the hold and not as the reason somebody paused.
const PARKED: &str = "parked —";

/// Whether the newest hold names `cause: env`: what held it is not the work
/// (`wsp-557`). A check's `cause:` line is folded into the logged reason.
pub fn held_on_env(w: &Worklist) -> bool {
    last_logged(w, HELD).is_some_and(|said| said.contains("cause: env "))
}

fn last_logged(w: &Worklist, mark: &str) -> Option<String> {
    last_entry(w, mark).map(|(_, said, _)| said)
}

/// The sentence of the newest `parked —` entry in a list's log.
pub(crate) fn parked_why(w: &Worklist) -> Option<String> {
    last_logged(w, PARKED)
}

/// The newest entry under `mark`: its date, its sentence, and the caption
/// written on it, if one was.
fn last_entry(w: &Worklist, mark: &str) -> Option<(String, String, Option<String>)> {
    let log = w.section("Log").unwrap_or_default();
    log.lines()
        .rev()
        .filter_map(|l| l.trim().strip_prefix("- "))
        .filter_map(|l| l.split_once(' ').map(|(date, rest)| (date, rest.trim())))
        .find_map(|(date, rest)| {
            let (said, caption) = uncaptioned(rest.strip_prefix(mark)?);
            Some((date.to_string(), said.trim().to_string(), caption.map(str::to_string)))
        })
}

/// How a log line carries its verdict's caption (`wsp-241`): last, under a
/// key, so the sentence before it reads back exactly as it did before there
/// were captions. Last because the sentence is somebody's paragraph, folded,
/// and the key is found from the end.
const LOGGED_CAPTION: &str = " · caption: ";

fn with_caption(entry: &str, caption: Option<&str>) -> String {
    match caption.filter(|c| !c.is_empty()) {
        Some(c) => format!("{entry}{LOGGED_CAPTION}{c}"),
        None => entry.to_string(),
    }
}

pub fn uncaptioned(rest: &str) -> (&str, Option<&str>) {
    match rest.rsplit_once(LOGGED_CAPTION) {
        Some((said, c)) => (said, Some(c.trim())),
        None => (rest, None),
    }
}

/// The column a group's prose is wrapped to in [`show`], off the widest
/// ordinal there is.
///
/// A function rather than a local because `go` needs the same answer: what it
/// tells the writer about their verdict is a count of the lines `show` will
/// draw, and a count taken at a different width is a number about nothing.
fn prose_width(groups: usize) -> usize {
    72usize.saturating_sub(groups.to_string().chars().count() + 9)
}

/// How much of a group's prose [`show`] draws before it counts it instead — a
/// verdict's lines, and a stop condition's once it is behind the position.
///
/// Six, and the corpus chose it rather than taste: of the nineteen verdicts
/// written in this store, six run to 1–4 lines and thirteen to 13–54, with
/// nothing at all in between. So the cap sits in an empty band — every
/// verdict is comfortably one side of it or the other, and no barrier's prose
/// is near enough the line for the number to be arguable.
///
/// One number for both blocks because both are drawn on one page: two caps is
/// two numbers a reader must learn, for no block either of them fits.
const PROSE_LINES: usize = 6;

/// The lines a group's verdict draws under it, most of them usually not drawn.
///
/// Split out to be asserted on, for [`crate::cmd_project::decision_lines`]'s
/// reason: what this block does with a long verdict is the whole point of it,
/// and printing straight to stdout would have left that untestable.
///
/// **Counted, never cut**, and the difference from the decisions block two
/// files over is the argument. A decision is written the way a commit message
/// is — the rule first, the argument after — so an index of first sentences is
/// a true index of them. **A verdict is written to no such convention**, and
/// `worklist-046` is what assuming one costs: phase four's group-2 verdict
/// opens *"THIS IS THE G2 VERDICT. The barrier passed without one"* — a
/// sentence about where the record had to be filed — and any reading that
/// stops there has the group's own record saying the group has none. There is
/// no length of lead that is right when the writer was never told the lead was
/// load-bearing, so what is drawn is the two facts the plan reading wants and
/// can stand behind: that the barrier was passed, and when.
///
/// **The cap is the same idea `## Log` is held to one screen above** — that
/// section is named and counted rather than printed into every reading,
/// because it grows for ever. Verdicts grow for ever in exactly the same way,
/// one per barrier and unbounded prose each, and the rule had not reached
/// them: `wsp worklist show phase-four` was 278 lines, 157 of them last
/// night's four verdicts, and every later barrier paid for all of it. Across
/// the five lists here it is 380 lines of history drawn as 22.
///
/// Under the cap the block is what it always was. A `went: <date>  passed`
/// announcing itself as one line held somewhere else would be a round trip
/// bought for nothing, which is how a reader learns to type the escape flag
/// past every cap it meets — [`crate::cmd_task::log_lines`] declines the same
/// trade in the same words.
fn verdict_lines(p: &Paint, g: &Group, id: &str, width: usize, full: bool) -> Vec<String> {
    if g.verdict.trim().is_empty() {
        return Vec::new();
    }
    let (when, said) = verdict_parts(&g.verdict);
    let lead = match when.is_empty() {
        true => "went: ".to_string(),
        false => format!("went: {when}  "),
    };
    let body = util::wrap(said, width);
    // The count is of lines and the escape is named on the same line, so a
    // reader who wants the prose never has to work out where it went. `--log`
    // holds it too, in the entry `go` wrote; `--verdicts` is the one that puts
    // it back where it is being read from.
    if !full && body.len() > PROSE_LINES {
        return vec![p.dim(&format!(
            "{lead}{} lines · wsp worklist show {id} --verdicts",
            body.len()
        ))];
    }
    body.iter()
        .enumerate()
        .map(|(n, line)| {
            let margin = " ".repeat(lead.chars().count());
            p.dim(&format!("{}{line}", if n == 0 { lead.as_str() } else { margin.as_str() }))
        })
        .collect()
}

/// Each member's newest verification, one line apiece: the state, the commit
/// it read, and the first line of what it said. The whole of it is on the
/// member under `## Verification`, which the line points at.
fn pass_lines(p: &Paint, tasks: &[crate::model::Task], g: &Group) -> Vec<String> {
    g.members
        .iter()
        .filter_map(|m| crate::verification::latest(tasks, m).map(|v| (m, v)))
        .map(|(m, v)| {
            let word = match v.state {
                crate::verification::State::Holds => p.green(v.state.as_str()),
                crate::verification::State::Blocks => p.red(v.state.as_str()),
                _ => p.dim(v.state.as_str()),
            };
            let read = v.read.as_deref().map(|r| format!(" at {r}")).unwrap_or_default();
            let said = v.text.lines().next().map(|l| format!(" · {}", util::truncate(l, 60))).unwrap_or_default();
            format!("{m}  {word}{}", p.dim(&format!("{read}{said}")))
        })
        .collect()
}

/// A verdict as stored — `<instant> <sentence>` — taken apart for printing.
fn verdict_parts(v: &str) -> (String, &str) {
    match v.trim().split_once(' ') {
        Some((stamp, rest)) if stamp.len() == 20 && util::is_stamp(stamp) => {
            (util::local_ymd(stamp), rest.trim())
        }
        _ => (String::new(), v.trim()),
    }
}

/// What [`show`] draws of what a passed group's members landed: **a count,
/// never the mapping.** The rule is `worklist-046`'s taken one step further —
/// no lead of this record can stand in for it, so the only things drawn are
/// the two numbers that cannot mislead: how many members were placed, of how
/// many, and how many files between them. A member recorded as unplaced keeps
/// the placed count below the membership, which is the honest shape of "we
/// could not look". The mapping itself is on the group in the file and in
/// `--json` — not an abridgement of prose drawn elsewhere, but a record that
/// is drawn only as its size.
fn landed_lines(p: &Paint, g: &Group) -> Vec<String> {
    if g.landed.is_empty() {
        return Vec::new();
    }
    let placed = g.landed.iter().filter(|e| e.accounted()).count();
    let files: usize = g.landed.iter().map(|e| e.files.len()).sum();
    vec![p.dim(&format!(
        "landed: {} of {} member{} · {} file{}",
        placed,
        g.landed.len(),
        if g.landed.len() == 1 { "" } else { "s" },
        files,
        if files == 1 { "" } else { "s" },
    ))]
}

/// What [`show`] draws of a group's stop condition: whole in front of the
/// position, counted behind it.
///
/// **The split is by position, never by length.** The condition on the group
/// at the position is the text a governor weighs before `go` passes the
/// barrier, and an abridgement there has them pass on a summary of the thing
/// they were supposed to read — so it draws whole however long it runs, the
/// length being part of what was put at the barrier. Ahead of the position it
/// is the only prose on the page nobody has read yet, which makes it the most
/// useful text there rather than the least. Only behind the position is a
/// stop condition history — its barrier was passed, and `at` moves forward
/// only, so no reading will stand in front of it again — and there the rule
/// is [`verdict_lines`]': over the cap, one line naming the weight and the
/// command that prints it whole.
///
/// Under the cap the block is what it always was, behind the position or not:
/// the count line costs as much as a short condition and carries none of it,
/// so announcing a two-line stop would be a round trip bought for nothing —
/// [`verdict_lines`] declines the same trade in the same words.
///
/// No writer-side notice, unlike a verdict's [`verdict_notice`]: a condition
/// is composed ahead of the run, where this draws it whole, so the cut only
/// ever reaches prose after the reader it was written for has had all of it.
/// `--stops` puts every block back, in the place each was counted.
fn stop_lines(
    p: &Paint,
    g: &Group,
    id: &str,
    at: Option<usize>,
    ordinal: usize,
    width: usize,
    full: bool,
) -> Vec<String> {
    if g.stop.trim().is_empty() {
        return Vec::new();
    }
    // A run with nowhere to stand is past every barrier, so every block here
    // is history; a draft stands in front of group 1, so none of them is.
    let behind = match at {
        Some(a) => ordinal < a,
        None => true,
    };
    let body = util::wrap(g.stop.trim(), width);
    if behind && !full && body.len() > PROSE_LINES {
        return vec![p.dim(&format!(
            "stop: {} lines · wsp worklist show {id} --stops",
            body.len()
        ))];
    }
    body.iter()
        .enumerate()
        .map(|(n, line)| p.dim(&format!("{}{line}", if n == 0 { "stop: " } else { "      " })))
        .collect()
}

/// What `go` tells the writer about the verdict it has just recorded, when
/// there is anything to tell.
///
/// **The writer is the one reader who never finds out that a verdict is
/// abridged.** They read it back whole — out of `--log`, out of the file, out
/// of the shell they composed it in — and go on writing twenty lines into a
/// surface that draws a count of them. That is `worklist-046`'s second half:
/// the cut is invisible from the writing end, so nothing ever tells the person
/// choosing the words how many of them will be read.
///
/// It reports [`verdict_lines`]'s rule rather than restating it — same cap,
/// same width, same count — because two sentences about the same abridgement
/// that can disagree is worse than neither. Once per barrier, and nothing at
/// all under the cap, where what was written is what is drawn.
fn verdict_notice(id: &str, said: &str, groups: usize) -> Option<String> {
    let n = util::wrap(said.trim(), prose_width(groups)).len();
    (n > PROSE_LINES).then(|| {
        format!("went  {n} lines · the plan reading shows this line instead · wsp worklist show {id} --verdicts")
    })
}

/// A verdict as it is written: the instant, then the sentence.
///
/// Dated because a plan's history is worth having and this is the one entry in
/// it that is a judgement — "the barrier after group 2 was passed on the 19th,
/// and here is what was said" is the sentence somebody reconstructs a night
/// from. `passed` where no sentence was asked for, because the field being
/// non-empty is what says the barrier is behind us, and an empty string would
/// make an unanswered barrier and an answered one look the same.
fn verdict_of(said: &str) -> String {
    let text = said.trim();
    format!("{} {}", util::now_iso(), if text.is_empty() { "passed" } else { text })
}

/// The list a running verb is about, and the words after it.
///
/// **The first positional is a slug when it names a list and the start of the
/// sentence when it does not.** `wsp worklist go batch` and `wsp worklist go
/// "the three landed clean"` are both what somebody types, and a list is named
/// by one word while a verdict is a sentence, so the ambiguity is real and
/// narrow: a one-word verdict that happens to be a worklist slug. That case
/// answers "there is no such list" in the only direction that loses nothing —
/// the sentence is refused, not silently filed against the wrong list.
///
/// The words come back **as written**, lines and all: a check seat's `cause:`
/// is a line, so it is read before the caller [`fold`]s them (`wsp-909`).
///
/// `-` as the whole of the words reads the sentence from a stream and
/// `--from FILE` reads it out of a file, for the reason `--stop` takes both: a
/// verdict is written in the vocabulary of the work, which means backticks and
/// identifiers, and every backtick inside the double quotes a shell needs for a
/// paragraph runs a command. See [`words`].
fn list_and_words(store: &Store, args: &Args) -> Result<(Worklist, String, bool), i32> {
    let first = args.rest.get(1).cloned().unwrap_or_default();
    if !first.is_empty() {
        if let Some(w) = find(store, &first) {
            return Ok((w, as_written(args, 2)?, false));
        }
    }
    match seated(store, args) {
        Some(w) => Ok((w, as_written(args, 1)?, true)),
        None => {
            if first.is_empty() {
                eprintln!("wsp: no worklist named, and this workspace is the seat for none");
                eprintln!("     wsp worklist ls names them · wsp govern <slug> --take takes the seat");
            } else {
                eprintln!("{}", worklist_or_why(store, &first).err().unwrap_or_default());
            }
            Err(1)
        }
    }
}

/// The sentence: the words typed, the stream a lone `-` names, or the file
/// `--from` names.
///
/// The file form is `worklist-047`, and it is here for the reason the stream
/// form is — a verdict is written in the vocabulary of the work, so it is full
/// of backticks and identifiers, and every backtick inside the double quotes a
/// shell needs for a paragraph runs a command — plus one the stream does not
/// cover. A verdict at a barrier is composed before it is given, often while
/// the last member is still landing, and where it is composed is a file. `-`
/// alone makes naming that file a `cat` into a pipe, and that friction is what
/// ends with the sentence going between double quotes after all. `note`,
/// `flag`, `tell`, `ask` and `answer` all take both spellings; these two verbs
/// took one.
///
/// A sentence and `--from` together is refused rather than resolved. Two
/// verdicts arrived for one barrier and only one of them is going on the
/// record; choosing is the same silent loss `cmd_agent::from_source` refuses.
fn words(args: &Args, from: usize) -> Result<String, i32> {
    as_written(args, from).map(|text| fold(&text))
}

/// [`words`] before the fold.
fn as_written(args: &Args, from: usize) -> Result<String, i32> {
    let typed = args.text(from);
    let (src, named) = match args.get("from") {
        Some(path) => {
            if !typed.trim().is_empty() && typed.trim() != "-" {
                eprintln!("wsp: a sentence and --from are two verdicts — give one");
                return Err(2);
            }
            match path.as_str() {
                // A lone `--from`, or `--from -`: a dash is not a path, it is
                // the conventional name for the stream.
                "true" | "-" => ("-".to_string(), "stdin".to_string()),
                _ => {
                    let named = util::contract(&util::expand(&path));
                    (path, named)
                }
            }
        }
        None if typed.trim() == "-" => ("-".to_string(), "stdin".to_string()),
        // The typed form, and the check every other typed intake makes. See
        // [`typed_stop`], whose argument is this one: what a shell substituted
        // arrives fluent, so the caller cannot see it. Before the fold, because
        // a carriage return is whitespace and folding is what destroys the
        // evidence.
        None => {
            if let Some(why) = util::terminal_output(&typed) {
                eprintln!("wsp: {why}");
                eprintln!("     a backtick inside double quotes runs a command. `--from FILE` reads the sentence out of a file, where a shell never sees it");
                return Err(2);
            }
            return Ok(typed);
        }
    };
    if src == "-" && util::stdin_is_tty() {
        eprintln!("wsp: nothing is piped in — `-` reads the sentence from a stream");
        return Err(2);
    }
    match crate::util::read_source(&src) {
        Ok(text) => {
            if fold(&text).is_empty() {
                // No words at all is a legal thing to say to `go` — a barrier
                // with no prose at it asks for no judgement — but a *named*
                // source that turned out to hold nothing is a caller whose
                // verdict went nowhere, which is the whole of `worklist-036`.
                // The two read the same and want different answers.
                eprintln!("wsp: nothing on {named} — nothing recorded");
                return Err(2);
            }
            Ok(text)
        }
        Err(e) => {
            eprintln!("wsp: cannot read {named}: {e}");
            Err(1)
        }
    }
}

/// The worklist this workspace is the seat for, if it is the seat for one.
///
/// This is what makes the governor's loop three words. `wsp govern <slug> --take` is
/// how a workspace comes to hold a worklist seat, and one key space means the
/// scope it holds is either a project or a list with no ambiguity to settle.
fn seated(store: &Store, args: &Args) -> Option<Worklist> {
    // `-w` names a room this process is not standing in, so its own pane says
    // nothing about who is sitting there — the same rule `wsp govern` applies
    // to the pane it stamps on the record. With no `-w`, off `my_pane()` and
    // not `WSP_BACKEND_WORKSPACE_ID`/`WSP_BACKEND_PANE_ID` (`compound-105`): a
    // compound-hosted seat has neither, only the one string `my_pane()`
    // already resolves either way.
    let who = match args.get("workspace") {
        Some(ws) => crate::place::Seat::new(ws),
        None => crate::place::Seat::new(crate::place::my_pane()?),
    };
    let scope = crate::place::governs(&store.governors(), &who)?;
    store.worklist(&scope)
}

/// Where the run is up to, and which of the four things is true of it.
///
/// The order of the questions is the order they override each other in. A held
/// list opens no barrier whatever its tasks say; a list that has not started
/// has passed nothing; and a barrier behind the position is shut until a
/// verdict is written on the group behind it.
fn state(store: &Store, w: &Worklist, p: &Position) -> State {
    let groups = w.groups();
    if w.status() == WorklistStatus::Parked {
        let flight = front(store, groups.get(p.at.unwrap_or(1) - 1), &p.members, &BTreeMap::new()).waiting.len();
        return State::Shut {
            gate: Gate::Parked,
            prose: last_logged(w, PARKED).unwrap_or_default(),
            flight,
        };
    }
    if w.status() == WorklistStatus::Held {
        let flight = front(store, groups.get(p.at.unwrap_or(1) - 1), &p.members, &BTreeMap::new()).waiting.len();
        return State::Shut {
            gate: Gate::Held,
            prose: last_logged(w, HELD).unwrap_or_default(),
            flight,
        };
    }
    let draft = w.status() == WorklistStatus::Draft;
    if draft {
        let overview = w.section("Overview").unwrap_or_default();
        if !overview.trim().is_empty() {
            return State::Shut { gate: Gate::Start, prose: fold(&overview), flight: 0 };
        }
    }

    // The barrier this run has reached: the one behind the group the position
    // is standing at, shut exactly when nothing is holding that group any more.
    //
    // It reads no verdict of its own and it no longer arithmetics its way back
    // a group. `Position::at` is the first group nobody has written a verdict
    // on, so the barrier in question is always the one behind `at` — including
    // when `at` is the last group there is, which is the case the old form
    // reached through `unwrap_or(p.of)` and which is not a formality:
    // `worklist-008`'s stop prose is the gate on phase two, and a run that fell
    // straight through to "nothing left" would pass the one barrier the whole
    // exercise exists for.
    //
    // **Every barrier is shut until `go`, and not only the ones carrying
    // prose.** The design says a group with no stop condition passes on landing
    // alone, and that is about the *judgement*: nothing is demanded of a reader
    // there, and `go` at such a barrier is one word with no argument. It is
    // still `go` that runs, because passing a barrier is three other things as
    // well — the at-most-one-running check, the sweep of the trees behind it,
    // and the report of which members touched the same file — and the whole
    // argument for the sweep being automatic is that a step nobody is made to
    // run is a step that happened zero times in two nights and left 18
    // worktrees. A `next` that named the next group here would put that step
    // back on the honour system it has already failed.
    if let Some(at) = p.at.filter(|_| !draft && p.at_barrier()) {
        return State::Shut {
            gate: Gate::After(at),
            prose: groups.get(at - 1).map(|g| g.stop.trim().to_string()).unwrap_or_default(),
            flight: 0,
        };
    }

    match p.at {
        None => State::Nothing,
        Some(at) => {
            // The run's holds, read as `worklist show` reads them, so that the
            // two verbs cannot disagree about one member: a hand-run group,
            // where a governor runs this and then `wsp spawn`, has no other
            // place the hold is kept (`wsp-269`).
            let held = groups.get(at - 1).map(|g| holds(store, w, p, at, g)).unwrap_or_default();
            let f = front(store, groups.get(at - 1), &p.members, &held);
            match f.ready.is_empty() {
                true => State::Waiting(f),
                false => State::Ready(f),
            }
        }
    }
}

/// Split the group being run into what may start and what is already going.
///
/// **The claim decides, and it decides first.** Who is standing on a task is
/// the claim's to say — `crate::worklist` deliberately never asks — and it is
/// what separates the two answers that otherwise look identical: a member with
/// no branch has either never been started or has an agent on it that has not
/// committed yet, and spawning the second one twice is two agents in one tree.
/// Everything git can say comes after that.
///
/// `holds` is [`holds`]'s answer for this group, and a member in it is set
/// aside before it can be counted ready. The callers that only want what is in
/// flight pass none, and read nothing but `waiting`.
fn front(store: &Store, g: Option<&Group>, members: &[Standing], holds: &BTreeMap<String, Vec<String>>) -> Front {
    let claims = store.claims();
    let mut ready: Vec<String> = Vec::new();
    let mut waiting: Vec<(Standing, String)> = Vec::new();
    let mut held: Vec<(Standing, String)> = Vec::new();
    for s in members.iter().filter(|s| !s.finished()) {
        if let Some(c) = claims.get(&s.id) {
            // Except that a member already reviewed is waiting on its landing,
            // not on its agent, and naming where the agent was sent a governor
            // after the claim when the work was sitting unlanded (`wsp-142`).
            let why = match s.settlement.settled() {
                true => s.note(),
                false => crate::claims::claim_where(c),
            };
            waiting.push((s.clone(), why));
        } else if let Some(on) = holds.get(&s.id) {
            // The words `worklist show` prints beside the same member.
            held.push((s.clone(), format!("waiting on {}", on.join(" "))));
        } else if matches!(
            s.landing,
            None | Some(Landing::Nothing | Landing::NoBranch | Landing::NoRepo)
        ) {
            // No branch and nobody holding it: nothing has run for this member.
            // A member with no repository to look in — design-only work — is
            // the same answer for a different reason, and it is the reason
            // `Landing::NoRepo` is not an error.
            //
            // `Nothing` is here because an empty branch is evidentially a
            // missing one — see `worklist::Landing::Nothing` — and it is the
            // ordinary state of a member whose tree was made and whose agent
            // then died before committing: the branch is a leftover of `wsp
            // checkout` and there is nobody in it. It is the claim above that
            // keeps this honest while somebody *is* in it, and this is the
            // line that makes the comment on this function true: a member the
            // predicate called finished never reached it at all.
            ready.push(s.id.clone());
        } else {
            waiting.push((s.clone(), s.note()));
        }
    }

    // The machine's half of the cap is the seat's own (`wsp-231`), and the
    // smaller of the two wins. Counted here against this group's own work in
    // flight and not the machine's: `next` is what a governor reads before a
    // `wsp spawn` by hand, which the cap does not hold — the run's count, across
    // every list, is `crate::room`'s.
    let seat = store.seat_cap();
    let cap = g.and_then(|g| g.parallelism(seat));
    let by_seat = seat.is_some() && cap != g.and_then(|g| g.cap);
    let room = cap.map(|n| n.saturating_sub(waiting.len())).unwrap_or(ready.len()).min(ready.len());
    let capped = ready.len() - room;
    ready.truncate(room);
    Front { ready, waiting, held, capped, cap, by_seat }
}

// ---- next -------------------------------------------------------------

/// `wsp worklist next [<slug>]` — what may start now, or the prose.
///
/// **The verb the whole concept turns on, and the one a governor runs on
/// repeat**, which is why it says one of four things and says each of them in
/// two lines. Ids and no titles: the caller is about to run `wsp spawn <id>`,
/// which prints the title itself, and seven titles here is seven lines on every
/// barrier check instead of one. `--json` carries the rest.
///
/// The one exception to two lines is a shut barrier, which carries the evidence
/// block [`barrier_evidence`] reads — the report of what the group behind it
/// put on the trunk, printed here while the verdict is being composed rather
/// than only by [`go`] after it has been given. The argument for that, and for
/// nowhere else, is on that function.
///
/// [`Reading::Landed`], and this is the one caller that has to pay for it. A
/// group is finished when every member's branch is on the trunk, because both
/// cheap signals are wrong: `done` never arrives, and `review` arrives before
/// the commit does — which is the `batch`'s costliest failure with a barrier's
/// authority behind it.
///
/// It reads and it never writes. A governor polls this; a verb that appended to
/// the log every time it was asked would leave a log made of its own polling.
/// The dangling members it finds are therefore printed here and written to the
/// log by [`go`], which happens once per barrier.
pub fn next(store: &Store, args: &Args) -> i32 {
    let (w, seat) = match named_list(store, args) {
        Ok(v) => v,
        Err(code) => return code,
    };
    // A planned list has no run to report on yet: it says whether it may start
    // and, if not, the first thing it waits on (`wsp-383`).
    if w.is_planned() && w.status() == WorklistStatus::Draft {
        let waits = crate::waits::read(store, &worklist::listing(store, store.worklists()));
        let at = waits.iter().position(|(id, _)| *id == w.id);
        let wait = at.and_then(|n| waits[n].1.clone());
        if args.json() {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "worklist": w.id,
                    "status": "planned",
                    "state": "planned",
                    "queue": at.map(|n| n + 1),
                    "may_start": wait.is_none(),
                    "waits": wait.as_ref().map(|w| w.text()),
                }))
                .unwrap_or_default()
            );
        } else {
            let p = Paint::new();
            let place = at.map(|n| format!(" · queue {}", n + 1)).unwrap_or_default();
            println!("{} {}", p.bold(&w.id), p.dim(&format!("planned{place} — {}", crate::waits::line(&wait))));
        }
        return 0;
    }
    let pos = worklist::position(store, &w, Reading::Landed);
    // A list somebody has finished with is not a run, and `next` is a running
    // verb. It answers rather than reporting a barrier that is nobody's to
    // pass: the four states are about a run, and this one is over.
    //
    // **It still says what is behind it**, and that is why the reading is paid
    // for above this and not below it. Marking a list `done` used to make a
    // member the floor stepped over invisible on every surface at once, since
    // this was the verb that named it — a status somebody sets is not a reason
    // to stop saying that a group was passed without one of its members. The
    // walk is the same one `next` pays for anywhere else and nothing polls a
    // finished list: `done` is where a governor's loop ends.
    if w.status() == WorklistStatus::Done {
        let p = Paint::new();
        if args.json() {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "worklist": w.id,
                    "status": "done",
                    "state": "done",
                    "at": pos.at,
                    "of": pos.of,
                    "behind": behind_json(&pos.slipped),
                    "unwritten": pos.unwritten,
                }))
                .unwrap_or_default()
            );
            return 0;
        }
        for line in behind_lines(&p, &pos.slipped, &p.bold("behind"), 8) {
            println!("{line}");
        }
        for line in unwritten_lines(&p, &pos.unwritten, &p.bold("unwritten"), 8) {
            println!("{line}");
        }
        println!("{} {}", w.id, p.dim("is done — nothing left to want from it"));
        return 0;
    }
    let st = state(store, &w, &pos);
    let gone = worklist::dangling(store, &w);
    // Read once, here, for both halves of the verb: the lines `report` draws
    // and the keys `next_json` sets are the same walk's two answers.
    let touched = barrier_evidence(store, &w, &pos, &st);

    if args.json() {
        let mut v = next_json(&w, &pos, &st, &gone, touched.as_ref());
        let cap_waits = cap_waits_of(store, &w.id);
        if let (Some(o), false) = (v.as_object_mut(), cap_waits.is_empty()) {
            o.insert("waiting_at_cap".into(), json!(cap_waits));
        }
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return 0;
    }
    report(store, &w, &pos, &st, &gone, seat, touched.as_ref());
    0
}

/// The list a reading verb is about: the one named, or the one this workspace
/// is the seat for.
fn named_list(store: &Store, args: &Args) -> Result<(Worklist, bool), i32> {
    match args.rest.get(1) {
        Some(needle) => match worklist_or_why(store, needle) {
            Ok(w) => Ok((w, false)),
            Err(why) => {
                eprintln!("{why}");
                Err(1)
            }
        },
        None => match seated(store, args) {
            Some(w) => Ok((w, true)),
            None => {
                eprintln!("wsp: no worklist named, and this workspace is the seat for none");
                eprintln!("     wsp worklist ls names them · wsp govern <slug> --take takes the seat");
                Err(1)
            }
        },
    }
}

/// `wsp worklist go`, with the slug where the caller needs one.
///
/// Left off when the workspace holds the seat, because that is the form the
/// governor's loop actually types and this line is read on every barrier of
/// every run. Named when it does not, because a command that will not work as
/// printed is worse than a longer one.
fn how(verb: &str, w: &Worklist, seat: bool) -> String {
    match seat {
        true => format!("wsp worklist {verb}"),
        false => format!("wsp worklist {verb} {}", w.id),
    }
}

/// `next`'s two answers about a group being run: what may start, or what it
/// is waiting on.
///
/// A member the run holds by `after:` is waiting, and said with the member it
/// waits on. On a group that is ready it rides the first line by id, since the
/// second is the ids to `wsp spawn` and nothing else may be on it; on one that
/// is waiting it is a row like any other, after the work in flight.
fn front_lines(p: &Paint, w: &Worklist, pos: &Position, f: &Front, seat: bool) -> Vec<String> {
    let of = pos.of;
    let at = pos.at.unwrap_or(0);
    if f.ready.is_empty() {
        let tail = match (f.capped, f.holder()) {
            (0, _) | (_, None) => String::new(),
            (n, Some(cap)) => format!(" · {cap} holds {n} back"),
        };
        let rows: Vec<&(Standing, String)> = f.waiting.iter().chain(&f.held).collect();
        let mut out = vec![format!("group {at} of {of} — waiting on {}{tail}", rows.len())];
        let w_id = rows.iter().map(|(s, _)| s.id.chars().count()).max().unwrap_or(8);
        for (s, note) in rows {
            out.push(format!("{}  {}  {}", util::pad(&s.id, w_id), util::pad(s.settlement.word(), 7), p.dim(note)));
        }
        return out;
    }
    let mut tail = String::new();
    if !f.waiting.is_empty() {
        tail.push_str(&format!(" · {} in flight", f.waiting.len()));
    }
    for (s, note) in &f.held {
        tail.push_str(&format!(" · {} {note}", s.id));
    }
    if f.capped > 0 {
        if let Some(cap) = f.holder() {
            tail.push_str(&format!(" · {cap} holds {} back", f.capped));
        }
    }
    // A list nobody has started: the ids are what group 1 *is*, and the
    // command is `go` and not `spawn`. Spawning here would leave the run at
    // `draft`, where routing does not find it and no barrier exists to wait at.
    if w.status() == WorklistStatus::Draft {
        tail.push_str(&format!(" · {} starts the list", how("go", w, seat)));
    }
    vec![format!("group {at} of {of} — {} may start now{tail}", f.ready.len()), f.ready.join("  ")]
}

/// Four states, and the line each of them ends on is the command to run next.
///
/// The shut-barrier state carries the evidence block when one was read — see
/// [`barrier_evidence`] for when that is — drawn between the prose being judged
/// and the verbs, because it is part of what the verdict rests on and not a
/// hint about what to run.
fn report(
    store: &Store,
    w: &Worklist,
    pos: &Position,
    st: &State,
    gone: &[String],
    seat: bool,
    touched: Option<&worklist::Touched>,
) {
    let p = Paint::new();
    let of = pos.of;

    // Printed in every state and above everything, which is what "a line that
    // cannot be missed" means. A member no task answers to has been archived or
    // deleted under a plan that still names it: it never holds the barrier, so
    // nothing else here will ever mention it again, and the moment to put
    // something back is while there are still groups ahead.
    if !gone.is_empty() {
        println!("{}  {}", p.bold("gone"), gone.join("  "));
        println!("      {}", p.dim("no task answers to these — nothing here removes them"));
    }
    // The other line that cannot be missed, and it is rarer and stranger. The
    // argument is above `behind_lines`; this is the caller that always had it.
    for line in behind_lines(&p, &pos.slipped, &p.bold("behind"), 8) {
        println!("{line}");
    }
    // Its counterpart: a barrier crossed with nothing written at it is a
    // reading nobody ever made, and this is where somebody standing at the
    // next barrier learns it.
    for line in unwritten_lines(&p, &pos.unwritten, &p.bold("unwritten"), 8) {
        println!("{line}");
    }

    match st {
        State::Ready(f) | State::Waiting(f) => {
            for line in front_lines(&p, w, pos, f, seat) {
                println!("{line}");
            }
            // Starts the run holds at the seat's cap, said as `wip` says them
            // (`wsp-550`): without it a governor reads "waiting" and goes
            // looking for what is wrong.
            for line in cap_waits_of(store, &w.id) {
                println!("{}", p.dim(&line));
            }
        }
        State::Shut { gate, prose, flight } => {
            let (head, verbs) = match gate {
                Gate::Start => (
                    format!("not started — {of} groups · read this before starting it"),
                    format!(
                        "{} \"…\"  starts it · {} \"…\"  shelves it",
                        how("go", w, seat),
                        how("hold", w, seat)
                    ),
                ),
                Gate::Held => (
                    match flight {
                        0 => "held — nothing more starts".to_string(),
                        n => format!("held — nothing more starts · {n} still in flight, and finishing"),
                    },
                    format!("{} \"…\"  starts it again", how("go", w, seat)),
                ),
                Gate::Parked => (
                    match flight {
                        0 => "parked — nothing starts and no barrier is checked".to_string(),
                        n => format!("parked — nothing starts and no barrier is checked · {n} still in flight"),
                    },
                    format!("{}  {}", how("resume", w, seat), resumes_to(pos)),
                ),
                Gate::After(n) if prose.trim().is_empty() => (
                    // No prose is no judgement asked for, and it is still a
                    // barrier: the sweep behind it and the same-file report are
                    // `go`'s, and neither of them is anybody's to remember.
                    format!(
                        "group {n} of {of} finished — {}  passes the barrier",
                        how("go", w, seat)
                    ),
                    String::new(),
                ),
                Gate::After(n) => (
                    format!("group {n} of {of} finished — read this before going on"),
                    format!(
                        "{} \"…\"  to go on · {} \"…\"  to stop",
                        how("go", w, seat),
                        how("hold", w, seat)
                    ),
                ),
            };
            println!("{head}");
            if !prose.trim().is_empty() {
                println!();
                for line in util::wrap(prose.trim(), 72) {
                    println!("  {line}");
                }
                println!();
            }
            // `wsp-530`: a hold that leans on a row no list holds.
            if matches!(gate, Gate::Held) {
                for line in unattached_lines(store, w, pos, prose) {
                    println!("{line}");
                }
            }
            // The same block `go` prints once the barrier is behind it, read
            // while it stands shut — one walk, [`touched_lines`], both verbs.
            if let Some(t) = touched {
                for line in touched_lines(&p, t) {
                    println!("{line}");
                }
            }
            if !verbs.is_empty() {
                println!("{}", p.dim(&verbs));
            }
            // The rotation, taught where the decision it belongs to is made.
            //
            // A barrier is where a custodian's run is most expensive and most
            // replaceable: the verdict it is composing goes into the store
            // through `go`, and everything else it knows that is worth keeping
            // should already be in a task log or a decision. So this line says
            // what `core-049` made the default — pass the barrier, seat a fresh
            // custodian, end — instead of leaving the thread to grow across a
            // night of them. Only on a group's own barrier: there is nothing to
            // succeed at barrier zero, and none left to sequence behind the
            // last. The command is spelled rather than described, because an
            // agent improvising around a noun is how the old habit survived;
            // and since `core-050` it names the one verb rather than a three-
            // step composition whose last step could be skipped — `rotate`
            // confirms the successor's first turn before anything is ended,
            // which was the half a separate "then end your session" never did.
            if let Gate::After(n) = gate {
                if *n < of {
                    println!(
                        "{}",
                        p.dim(&format!(
                            "then rotate - one verb seats your successor, confirms its first \
                             turn, and arranges your ending: wsp govern {} --rotate",
                            w.id
                        ))
                    );
                }
            }
        }
        State::Nothing => {
            println!(
                "nothing left — {of} group{}, all finished · wsp worklist done {}",
                if of == 1 { "" } else { "s" },
                w.id
            );
        }
    }
}

/// The evidence at a shut barrier: the group behind it, read off the trunk.
///
/// Phase five's stop conditions tell the reader to consult this report — *"`go`
/// reports which members of a landed group touched one file; read that report
/// rather than assuming they stayed apart"* — and until now only `go` printed
/// it, after the verdict was written and the sweep had run. **Reading the
/// evidence required passing the barrier first.** A governor composes the
/// verdict standing in front of it, polling this verb; the report belongs
/// there, beside the prose being read, where the next group is being composed.
/// `--json` carries it to the reader least likely to go and open a second verb
/// for it.
///
/// Only there. `next` runs on repeat, and the walk under the report is real
/// git — one reflog per repository and one diff per land, see
/// [`worklist::touched`] — so a barrier whose group has not finished, or a hold
/// taken in the middle of one, reads nothing at all. And where nothing was
/// read, [`next_json`] omits the keys outright instead of carrying empty
/// arrays: an absent walk must not be machine-readable as a clean one, which is
/// the absence-as-evidence this report exists to refuse, one indirection over.
///
/// Not on a draft either, whatever its members look like: a plan's finished
/// groups were finished before the list existed, `go` stamps them *already
/// finished when the list started* and reports nothing when it starts. This is
/// that same decision read from the other side of barrier zero.
///
/// The position walk above is `Reading::Landed` work too, and it stays its own
/// walk: it asks whether anything is outstanding, the reflog asks what each
/// land added, and no git question answers both. Within the report itself the
/// reflog is read once per repository however many members share it — the cost
/// `worklist::touched` was priced at, and the reason polling it at a barrier is
/// affordable.
fn barrier_evidence(store: &Store, w: &Worklist, pos: &Position, st: &State) -> Option<worklist::Touched> {
    match st {
        State::Shut { .. } => {}
        _ => return None,
    }
    // Held mid-group shuts no barrier over finished work; a draft has none
    // behind any group. What is left is a gate standing in front of a group
    // whose work is over — the one state the walk has an answer for.
    // Nor on a parked one: nobody is deciding that barrier while it is paused,
    // and `next` polled on a pause would walk git for a reader who is not there.
    if matches!(w.status(), WorklistStatus::Draft | WorklistStatus::Parked) || !pos.at_barrier() {
        return None;
    }
    let members = w.groups().get(pos.at? - 1)?.members.clone();
    Some(worklist::touched(store, &members))
}

fn next_json(w: &Worklist, pos: &Position, st: &State, gone: &[String], touched: Option<&worklist::Touched>) -> serde_json::Value {
    let mut v = json!({
        "worklist": w.id,
        "status": w.status().as_str(),
        "at": pos.at,
        "of": pos.of,
        // `state` already says `barrier`, but it says it for `start` and `held`
        // too, and a governor polling this wants to know that the *work* of the
        // group at `at` is over without matching on the gate string.
        "barrier": pos.at_barrier(),
        // What `report` prints and this object did not, which made the machine
        // half of the same verb the quieter one — and a governor polling
        // `--json` is the reader least likely to go and look.
        "behind": behind_json(&pos.slipped),
        "unwritten": pos.unwritten,
        "dangling": gone,
    });
    match st {
        State::Ready(f) | State::Waiting(f) => {
            v["state"] = json!(if f.ready.is_empty() { "waiting" } else { "ready" });
            v["start"] = json!(f.ready);
            v["cap"] = json!(f.cap);
            v["held_back"] = json!(f.capped);
            // Held members are waiting too, with the member they wait on in
            // the note — the answer `worklist show --json` gives as `waiting`.
            v["waiting"] = json!(f
                .waiting
                .iter()
                .chain(&f.held)
                .map(|(s, note)| json!({ "id": s.id, "status": s.settlement.word(), "note": note }))
                .collect::<Vec<_>>());
        }
        State::Shut { gate, prose, flight } => {
            v["state"] = json!("barrier");
            v["gate"] = json!(match gate {
                Gate::Start => "start".to_string(),
                Gate::Held => "held".to_string(),
                Gate::Parked => "parked".to_string(),
                Gate::After(n) => format!("after {n}"),
            });
            v["prose"] = json!(prose);
            v["in_flight"] = json!(flight);
            // The evidence, where a group stands behind the gate to have
            // produced any — [`barrier_evidence`] names the states those are.
            // Key names are `go --json`'s, so one parser reads either verb.
            // Omitted rather than emptied elsewhere: present-but-empty on
            // every poll would read as "checked and clean" about walks that
            // never ran.
            if let Some(t) = touched {
                v["same_file"] = json!(t
                    .overlap
                    .shared
                    .iter()
                    .map(|(f, who)| json!({ "file": f, "members": who }))
                    .collect::<Vec<_>>());
                v["unread"] = json!(t.overlap.unread);
                v["landed"] = landed_json(&t.landed);
            }
            // The rotation, as the command rather than a boolean — this key is
            // the machine reader's copy of the dim line the text prints, and
            // like every line here it names what to run. Absent at barrier zero
            // and behind the last group, where the text says nothing either.
            // Additive: a parser that has never heard of it reads a barrier
            // exactly as before (`core-049`). The key keeps its name while the
            // value became `govern --rotate` (`core-050`), which seats the
            // successor, confirms its first turn, then moves the seat — a
            // renamed key would break a reader for the benefit of a word.
            if let Gate::After(n) = gate {
                if *n < w.groups().len() {
                    v["reseat"] = json!(format!("wsp govern {} --rotate", w.id));
                }
            }
        }
        State::Nothing => v["state"] = json!("finished"),
    }
    v
}

// ---- go ---------------------------------------------------------------

/// `wsp worklist pickup`: the daemon's pass over the planned lists (`wsp-384`),
/// once and now — for a repair when the daemon is not running, and for looking
/// at the pickup in a sandbox without waiting for a tick. It starts the first
/// planned list that may start, exactly as the daemon would, and says which.
fn pickup(store: &Store) -> i32 {
    match crate::pickup::tick(store) {
        Some(id) => println!("{id} started — {} ", crate::pickup::wip_lines(store).last().cloned().unwrap_or_default()),
        None => println!("no planned list may start — `wsp worklist ls` says what each waits on"),
    }
    0
}

/// The ordinals of the groups a start leaves with no kind, past the `already`
/// finished ones. The last group is left out: it is never narrowed whatever
/// its kind (`docs/scoped-barriers.md`), so a kind would change nothing there.
fn unkinded_groups(groups: &[Group], already: usize) -> Vec<usize> {
    let last = groups.len();
    groups
        .iter()
        .enumerate()
        .filter(|(i, g)| *i >= already && i + 1 < last && g.kind.trim().is_empty() && !g.members.is_empty())
        .map(|(i, _)| i + 1)
        .collect()
}

/// What the start says of [`unkinded_groups`]: which groups, what it costs and
/// the command that sets one.
fn unkinded_line(id: &str, ordinals: &[usize]) -> String {
    let which = ordinals.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ");
    format!(
        "group {which} of `{id}` has no kind, so its barrier runs the full suite — \
         `wsp worklist group {id} N --kind contract|components|wiring|insitu` narrows it (docs/scoped-barriers.md)"
    )
}

/// Start a `planned` list on the daemon's say-so (`wsp-384`): `go`, with the
/// reason as its sentence and `--if-planned` so the write itself refuses a
/// list that is no longer planned. 0 started; 3 it was not planned any more;
/// anything else is `go`'s own refusal (a member already in another run).
pub fn start_planned(store: &Store, id: &str, why: &str, caption: &str) -> i32 {
    let a = Args::synth(
        "worklist",
        &["go", id, why],
        &[("if-planned", "true"), ("caption", caption), ("quiet", "true")],
    );
    go(store, &a)
}

/// `wsp worklist go [<slug>] ["the verdict"]` — start a list, or pass a
/// barrier.
///
/// Four things happen here and only the first is about prose.
///
/// 1. **The verdict is recorded**, where the barrier asked for one. wsp does
///    not make the judgement: `fork`'s real rule was *"if any of the three goes
///    badly, flag and stop rather than push through"*, which no boolean
///    expresses. What wsp contributes is the **obligation** to make one and the
///    record that one was made — which is the thing a handbook nobody is made
///    to re-read could not contribute. A barrier with no stop prose asks for
///    nothing and is passed with three words.
/// 2. **The at-most-one-running constraint is checked**, because this is the
///    moment a person can act on it. A task may be in one *running* worklist
///    and in any number of drafts, held lists and finished ones.
/// 3. **The trees of every group behind the barrier are swept**, unless
///    `--keep`. See [`worklist::sweep`] — and note that `--keep` *defers*
///    rather than opts out, which is why [`worklist::Sweep::earlier`] is
///    printed here and is not optional.
/// 4. **The members of the group that just landed are reported where two of
///    them touched the same file.** The `batch`'s evidence for the composition
///    rule was an absence, which cannot be acted on; this is an observation,
///    and it arrives exactly when the next group is being composed.
///
/// Nothing spawns. `next` names what may start and the governor runs `wsp
/// spawn` per member: the moment the queue spawns it needs a spawn policy —
/// kind, tier, machine, mandate — and every one of those was a judgement in all
/// three real runs.
///
/// Two flags. `--keep` leaves the trees standing for one barrier — and says so,
/// because it defers rather than opts out. `-n` is a dry run of the whole verb:
/// what it would record, what it would sweep, and what the group that landed
/// touched, with nothing written and nothing removed.
pub fn go(store: &Store, args: &Args) -> i32 {
    let (w, written, seat) = match list_and_words(store, args) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let said = fold(&written);
    // Given no words: the verdict the check wrote at the place wsp keeps for it
    // (`wsp-374`, `$WSP_VERDICT`), when it opens with `go` and was written in this run.
    if said.trim().is_empty() {
        if let Some((from_file, written)) = crate::closing::check_args(store, args, "go", &w) {
            let code = go(store, &from_file);
            args.heard(&from_file);
            if code == 0 && !args.has("dry-run") {
                crate::closing::note_close(store, &w.id, "go", written, None);
            }
            return code;
        }
    }
    // From a check's seat the words run the check's exit validator (`wsp-614`).
    if let Err(code) = crate::cmd_submit::check_seat_words("go", &written) {
        return code;
    }
    go_with(store, args, w, said, seat, crate::barrier::State::Passes, None)
}

/// `go` once the list and the sentence are in hand. [`followup`]'s non-blocking
/// form passes the barrier through here, with a verdict it composes itself.
/// `said_as` is what the check open on the passed barrier is recorded as having
/// said: a pass, or a pass with follow-ups. `caption` is the verdict's tail
/// when the caller has already read it, and `None` for `go`'s own `--caption`,
/// which is asked for only once there is a barrier to pass — a second `go`
/// that passes nothing is not refused for the want of one.
fn go_with(
    store: &Store,
    args: &Args,
    mut w: Worklist,
    said: String,
    seat: bool,
    said_as: crate::barrier::State,
    caption: Option<String>,
) -> i32 {
    if w.status() == WorklistStatus::Done {
        eprintln!("wsp: `{}` is done — nothing in it is waiting to start", w.id);
        return 1;
    }
    // `wsp-173`: before anything else reads the list, because this is the
    // refusal the status exists for. A `go` here would be read as "carry on",
    // and at a barrier `go` is the pass — wsp-process group 3 was passed
    // unchecked on 2026-10-05 by a governor who meant to resume.
    if w.status() == WorklistStatus::Parked {
        eprintln!("wsp: `{}` is parked — `go` passes barriers, and a pause is not one", w.id);
        eprintln!("     {}  returns it to where it stood, with any barrier there still owed", how("resume", &w, seat));
        return 1;
    }
    let pos = worklist::position(store, &w, Reading::Landed);
    let st = state(store, &w, &pos);

    // Checked at every `go` and not only at the first, because a group ahead of
    // the work can be edited by hand between two barriers, and this is the last
    // moment before those members are named as startable.
    if let Some(code) = only_one_running(store, &w, &pos) {
        return code;
    }

    // Starting is not conditional on a barrier being shut. A list with nothing
    // written in its `## Overview` has no prose at barrier zero and so reads as
    // `Ready`, and `go` is still what starts it: spawning members of a draft
    // list leaves the run at `draft`, where routing does not find it and there
    // is no barrier to wait at.
    let starting = w.status() == WorklistStatus::Draft;
    let shut = match &st {
        State::Shut { gate, prose, .. } => Some((gate, prose.clone())),
        _ => None,
    };
    if !starting && shut.is_none() {
        // Not an error: a governor that types `go` twice has done nothing
        // wrong and wants to know where it is, which is what `next` says. No
        // evidence block here: no barrier is shut, so no group stands behind
        // one to have touched anything — `next` is where that is read.
        //
        // **Except when a member is what is holding it.** `wsp-163`: a
        // governor told a member's pane that more was owed, the row moved to
        // `doing`, and the barrier it had already opened went on reading as shut
        // — so `go` refused, correctly, with a sentence that named nothing and
        // read as "you already did this". `at_barrier` was the right predicate
        // all along; the message is what did not say so. A barrier that has
        // already opened is named here too, because that is the case where the
        // governor most needs to know a check is running on a group that moved.
        let held: Vec<&Standing> = pos.holding();
        if held.is_empty() {
            println!("{}", Paint::new().dim("no barrier is shut — nothing to pass"));
        } else {
            println!(
                "{}",
                Paint::new().yellow(&format!(
                    "nothing to pass: {} is still holding group {}",
                    held.iter().map(|s| format!("{} ({})", s.id, s.settlement.word())).collect::<Vec<_>>().join(", "),
                    pos.at.unwrap_or(1)
                ))
            );
            for s in &held {
                println!("  {}  {}", s.id, Paint::new().dim(&s.note()));
            }
            if let Some(open) = pos.at.and_then(|at| open_check(store, &w, at)) {
                println!(
                    "  {}",
                    Paint::new().dim(&format!("{open} opened before this — its agent has been told what changed"))
                );
            }
            println!(
                "{}",
                Paint::new().dim(&format!(
                    "`wsp reopen <id> \"what is owed\"` is how work is sent back; it moves the row and tells the pane"
                ))
            );
        }
        report(store, &w, &pos, &st, &worklist::dangling(store, &w), seat, None);
        return 0;
    }
    let prose = shut.as_ref().map(|(_, prose)| prose.clone()).unwrap_or_default();

    // `wsp-233`: **held on you.** A question only the person may answer, about
    // the group this barrier closes, holds it until the person answers — or a
    // governor passing it would be answering for them, which is the one thing
    // a governor may not do with the person's list.
    let passing = match shut.as_ref().map(|(gate, _)| *gate) {
        Some(Gate::After(at)) => Some(*at),
        Some(Gate::Held) => pos.at,
        _ => None,
    };
    if let Some(at) = passing {
        let owed = crate::message::holding_group(store, &w.id, at);
        if !owed.is_empty() {
            let p = Paint::new();
            eprintln!("wsp: barrier {at} of {} is held on the person — {} open", w.id, owed.len());
            for q in &owed {
                eprintln!("  {}  {}", p.bold(&q.id), q.title());
            }
            eprintln!("     the person answers each with `wsp answer <id> \"…\"`; `wsp yours` lists them");
            return 1;
        }
    }

    // **The design's one piece of machinery around judgement.** Where there is
    // prose, the next group is not named until somebody has written a sentence
    // about it, and the sentence is dated into the record.
    if !prose.trim().is_empty() && said.trim().is_empty() {
        eprintln!("wsp: this barrier has something written at it, and passing it takes a sentence");
        eprintln!();
        for line in util::wrap(prose.trim(), 72) {
            eprintln!("  {line}");
        }
        eprintln!();
        eprintln!("     {} \"what you decided\"   · `-` reads it from a stream", how("go", &w, seat));
        eprintln!("     {} \"why\"                stops instead", how("hold", &w, seat));
        return 1;
    }
    // `wsp-241`: the verdict's tail, before anything is swept or written.
    let caption = match caption {
        Some(c) => Some(c),
        None => match crate::caption::required(args, &said, "passed") {
            Ok(c) => c,
            Err(code) => return code,
        },
    };

    let mut groups = w.groups();
    let resuming = matches!(shut, Some((Gate::Held, _)));

    // Which barrier was crossed, taken from the gate rather than from the
    // ordinal. Starting a list crosses none: the groups a freshly-started list
    // has already "passed" are work that was finished before it existed, and
    // taking their trees would be a blast radius nobody at this barrier asked
    // for. Resuming a held list crosses the barrier in front of it only if that
    // barrier is still shut — a `hold` taken in the middle of a group has none,
    // and holding does not move the position, so the barrier a resume crosses
    // is simply the one the position is standing at.
    let crossed = match (&shut, starting) {
        (_, true) => None,
        (Some((Gate::After(n), _)), _) => Some(*n),
        (Some((Gate::Held, _)), _) => pos.at.filter(|_| pos.at_barrier()),
        _ => None,
    };

    // wsp-375: **the last barrier is where the list's outputs are due.** wsp
    // writes the effort report, the work report is composed if the check did
    // not put its own, and a declared output still missing holds the barrier.
    // Asked of the barrier crossed, so a `go` from a hold on it is held the
    // same (`wsp-951`): the close wsp runs next does not ask again.
    if crossed == Some(groups.len()) {
        if let Err(miss) = crate::outputs::at_last_barrier(store, &w, &said, args.has("dry-run")) {
            eprintln!("wsp: the last barrier of `{}` holds — declared output(s) missing: {}", w.id, miss.join(", "));
            eprintln!("     in {} · a member-sourced output is written by that member; `wsp worklist output {} rm <name>` takes one off", crate::outputs::dir(&w.id).display(), w.id);
            return 1;
        }
    }

    // How much of the list was already finished before anybody started it.
    // A draft has no barriers behind its groups, so its position is the first
    // group not finished and everything before it is work that was done before
    // the list existed. Nothing is removed on this: `crossed` is `None` when
    // starting, so no barrier is passed and no tree is swept.
    let already = match starting {
        true => pos.at.map(|at| at - 1).unwrap_or(pos.of),
        false => 0,
    };

    // Read before anything is removed, though nothing now depends on that
    // order: the report and the per-member record are both off the trunk's
    // reflog, which outlives the trees and the branches the sweep takes. See
    // `cmd_checkout::Landings`.
    let touched = match crossed {
        Some(n) => Some(worklist::touched(store, &groups[n - 1].members)),
        None => None,
    };

    // `-n` is a dry run of the **whole verb**, not of the sweep alone. Half a
    // dry run — the verdict written for real, the trees only imagined — is a
    // state nobody typing `-n` is asking for, and it is one that leaves the
    // barrier passed with the cleanup still to do.
    let dry = args.has("dry-run");
    let swept = match (crossed, args.has("keep")) {
        // The very position the barrier was read off, handed on rather than
        // recomputed: two walks under one `rm -rf` is two answers that can
        // disagree, and the one holding the removal is the wrong one to be
        // second. That is `worklist::sweep`'s own seam and its argument.
        (Some(_), false) => match worklist::sweep(store, &pos, dry) {
            Ok(s) => Some(s),
            Err(why) => {
                eprintln!("wsp: the sweep was refused: {why}");
                None
            }
        },
        _ => None,
    };

    // The record. A verdict goes on the group the barrier is behind, so it
    // travels with the group rather than with an ordinal that is rewritten on
    // every write.
    match starting {
        // Groups already finished when the list started were passed by nobody,
        // and marking them says so rather than leaving a run that has to be
        // walked through barriers for work it never did.
        true => {
            for g in groups.iter_mut().take(already) {
                if g.verdict.trim().is_empty() {
                    g.verdict = format!("{} {}", util::now_iso(), worklist::FINISHED_AT_START);
                }
            }
        }
        false => {
            if let Some(n) = crossed {
                groups[n - 1].verdict = verdict_of(&said);
                groups[n - 1].verdict_caption = caption.clone().unwrap_or_default();
                // The association between member and commits, written while it
                // is still in hand: the sweep this call just ran deletes the
                // branch that was the only other place it lived, and what
                // outlives that is a machine-local reflog expiring at gc.
                if let Some(t) = &touched {
                    groups[n - 1].landed = t.landed.clone();
                }
            }
        }
    }
    if starting || resuming {
        w.set_status(WorklistStatus::Running);
    }

    // The log names the members and not the ordinal, for the reason every other
    // line in it does: an ordinal is a position and is rewritten the moment a
    // group is inserted above it.
    let entry = match (starting, resuming, crossed) {
        (true, _, _) => format!("started · {}", said.trim()),
        (_, true, _) => format!("started again · {}", said.trim()),
        (_, _, Some(n)) => format!("passed {} · {}", groups[n - 1].members.join(" "), said.trim()),
        _ => format!("go · {}", said.trim()),
    };
    let mut entry = entry.trim_end_matches(" · ").trim_end().to_string();
    // A start crosses no barrier, so there is no group to carry its caption,
    // and the log line is the only record of the verdict there is.
    if crossed.is_none() {
        entry = with_caption(&entry, caption.as_deref());
    }
    w.log(&entry);

    // `wsp-560`: a group with no kind runs its barrier on the full suite, and
    // a plan that writes none (fleet-fixes) pays for it in every group: 101m
    // of a 514m wall. The start is the moment a governor can still set them,
    // so the log names the groups whose barrier would be narrowed by one.
    let unkinded = if starting { unkinded_groups(&groups, already) } else { Vec::new() };
    if !unkinded.is_empty() {
        w.log(&unkinded_line(&w.id, &unkinded));
    }

    // Written here rather than by `next`, which a governor polls: once per
    // barrier is a record and once per poll is a log made of its own polling.
    let gone = worklist::dangling(store, &w);
    if !gone.is_empty() {
        w.log(&format!("no task answers to {}", gone.join(" ")));
    }

    let msg = format!("go {}", w.id);
    if !dry {
        // **The daemon's pickup starts only a list that is still `planned`**
        // (`wsp-384`), and asks it here, at the write, under the store's lock:
        // a person who set the list back to `init` while the pickup was
        // deciding wins, and nothing is started. A flag of the verb and not a
        // private entry, so it is the same `go` and a person may say it too.
        let saved = store.locked(|| {
            if args.has("if-planned") {
                let now = store.worklist(&w.id);
                if !now.as_ref().is_some_and(|n| n.is_planned() && n.status() == WorklistStatus::Draft) {
                    eprintln!("wsp: `{}` is not planned any more — nothing started", w.id);
                    return 3;
                }
            }
            save(store, &mut w, &groups, "go", &msg)
        });
        if saved != 0 {
            return saved;
        }
        store.log_event(
            "worklist-go",
            json!({ "id": w.id, "passed": crossed, "started": starting, "verdict": said }),
        );
        // Before the poke: the step it starts closes a last list from the copy
        // it read, and a settlement written after that read is lost with it
        // (`wsp-326`'s first automatic pass left its check reading `running`).
        if let Some(n) = crossed {
            // A `followup --next` has already put its group behind this one;
            // the check was ordered on the list without it.
            let ordered = groups.len() - usize::from(said_as == crate::barrier::State::Next);
            crate::cycle::tell_gate_taken(store, &w.id, &groups[..ordered], n, true, &said);
            crate::barrier::settle(store, &w.id, n, said_as);
            // Before the poke too: the close it starts reads the list's report.
            if n == groups.len() {
                crate::outputs::after_last_pass(store, &w);
            }
        }
        // Before the poke, whose step is what starts the seats.
        if park_if_stale(store, args, &w, starting) || park_if_untrusted(store, &w) {
            w = store.worklist(&w.id).unwrap_or(w);
        }
        crate::cycle::poke_list(store, &w.id, "go", crossed);
    }
    // The check whose verdict this is is recorded on the group, and has
    // nothing left once its turn ends — and nothing after this verb could end
    // it on time. See [`crate::cycle::end_checks_when_idle`].
    let ending = match (dry, crossed) {
        (false, Some(n)) => crate::cycle::end_checks_when_idle(store, &w.id, n),
        _ => Vec::new(),
    };

    // The daemon's pickup (`wsp-384`) wants the start and nothing printed: its
    // stdout is a log, and the report below is for a person at a terminal.
    if args.has("quiet") && !dry {
        return 0;
    }

    if !unkinded.is_empty() && !args.json() {
        eprintln!("wsp: {}", unkinded_line(&w.id, &unkinded));
    }

    // Read here rather than at the top, because `go` is what puts the list
    // into `running` and a list is only asked ahead of a project chain once it
    // is running: this is the state the members about to be named will raise
    // their hands into.
    let list_seat = seat_on(store, &w);
    // The last barrier of a group wsp ran: the step just poked closes the list,
    // its agents and its own seat, so there is no seat to promise and no `done`
    // to offer (`wsp-216`).
    let closes = crossed.is_some_and(|n| crate::cycle::closes_on_pass(&w, n));

    // The state on the far side of what this call just did, so the answer can
    // be given here instead of pointed at (`core-049`). Every turn an agent
    // spends polling is a whole context re-read, and `go` is run exactly when
    // "what may start now" changes — which is why the pointer stood here: it
    // was one poll per barrier, per group, for every run. A dry run shows
    // nothing, because nothing moved; answering with post-state would be a
    // lie wearing the same words.
    let ahead = match dry {
        true => None,
        false => {
            let pos = worklist::position(store, &w, Reading::Landed);
            let st = state(store, &w, &pos);
            Some((pos, st))
        }
    };

    if args.json() {
        let mut out = json!({
            "worklist": w.id,
            "dry_run": dry,
                // The routing answer and not the occupancy: `false` is a hand
                // raised on a member reaching whatever seat sits above its own
                // project. A caller driving this verb sees no output at all,
                // and that is the case this whole line exists for.
                "seated": matches!(list_seat, SeatOn::Held),
                "started": starting,
                "passed": crossed,
                "verdict": said,
                "verdict_caption": caption,
                "same_file": touched.as_ref().map(|t| t.overlap.shared.iter().map(|(f, who)| json!({ "file": f, "members": who })).collect::<Vec<_>>()).unwrap_or_default(),
                "unread": touched.as_ref().map(|t| t.overlap.unread.clone()).unwrap_or_default(),
                // The record itself, whole: a parser is not the reader the
                // count-only plan drawing is for.
                "landed": touched.as_ref().map(|t| landed_json(&t.landed)).unwrap_or_default(),
                "swept": swept.as_ref().map(|s| json!({
                    "removed": s.swept.removed,
                    "branches": s.swept.branches,
                    "kept": s.swept.kept.iter().map(|(t, why)| json!({ "task": t, "why": why })).collect::<Vec<_>>(),
                    "earlier": s.earlier,
                })),
                "dangling": gone,
                "ending": ending,
                "closes": closes,
            });
        // The far side, under the key the `next` reader already parses — same
        // shape, same omissions (no evidence walk ran here, so `same_file` and
        // friends are absent from it rather than empty). A driver that has
        // never heard of the key reads this verb exactly as before.
        if let Some((pos, st)) = &ahead {
            out["next"] = next_json(&w, pos, st, &gone, None);
        }
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return 0;
    }

    let p = Paint::new();
    let would = if dry { "would be " } else { "" };
    match (starting, resuming, crossed) {
        (true, _, _) => println!("{} {}", p.bold(&w.id), p.dim(&format!("{would}started"))),
        (_, true, _) => println!("{} {}", p.bold(&w.id), p.dim(&format!("{would}started again"))),
        (_, _, Some(n)) => {
            println!("{} {}", p.bold(&w.id), p.dim(&format!("group {n} {would}passed")))
        }
        _ => println!("{}", p.bold(&w.id)),
    }
    if dry {
        println!("{}", p.dim("-n — nothing was written and no tree was removed"));
    }
    if crossed.is_some() {
        if let Some(line) = verdict_notice(&w.id, &said, groups.len()) {
            println!("{}", p.dim(&line));
        }
    }
    if !ending.is_empty() {
        println!("{}", p.dim(&ending_line(&ending)));
    }
    if closes {
        let what = if dry { "would close" } else { "closes" };
        println!(
            "{}",
            p.dim(&format!("that was the last group, so wsp {what} the list — with its agents and its own seat"))
        );
    }
    if !gone.is_empty() {
        println!("{}  {}", p.bold("gone"), gone.join("  "));
    }
    // Only where a barrier was crossed. Starting a list has no group behind it
    // to have touched anything, and "none" there would be an answer to a
    // question nobody asked.
    if let Some(t) = &touched {
        for line in touched_lines(&p, t) {
            println!("{line}");
        }
    }
    say_swept(&p, swept.as_ref(), crossed.is_some() && args.has("keep"), dry);
    // Beside the line naming what may start, because it is about those same
    // members: a hand raised on one of them reaches this list's seat, and with
    // nobody in it, the project chain each member happens to sit in. Referencing
    // a task across a project boundary rather than moving it — `wsp-088` d1 —
    // only has its benefit once the list has a seat; without one it has the cost
    // of moving and none of the gain, and it looks like it works.
    //
    // Said at every barrier and not only at the start, because a barrier is
    // where the next group's members are named as startable and that is what
    // makes new hands possible. It stops the moment somebody takes the seat.
    //
    // **Not a refusal, and `go` does not take the seat.** A list may legitimately
    // be run by somebody who has not taken it, and taking one stands the
    // workspace down from whatever it held before — a consequence nobody typing
    // `go` asked for.
    match &list_seat {
        SeatOn::Held => {}
        _ if closes => {}
        rest => {
            // `wsp-202`: a list wsp runs is seated by the daemon's next tick, as
            // a post nobody has filled, and until then what it is told waits on
            // its own scope. The project chain is a list run by hand's answer.
            // Not where somebody stood it down, or where it is held from another
            // machine: the reconciler leaves both alone, and so must the sentence.
            let stood = crate::governors::stood_at(&store.governors(), &w.id).is_some();
            let until = match (w.runs_itself(), rest) {
                (true, SeatOn::Nobody) if !stood => "wsp seats its own governor on the daemon's next tick".to_string(),
                (true, _) => format!("nothing is seated for it · wsp govern {} --take", w.id),
                (false, _) => format!("hands raised on its members reach their projects' seats · wsp govern {} --take", w.id),
            };
            println!("{}  {}", p.bold("no seat"), p.dim(&until));
            if let SeatOn::Elsewhere(host) = rest {
                println!(
                    "{}  {}",
                    util::pad("", 7),
                    p.dim(&format!("held from {host} — not a machine a hand raised here reaches"))
                );
            }
        }
    }
    // The answer where the pointer used to be: `report` is the same block
    // `next` draws — ready ids, waiting members, the barrier if the far side of
    // this barrier is already another one — and `gone` is left out because the
    // lines above already said it, and `touched` because it did too. A dry run
    // keeps the pointer, since nothing moved to report.
    match &ahead {
        // Nothing left is what the pass is closing, and said above.
        Some(_) if closes => {}
        Some((pos, st)) => report(store, &w, pos, st, &[], seat, None),
        None => println!("{}", p.dim(&format!("{}  what may start now", how("next", &w, seat)))),
    }
    0
}

/// A task is in one *running* worklist and in as many plans as anybody cares to
/// write.
///
/// Checked here because this is where somebody can act on it — the moment a
/// list starts, and every barrier after it, since a group ahead of the work can
/// be edited between two of them. What it protects is the routing step in front
/// of `crate::governors::seat_for`, which has to have one answer: a hand raised at 3am
/// must reach whoever is running the list this task is in tonight, and two
/// running lists holding it is a question with no answer.
///
/// **Only members this list has not already passed.** A finished member sitting
/// in a second list is a fact about a plan and not about tonight, and refusing
/// a barrier over it would stop the sweep and the report as well as the naming
/// — a heavy answer to something nothing is going to act on.
fn only_one_running(store: &Store, w: &Worklist, pos: &Position) -> Option<i32> {
    let running = worklist::Running::read(store);
    let done: Vec<&str> = pos.passed.iter().map(|b| b.member.id.as_str()).collect();
    let clash: Vec<String> = w
        .groups()
        .iter()
        .flat_map(|g| g.members.clone())
        .filter(|m| !done.contains(&m.as_str()))
        .filter_map(|m| {
            running.list_of(&m).filter(|l| *l != w.id).map(|l| format!("{m} is in `{l}`"))
        })
        .collect();
    if clash.is_empty() {
        return None;
    }
    eprintln!("wsp: `{}` cannot run — a task runs in one worklist at a time", w.id);
    for line in clash.iter().take(6) {
        eprintln!("     {line}");
    }
    if clash.len() > 6 {
        eprintln!("     …and {} more", clash.len() - 6);
    }
    // `park` and not `hold`: setting one list aside for another is a person's
    // pause, and a hold's way back is `go`, which passes whatever barrier the
    // held list was standing at. `wsp-173`.
    eprintln!("     take them out of one of the two, or park the other — wsp worklist park <slug> \"why\"");
    Some(1)
}

/// Whether anybody answers for this list, read from this machine.
enum SeatOn {
    /// Somebody is in it, here.
    Held,
    /// No record at all, or a post standing empty.
    Nobody,
    /// Filled from another machine, carried so the line can say which rather
    /// than claim the list has never had a seat.
    Elsewhere(String),
}

/// The first step of [`crate::governors::seat_for`]'s walk, asked of the list
/// rather than of a task: a member's raised hand tries its list's seat and
/// falls through to the member's own project chain when nobody is in it.
///
/// Read through [`crate::cmd_govern::slots`] so this answer and routing's are
/// one answer. A record filled from another host is a seat nothing raised here
/// can reach, and `seat_of` already reads it as absent rather than as
/// somewhere — this must agree with it or the line would promise a seat that
/// no hand arrives at.
fn seat_on(store: &Store, w: &Worklist) -> SeatOn {
    let slot = crate::governors::slots(&store.governors()).into_iter().find(|s| s.scope == w.id);
    match slot {
        Some(s) if s.filled() => SeatOn::Held,
        Some(s) if s.elsewhere() => SeatOn::Elsewhere(s.host),
        _ => SeatOn::Nobody,
    }
}

/// What the group behind the barrier put on the trunk: the same-file report,
/// then one line naming what each member landed.
///
/// **One shape, two verbs.** [`go`] prints it once the barrier is behind it;
/// `next` prints it while the barrier stands shut — see
/// [`barrier_evidence`] for why both moments read it and why nowhere else
/// does. The lines are built rather than printed so a test can assert on
/// exactly what either verb says, which is the same split [`verdict_lines`]
/// and [`behind_lines`] make.
///
/// Silence is the answer nearly every time and it is the answer worth having:
/// the composition rule held. It says so in one line rather than printing
/// nothing, because "no output" is exactly the absence the `batch` could not
/// act on.
fn touched_lines(p: &Paint, t: &worklist::Touched) -> Vec<String> {
    let mut out = Vec::new();
    let o = &t.overlap;
    if o.shared.is_empty() && o.unread.is_empty() {
        out.push(p.dim("same file  none — no two members touched one file"));
    } else {
        for (file, who) in &o.shared {
            out.push(format!("{}  {}  {}", p.bold("same file"), file, p.dim(&who.join(" "))));
        }
        // The honest half. A member nobody could place contributes no overlaps,
        // so leaving it out would turn "we could not look" into "we looked and
        // it was clean" — the absence-as-evidence this report exists to replace.
        if !o.unread.is_empty() {
            out.push(format!(
                "{}  {}",
                p.dim(&util::pad("", 9)),
                p.dim(&format!("{} could not be read back off the trunk", o.unread.join(" ")))
            ));
        }
    }
    // One line, the commit shortened for reading, because this is a receipt and
    // not the record: the full hashes are on the group, where they are kept.
    // `@?` is a member nobody could place, said in kind rather than left out;
    // a member that landed no commit by its own account says that (`wsp-777`).
    let said: Vec<String> = t
        .landed
        .iter()
        .map(|e| {
            if e.no_commit {
                return format!("{} no commit", e.member);
            }
            let at: String =
                e.commit.as_deref().map(|c| c.chars().take(7).collect()).unwrap_or_else(|| "?".into());
            format!("{}@{} {}", e.member, at, e.files.len())
        })
        .collect();
    out.push(format!("{}  {}", p.bold("landed"), p.dim(&said.join(" · "))));
    out
}

/// The record itself, whole, for a parser.
fn landed_json(landed: &[Landed]) -> serde_json::Value {
    json!(landed
        .iter()
        .map(|e| json!({ "member": e.member, "commit": e.commit, "files": e.files, "no_commit": e.no_commit }))
        .collect::<Vec<_>>())
}

/// What the sweep did, and the one line of it that is an obligation.
fn say_swept(p: &Paint, swept: Option<&worklist::Sweep>, kept: bool, dry: bool) {
    if kept {
        // `--keep` from the other side: it is a deferral, and saying so here is
        // the same honesty `earlier` owes at the barrier that finally takes
        // them. Somebody who keeps a tree to go and look at it should know how
        // long they have.
        println!("{}", p.dim("kept — no trees swept · the next barrier takes them, --keep defers"));
        return;
    }
    let Some(s) = swept else { return };
    if s.swept.removed.is_empty() && s.swept.kept.is_empty() {
        return;
    }
    let what = if dry { "would sweep" } else { "swept" };
    // **The obligation.** `earlier` names the trees an earlier `--keep` spared,
    // and it has to arrive where the decision is being made: somebody who kept
    // a tree in order to go and look at it would otherwise lose it one barrier
    // later without being told, which is the failure `--keep` exists to
    // prevent, delayed by one group.
    let n = s.swept.removed.len();
    let trees = if n == 1 { "tree" } else { "trees" };
    match s.earlier.len() {
        0 => println!("{} {n} {trees}", p.dim(what)),
        earlier => {
            println!("{} {n} {trees}, {earlier} of them from groups passed earlier", p.dim(what));
            println!("      {}", p.dim(&format!("{} — an earlier --keep spared these", s.earlier.join("  "))));
        }
    }
    if !s.swept.branches.is_empty() {
        println!(
            "      {}",
            p.dim(&format!("{} — the branch outlived the tree, it holds commits the trunk has not", s.swept.branches.join("  ")))
        );
    }
    for (task, why) in &s.swept.kept {
        println!("{}  {}  {}", p.dim("kept"), task, p.dim(why));
    }
}

// ---- hold -------------------------------------------------------------

/// `wsp worklist hold [<slug>] "why"` — start nothing more.
///
/// **It means exactly that and nothing stronger.** Agents already running are
/// left to finish: work in flight cannot be unwound, and a verb that pretended
/// otherwise would be promising the one thing in this design that could not be
/// built. So this writes a decision and stops the queue handing out any more
/// work; what is already in a tree lands the way it would have landed.
///
/// The sentence is required. `held` is a state somebody walks up to hours
/// later, and a stop with no reason on it is the notification failure in its
/// purest form — a run that will not go on and nothing anywhere saying why.
pub fn hold(store: &Store, args: &Args) -> i32 {
    hold_by(store, args, None)
}

/// What a hold waits on (`wsp-095`): `--until`, `--on`, `--for`. Read off the
/// list by [`crate::owed`], which lists a held barrier as needing the person
/// only when the time has come, the rows have landed and no check is reading it.
#[derive(Debug, Default, PartialEq)]
pub struct Wait {
    until: Option<String>,
    on: Vec<String>,
    act: Option<String>,
}

impl Wait {
    fn given(&self) -> bool {
        self.until.is_some() || !self.on.is_empty() || self.act.is_some()
    }

    /// Onto a list being held: the whole wait, replacing any before it.
    fn put(self, w: &mut Worklist) {
        w.held_until = self.until;
        w.held_on = self.on;
        w.held_for = self.act;
    }

    fn said(&self) -> String {
        let mut parts = Vec::new();
        if let Some(u) = &self.until {
            parts.push(format!("until {u}"));
        }
        if !self.on.is_empty() {
            parts.push(format!("on {}", self.on.join(" ")));
        }
        if let Some(a) = &self.act {
            parts.push(format!("then for the person: {a}"));
        }
        parts.join(" · ")
    }
}

/// What `--until` reads, named in its refusal.
const UNTIL_FORMS: &str = "2026-11-19T19:37Z, 2026-11-19T19:37:05Z, 2026-11-19T19:37+01:00 (or +0100), \
                           a date 2026-11-19 (its midnight UTC), or 24h / 2d / 90m from now";

/// `--until`: an ISO time, a date, or `<n>m|h|d` from `now`; written as
/// [`util::iso_at`] writes a stamp.
///
/// The ISO forms are read strictly (`wsp-106`): `T` then `HH:MM`, optional
/// `:SS`, then `Z` or an offset `±HH:MM` / `±HHMM`, or a plain date. Anything
/// else — a time with no zone, a stray character — is refused naming the
/// forms, never read as its date's midnight as the lenient [`util::epoch_of`]
/// did with `2026-11-19T19:37Z`.
fn until_of(said: &str, now: i64) -> Result<String, String> {
    let t = said.trim();
    let rel = t.char_indices().last().and_then(|(i, unit)| {
        let n: i64 = t[..i].trim().parse().ok().filter(|n| *n > 0)?;
        let per = match unit {
            'm' => 60,
            'h' => 3_600,
            'd' => 86_400,
            _ => return None,
        };
        Some(now + n * per)
    });
    rel.or_else(|| iso_instant(t))
        .map(util::iso_at)
        .ok_or_else(|| format!("--until `{t}` is not a time: give {UNTIL_FORMS}"))
}

/// An ISO 8601 instant in epoch seconds, or `None` for anything not exactly
/// one of the forms [`until_of`] names.
fn iso_instant(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    let digits = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = t.get(r)?;
        s.bytes().all(|c| c.is_ascii_digit()).then(|| s.parse().ok())?
    };
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, mo, d) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let (hh, mm, ss, zone) = if b.len() == 10 {
        (0, 0, 0, 0)
    } else {
        if !matches!(b[10], b'T' | b't') || b.len() < 17 || b[13] != b':' {
            return None;
        }
        let (hh, mm) = (digits(11..13)?, digits(14..16)?);
        let (ss, rest) = if b[16] == b':' { (digits(17..19)?, t.get(19..)?) } else { (0, &t[16..]) };
        let zone = match rest.as_bytes() {
            [b'Z' | b'z'] => 0,
            [sign @ (b'+' | b'-'), ..] => {
                let off = &rest[1..];
                // `get`, never `[..]`: a byte count is no char boundary, and
                // `+1é1` must be refused, not panic (wsp-106 verification).
                let (oh, om) = match off.len() {
                    5 if off.as_bytes()[2] == b':' => (off.get(0..2)?, off.get(3..5)?),
                    4 => (off.get(0..2)?, off.get(2..4)?),
                    _ => return None,
                };
                let num = |s: &str| s.bytes().all(|c| c.is_ascii_digit()).then(|| s.parse::<i64>().ok())?;
                let (oh, om) = (num(oh)?, num(om)?);
                if oh > 23 || om > 59 {
                    return None;
                }
                let secs = oh * 3_600 + om * 60;
                if *sign == b'+' { secs } else { -secs }
            }
            _ => return None,
        };
        (hh, mm, ss, zone)
    };
    if !(1..=12).contains(&mo) || d < 1 || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    let wall = util::epoch_of(&format!("{y:04}-{mo:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z"));
    // A day past its month's end (2026-02-30) rolls into the next month: refuse it.
    if util::iso_at(wall).get(..10) != t.get(..10) {
        return None;
    }
    Some(wall - zone).filter(|e| *e > 0)
}

pub fn hold_wait(args: &Args, now: i64) -> Result<Wait, String> {
    let until = match args.get("until").filter(|u| u != "true") {
        Some(u) => Some(until_of(&u, now)?),
        None if args.has("until") => return Err("--until needs a time".into()),
        None => None,
    };
    let on: Vec<String> = args.all("on").into_iter().flat_map(|s| s.split_whitespace().map(str::to_string).collect::<Vec<_>>()).filter(|s| s != "true").collect();
    if args.has("on") && on.is_empty() {
        return Err("--on needs the rows the hold waits on".into());
    }
    let act = args.get("for").map(|a| a.trim().to_string()).filter(|a| !a.is_empty() && a != "true");
    if args.has("for") && act.is_none() {
        return Err("--for needs the person's act, in words".into());
    }
    Ok(Wait { until, on, act })
}

/// A held list given a new wait and no new hold: the wait replaces the one
/// before it, and the log says so.
fn rewait(store: &Store, w: &mut Worklist, wait: Wait) -> i32 {
    let said = wait.said();
    wait.put(w);
    w.log(&format!("hold waits {said}"));
    let groups = w.groups();
    let msg = format!("hold {} waits", w.id);
    let code = save(store, w, &groups, "hold", &msg);
    if code != 0 {
        return code;
    }
    store.log_event("worklist-hold-waits", json!({ "id": w.id, "until": w.held_until, "on": w.held_on, "for": w.held_for }));
    println!("{} {} {said}", w.id, Paint::new().dim("held, and waits"));
    0
}

/// Rows a hold's reason names that stand on no list and were filed at this
/// barrier: made after its check opened, or sub-tasks of a member. `wsp-530`.
///
/// **A reason is prose, and nothing reads prose.** The check on pieces' group 5
/// filed a fix and held with "wsp-527 has to land first": the row stood on no
/// list, so nothing started or verified it and the barrier could never be
/// checked again. The verb that makes a fix part of the held group is
/// `followup --blocking`.
fn unattached_named(store: &Store, w: &Worklist, at: usize, said: &str) -> Vec<String> {
    let groups = w.groups();
    let Some(g) = groups.get(at - 1) else { return Vec::new() };
    let opened = g.checks.last().map(|c| c.at.clone());
    let on_list: Vec<&String> = groups.iter().flat_map(|g| g.members.iter()).collect();
    let words: Vec<&str> = said
        .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))
        .filter(|t| !t.is_empty())
        .collect();
    let mut out: Vec<String> = Vec::new();
    for t in store.tasks() {
        if !words.contains(&t.id.as_str()) || on_list.contains(&&t.id) || out.contains(&t.id) {
            continue;
        }
        if matches!(t.status(), crate::model::Status::Done) {
            continue;
        }
        let since = opened.as_ref().is_some_and(|o| t.created.as_str() >= o.as_str());
        // Under a member, or found while doing one (`wsp-345`).
        let sub = t.parent.as_ref().or(t.found_by.as_ref()).is_some_and(|p| on_list.contains(&p));
        if since || sub {
            out.push(t.id.clone());
        }
    }
    out
}

/// Whether the caller is somebody who may edit a *held* group: a person at a
/// shell or the primary, and not a seat on a row or a barrier check. `here` is
/// [`rows_here`] and the seat itself. `wsp-530`.
fn may_edit_held(store: &Store, here: &[String]) -> bool {
    here.iter().all(|h| store.task(h).is_none() && crate::barrier::seat_of(store, h).is_none())
}

/// [`hold`] with the caller's rows given, which makes "from a check seat"
/// testable without one.
pub fn hold_by(store: &Store, args: &Args, here: Option<&[String]>) -> i32 {
    hold_named(store, args, here, None)
}

/// A hold taken for `seat` from the exit or verdict file it wrote: the event
/// names the seat, by its post where it holds one, as [`Caller::here`] would,
/// and not whoever's process ran it (`wsp-1140`).
///
/// [`Caller::here`]: crate::cmd_message::Caller::here
pub(crate) fn hold_for(store: &Store, args: &Args, seat: &str) -> i32 {
    let by = crate::place::governs(&store.governors(), &crate::place::Seat::new(seat)).unwrap_or_else(|| seat.to_string());
    hold_named(store, args, None, Some(&by))
}

/// [`hold`], `by` naming who the hold is where that is not this process.
fn hold_named(store: &Store, args: &Args, here: Option<&[String]>, by: Option<&str>) -> i32 {
    let (mut w, written, seat) = match list_and_words(store, args) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let said = fold(&written);
    // `wsp-095`: what the hold waits on — a time, rows, the person's act.
    let wait = match hold_wait(args, util::epoch_secs()) {
        Ok(v) => v,
        Err(why) => {
            eprintln!("wsp: {why}");
            return 2;
        }
    };
    if w.status() == WorklistStatus::Held && wait.given() && !args.has("dry-run") {
        return rewait(store, &mut w, wait);
    }
    // Given no reason: the verdict the check wrote at the place wsp keeps for it
    // (`wsp-374`), when it opens with `hold` and was written in this run.
    if said.trim().is_empty() {
        if let Some((from_file, written)) = crate::closing::check_args(store, args, "hold", &w) {
            let code = hold_named(store, &from_file, here, by);
            args.heard(&from_file);
            if code == 0 && !args.has("dry-run") {
                crate::closing::note_close(store, &w.id, "hold", written, None);
            }
            return code;
        }
    }
    if said.trim().is_empty() {
        eprintln!("wsp: {} \"why\" — a hold with no reason on it is a run nobody can restart", how("hold", &w, seat));
        eprintln!("     `--from FILE` reads the sentence out of a file and `-` off a stream, where a shell never sees it");
        return 2;
    }
    // From a check's seat the reason runs the check's exit validator: a hold names its cause (`wsp-614`).
    if let Err(code) = crate::cmd_submit::check_seat_words("hold", &written) {
        return code;
    }
    if w.status() == WorklistStatus::Done {
        eprintln!("wsp: `{}` is done — there is nothing left in it to stop", w.id);
        return 1;
    }
    if w.status() == WorklistStatus::Held {
        println!("{} {}", w.id, Paint::new().dim("is already held"));
        return 0;
    }
    // A paused run has no barrier being decided, so there is no "does not
    // pass" to record — and taking it would turn a person's pause into a
    // barrier's hold, whose way back is `go`, the pass. A barrier check still
    // in flight from before the pause is told this and can say so on its row.
    if w.status() == WorklistStatus::Parked {
        eprintln!("wsp: `{}` is parked — no barrier is being decided while it is paused", w.id);
        eprintln!("     {}  first, and the barrier it stands at is owed again", how("resume", &w, seat));
        return 1;
    }

    // `wsp-530`: from the seat checking this barrier, a reason that leans on a
    // row it filed and left off the list is refused.
    if let Some(at) = worklist::position(store, &w, Reading::Landed).at {
        // The seat is looked up only when the reason names such a row.
        let mut loose = unattached_named(store, &w, at, &said);
        if !loose.is_empty() {
            let check = w.groups().get(at - 1).and_then(crate::barrier::running).and_then(|c| c.pane.clone());
            let mine = check.is_some_and(|p| match here {
                Some(h) => h.contains(&p),
                None => {
                    let mut h = rows_here(store);
                    h.extend(crate::place::my_pane());
                    h.contains(&p)
                }
            });
            if !mine {
                loose.clear();
            }
        }
        if !loose.is_empty() {
            eprintln!(
                "wsp: this reason names {}, which {} on no list — a row named only in a hold is started by nothing",
                loose.join(" "),
                if loose.len() == 1 { "stands" } else { "stand" }
            );
            eprintln!(
                "     attach {} to the group with `wsp worklist followup {} {} --blocking --start-now --from FILE --caption \"…\"`, which holds it pending the fix",
                if loose.len() == 1 { "it" } else { "them" },
                w.id,
                loose.join(" ")
            );
            return 1;
        }
    }

    let caption = match crate::caption::required(args, &said, "held") {
        Ok(c) => c,
        Err(code) => return code,
    };
    // Every refusal is above: a dry run ends here, nothing written (`wsp-819`).
    if args.has("dry-run") {
        return 0;
    }

    let pos = worklist::position(store, &w, Reading::Landed);
    let flight = front(store, w.groups().get(pos.at.unwrap_or(1) - 1), &pos.members, &BTreeMap::new());

    w.set_status(WorklistStatus::Held);
    wait.put(&mut w);
    w.log(&with_caption(&format!("{HELD} {}", said.trim()), caption.as_deref()));
    let groups = w.groups();
    let msg = format!("hold {}", w.id);
    let code = save(store, &mut w, &groups, "hold", &msg);
    if code != 0 {
        return code;
    }
    let by = by.map_or_else(|| crate::cmd_message::caller(store), str::to_string);
    store.log_event("worklist-held", json!({ "id": w.id, "why": said, "caption": caption, "by": by }));
    // The check on the barrier the run stands at, if one is open, held it —
    // or was overruled by whoever did. Its seat is ended by the tick.
    if let Some(at) = pos.at {
        crate::cycle::tell_gate_taken(store, &w.id, &groups, at, false, &said);
        crate::barrier::settle(store, &w.id, at, crate::barrier::State::Holds);
    }
    crate::cycle::poke_list(store, &w.id, "hold", None);
    // `wsp-158`: a `hold` stops nothing that is already in flight, and says so
    // above. What it must not leave behind is an agent with nothing left to do —
    // a verifier that has recorded its verdict, or a claimed member or helper
    // whose row is no longer at `doing`. A claimed row still at `doing` and a
    // verifier pass with no verdict are left to finish (`wsp-905`). `wsp
    // release` is refused for a seat, so the honest ending is the whole one, and
    // it is the seat that is told what happened. Not the barrier check: this is
    // usually its turn, and it ends at `review` on a tick (`wsp-209`).
    crate::cycle::end_what_the_run_opened(store, crate::cycle::seats(), &w.id, pos.at, crate::cycle::Closing::Held);

    if args.json() {
        println!(
            "{}",
            json!({
                "worklist": w.id,
                "status": w.status().as_str(),
                "why": said,
                "caption": caption,
                "in_flight": flight.waiting.iter().map(|(s, _)| s.id.clone()).collect::<Vec<_>>(),
            })
        );
        return 0;
    }
    let p = Paint::new();
    println!("{} {}", p.bold(&w.id), p.dim("held — nothing more starts"));
    match flight.waiting.len() {
        0 => {}
        n => {
            // Said out loud rather than assumed: somebody who holds a run
            // expects it to stop, and what is in a tree is going to land anyway.
            println!(
                "{}",
                p.dim(&format!("{n} still in flight and left to finish — work in flight cannot be unwound"))
            );
            for (s, note) in &flight.waiting {
                println!("  {}  {}  {}", s.id, util::pad(s.settlement.word(), 7), p.dim(note));
            }
        }
    }
    println!("{}", p.dim(&format!("{} \"…\"  starts it again", how("go", &w, seat))));
    0
}

// ---- followup ---------------------------------------------------------

/// What `next` says of a held list whose reason names rows no list holds.
fn unattached_lines(store: &Store, w: &Worklist, pos: &Position, prose: &str) -> Vec<String> {
    let Some(at) = pos.at else { return Vec::new() };
    unattached_named(store, w, at, prose)
        .into_iter()
        .map(|r| {
            format!(
                "  the hold names {r}, which no list holds — attach it with `wsp worklist followup {} {r} --blocking --from FILE --caption \"…\"` or `wsp worklist add {} {r} --group {at}`",
                w.id, w.id
            )
        })
        .collect()
}

/// The mark a follow-up is logged under, and the one [`followups`] reads back.
const FOLLOWUP: &str = "follow-up by";
/// The mark a refused round is logged under. A different word on purpose:
/// [`followups`] must not read rows that went to the governor as rows the run
/// took.
const FOLLOWUP_REFUSED: &str = "follow-ups refused to";
/// How many rows one call may attach.
const FOLLOWUP_MAX: usize = 4;

/// `wsp worklist followup <slug> <task>… --blocking|--next --from FILE` — a
/// barrier check's verdict, with a short tail of rows attached to the run.
/// `wsp-210`.
///
/// **Why the barrier may extend its own run.** wsp-149's acceptance run turned
/// up small fixes, and they needed a third worklist to get worked on. Running
/// `wsp-process`, then `wsp-unattended`, then `wsp-acceptance-fixes` was one run
/// with a tail, and the agent that found the tail was the barrier check. It
/// could only write it into a verdict for a governor to compose by hand.
///
/// It files nothing. The rows already exist (`wsp add --from <member>`). This attaches
/// them and records the verdict, in one of two senses:
///
/// - **`--blocking`: "holds, pending follow-ups".** The group's own done-when is
///   not met. The rows join the group being run. This is the one exception to
///   the write-ahead-only window, and it is sanctioned because the barrier is
///   the reader the window protects. wsp spawns and verifies them like any
///   member. The check reviews its row, and a fresh check opens once they land.
///   The list stays `running`: a `hold` would stop the spawns the follow-ups
///   need.
/// - **`--next`: "passes, with follow-ups".** The rows join the head of the
///   next planned group (`wsp-1172`), or are a group straight after this one
///   at the last barrier or with `--own-group`. The barrier is then passed
///   through [`go_with`], so the pass is the ordinary one: the sweep, the
///   rotation, the next group started by the run.
/// - **`--after-plan`: "passes, and the tail is not this group's work"**
///   (`wsp-1173`). A red step that is not the group's own work, such as a test's
///   port race, is queued as a group at the end of the plan, after every
///   planned group, on this group's agent line with a stop built from the
///   rows' done-whens. The barrier is passed as `--next` passes it. Where no
///   group is planned it is the group `--next` makes. A call gives one of the
///   three.
///
/// **The limits keep it a tail and not a second plan.**
///
/// - **One round.** A group that already had follow-ups, either joined
///   (`--blocking`) or as the group itself (`--next`), is refused. Its rows
///   and verdict go to the governor as a decision, and the check still ends
///   with `go` or `hold`. Read off the log by member id, see [`followups`], so
///   renumbering cannot lose it.
/// - **[`FOLLOWUP_MAX`] rows.** Anything larger, or anything needing a design
///   call, is a `wsp ask` to the governor.
/// - **Only the barrier check, during its own barrier.** The caller's seat must
///   hold the open check row of the group being run. A member, a verifier and a
///   person at the CLI hold none. The governor still edits the list with the
///   composing verbs.
/// - **Not a duplicate** (`wsp-565`). A row that an open one, or one landed
///   since this check's tree was cut, already covers — the same failing test, a
///   file the other's diff touched, a close title — is refused with that row
///   named. `--anyway "why"` goes ahead, and the why is logged. See
///   [`crate::duplicate`]. Only `followup` looks: `wsp add` has no barrier
///   check's seat to file from, so it is not a way a check attaches a row.
/// - **Logged**, naming the check row that added them.
pub fn followup(store: &Store, args: &Args) -> i32 {
    let mut here = rows_here(store);
    // And the seat itself, which is what names a check with no row.
    here.extend(crate::place::my_pane());
    followup_by(store, args, &here)
}

/// The rows this process's seat holds: the binding on its pane, and every claim
/// made by the agent sitting there. Two readings because a binding is derived
/// and free to be lost (`store`'s claims doc), while the claim outlives it.
fn rows_here(store: &Store) -> Vec<String> {
    crate::place::my_pane().map(|pane| rows_of(store, &pane)).unwrap_or_default()
}

/// [`rows_here`] for a stated pane.
fn rows_of(store: &Store, pane: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(t) = store.bindings().get(pane).and_then(|b| b.get("task_id")).and_then(|t| t.as_str()) {
        out.push(t.to_string());
    }
    if let Some(agent) = store.agent_in_seat(pane) {
        out.extend(
            store
                .claims()
                .into_iter()
                .filter(|(_, c)| c.get("agent_id").and_then(|a| a.as_str()) == Some(agent.as_str()))
                .map(|(id, _)| id),
        );
    }
    out
}

/// [`followup`] with the caller's rows given, which is what makes the "only
/// the barrier check" rule testable without a seat.
pub fn followup_by(store: &Store, args: &Args, here: &[String]) -> i32 {
    const USAGE: &str = "usage: wsp worklist followup <slug> <task>… --blocking [--start-now]|--next [--own-group]|--after-plan --from FILE [--anyway \"why\"]   (`--from -` reads stdin)";
    let Some(needle) = args.rest.get(1).cloned() else {
        eprintln!("{USAGE}");
        return 2;
    };
    // Three placements, and a call gives one: `--next` and `--after-plan` are
    // both a pass, `--blocking` is a hold.
    let blocking = match (args.has("blocking"), args.has("next"), args.has("after-plan")) {
        (true, false, false) => true,
        (false, true, false) | (false, false, true) => false,
        _ => {
            eprintln!("{USAGE}");
            eprintln!("       --blocking: the group holds until they land · --next: it passes, and they join the next planned group (--own-group: a group of their own) · --after-plan: it passes, and they are a group at the end of the plan (a red step that is not this group's work)");
            return 2;
        }
    };
    if args.has("own-group") && (blocking || args.has("after-plan")) {
        eprintln!("wsp: --own-group goes with --next: --blocking joins the group being run, and --after-plan is a group at the end of the plan already");
        return 2;
    }
    let w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let typed: Vec<String> = args.rest.iter().skip(2).cloned().collect();
    if typed.is_empty() {
        eprintln!("{USAGE}");
        return 2;
    }

    // Who is asking, first: whatever else is wrong with the call, a caller
    // who is not this barrier's check is told that, and nothing about how a
    // check would have done it.
    let pos = worklist::position(store, &w, Reading::Landed);
    let tasks = store.tasks();
    let at = pos.at.filter(|_| w.status() == WorklistStatus::Running && pos.at_barrier());
    // A check is named by its seat since `wsp-230` — it has no row — and by
    // its row before that. Either is one token in the log's follow-up line.
    let row = at.and_then(|at| {
        tasks
            .iter()
            .filter(|t| crate::cycle::is_barrier(t, &w.id, at))
            .filter(|t| matches!(t.status(), crate::model::Status::Doing | crate::model::Status::Blocked))
            .find(|t| here.contains(&t.id))
            .map(|t| t.id.clone())
            .or_else(|| {
                let g = w.groups().into_iter().nth(at - 1)?;
                crate::barrier::running(&g)?.pane.clone().filter(|p| here.contains(p))
            })
    });
    // `wsp-530`: a person or the primary may attach to a list that is *held*,
    // since no running barrier is waiting on that membership. The caller stands
    // in the check's place on the record.
    let held_at = pos
        .at
        .filter(|_| w.status() == WorklistStatus::Held && blocking && may_edit_held(store, here));
    let (at, row, on_hold) = match (at, row, held_at) {
        (Some(at), Some(row), _) => (at, row, false),
        (_, _, Some(at)) => (at, crate::cmd_message::caller(store), true),
        (at, _, _) => {
            match at {
            Some(at) => eprintln!("wsp: only the agent checking group {at}'s barrier may add follow-ups to `{}`", w.id),
            None => eprintln!("wsp: `{}` is not standing at a barrier being checked, so there is no verdict to attach follow-ups to", w.id),
        }
        eprintln!("     a governor composes the list with `wsp worklist add` and `group`; anybody else files the row with `wsp add --from <row>` and says so");
        return 1;
        }
    };

    if args.has("start-now") && (!blocking || on_hold) {
        eprintln!("wsp: --start-now goes with --blocking at a barrier being checked: --next starts after it already, and a held list starts at `go`");
        return 2;
    }

    if typed.len() > FOLLOWUP_MAX {
        eprintln!("wsp: at most {FOLLOWUP_MAX} follow-ups in one call, and this names {}", typed.len());
        let ask = if store.task(&row).is_some() { row.clone() } else { w.id.clone() };
        eprintln!("     a tail that size, or one that needs a design call, is the governor's: `wsp ask {ask} -`");
        return 2;
    }
    let members = match resolve_members(store, &typed) {
        Ok(m) => m,
        Err(code) => return code,
    };
    // The barrier runs the full suite once per group, so a follow-up does not
    // ask its member for it (`wsp-538`): it names the failing test and the
    // scoped check. A person may still write such a row, but not file it here.
    for m in &members {
        let Some(t) = tasks.iter().find(|t| &t.id == m) else { continue };
        let asks = [t.section("Overview"), t.section("Checks")].into_iter().flatten().find_map(|s| crate::throttle::asks_full_suite(&s));
        if let Some(found) = asks {
            eprintln!("{m}: {}", crate::throttle::full_suite_ask_refusal(&found));
            return 1;
        }
    }
    let groups = w.groups();
    if let Some(code) = already_in(&groups, &members, &w.id) {
        return code;
    }
    // Rows wsp can start: `todo` and nobody's. A row somebody is already on
    // would sit in the group with nothing spawning it, and the barrier behind
    // it would wait on whoever that is.
    let claims = store.claims();
    let running = worklist::Running::read(store);
    for m in &members {
        let t = tasks.iter().find(|t| &t.id == m);
        let status = t.map(|t| t.status());
        if status != Some(crate::model::Status::Todo) || claims.contains_key(m) {
            let word = t.map(|t| t.status().as_str().to_string()).unwrap_or_default();
            eprintln!("wsp: {m} is {word}{} — a follow-up is a row wsp starts, so it has to be todo and unclaimed", if claims.contains_key(m) { " and claimed" } else { "" });
            return 1;
        }
        if let Some(other) = running.list_of(m).filter(|l| *l != w.id) {
            eprintln!("wsp: {m} is already in `{other}`, which is running — a task is in one running list");
            return 1;
        }
    }

    // `wsp-565`: a row that an open one, or one landed since this check's tree
    // was cut, already covers is somebody's — `wsp-531` re-did `wsp-527`'s fix
    // for 28 minutes of the list's wall. Refused unless `--anyway "why"`.
    let anyway = match duplicates_of(store, &w, at, &row, &members, &tasks, args) {
        Ok(a) => a,
        Err(code) => return code,
    };

    let verdict = match words(args, args.rest.len()) {
        Ok(v) if !v.trim().is_empty() => v,
        Ok(_) => {
            eprintln!("wsp: a follow-up records this barrier's verdict — `--from FILE`, or `--from -` for stdin");
            return 2;
        }
        Err(code) => return code,
    };
    // Its word is the one the barrier will read as: `passed` for `--next`,
    // which is a pass, and `held` for `--blocking`, which is not yet.
    let caption = match crate::caption::required(args, &verdict, if blocking { "held" } else { "passed" }) {
        Ok(c) => c.unwrap_or_default(),
        Err(code) => return code,
    };

    // One round. Refused, but not dropped: the check found work, and what it
    // found reaches the governor as a decision.
    let g = &groups[at - 1];
    if !on_hold {
        if let Some(prior) = spent_by(&w, &g.members) {
            return refuse_round(store, w, at, &row, &prior, &members, &verdict);
        }
    }

    let said = Said { verdict: &verdict, caption: &caption };
    let list = w.id.clone();
    let code = if on_hold {
        followup_held(store, args, &w.id, at, &row, &members, said)
    } else if blocking {
        followup_blocking(store, args, &w.id, at, &row, &members, said)
    } else {
        followup_next(store, args, &w.id, at, &row, &members, said)
    };
    if let (0, Some(line)) = (code, anyway) {
        log_anyway(store, &list, &row, &line);
    }
    code
}

/// `wsp-565`: the rows each of `members` duplicates, refused with the rows
/// named unless `--anyway "why"`; then the line to log, naming what was
/// overridden. `Ok(None)` is nothing found.
fn duplicates_of(store: &Store, w: &Worklist, at: usize, row: &str, members: &[String], tasks: &[crate::model::Task], args: &Args) -> Result<Option<String>, i32> {
    // The tree this check read, and the rows it is itself an answer to.
    let since = w.groups().get(at - 1).and_then(crate::barrier::running).map(|c| c.at.clone());
    let mut skip: Vec<String> = vec![row.to_string()];
    skip.extend(members.iter().cloned());
    let mut found: Vec<(String, crate::duplicate::Found)> = Vec::new();
    for m in members {
        let Some(t) = tasks.iter().find(|t| &t.id == m) else { continue };
        let mut skip = skip.clone();
        skip.extend(t.parent.clone());
        skip.extend(t.found_by.clone());
        for f in crate::duplicate::of(store, t, tasks, since.as_deref(), &skip) {
            found.push((m.clone(), f));
        }
    }
    if found.is_empty() {
        return Ok(None);
    }
    let named: Vec<String> = found.iter().map(|(m, f)| format!("{m} ~ {}", f.line())).collect();
    match args.get("anyway").filter(|a| a != "true" && !a.trim().is_empty()) {
        Some(why) => Ok(Some(format!("anyway: {} · {}", named.join("; "), why.split_whitespace().collect::<Vec<_>>().join(" ")))),
        None => {
            eprintln!("wsp: a follow-up already covered by a row in flight, or landed since this check's tree was cut:");
            for n in &named {
                eprintln!("     {n}");
            }
            eprintln!("     let that row finish, or `--anyway \"why\"` if this is a different piece of work (it is logged)");
            Err(1)
        }
    }
}

/// The `--anyway` line, in the list's log, after the follow-up went through.
fn log_anyway(store: &Store, list: &str, row: &str, line: &str) {
    let saved = store.locked(|| -> Result<(), i32> {
        let mut fresh = store.worklist(list).ok_or(1)?;
        crate::log::note_to_list(store, &mut fresh, &format!("{FOLLOWUP} {row}: {line}")).map_err(|_| 1)
    });
    if saved.is_ok() {
        store.git_commit(&format!("wsp: worklist {list} follow-up by {row} went ahead of a duplicate"));
    }
}

/// A follow-up's verdict and its caption, which travel together.
#[derive(Clone, Copy)]
struct Said<'a> {
    verdict: &'a str,
    caption: &'a str,
}

/// A person's or the primary's `followup --blocking` on a list that is held:
/// the rows join the group it is held at, on the record, and nothing else
/// moves — the list stays held until `go`. `wsp-530`.
fn followup_held(store: &Store, args: &Args, id: &str, at: usize, who: &str, members: &[String], said: Said) -> i32 {
    let verdict = said.verdict;
    let outcome = store.locked(|| -> Result<Worklist, i32> {
        let mut w = store.worklist(id).ok_or(1)?;
        if w.status() != WorklistStatus::Held {
            eprintln!("wsp: `{}` was started again while this was being read — nothing was attached", w.id);
            return Err(1);
        }
        let mut groups = w.groups();
        if let Some(code) = already_in(&groups, members, &w.id) {
            return Err(code);
        }
        groups[at - 1].members.extend(members.iter().cloned());
        if let Some(code) = refuse_edges(store, &w, &groups) {
            return Err(code);
        }
        w.log(&with_caption(
            &format!(
                "attached to held group {at} · {} · by {who} · the list is held, and no running barrier is waiting on its membership · {verdict}",
                members.join(" ")
            ),
            Some(said.caption),
        ));
        w.set_groups(&groups);
        if let Err(e) = store.save_worklist(&w) {
            eprintln!("wsp: write failed: {e}");
            return Err(1);
        }
        Ok(w)
    });
    let w = match outcome {
        Ok(w) => w,
        Err(code) => return code,
    };
    store.log_event(
        "worklist-followup",
        json!({ "id": w.id, "by": who, "blocking": true, "held": true, "members": members, "verdict": verdict, "caption": said.caption }),
    );
    store.git_commit(&format!("wsp: worklist {} group {at} (held) takes {}", w.id, members.join(" ")));
    crate::cycle::poke_list(store, &w.id, "followup", None);
    if args.json() {
        println!("{}", worklist_json(store, &w));
        return 0;
    }
    let p = Paint::new();
    println!("{} {}", p.bold(&w.id), p.dim(&format!("held group {at} takes {}", members.join(" "))));
    println!("  {}", p.dim(&format!("{} \"…\"  starts the list again, and wsp runs them", how("go", &w, false))));
    0
}

/// The rows join the group being run, and the barrier is checked again once
/// they land. They start at once only with `--start-now`; without it the list
/// is held, and they wait for a `go` (`wsp-979`).
fn followup_blocking(store: &Store, args: &Args, id: &str, at: usize, row: &str, members: &[String], said: Said) -> i32 {
    let verdict = said.verdict;
    let start_now = args.has("start-now");
    // What the hold says, in the list's log and in its event.
    let why = format!("follow-ups {} wait for a go · {}", members.join(" "), verdict.split_whitespace().collect::<Vec<_>>().join(" "));
    // Under the lock, re-read: a `go` from elsewhere, or a second call by
    // this check, may have moved the list since it was first read.
    let outcome = store.locked(|| -> Result<Worklist, i32> {
        let mut w = store.worklist(id).ok_or(1)?;
        let mut groups = w.groups();
        if let Some(code) = still_this_barrier(store, &w, &groups, at, row) {
            return Err(code);
        }
        if let Some(code) = already_in(&groups, members, &w.id) {
            return Err(code);
        }
        groups[at - 1].members.extend(members.iter().cloned());
        if let Some(code) = refuse_edges(store, &w, &groups) {
            return Err(code);
        }
        w.log(&with_caption(
            &format!("{FOLLOWUP} {row} holds: {} · join group {at} · {verdict}", members.join(" ")),
            Some(said.caption),
        ));
        if !start_now {
            w.set_status(WorklistStatus::Held);
            w.log(&with_caption(&format!("{HELD} {why}"), Some(said.caption)));
        }
        w.set_groups(&groups);
        if let Err(e) = store.save_worklist(&w) {
            eprintln!("wsp: write failed: {e}");
            return Err(1);
        }
        Ok(w)
    });
    let w = match outcome {
        Ok(w) => w,
        Err(code) => return code,
    };
    store.log_event(
        "worklist-followup",
        json!({ "id": w.id, "by": row, "blocking": true, "held": !start_now, "members": members, "verdict": verdict, "caption": said.caption }),
    );
    // The hold is one `holds_of` books, named as `hold`'s own is (`wsp-1156`).
    if !start_now {
        store.log_event("worklist-held", json!({ "id": w.id, "why": why, "caption": said.caption, "by": crate::cmd_message::caller(store) }));
    }
    store.git_commit(&format!("wsp: worklist {} group {at} holds pending follow-ups {}", w.id, members.join(" ")));
    crate::cycle::tell(
        store,
        &w,
        &format!(
            "Group {at}'s barrier in the {list} run holds, pending follow-ups: {ids}. {row} added them to the \
             group, and {then} Its verdict: {v}",
            list = w.id,
            ids = members.join(" "),
            then = match start_now {
                true => "wsp starts and verifies them, then checks the barrier again once they land.".to_string(),
                false => format!(
                    "the list is held: nothing starts them until `wsp worklist go {} \"…\"` (`wsp worklist rm` drops one first).",
                    w.id
                ),
            },
            v = util::truncate(verdict, 400),
        ),
    );
    if !(start_now && park_if_untrusted(store, &w)) {
        crate::cycle::poke_list(store, &w.id, "followup", None);
    }
    // A fresh check reads the group once the follow-ups land, so this one has
    // said all it will. `wsp-230`.
    crate::barrier::settle(store, &w.id, at, crate::barrier::State::Blocking);
    let ending = crate::cycle::end_checks_when_idle(store, &w.id, at);

    if args.json() {
        println!("{}", worklist_json(store, &w));
        return 0;
    }
    let p = Paint::new();
    println!("{} {}", p.bold(&w.id), p.dim(&format!("group {at} holds, pending follow-ups {}", members.join(" "))));
    println!(
        "  {}",
        p.dim(&format!(
            "{}, and a fresh check reads the group once they land — finish with `wsp submit {row}`",
            if start_now { "wsp starts and verifies them" } else { "the list is held and they wait for a `go`" }
        ))
    );
    if !ending.is_empty() {
        println!("  {}", p.dim(&ending_line(&ending)));
    }
    0
}

/// What a settling verb says about the checks it arranged the ending of —
/// the caller's own, nearly always, so it is told its pane is not left open.
fn ending_line(ids: &[String]) -> String {
    format!("ending {} once its turn is over: wsp ends the agent and its tree", ids.join(" "))
}

/// The rows join the head of the next planned group, and the barrier is
/// passed. Where no group is planned after this barrier, or with `--own-group`,
/// they become a group of their own straight after it.
///
/// **Why they join** (`wsp-1172`, the person's pick on `wsp-1170`): a group of
/// their own costs a group's whole round — spawn, verifier, barrier check — and
/// `wsp-1131` as one cost the `wsp-fixes-4` list 1053 s where in group 4 it
/// would have cost about 140 s. Joined, they share that group's work, verifier
/// and barrier, and the group's stop gains each row's done-when. **`--own-group`**
/// is for a check that knows a planned group depends on the tail: the rows then
/// run, and are read, before it, as they always did.
///
/// The one round is read off the log by member id ([`spent_by`]), so a joined
/// group has spent it exactly as a group made of the rows has.
fn followup_next(store: &Store, args: &Args, id: &str, at: usize, row: &str, members: &[String], said: Said) -> i32 {
    let verdict = said.verdict;
    let own_group = args.has("own-group");
    let after_plan = args.has("after-plan");
    let stop = followup_stop(store, row, at, members);
    let outcome = store.locked(|| -> Result<(Worklist, bool, usize), i32> {
        let mut w = store.worklist(id).ok_or(1)?;
        let mut groups = w.groups();
        if let Some(code) = still_this_barrier(store, &w, &groups, at, row) {
            return Err(code);
        }
        if let Some(code) = already_in(&groups, members, &w.id) {
            return Err(code);
        }
        // Straight after, never at the end: a tail found at barrier 2 is
        // about group 2's work, and a planned group 3 may depend on it.
        let planned = groups.len() - at;
        let joins = planned > 0 && !own_group && !after_plan;
        let mut number = at + 1;
        let line = if joins {
            // At the head, so they start first among the group's members. The
            // group keeps its agent line and its barrier; where it has a stop,
            // that stop now also reads each row against its done-when.
            let next = &mut groups[at];
            let mut joined = members.to_vec();
            joined.append(&mut next.members);
            next.members = joined;
            if !next.stop.trim().is_empty() {
                next.stop = format!("{}\n\n{stop}", next.stop.trim_end());
            }
            format!("{FOLLOWUP} {row} passes: {} · join group {}, the head of {planned} planned", members.join(" "), at + 1)
        } else {
            let agent = groups[at - 1].agent.clone();
            // After the plan, past every planned group; otherwise straight
            // after this one. With none planned the two are the same place.
            let place = if after_plan { groups.len() } else { at };
            groups.insert(place, Group { members: members.to_vec(), agent, stop: stop.clone(), ..Group::default() });
            number = place + 1;
            if after_plan && planned > 0 {
                format!("{FOLLOWUP} {row} passes: {} · queued after the plan, group {} (new)", members.join(" "), place + 1)
            } else {
                let why = match planned {
                    0 => "the last barrier".to_string(),
                    n => format!("--own-group, ahead of {n} planned"),
                };
                format!("{FOLLOWUP} {row} passes: {} · group {} (new), {why}", members.join(" "), place + 1)
            }
        };
        if let Some(code) = refuse_edges(store, &w, &groups) {
            return Err(code);
        }
        w.log(&line);
        w.set_groups(&groups);
        if let Err(e) = store.save_worklist(&w) {
            eprintln!("wsp: write failed: {e}");
            return Err(1);
        }
        Ok((w, joins, number))
    });
    let (w, joined, number) = match outcome {
        Ok(o) => o,
        Err(code) => return code,
    };
    store.log_event(
        "worklist-followup",
        json!({ "id": w.id, "by": row, "blocking": false, "members": members, "verdict": verdict, "caption": said.caption, "joined": joined }),
    );
    let place = if joined { "join" } else { "are" };
    store.git_commit(&format!("wsp: worklist {} follow-ups {} {place} group {}", w.id, members.join(" "), number));

    // The pass is `go`'s own, so it is the ordinary one in every respect, and
    // the verdict on the group says the follow-ups were part of it.
    let as_group = if joined { "joining group" } else { "as group" };
    let passed = format!("passes, with follow-ups {} {as_group} {} — {verdict}", members.join(" "), number);
    let code = go_with(store, args, w.clone(), passed, false, crate::barrier::State::Next, Some(said.caption.to_string()));
    if code != 0 {
        eprintln!(
            "wsp: {} {place} group {} of `{}`, but its barrier was not passed — `wsp worklist go {} --from FILE` passes it",
            members.join(" "),
            number,
            w.id,
            w.id
        );
    }
    code
}

/// The check open on group `at`'s barrier, named for a sentence: a Barrier row
/// filed before `wsp-230` that has not settled, or the open entry on the group.
fn open_check(store: &Store, w: &Worklist, at: usize) -> Option<String> {
    let row = store.tasks().into_iter().find(|t| {
        crate::cycle::is_barrier(t, &w.id, at) && !matches!(t.status(), crate::model::Status::Review | crate::model::Status::Done)
    });
    if let Some(b) = row {
        return Some(format!("{} ({})", b.id, b.status().as_str()));
    }
    let g = w.groups().into_iter().nth(at - 1)?;
    let c = crate::barrier::running(&g)?;
    Some(match &c.pane {
        Some(p) => format!("the check in {p}"),
        None => "a check still starting".to_string(),
    })
}

/// Whether the barrier a check is answering is still the one in front: its
/// row open, and no verdict on the group. Asked inside the lock.
fn still_this_barrier(store: &Store, w: &Worklist, groups: &[Group], at: usize, row: &str) -> Option<i32> {
    let open = store
        .find_task(row)
        .is_some_and(|t| matches!(t.status(), crate::model::Status::Doing | crate::model::Status::Blocked))
        || groups.get(at - 1).and_then(crate::barrier::running).is_some_and(|c| c.pane.as_deref() == Some(row));
    let unpassed = groups.get(at - 1).is_some_and(|g| g.verdict.trim().is_empty());
    if open && unpassed && w.status() == WorklistStatus::Running {
        return None;
    }
    eprintln!("wsp: group {at}'s barrier in `{}` was settled while this was being read — nothing was attached", w.id);
    Some(1)
}

/// A group past its one round: the rows and the verdict go to the governor as
/// a decision, and the list's log says so.
fn refuse_round(store: &Store, w: Worklist, at: usize, row: &str, prior: &str, members: &[String], verdict: &str) -> i32 {
    let tasks = store.tasks();
    let named: Vec<String> = members
        .iter()
        .map(|m| match tasks.iter().find(|t| &t.id == m) {
            Some(t) => format!("{m} ({})", util::truncate(&t.title, 60)),
            None => m.clone(),
        })
        .collect();
    crate::cycle::tell(
        store,
        &w,
        &format!(
            "A decision for you in the {list} run: group {at} has had its one round of follow-ups ({prior} added \
             them), so its barrier check {row} found more and could not attach them: {rows}. Its verdict: {v} \
             Add them to the list yourself (`wsp worklist add {list} …`), or leave them in the backlog. The check \
             still ends with `go` or `hold`.",
            list = w.id,
            rows = named.join(", "),
            v = util::truncate(verdict, 400),
        ),
    );
    // Re-read under the lock: the copy in hand was read before the tell, and
    // writing it back whole would undo anything saved since.
    let saved = store.locked(|| -> Result<(), i32> {
        let mut fresh = store.worklist(&w.id).ok_or(1)?;
        crate::log::note_to_list(store, &mut fresh, &format!("{FOLLOWUP_REFUSED} {row}: {} · one round, spent by {prior} · sent to the governor", members.join(" "))).map_err(|e| {
            eprintln!("wsp: write failed: {e}");
            1
        })
    });
    if let Err(code) = saved {
        return code;
    }
    store.git_commit(&format!("wsp: worklist {} follow-ups refused to {row}", w.id));
    eprintln!("wsp: group {at} of `{}` has had its follow-ups ({prior}) — one round, so these went to the governor as a decision", w.id);
    eprintln!("     finish the barrier with `wsp worklist go {} --from FILE` or `wsp worklist hold {} --from FILE`", w.id, w.id);
    1
}

/// One follow-up as the list's log records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowUp {
    /// The check row that added it.
    pub by: String,
    /// The rows it attached.
    pub rows: Vec<String>,
    /// The rows an `--anyway` went ahead of: each covers one of `rows`
    /// already, and none was attached.
    pub named: Vec<String>,
}

/// A row id as a log line spells one: a slug, a dash and a number.
fn id_shaped(word: &str) -> bool {
    word.rsplit_once('-').is_some_and(|(slug, n)| {
        !slug.is_empty()
            && slug.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && !n.is_empty()
            && n.chars().all(|c| c.is_ascii_digit())
    })
}

/// Every follow-up the list's log records. Two lines are read:
/// `<row> holds|passes: <ids> · …`, which attached them, and
/// `<row>: anyway: <id> ~ <other> (<status>): <why>; … · <reason>`
/// ([`log_anyway`]), whose words after the ids are prose.
///
/// **The log and not a field on the group**, because the log is where the
/// verb's record has to be anyway (naming the row that added it), and a
/// second copy is a copy that can disagree. Read by member id rather than by
/// ordinal, so a group renumbered by an edit ahead of it is still found.
pub fn follow_up_records(w: &Worklist) -> Vec<FollowUp> {
    let log = w.section("Log").unwrap_or_default();
    let mut out: Vec<FollowUp> = Vec::new();
    let lines = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("- "))
        .filter_map(|l| l.split_once(' ').map(|(_, rest)| rest.trim()))
        .filter_map(|rest| rest.strip_prefix(FOLLOWUP));
    for rest in lines {
        let Some((head, tail)) = rest.split_once(':') else { continue };
        let Some(by) = head.split_whitespace().next() else { continue };
        let add = |into: &mut Vec<String>, id: &str| {
            if !into.iter().any(|x| x == id) {
                into.push(id.to_string());
            }
        };
        let (mut rows, mut named) = (Vec::new(), Vec::new());
        match tail.trim_start().strip_prefix("anyway:") {
            Some(found) => {
                let words: Vec<&str> = found.split_whitespace().collect();
                for pair in words.windows(3).filter(|p| p[1] == "~" && id_shaped(p[0]) && id_shaped(p[2])) {
                    add(&mut rows, pair[0]);
                    add(&mut named, pair[2]);
                }
                // The line that attached these rows is ahead of this one: what
                // was gone ahead of is said there, not as a second follow-up.
                if let Some(f) = out.iter_mut().rev().find(|f| f.by == by && rows.iter().all(|r| f.rows.contains(r))) {
                    named.iter().for_each(|n| add(&mut f.named, n));
                    continue;
                }
            }
            None => tail.split_whitespace().take_while(|w| id_shaped(w)).for_each(|w| add(&mut rows, w)),
        }
        if !rows.is_empty() {
            out.push(FollowUp { by: by.to_string(), rows, named });
        }
    }
    out
}

/// [`follow_up_records`] as the check row that added each and the rows it
/// attached.
pub fn followups(w: &Worklist) -> Vec<(String, Vec<String>)> {
    follow_up_records(w).into_iter().map(|f| (f.by, f.rows)).collect()
}

/// The check row whose follow-ups a group already holds, if any: the group's
/// one round, spent. Either the rows joined it, or it is made of them.
pub fn spent_by(w: &Worklist, members: &[String]) -> Option<String> {
    followups(w).into_iter().find(|(_, ids)| ids.iter().any(|i| members.contains(i))).map(|(row, _)| row)
}

/// A follow-up group's stop, built from its rows' done-whens: the barrier
/// after it reads each row against what that row said would finish it.
fn followup_stop(store: &Store, row: &str, at: usize, members: &[String]) -> String {
    let parts: Vec<String> = members
        .iter()
        .map(|m| {
            let t = store.find_task(m);
            let said = t.as_ref().and_then(done_when).or_else(|| t.map(|t| t.title)).unwrap_or_default();
            format!("{m}: {}", util::truncate(&said, 400))
        })
        .collect();
    format!("Follow-ups {row} added at group {at}'s barrier. Each is done when — {}", parts.join(" · "))
}

/// The paragraph of a task's overview that begins "Done when", without the
/// label: the line it starts on and every line after it up to a blank one.
/// `None` where the overview says no such thing, and the caller uses the title.
pub fn done_when(t: &crate::model::Task) -> Option<String> {
    let overview = t.section("Overview")?;
    let mut out = String::new();
    let mut on = false;
    for line in overview.lines() {
        let plain = line.trim().replace("**", "");
        if !on {
            // ASCII lowering keeps byte offsets, so the index is good on `plain`.
            let lower = plain.to_ascii_lowercase();
            let Some(i) = lower.find("done when").or_else(|| lower.find("done-when")) else { continue };
            on = true;
            let rest = plain[i + "done when".len()..].trim_start_matches(|c: char| c == ':' || c.is_whitespace());
            out.push_str(rest);
            continue;
        }
        if plain.is_empty() || plain.starts_with('#') {
            break;
        }
        out.push(' ');
        out.push_str(plain.trim_start_matches("- ").trim());
    }
    Some(fold(&out)).filter(|s| !s.is_empty())
}

// ---- park -------------------------------------------------------------

/// Park a running list for a cause that is the same for every row of it, so
/// the run stops on the first refusal and says why, rather than starting each
/// row again to be refused the same way (wsp-017). `false` when the list is not
/// running, or could not be written.
pub fn park_for_cause(store: &Store, w: &mut Worklist, why: &str) -> bool {
    if w.status() != WorklistStatus::Running {
        return false;
    }
    w.set_status(WorklistStatus::Parked);
    w.log(&format!("{PARKED} {why}"));
    let groups = w.groups();
    let msg = format!("park {}", w.id);
    if save(store, w, &groups, "park", &msg) != 0 {
        return false;
    }
    store.log_event("worklist-parked", json!({ "id": w.id, "why": why, "was": "running", "by": "wsp" }));
    true
}

/// Park a planned list wsp has just started when a decision of its project is
/// newer than its plan (`wsp-1068`), before any seat: [`crate::pickup::stale_plan`]
/// says which. Only the start wsp makes on its own (`--if-planned`) asks.
/// `true` when it parked.
fn park_if_stale(store: &Store, args: &Args, w: &Worklist, starting: bool) -> bool {
    if !starting || !args.has("if-planned") {
        return false;
    }
    let Some(why) = crate::pickup::stale_plan(store, w) else { return false };
    crate::cycle::park_list_stale(store, &w.id, &why)
}

/// Park a list that has just been set running when a row it has still to start
/// on claude is in a repository Claude Code does not trust (`wsp-981`): every
/// start there stops at the trust dialog and spends the list's tries. `true`
/// when it parked. A sandbox's spawn trusts its own trees, so is not asked.
fn park_if_untrusted(store: &Store, w: &Worklist) -> bool {
    let in_sandbox = store.state.parent().and_then(std::path::Path::parent).and_then(|d| d.file_name()).is_some_and(|n| n == "sandbox");
    if in_sandbox || w.status() != WorklistStatus::Running {
        return false;
    }
    let index = crate::resolve::Index::new(store.projects());
    let why = w
        .groups()
        .iter()
        .flat_map(|g| g.members.iter().filter(|id| g.policy_for(id).is_some_and(|p| p.kind == "claude")))
        .filter_map(|id| store.find_task(id).filter(|t| t.status() == Status::Todo))
        .filter_map(|t| index.root_for(t.project.as_deref()?, &t.named_paths()))
        .find_map(|root| crate::local_trust::untrusted(&util::expand(&root)));
    let Some(why) = why else { return false };
    crate::cycle::park_list_for(store, &w.id, &why);
    eprintln!("wsp: `{}` is parked before any seat is started: {why}", w.id);
    eprintln!("     then `wsp worklist resume {}`", w.id);
    true
}

/// `wsp worklist park [<slug>] "why"` — a person's pause. `wsp-173`.
///
/// **Not `hold`, and the difference is the way back.** `hold` is a barrier's
/// "does not pass", and the verb that answers it is `go` — the pass. A pause
/// written as a hold can only be resumed by passing whatever barrier the list
/// was standing at, and on 2026-10-05 that is how wsp-process group 3 was
/// passed unchecked by a governor who meant to resume. So this has its own
/// status, its own reason in the log under its own mark, and its own way back
/// in [`resume`]; and `go` and `hold` both refuse a parked list.
///
/// **It records nothing on a group.** The position is derived from verdicts
/// and tasks, so a pause leaves the run standing exactly where it stood, and a
/// barrier owed before it is owed after it.
///
/// **It ends nothing**, which is where it parts from `hold` the second time.
/// `hold` ends what the run opened because the run is over at that barrier;
/// a pause is a run somebody means to come back to, and a member's agent ended
/// here is work its resume has to start again. What is in flight is said, and
/// left to land.
///
/// **A held list may be parked, and parking takes the hold back.** Every hold
/// written before this verb existed is a pause that could only be typed as a
/// verdict — native-window's own log says "a pause of the list, not a verdict
/// on its group 4 barrier" — so the honest reading is the one that errs toward
/// checking: resumed, it stands at its barrier with the check owed, and a
/// barrier that really did not pass is simply checked again.
pub fn park(store: &Store, args: &Args) -> i32 {
    let (mut w, said, seat) = match list_and_words(store, args) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let said = fold(&said);
    if said.trim().is_empty() {
        eprintln!("wsp: {} \"why\" — a pause with no reason on it is a list nobody knows when to resume", how("park", &w, seat));
        eprintln!("     `--from FILE` reads the sentence out of a file and `-` off a stream, where a shell never sees it");
        return 2;
    }
    match w.status() {
        WorklistStatus::Done => {
            eprintln!("wsp: `{}` is done — there is nothing left in it to pause", w.id);
            return 1;
        }
        WorklistStatus::Draft => {
            eprintln!("wsp: `{}` has not started — a draft starts nothing until `go`, so there is nothing to pause", w.id);
            return 1;
        }
        WorklistStatus::Parked => {
            println!("{} {}", w.id, Paint::new().dim("is already parked"));
            return 0;
        }
        WorklistStatus::Running | WorklistStatus::Held => {}
    }
    let was_held = w.status() == WorklistStatus::Held;
    let pos = worklist::position(store, &w, Reading::Landed);
    let flight = front(store, w.groups().get(pos.at.unwrap_or(1) - 1), &pos.members, &BTreeMap::new());

    w.set_status(WorklistStatus::Parked);
    w.log(&format!("{PARKED} {}", said.trim()));
    if was_held {
        w.log(&format!("the hold before this is taken back — {}", resumes_to(&pos)));
    }
    let groups = w.groups();
    let msg = format!("park {}", w.id);
    let code = save(store, &mut w, &groups, "park", &msg);
    if code != 0 {
        return code;
    }
    store.log_event("worklist-parked", json!({ "id": w.id, "why": said, "was": if was_held { "held" } else { "running" }, "by": crate::cmd_message::caller(store) }));
    crate::cycle::poke_list(store, &w.id, "park", None);

    if args.json() {
        println!(
            "{}",
            json!({
                "worklist": w.id,
                "status": w.status().as_str(),
                "why": said,
                "at": pos.at,
                "barrier_owed": pos.at.is_some() && pos.at_barrier(),
                "took_back_hold": was_held,
                "in_flight": flight.waiting.iter().map(|(s, _)| s.id.clone()).collect::<Vec<_>>(),
            })
        );
        return 0;
    }
    let p = Paint::new();
    println!("{} {}", p.bold(&w.id), p.dim("parked — nothing starts, and no barrier is checked"));
    if was_held {
        println!("{}", p.dim("it was held: the hold is taken back, and no verdict was recorded either way"));
    }
    if !flight.waiting.is_empty() {
        println!("{}", p.dim(&format!("{} still in flight and left to land — a pause ends nothing", flight.waiting.len())));
        for (s, note) in &flight.waiting {
            println!("  {}  {}  {}", s.id, util::pad(s.settlement.word(), 7), p.dim(note));
        }
    }
    println!("{}", p.dim(&format!("{}  {}", how("resume", &w, seat), resumes_to(&pos))));
    0
}

/// Where a resume lands, said before anybody runs it — on the pause, on `next`,
/// and in the log — because the one thing a resume must not look like is a pass.
fn resumes_to(pos: &Position) -> String {
    match pos.at {
        None => "returns it with every group finished".to_string(),
        Some(at) if pos.at_barrier() => format!("returns it to group {at}'s barrier, still owed"),
        Some(at) => format!("returns it to group {at}"),
    }
}

/// `wsp worklist resume [<slug>] ["…"]` — the pause taken back, and nothing else.
///
/// **`running` again, and that is the whole of the write.** No verdict, no
/// sweep, no barrier crossed: the position was never moved, so the gate the
/// list stood at before the pause is the gate it stands at now, and if it was
/// a barrier the check is owed exactly as it was. The step that follows is the
/// cycle's ordinary one, which opens that check if nothing has. A sentence is
/// optional — the reason worth having was written at the pause.
pub fn resume(store: &Store, args: &Args) -> i32 {
    let (mut w, said, seat) = match list_and_words(store, args) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let said = fold(&said);
    match w.status() {
        WorklistStatus::Parked => {}
        WorklistStatus::Running => {
            println!("{} {}", w.id, Paint::new().dim("is not parked — it is running"));
            return 0;
        }
        // Refused by name, because this is the confusion the verb exists to
        // end from the other side: a hold is a barrier's, and only `go` — the
        // pass — answers it.
        WorklistStatus::Held => {
            eprintln!("wsp: `{}` is held at a barrier, not parked — `go` passes it, `done` closes it", w.id);
            return 1;
        }
        WorklistStatus::Draft => {
            eprintln!("wsp: `{}` has not started — {} \"…\" starts it", w.id, how("go", &w, seat));
            return 1;
        }
        WorklistStatus::Done => {
            eprintln!("wsp: `{}` is done — nothing in it is waiting to start", w.id);
            return 1;
        }
    }
    let pos = worklist::position(store, &w, Reading::Landed);
    // Asked again here because a parked list is not running, so while it was
    // paused another list could have started with one of its members in it.
    if let Some(code) = only_one_running(store, &w, &pos) {
        return code;
    }

    w.set_status(WorklistStatus::Running);
    let entry = format!("resumed · {}", said.trim());
    w.log(entry.trim_end_matches(" · ").trim_end());
    let groups = w.groups();
    let msg = format!("resume {}", w.id);
    let code = save(store, &mut w, &groups, "resume", &msg);
    if code != 0 {
        return code;
    }
    store.log_event("worklist-resumed", json!({ "id": w.id, "at": pos.at, "said": said, "by": crate::cmd_message::caller(store) }));
    if park_if_untrusted(store, &w) {
        return 1;
    }
    crate::cycle::poke_list(store, &w.id, "resume", None);

    let st = state(store, &w, &pos);
    let gone = worklist::dangling(store, &w);
    if args.json() {
        let mut out = json!({ "worklist": w.id, "status": w.status().as_str(), "at": pos.at });
        out["next"] = next_json(&w, &pos, &st, &gone, None);
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return 0;
    }
    let p = Paint::new();
    println!("{} {}", p.bold(&w.id), p.dim(&format!("resumed — {}", resumes_to(&pos).trim_start_matches("returns it "))));
    report(store, &w, &pos, &st, &gone, seat, None);
    0
}

// ---- done -------------------------------------------------------------

/// `wsp worklist done <slug>` — there is nothing left to want from this list.
///
/// The slug is required and is not optional the way `next`, `go` and `hold`
/// take it from the seat. This is the one verb here that is final, it is run
/// once at the end of a night, and typing the name is the whole of the
/// confirmation it needs.
///
/// It does not check that the list finished. `done` is *somebody's decision*
/// that there is nothing left to want, and a run abandoned two groups from the
/// end is a real and ordinary thing to be finished with — but it says what it
/// is closing over, because a plan closed with work still open in it is worth
/// one line at the moment it happens rather than a surprise in `worklist ls`.
pub fn done(store: &Store, args: &Args) -> i32 {
    let Some(needle) = args.rest.get(1).cloned() else {
        eprintln!("usage: wsp worklist done <slug>");
        eprintln!("       (named rather than taken from the seat: this one is final)");
        return 2;
    };
    let w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    close(store, args, w, crate::cycle::Closing::Done)
}

/// What a clear launches for the timing retro (`wsp-472`): the verb, the list
/// it is for, and the flag that says it is the clear and not a hand.
fn at_clear_argv(list: &str) -> Vec<String> {
    vec!["retro".into(), list.into(), "--at-clear".into()]
}

/// [`crate::list_sweep::finish`], and the list saved with what it said. The
/// trees taken, as lines for the caller to print.
fn sweep_completed(store: &Store, w: &mut Worklist, groups: &[Group]) -> Vec<String> {
    let out = crate::list_sweep::finish(store, w);
    if !out.nothing() {
        let msg = format!("swept {}", w.id);
        save(store, w, groups, "swept", &msg);
    }
    out.trees
}

/// [`done`] once the list is found, and the whole of it: the record, and
/// everything the run opened ended with it.
///
/// **Split out for `wsp-208`**: a run wsp takes past its last barrier is
/// closed by wsp, with [`crate::cycle::Closing::Passed`] — the same closing a
/// person types, except that the check whose `go` this is is left to finish.
/// A hand verb at the end of an unattended run was the defect, and a second
/// copy of what `done` writes would be one that drifts from it.
pub fn close(store: &Store, args: &Args, mut w: Worklist, how: crate::cycle::Closing) -> i32 {
    if w.status() == WorklistStatus::Done {
        println!("{} {}", w.id, Paint::new().dim("is already done"));
        return 0;
    }
    // wsp-375: the outputs the list declared are part of it being done. A run
    // wsp closes after the last barrier has been through that gate already.
    let forced = if matches!(how, crate::cycle::Closing::Passed) {
        None
    } else {
        let why = args.has("force").then(|| args.rest.iter().skip(2).cloned().collect::<Vec<_>>().join(" "));
        match crate::outputs::gate_done(&w, why.as_deref()) {
            Ok(f) => f,
            Err(miss) => {
                eprintln!("wsp: {} cannot be done — its declared output(s) are missing: {}", w.id, miss.join(", "));
                eprintln!("     in {} · `wsp worklist report {}` writes the effort report", crate::outputs::dir(&w.id).display(), w.id);
                eprintln!("     `wsp worklist output {} rm <name>` or `--none` takes one off; `done {} --force <why>` goes past, logged", w.id, w.id);
                return 1;
            }
        }
    };
    if let Some(f) = &forced {
        w.log(f);
    }
    let pos = worklist::position(store, &w, Reading::Settled);
    let left: Vec<String> = pos.holding().iter().map(|s| s.id.clone()).collect();
    // The other half of what is being closed over, and the half that is easy to
    // close over without noticing: a member of a group this run already passed
    // that does not read as finished. It is not "still open" — nothing here is
    // waiting on it and no barrier will ever mention it again — which is
    // exactly why the decision is the last moment it can be written down.
    let behind: Vec<String> = pos.slipped.iter().map(|s| s.id.clone()).collect();
    // And the third thing being closed over: a barrier somebody crossed
    // without writing at it. Nothing below this line will ever ask about it
    // again, so the decision is its last chance to be on the record.
    let unwritten: Vec<String> = pos.unwritten.iter().map(|n| n.to_string()).collect();
    let mut tail = String::new();
    if !behind.is_empty() {
        tail.push_str(&format!(" · behind {}", behind.join(" ")));
    }
    if !unwritten.is_empty() {
        tail.push_str(&format!(" · unwritten {}", unwritten.join(" ")));
    }

    w.set_status(WorklistStatus::Done);
    w.log(&match pos.at {
        None => format!("done — every barrier passed{tail}"),
        // Nothing open in the group and the run still standing at it: what was
        // being closed over is the barrier itself, and saying so is the point
        // of writing this line at the moment the decision is taken. The old
        // form ended on a dash with nothing after it.
        Some(at) if left.is_empty() => {
            format!("done at group {at} of {} — its barrier was never passed{tail}", pos.of)
        }
        Some(at) => format!("done at group {at} of {} — {}{tail}", pos.of, left.join(" ")),
    });
    let groups = w.groups();
    let msg = format!("done {}", w.id);
    let code = save(store, &mut w, &groups, "done", &msg);
    if code != 0 {
        return code;
    }
    store.log_event(
        "worklist-done",
        json!({ "id": w.id, "at": pos.at, "open": left, "behind": behind, "unwritten": pos.unwritten }),
    );
    // `wsp-158`: a `done` is a barrier closing like any other, so everything the
    // run opened goes with it. Said rather than done quietly, because `done` can
    // be typed on a list with work still open — that is its documented meaning —
    // and ending a member's agent on a list somebody meant to come back to is
    // not something to do without saying.
    crate::cycle::end_what_the_run_opened(store, crate::cycle::seats(), &w.id, pos.at, how);
    // And the trees of its members that are closed, where their work is on the
    // trunk (`wsp-305`): no barrier will sweep them now. After the run's seats
    // are ended, so a claim that just went does not keep one.
    // And the rest of what the list left (`wsp-548`): its check trees
    // (the warm trees stay, `wsp-576`), and the trees and scratch of its
    // closed members in every root of their project.
    let swept = sweep_completed(store, &mut w, &groups);
    crate::cycle::tell_above(
        store,
        &w,
        &match pos.at {
            None => format!("The {} list is done: every barrier passed · wsp worklist show {}", w.id, w.id),
            Some(at) => format!("The {} list was closed at group {at} of {} · wsp worklist show {}", w.id, pos.of, w.id),
        },
    );

    // `wsp-472`: a clear gets a timing retro, if its guards pass.
    let argv = at_clear_argv(&w.id);
    crate::cycle::launch_out(store, &argv.iter().map(String::as_str).collect::<Vec<_>>());

    if args.json() {
        println!(
            "{}",
            json!({ "worklist": w.id, "status": "done", "at": pos.at, "open": left, "behind": behind, "unwritten": pos.unwritten, "trees": swept })
        );
        return 0;
    }
    let p = Paint::new();
    println!("{} {}", p.bold(&w.id), p.dim("done"));
    if !pos.finished() {
        println!(
            "{}",
            p.dim(&format!(
                "closed at group {} of {} · {}",
                pos.at.unwrap_or(0),
                pos.of,
                match left.is_empty() {
                    // The work of that group was over and its barrier was not
                    // crossed, which is the closing this line exists to record:
                    // "nothing still open in it" said the opposite of what
                    // happened.
                    true => "its barrier was never passed".to_string(),
                    false => format!("{} still open in it", left.join(" ")),
                }
            ))
        );
    }
    for line in behind_lines(&p, &pos.slipped, &p.bold("behind"), 8) {
        println!("{line}");
    }
    for line in unwritten_lines(&p, &pos.unwritten, &p.bold("unwritten"), 8) {
        println!("{line}");
    }
    for line in &swept {
        println!("{}", p.dim(line));
    }
    0
}


// ---- where a planned list queues --------------------------------------

/// `--prio high|normal|low`, `--alone` and `--no-alone` onto a list
/// (`wsp-383`). Returns what changed, in words for the log; an error is the
/// exit code, said already.
fn set_queue_flags(args: &Args, w: &mut Worklist) -> Result<Vec<String>, i32> {
    use crate::waits::Prio;
    let mut said = Vec::new();
    if args.has("prio") {
        let word = args.get("prio").unwrap_or_default();
        let Some(prio) = Prio::parse(&word) else {
            eprintln!("wsp: `{word}` is not a priority — high, normal or low");
            return Err(2);
        };
        w.prio = (prio != Prio::Normal).then(|| prio.word().to_string());
        said.push(format!("prio {}", prio.word()));
    }
    if args.has("alone") && args.has("no-alone") {
        eprintln!("wsp: --alone and --no-alone say opposite things");
        return Err(2);
    }
    if args.has("alone") {
        w.alone = Some(true);
        said.push("alone".into());
    }
    if args.has("no-alone") {
        w.alone = Some(false);
        said.push("not alone".into());
    }
    if args.has("no-retro") {
        w.no_retro = true;
        said.push("no retro".into());
    }
    // `wsp-350`: how this list's members reach the trunk, over the project's
    // `lands:`. `project` takes the list's word off.
    if args.has("lands") {
        let word = args.get("lands").unwrap_or_default();
        w.lands = match word.trim() {
            "project" | "" => None,
            other => match crate::lands::word(other) {
                Some(m) => Some(m),
                None => {
                    eprintln!("wsp: `{word}` is not a way to land — by-merge, direct or project");
                    return Err(2);
                }
            },
        };
        said.push(match w.lands {
            Some(true) => "lands by merge".into(),
            Some(false) => "lands direct".into(),
            None => "lands as its project says".into(),
        });
    }
    Ok(said)
}

/// `wsp worklist edit <slug> --prio … --alone|--no-alone`. Allowed at any
/// point: it moves where a planned list queues and what it waits on, and
/// nothing about the queue of groups.
fn requeue(store: &Store, args: &Args, w: Worklist) -> i32 {
    // Said once, with its own exit code, before the lock is taken.
    if let Err(code) = set_queue_flags(args, &mut w.clone()) {
        return code;
    }
    let saved = store.locked(|| -> Result<(Worklist, Vec<String>), String> {
        let mut w = store.worklist(&w.id).ok_or_else(|| format!("wsp: `{}` is gone", w.id))?;
        let said = set_queue_flags(args, &mut w).map_err(|_| String::new())?;
        crate::log::note_to_list(store, &mut w, &said.join(", ")).map_err(|e| format!("wsp: write failed: {e}"))?;
        Ok((w, said))
    });
    let (w, said) = match saved {
        Ok(v) => v,
        Err(why) => {
            if !why.is_empty() {
                eprintln!("{why}");
            }
            return 1;
        }
    };
    store.log_event("worklist-edited", json!({ "id": w.id, "what": "queue", "prio": w.prio, "alone": w.alone, "no_retro": w.no_retro }));
    store.git_commit(&format!("wsp: worklist {} {}", w.id, said.join(", ")));
    queue_report(args, &w, "queue")
}

fn queue_report(args: &Args, w: &Worklist, what: &str) -> i32 {
    let alone = w.alone.map(|a| if a { "on" } else { "off" });
    if args.json() {
        println!("{}", json!({ "worklist": w.id, "what": what, "prio": crate::waits::Prio::of(w).word(), "after": w.after, "alone": alone }));
    } else {
        let mut bits = vec![format!("prio {}", crate::waits::Prio::of(w).word())];
        if !w.after.is_empty() {
            bits.push(format!("after {}", w.after.join(", ")));
        }
        if let Some(a) = alone {
            bits.push(format!("alone {a}"));
        }
        println!("{}  {}", w.id, bits.join(" · "));
    }
    0
}

/// `wsp worklist after <slug> <other>[,<other>…]|none` — start `slug` only
/// once every `other` is complete, or stop saying so. The others are one
/// word with commas, several words, or `--after` repeated; the word replaces
/// what the list was after. A name that is no list, the list itself, and a
/// chain that comes back round are refused: each is a list that would wait
/// for ever.
pub fn after(store: &Store, args: &Args) -> i32 {
    let words: Vec<String> = args.rest.iter().skip(2).cloned().collect();
    let (Some(needle), false) = (args.rest.get(1).cloned(), words.is_empty()) else {
        eprintln!("usage: wsp worklist after <slug> <other>[,<other>…]|none");
        return 2;
    };
    let w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let named: Vec<String> = words.iter().flat_map(|x| crate::model::split_after(x)).collect();
    let clear = named.len() == 1 && matches!(named[0].to_ascii_lowercase().as_str(), "none" | "-");
    let mut targets: Vec<Worklist> = Vec::new();
    if !clear {
        for other in &named {
            match worklist_or_why(store, other) {
                Ok(o) => {
                    if !targets.iter().any(|t| t.id == o.id) {
                        targets.push(o);
                    }
                }
                Err(why) => {
                    eprintln!("{why}");
                    return 1;
                }
            }
        }
    }
    for o in &targets {
        // Every list `o` waits on, however far back: `w` among them is a ring.
        let mut seen: Vec<String> = Vec::new();
        let mut todo = vec![o.clone()];
        while let Some(l) = todo.pop() {
            if l.id == w.id {
                eprintln!("wsp: `{}` after `{}` would wait for itself", w.id, o.id);
                return 1;
            }
            if seen.contains(&l.id) || seen.len() > 256 {
                continue;
            }
            seen.push(l.id.clone());
            todo.extend(l.after.iter().filter_map(|a| store.worklist(a)));
        }
    }
    let saved = store.locked(|| -> Result<Worklist, String> {
        let mut w = store.worklist(&w.id).ok_or_else(|| format!("wsp: `{}` is gone", w.id))?;
        w.after = targets.iter().map(|o| o.id.clone()).collect();
        crate::after::refuse_stuck(store, std::slice::from_ref(&w)).map_err(|why| format!("wsp: {why}"))?;
        w.log(&match w.after.is_empty() {
            false => format!("after {}", w.after.join(", ")),
            true => "no longer after any list".to_string(),
        });
        store.save_worklist(&w).map_err(|e| format!("wsp: write failed: {e}"))?;
        Ok(w)
    });
    let w = match saved {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    store.log_event("worklist-edited", json!({ "id": w.id, "what": "after", "after": w.after }));
    store.git_commit(&format!("wsp: worklist {} after {}", w.id, if w.after.is_empty() { "none".to_string() } else { w.after.join(", ") }));
    queue_report(args, &w, "after")
}

// ---- the size check -----------------------------------------------------

/// The size check (`wsp-499`, `crate::size_check`) for each of `ids`, before any
/// seat is spent: a row whose overview trips a signal and carries no legs,
/// pieces, sub-tasks or `## Whole` is named, with what tripped, and each hit is
/// logged as a `size-check` event. `--whole --why "…"` records the reason on the
/// rows that tripped, and they pass. In `warn` the verb goes on; in `refuse` it
/// stops with `Some(1)`, and in `off` nothing is read. `verb` is `add` or `planned`.
fn size_gate(store: &Store, args: &Args, ids: &[String], verb: &str) -> Option<i32> {
    use crate::size_check as sc;
    let mode = sc::mode(&store.state);
    if mode == sc::Mode::Off {
        return None;
    }
    let tasks = store.tasks();
    let mut tripped: Vec<(String, Vec<sc::Hit>)> = Vec::new();
    for id in ids {
        let Some(t) = tasks.iter().find(|t| &t.id == id) else { continue };
        if !t.status().is_open() {
            continue;
        }
        let hits = sc::trips(t, &tasks);
        if !hits.is_empty() {
            tripped.push((id.clone(), hits));
        }
    }
    if tripped.is_empty() {
        return None;
    }
    if args.has("whole") {
        let why = match reason(args) {
            Ok(Some(w)) => w,
            Ok(None) => {
                eprintln!("wsp: --whole says why one seat is right: `--whole --why \"…\"`");
                return Some(2);
            }
            Err(code) => return Some(code),
        };
        let by = crate::cmd_message::caller(store);
        for (id, hits) in &tripped {
            let text = format!("{why} (size check: {}; by {by}, {})", hits.iter().map(|h| h.signal.key()).collect::<Vec<_>>().join(", "), util::now_iso());
            let wrote = store.locked(|| {
                let mut t = store.find_task(id)?;
                crate::model::set_section_in(&mut t.body, sc::WHOLE, &text);
                t.log(&format!("size check: kept whole — {why}"));
                t.touch();
                store.save_task(&t).ok()
            });
            if wrote.is_none() {
                eprintln!("wsp: could not record --whole on {id}");
                return Some(1);
            }
            store.log_event("size-check", json!({ "row": id, "verb": verb, "mode": mode.word(), "signals": hits.iter().map(|h| h.signal.key()).collect::<Vec<_>>(), "outcome": "whole" }));
        }
        store.git_commit(&format!("wsp: {} kept whole", tripped.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>().join(" ")));
        return None;
    }
    for (id, hits) in &tripped {
        store.log_event("size-check", json!({ "row": id, "verb": verb, "mode": mode.word(), "signals": hits.iter().map(|h| h.signal.key()).collect::<Vec<_>>(), "outcome": mode.word() }));
        eprintln!("wsp: {id} looks bigger than one seat:");
        for h in hits {
            eprintln!("     {}", h.line());
        }
    }
    eprintln!(
        "     give each one legs (`wsp leg add <id> <name> --order FILE`), pieces (`wsp piece add <id> --from FILE`), \
         or sub-tasks (`wsp add \"…\" --parent <id>`, `worklist add --sub`), or keep it whole: `--whole --why \"…\"`"
    );
    match mode {
        sc::Mode::Refuse => Some(1),
        _ => {
            eprintln!("     (the size check only warns for now: `wsp worklist size-check` says how it is set)");
            None
        }
    }
}

/// A merge or hand-off row put in `w` or planned with it (`wsp-866`): the legs
/// that ask its decisions first, and the list's `Push:` line, where either is
/// missing. A warning, never a refusal.
fn warn_merge_rows(store: &Store, w: &Worklist, ids: &[String]) {
    let overview = w.section("Overview").unwrap_or_default();
    for t in ids.iter().filter_map(|id| store.find_task(id)).filter(|t| t.status().is_open()) {
        for line in crate::merge_row::planning(&t, &w.id, &overview) {
            eprintln!("{line}");
        }
    }
}

/// `wsp worklist size-check [warn|refuse|off]`: the mode the size check runs in,
/// and with a word, sets it. With none, says the mode and how many rows each
/// signal has caught, off the `size-check` events.
fn size_check_verb(store: &Store, args: &Args) -> i32 {
    use crate::size_check as sc;
    if let Some(word) = args.rest.get(1) {
        let Some(m) = sc::Mode::parse(word) else {
            eprintln!("usage: wsp worklist size-check [warn|refuse|off]");
            return 2;
        };
        let _ = std::fs::create_dir_all(&store.state);
        if let Err(e) = std::fs::write(store.state.join(sc::SETTING), format!("{}\n", m.word())) {
            eprintln!("wsp: cannot write the setting: {e}");
            return 1;
        }
        println!("size check: {}", m.word());
        return 0;
    }
    let events = std::fs::read_to_string(store.state_file("events.jsonl")).unwrap_or_default();
    let mut by: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for l in events.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { continue };
        if v["kind"] != "size-check" {
            continue;
        }
        for s in v["data"]["signals"].as_array().into_iter().flatten().filter_map(|s| s.as_str()) {
            *by.entry(s.to_string()).or_default() += 1;
        }
    }
    let caught = ["a", "b", "c"].iter().map(|k| format!("({k}) {}", by.get(*k).copied().unwrap_or(0))).collect::<Vec<_>>().join("  ");
    println!("size check: {} · hits by signal {caught}", sc::mode(&store.state).word());
    0
}

// ---- status -----------------------------------------------------------

/// `wsp worklist status <slug> [init|planned|cancelled] [--why …]` (`wsp-382`).
///
/// **Three words are a hand's, and three are the run's.** `executing` is what
/// `go` and the run make a list; `complete` is what the run's end makes it;
/// `closed` is `wsp worklist done`. Setting one of those by hand would say a
/// run began or ended that did not, so each is refused with the verb that
/// reaches it. With no word, it says what the list's status is.
///
/// `planned` records when (the queue's tie-break), and is for a list nobody
/// has started: a started list's way back is not a word, it is `park`.
/// `cancelled` puts the list's open rows back to `todo`, unclaimed, and logs
/// the why.
pub fn status(store: &Store, args: &Args) -> i32 {
    let Some(needle) = args.rest.get(1).cloned() else {
        eprintln!("usage: wsp worklist status <slug> [init|planned|cancelled] [--why \"…\"|--why -]");
        return 2;
    };
    let mut w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    let pos = worklist::position(store, &w, Reading::Settled);
    let Some(word) = args.rest.get(2).map(|s| s.trim().to_ascii_lowercase()) else {
        let phase = worklist::phase(store, &w, &pos);
        if args.json() {
            println!("{}", json!({ "worklist": w.id, "status": phase.status.word(), "flags": phase.flags.json(), "planned": w.planned }));
        } else {
            println!("{}  {}", w.id, phase.text());
        }
        return 0;
    };
    let why = match reason(args) {
        Ok(why) => why,
        Err(code) => return code,
    };
    let p = Paint::new();
    let was = worklist::phase(store, &w, &pos).status;
    match word.as_str() {
        "executing" | "complete" | "closed" => {
            let by = match word.as_str() {
                "executing" => "`wsp worklist go` starts it, and the run keeps it executing",
                "complete" => "the run makes a list complete when its last barrier is passed",
                _ => "`wsp worklist done` closes it",
            };
            eprintln!("wsp: `{word}` is not set by hand — {by}");
            return 1;
        }
        "init" | "planned" => {
            if w.status() != WorklistStatus::Draft {
                let how = match w.status() {
                    WorklistStatus::Done if w.is_cancelled() => "it was cancelled",
                    WorklistStatus::Done => "it is over",
                    _ => "its run has started — `wsp worklist park` pauses one",
                };
                eprintln!("wsp: `{}` cannot go back to {word}: {how}", w.id);
                return 1;
            }
            if word == "planned" {
                let members: Vec<String> = w.groups().iter().flat_map(|g| g.members.iter().cloned()).collect();
                if let Some(code) = size_gate(store, args, &members, "planned") {
                    return code;
                }
                warn_merge_rows(store, &w, &members);
                w.set_planned();
            } else {
                w.set_status(WorklistStatus::Draft);
            }
            w.log(&match &why {
                Some(why) => format!("status {} → {word} — {why}", was.word()),
                None => format!("status {} → {word}", was.word()),
            });
        }
        "cancelled" | "canceled" => {
            if w.status() == WorklistStatus::Done {
                eprintln!(
                    "wsp: `{}` is already {} — there is nothing left to cancel",
                    w.id,
                    if w.is_cancelled() { "cancelled" } else { "over" }
                );
                return 1;
            }
            w.set_cancelled();
            w.log(&match &why {
                Some(why) => format!("cancelled — {why}"),
                None => "cancelled".to_string(),
            });
        }
        other => {
            eprintln!("wsp: `{other}` is not a status a hand sets — init, planned or cancelled");
            eprintln!("     executing, complete and closed belong to the run: `go`, the run's end, and `done`");
            return 2;
        }
    }
    let cancelling = w.is_cancelled();
    let groups = w.groups();
    let msg = format!("status {} {}", w.id, if cancelling { "cancelled" } else { word.as_str() });
    let code = save(store, &mut w, &groups, "status", &msg);
    if code != 0 {
        return code;
    }
    let mut put_back: Vec<String> = Vec::new();
    if cancelling {
        // Whatever the run opened goes first, as `done` does, so no agent is
        // left on a row that is about to be somebody else's again.
        if matches!(was, worklist::ListStatus::Executing) {
            crate::cycle::end_what_the_run_opened(store, crate::cycle::seats(), &w.id, pos.at, crate::cycle::Closing::Done);
        }
        let note = match &why {
            Some(why) => format!("put back to todo: {} was cancelled — {why}", w.id),
            None => format!("put back to todo: {} was cancelled", w.id),
        };
        for id in groups.iter().flat_map(|g| g.members.iter()) {
            let seats = crate::attention::seats_of_row(store, id);
            let moved = store.locked(|| {
                let Some(mut t) = store.find_task(id) else { return false };
                if !t.status().is_open() {
                    return false;
                }
                let was_claimed = store.clear_claim(&t.id);
                if matches!(t.status(), Status::Doing | Status::Blocked | Status::Review) {
                    t.set_status(Status::Todo);
                    t.log(&note);
                    t.touch();
                    return store.save_task(&t).is_ok();
                }
                was_claimed
            });
            if moved {
                put_back.push(id.clone());
                // Nobody holds it now (`wsp-649`).
                crate::attention::row_let_go(store, id, &seats);
            }
        }
        if !put_back.is_empty() {
            store.git_commit(&format!("wsp: worklist {} cancelled, rows put back", w.id));
        }
    }
    if cancelling {
        // The list is over as `done` leaves it: what it made goes, and what it
        // cannot take is named on its log (`wsp-548`).
        sweep_completed(store, &mut w, &groups);
    }
    store.log_event("worklist-status", json!({ "id": w.id, "from": was.word(), "to": if cancelling { "cancelled" } else { word.as_str() }, "why": why, "put_back": put_back }));
    let now = if cancelling { "cancelled" } else { word.as_str() };
    if args.json() {
        println!("{}", json!({ "worklist": w.id, "status": now, "was": was.word(), "why": why, "planned": w.planned, "put_back": put_back }));
        return 0;
    }
    println!("{} {}", p.bold(&w.id), p.dim(&format!("{} → {now}", was.word())));
    if !put_back.is_empty() {
        println!("{}", p.dim(&format!("{} open row(s) put back to todo, unclaimed: {}", put_back.len(), put_back.join(" "))));
    }
    0
}

// ---- edit -------------------------------------------------------------

/// `wsp worklist edit <slug> --overview -` — the prose around the queue.
///
/// **Built, and the reason is the barrier rather than convenience.** Per
/// `wsp-092`, a start condition on group N is stop prose on group N−1, except
/// for group 1, whose start condition is the worklist's own `## Overview` —
/// and nothing wrote that section, which `worklist-004` found and correctly
/// named rather than inventing a verb outside its brief. The gap matters more
/// than it sounds: **the first group's start condition is the one nobody is
/// made to read, because there is no barrier in front of it.**
///
/// It is the barrier's to close. [`Gate::Start`] makes the overview the prose
/// read at barrier zero, on exactly the machinery every other barrier uses, so
/// a list that says something about starting itself now refuses to start until
/// somebody has answered it. A section nothing can write would have made that
/// barrier permanently empty, which is a verb missing from the one place a
/// missing verb is load-bearing.
///
/// `## Groups` is deliberately not in [`WORKLIST_PROSE`]: the queue has verbs
/// of its own and a window they may edit it in, and an editor that could
/// rewrite it would be a way around both. What this reaches is the prose the
/// structure sits in.
pub fn edit(store: &Store, args: &Args) -> i32 {
    let Some(needle) = args.rest.get(1).cloned() else {
        eprintln!("usage: wsp worklist edit <slug> [--overview | --decisions] [-] | --project <p|none> | --prio high|normal|low | --alone|--no-alone");
        return 2;
    };
    let w = match worklist_or_why(store, &needle) {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    // `--project` and the queue flags are each a write of their own, and a
    // call may carry both (wsp-417): the project used to return first and the
    // queue flags were never read. Both are checked before either is written,
    // so a bad `--prio` leaves the project as it was.
    let projecting = args.get("project").is_some();
    let queueing = args.has("prio") || args.has("alone") || args.has("no-alone") || args.has("no-retro") || args.has("lands");
    if projecting && queueing {
        if let Err(code) = set_queue_flags(args, &mut w.clone()) {
            return code;
        }
    }
    if projecting {
        let code = rehome(store, args, w.clone());
        if code != 0 || !queueing {
            return code;
        }
    }
    if queueing {
        return requeue(store, args, w);
    }
    crate::cmd_task::edit_prose(
        store,
        args,
        crate::cmd_task::Prose {
            what: "worklist",
            id: w.id.clone(),
            body: w.body.clone(),
            path: store.worklist_path(&w.id),
            sections: &crate::model::WORKLIST_PROSE,
        },
    )
}

/// `wsp worklist edit <slug> --project <p>` — state where a list stands, or
/// `none` to stop stating it, when it goes back to its members' answer.
///
/// Allowed at any point in the run: a home moves who the list's seat answers
/// to and who hears its barriers, and nothing about the queue, so there is no
/// window to respect. The next escalation reads the new one.
fn rehome(store: &Store, args: &Args, w: Worklist) -> i32 {
    let index = crate::resolve::Index::new(store.projects());
    let project = match crate::resolve::named_project(args, &index) {
        Some(Ok(p)) => p,
        Some(Err(said)) => {
            eprintln!("{said}");
            return 1;
        }
        None => return 2,
    };
    let saved = store.locked(|| -> Result<Worklist, String> {
        let mut w = store.worklist(&w.id).ok_or_else(|| format!("wsp: `{}` is gone", w.id))?;
        let was = w.project.clone();
        w.project = project.clone();
        w.log(&match (&was, &project) {
            (_, Some(p)) => format!("under {p}"),
            (Some(p), None) => format!("no longer stated under {p}"),
            (None, None) => "no project stated".to_string(),
        });
        store.save_worklist(&w).map_err(|e| format!("wsp: write failed: {e}"))?;
        Ok(w)
    });
    let w = match saved {
        Ok(w) => w,
        Err(why) => {
            eprintln!("{why}");
            return 1;
        }
    };
    store.log_event("worklist-edited", json!({ "id": w.id, "what": "project", "project": w.project }));
    store.git_commit(&format!("wsp: worklist {} under {}", w.id, w.project.as_deref().unwrap_or("no stated project")));
    let home = worklist::home(store, &w);
    if args.json() {
        println!("{}", json!({ "worklist": w.id, "project": home_json(home.as_ref()) }));
    } else {
        println!("{}  {}", w.id, home_line(&Paint::new(), &w.id, home.as_ref()));
    }
    0
}

/// Every group's caption, its members looked up in the store — the archive
/// too, since a list that has run is mostly members somebody has since
/// archived, and a group of them is still named by them.
///
/// By exact id, the file first: a member is an id already, and the fuzzy
/// resolution a person's needle gets would read every task on each miss. The
/// archive is read once, and only if a member is not live.
fn group_captions(store: &Store, groups: &[Group], archive: &std::cell::OnceCell<Vec<crate::model::Task>>) -> Vec<crate::caption::Caption> {
    groups
        .iter()
        .map(|g| {
            crate::caption::of_group(g, |id| {
                let t = store.task(id).or_else(|| {
                    archive.get_or_init(|| store.archived_tasks()).iter().rev().find(|t: &&crate::model::Task| t.id == id).cloned()
                })?;
                Some(crate::caption::of_task(&t))
            })
        })
        .collect()
}

/// One worklist, for `--json`: what it is, where it is up to, and where it
/// stands — `project` is its home and how that was found, or `null` for a list
/// that stands nowhere.
fn worklist_json(store: &Store, w: &Worklist) -> serde_json::Value {
    let at = worklist::position(store, w, Reading::Settled);
    let mut v = worklist_json_at(w, &at, worklist::phase(store, w, &at));
    v["project"] = home_json(worklist::home(store, w).as_ref());
    v
}

fn home_json(home: Option<&worklist::Home>) -> serde_json::Value {
    home.map(|h| json!({ "id": h.project, "from": h.from.as_str() })).unwrap_or(serde_json::Value::Null)
}

/// `under` on `show`: the home, why it is that one, and on a list with none
/// the verb that gives it one.
fn home_line(p: &Paint, id: &str, home: Option<&worklist::Home>) -> String {
    use worklist::HomeFrom;
    match home {
        Some(h) => format!(
            "{} {}",
            h.project,
            p.dim(match h.from {
                HomeFrom::Stated => "· its seat answers to that project's governor",
                HomeFrom::Members => "· the project its members share — not stated, so it follows them",
                HomeFrom::Maker => "· where it was made — not stated, and its members share none",
            })
        ),
        None => format!(
            "{} {}",
            p.yellow("nowhere"),
            p.dim(&format!("· its seat answers to nobody above it · wsp worklist edit {id} --project <p>"))
        ),
    }
}

/// The same object where the position is already in hand.
///
/// Split out for `ls`, which reads a position per list through
/// `worklist::listing` and must not ask for a second one — two walks of the
/// same groups is how a `--json` row comes to disagree with the table printed
/// beside it, and it is the position that both of them are about.
fn worklist_json_at(w: &Worklist, at: &Position, phase: worklist::Phase) -> serde_json::Value {
    wsp_view::worklist::head_json(&head_of(w, at, phase))
}

/// What `wsp-view` draws a worklist's object from: the list, its position and
/// phase, and which of its declared outputs are on disk.
fn head_of(w: &Worklist, at: &Position, phase: worklist::Phase) -> wsp_view::worklist::Head {
    let caption = crate::caption::of_worklist(w);
    wsp_view::worklist::Head {
        id: w.id.clone(),
        title: w.title.clone(),
        caption_text: caption.text.clone(),
        caption_from: caption.from.to_string(),
        status: phase.status.word().to_string(),
        held: phase.flags.held,
        waiting_on_ed: phase.flags.waiting_on_ed,
        parked: phase.flags.parked,
        stored: w.status_raw.trim().to_string(),
        planned: w.planned.clone(),
        created: w.created.clone(),
        groups: at.of,
        at: at.at,
        outputs: crate::outputs::declared(w)
            .iter()
            .map(|o| wsp_view::worklist::Output {
                name: o.name.clone(),
                kind: o.kind.clone(),
                file: o.file(),
                present: crate::outputs::dir(&w.id).join(o.file()).is_file(),
            })
            .collect(),
        outputs_dir: crate::outputs::dir(&w.id).display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Task;

    /// wsp-584: `--together` and `--no-together` take no value, so a bare word
    /// after either is still a positional and is not swallowed as its value.
    #[test]
    fn together_takes_no_value_and_leaves_the_word_after_it() {
        for flag in ["--together", "--no-together"] {
            let args = Args::parse(["worklist", "group", "run", flag, "2"].iter().map(|s| s.to_string()).collect());
            assert!(args.has(&flag[2..]), "{flag} is read");
            assert_eq!(args.get(&flag[2..]).as_deref(), Some("true"), "{flag} took no value");
            assert!(args.rest.iter().any(|r| r == "2"), "the word after {flag} stays a positional: {:?}", args.rest);
        }
    }

    /// A store of its own, with no environment touched: nothing in these verbs
    /// reads the ambient store, so the tests can run beside each other.
    fn scratch(tag: &str) -> Store {
        crate::testkit::store(&format!("wl-{tag}"))
    }

    /// A list of two groups for the cut: group 2 is the one being run.
    fn cut_list(running: &[&str]) -> Worklist {
        let mut w = Worklist::new("cl", "Cut");
        w.set_groups(&[
            Group { members: vec!["c-1".into()], ..Group::default() },
            Group { members: running.iter().map(|s| s.to_string()).collect(), ..Group::default() },
        ]);
        w
    }

    fn rests(edges: &[(&str, &[&str])]) -> CutReading {
        CutReading {
            after: edges.iter().map(|(m, on)| (m.to_string(), on.iter().map(|s| s.to_string()).collect())).collect(),
            ..CutReading::default()
        }
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_lone_blocked_row_is_cut_alone_and_the_group_keeps_the_rest() {
        let w = cut_list(&["c-2", "c-3"]);
        let got = cut(&w, Some(2), "c-2", &CutReading::default()).unwrap();
        assert_eq!(got, Cut { group: 2, takes: ids(&["c-2"]), stays: ids(&["c-3"]) });
    }

    #[test]
    fn a_cut_takes_the_members_resting_on_the_row_through_a_chain_of_two() {
        // c-5 rests on c-4, which rests on c-2: both go with c-2.
        let w = cut_list(&["c-5", "c-2", "c-4", "c-3"]);
        let r = rests(&[("c-4", &["c-2"]), ("c-5", &["c-4"])]);
        let got = cut(&w, Some(2), "c-2", &r).unwrap();
        assert_eq!(got, Cut { group: 2, takes: ids(&["c-2", "c-5", "c-4"]), stays: ids(&["c-3"]) });
    }

    #[test]
    fn a_sibling_not_chained_to_the_row_stays_even_resting_on_something_else() {
        // c-3 rests on c-6, a member that stays, and on c-1 in the group
        // before: neither edge reaches the row.
        let w = cut_list(&["c-2", "c-3", "c-6"]);
        let r = rests(&[("c-3", &["c-6", "c-1"]), ("c-2", &["c-1"])]);
        let got = cut(&w, Some(2), "c-2", &r).unwrap();
        assert_eq!(got, Cut { group: 2, takes: ids(&["c-2"]), stays: ids(&["c-3", "c-6"]) });
    }

    #[test]
    fn a_row_outside_the_running_group_is_refused_and_pointed_at_rm() {
        let w = cut_list(&["c-2", "c-3"]);
        let r = CutReading::default();
        assert_eq!(cut(&w, Some(2), "c-1", &r), Err(CutRefusal::NotRunning { row: "c-1".into(), group: 2 }));
        assert_eq!(cut(&w, Some(2), "c-9", &r), Err(CutRefusal::NotRunning { row: "c-9".into(), group: 2 }));
        assert_eq!(cut(&w, None, "c-2", &r), Err(CutRefusal::NotRunning { row: "c-2".into(), group: 0 }));
        let said = cut(&w, Some(2), "c-1", &r).unwrap_err().lines("cl");
        assert!(said[1].contains("wsp worklist rm cl c-1"), "{said:?}");
    }

    #[test]
    fn a_cut_is_refused_once_the_groups_barrier_has_opened() {
        let w = cut_list(&["c-2", "c-3"]);
        let r = CutReading { barrier: Some("c-b (doing)".into()), ..CutReading::default() };
        let got = cut(&w, Some(2), "c-2", &r);
        assert_eq!(got, Err(CutRefusal::BarrierOpen { group: 2, barrier: "c-b (doing)".into() }));
        assert!(got.unwrap_err().lines("cl")[0].contains("c-b (doing)"));
    }

    #[test]
    fn a_cut_is_refused_when_the_row_or_what_rests_on_it_has_landed() {
        let w = cut_list(&["c-2", "c-4", "c-3"]);
        let mut r = rests(&[("c-4", &["c-2"])]);
        r.landed = BTreeSet::from(["c-4".to_string()]);
        assert_eq!(cut(&w, Some(2), "c-2", &r), Err(CutRefusal::Landed { group: 2, landed: ids(&["c-4"]) }));
        r.landed = BTreeSet::from(["c-2".to_string(), "c-3".to_string()]);
        assert_eq!(cut(&w, Some(2), "c-2", &r), Err(CutRefusal::Landed { group: 2, landed: ids(&["c-2"]) }));
    }

    #[test]
    fn a_cut_taking_every_member_is_refused_as_the_group_dropped() {
        let w = cut_list(&["c-2", "c-4"]);
        let r = rests(&[("c-4", &["c-2"])]);
        let got = cut(&w, Some(2), "c-2", &r);
        assert_eq!(got, Err(CutRefusal::Whole { group: 2, takes: ids(&["c-2", "c-4"]) }));
        assert_eq!(got.unwrap_err().lines("cl")[1], "     wsp worklist group cl 2 --drop --why -");
    }

    #[test]
    fn a_clear_launches_the_retro_verb_naming_the_list_it_cleared() {
        assert_eq!(at_clear_argv("fleet-fixes"), ["retro", "fleet-fixes", "--at-clear"]);
    }

    fn task(store: &Store, id: &str, status: &str) {
        let mut t = Task::new(id, id);
        t.status_raw = status.into();
        store.save_task(&t).unwrap();
    }

    fn run(store: &Store, argv: &[&str]) -> i32 {
        let rest: Vec<&str> = argv.to_vec();
        dispatch(store, &Args::synth("worklist", &rest, &[]))
    }

    /// `wsp-375`: a list that is not testing its outputs declares none, or
    /// `done` waits on the reports every list now hands back.
    fn no_outputs(store: &Store, slug: &str) {
        assert_eq!(dispatch(store, &Args::synth("worklist", &["output", slug], &[("none", "true")])), 0);
    }

    /// `docs/pieces.md`, *Seen and told* (wsp-508): `worklist show` draws a member's
    /// pieces under the group, folded to a line a piece; a member with none adds
    /// nothing.
    #[test]
    fn worklist_show_draws_a_members_pieces_under_it_folded() {
        use crate::pieces::{Piece, Record, State};
        let (_env, store) = running("show-pieces");
        task(&store, "a-1", "doing");
        task(&store, "a-2", "todo");
        assert_eq!(run(&store, &["new", "one", "One"]), 0);
        assert_eq!(run(&store, &["add", "one", "a-1"]), 0);
        assert_eq!(run(&store, &["add", "one", "a-2"]), 0);
        let mut t = store.find_task("a-1").unwrap();
        let rec = Record {
            pieces: vec![
                Piece { state: State::Running, ..Piece::pending(1, "board", 1) },
                Piece::pending(2, "rail", 2),
            ],
            ..Default::default()
        };
        crate::pieces::write(&mut t, &rec);
        store.save_task(&t).unwrap();

        let w = store.worklist("one").unwrap();
        let tasks = store.tasks();
        let lines: Vec<String> = w.groups().iter().flat_map(|g| piece_lines(&Paint::new(), &tasks, g)).collect();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].contains("a-1"), "{lines:?}");
        assert!(lines[1].contains("1 · board · batch 1 · running"), "{lines:?}");
        assert!(lines[2].contains("2 · rail · batch 2 · pending"), "{lines:?}");
        assert_eq!(run(&store, &["show", "one"]), 0);
    }

    /// `wsp-315`: the window reads every open list in one process, and each
    /// must be what `show <slug> --json` gives, plus its overview.
    #[test]
    fn show_all_is_each_open_lists_show_plus_its_overview() {
        // `show_json` reads `WSP_ARTEFACTS` (outputs_dir), so the test holds the
        // env lock like the `running()` tests that set it (wsp-421).
        let (_env, store) = running("show-all");
        for id in ["a-1", "a-2"] {
            task(&store, id, "todo");
        }
        assert_eq!(run(&store, &["new", "one", "One"]), 0);
        assert_eq!(run(&store, &["add", "one", "a-1"]), 0);
        assert_eq!(run(&store, &["new", "two", "Two"]), 0);
        assert_eq!(run(&store, &["add", "two", "a-2"]), 0);
        let mut w = store.worklist("one").unwrap();
        crate::model::set_section_in(&mut w.body, "Overview", "Start when ready.");
        store.save_worklist(&w).unwrap();

        // The batch: every list read once over shared reads, as `--all` does.
        let lists = store.worklists();
        let shared = ShowShared::read(&store, &lists.iter().collect::<Vec<_>>());
        for w in &lists {
            let pos = worklist::position(&store, w, Reading::Settled);
            let batched = show_json(&store, w, &shared, &pos);
            // The same list asked for alone, which is what `show <slug> --json` prints.
            let alone = show_json(&store, w, &ShowShared::read(&store, &[w]), &pos);
            assert_eq!(batched, alone, "{}", w.id);
            assert!(batched["overview"].is_string(), "{batched}");
            assert!(batched["worklist"].get("project").is_some(), "{batched}");
        }
        let overview = |id: &str| {
            let w = store.worklist(id).unwrap();
            show_json(&store, &w, &ShowShared::read(&store, &[&w]), &worklist::position(&store, &w, Reading::Settled))["overview"].clone()
        };
        assert_eq!(overview("one"), json!("Start when ready."));
        assert_eq!(overview("two"), json!(""));
        assert_eq!(dispatch(&store, &Args::synth("worklist", &["show"], &[("all", "true"), ("json", "true")])), 0);
    }

    /// `wsp-308`: `show <id> --json` and `show --all --json` print through
    /// `wsp-view` over the `State` the files make, and for every list that is
    /// the object [`show_json`] reads from the store: edges and holds, a
    /// passed barrier's verdict and history with each member's timeline, a
    /// hold, an overview, a draft and a done list.
    #[test]
    fn show_over_state_is_show_json_for_every_list() {
        let (_env, store) = running("show-state");
        let _hooks = crate::mirror::scoped_list_hooks(crate::outputs::list_outputs, show_facts);
        for (id, on) in [("e-1", vec![]), ("x-9", vec![]), ("e-2", vec!["e-1"]), ("e-3", vec!["x-9"]), ("e-4", vec!["e-1"])] {
            let mut t = Task::new(id, id);
            t.after = on.into_iter().map(String::from).collect();
            store.save_task(&t).unwrap();
        }
        assert_eq!(run(&store, &["new", "dep", "Dep"]), 0);
        assert_eq!(run(&store, &["add", "dep", "e-1", "e-2", "e-3"]), 0);
        assert_eq!(run(&store, &["add", "dep", "e-4"]), 0);
        let mut w = store.worklist("dep").unwrap();
        w.set_status(WorklistStatus::Running);
        crate::model::set_section_in(&mut w.body, "Overview", "Edges first.");
        store.save_worklist(&w).unwrap();

        task(&store, "s-1", "review");
        task(&store, "s-2", "doing");
        for (id, log) in [
            ("s-1", "- 2026-10-08T08:00:00Z claimed by pane w1:p1\n- 2026-10-08T08:30:00Z review: built it\n"),
            ("s-2", "- 2026-10-08T09:01:00Z claimed by pane w1:p2\n"),
        ] {
            let mut t = store.task(id).unwrap();
            crate::model::set_section_in(&mut t.body, "Log", log);
            store.save_task(&t).unwrap();
        }
        assert_eq!(run(&store, &["new", "tms", "Tms"]), 0);
        assert_eq!(run(&store, &["add", "tms", "s-1"]), 0);
        assert_eq!(run(&store, &["add", "tms", "s-2"]), 0);
        let mut w = store.worklist("tms").unwrap();
        let mut groups = w.groups();
        groups[0].verdict = "2026-10-08T09:00:00Z Group passes.".into();
        groups[1].stop = "if the spike goes badly, flag Ed".into();
        w.set_groups(&groups);
        crate::model::set_section_in(
            &mut w.body,
            "Log",
            "- 2026-10-08T07:55:00Z started · go\n- 2026-10-08T09:00:00Z passed s-1 · Group passes.\n",
        );
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        assert_eq!(run(&store, &["hold", "tms", "the vendor is late"]), 0);

        task(&store, "d-1", "todo");
        task(&store, "g-1", "todo");
        assert_eq!(run(&store, &["new", "plan", "Plan"]), 0);
        assert_eq!(run(&store, &["add", "plan", "d-1", "g-1"]), 0);
        // A member no task answers to any more: `dangling`.
        std::fs::remove_file(store.task_path("g-1")).unwrap();
        task(&store, "f-1", "done");
        assert_eq!(run(&store, &["new", "fin", "Fin"]), 0);
        assert_eq!(run(&store, &["add", "fin", "f-1"]), 0);
        let mut w = store.worklist("fin").unwrap();
        w.set_status(WorklistStatus::Done);
        store.save_worklist(&w).unwrap();

        let state = crate::mirror::state_of(&store, crate::mirror::LOCAL);
        let now = util::epoch_secs();
        let lists = store.worklists();
        assert_eq!(lists.len(), 4);
        for w in &lists {
            let was = show_json(&store, w, &ShowShared::read(&store, &[w]), &worklist::position(&store, w, Reading::Settled));
            let drawn = wsp_view::worklist::show_of_state(&state, &w.id, now).expect("every list is in the State");
            assert_eq!(drawn, was, "{}", w.id);
        }
        let open: Vec<_> = worklist::listing(&store, store.worklists()).into_iter().filter(|l| l.segment != Segment::Closed).collect();
        let all = wsp_view::worklist::show_all_of_state(&state, now, false);
        let ids: Vec<&str> = all.as_array().unwrap().iter().map(|v| v["worklist"]["id"].as_str().unwrap()).collect();
        assert_eq!(ids, open.iter().map(|l| l.list.id.as_str()).collect::<Vec<_>>(), "ls's order, closed ones left out");
        assert_eq!(wsp_view::worklist::show_all_of_state(&state, now, true).as_array().unwrap().len(), 4);
        let tms = wsp_view::worklist::show_of_state(&state, "tms", now).unwrap();
        assert!(!tms["groups"][0]["events"].as_array().unwrap().is_empty() && tms["hold_caption"].is_object(), "{tms}");
    }

    /// `wsp-766`: a `--json` read builds `show`'s facts only for the lists it
    /// prints — `show <slug>` one, `show --all` the open ones, `ls` none — and
    /// prints what the whole State says of them. Every list's facts was 148 s
    /// for one `show` on a store of 208 lists.
    #[test]
    fn a_json_read_builds_show_facts_only_for_the_lists_it_prints() {
        let (_env, store) = running("show-one");
        let _hooks = crate::mirror::scoped_list_hooks(crate::outputs::list_outputs, show_facts);
        for (list, ids) in [("one", ["o-1", "o-2"]), ("two", ["t-1", "t-2"]), ("six", ["x-1", "x-2"])] {
            for id in ids {
                task(&store, id, "todo");
            }
            assert_eq!(run(&store, &["new", list, list]), 0);
            assert_eq!(run(&store, &["add", list, ids[0]]), 0);
            assert_eq!(run(&store, &["add", list, ids[1]]), 0);
        }
        task(&store, "f-1", "done");
        assert_eq!(run(&store, &["new", "fin", "Fin"]), 0);
        assert_eq!(run(&store, &["add", "fin", "f-1"]), 0);
        let mut w = store.worklist("fin").unwrap();
        w.set_status(WorklistStatus::Done);
        store.save_worklist(&w).unwrap();
        let built = |argv: &[&str], flags: &[(&str, &str)]| {
            let was = show_facts_built();
            assert_eq!(dispatch(&store, &Args::synth("worklist", argv, flags)), 0);
            show_facts_built() - was
        };
        let json = [("json", "true")];
        assert_eq!(built(&["show", "two"], &json), 1, "show <slug> builds its own list's facts alone");
        assert_eq!(built(&["show"], &[("all", "true"), ("json", "true")]), 3, "show --all: the open lists");
        assert_eq!(built(&["show"], &[("all", "true"), ("json", "true"), ("include-closed", "true")]), 4);
        assert_eq!(built(&["ls"], &json), 0, "ls --json prints no list's show facts");

        // And what each prints is what the whole State says.
        let now = util::epoch_secs();
        let whole = crate::mirror::state_of(&store, crate::mirror::LOCAL);
        for id in ["one", "two", "six", "fin"] {
            let one = crate::mirror::lists_state(&store, crate::mirror::Shown::One(id));
            let drawn = wsp_view::worklist::show_of_state(&one, id, now);
            assert_eq!(drawn, wsp_view::worklist::show_of_state(&whole, id, now), "{id}");
        }
        let open = crate::mirror::lists_state(&store, crate::mirror::Shown::Open);
        assert_eq!(wsp_view::worklist::show_all_of_state(&open, now, false), wsp_view::worklist::show_all_of_state(&whole, now, false));
        let heads = crate::mirror::lists_state(&store, crate::mirror::Shown::Heads);
        assert_eq!(wsp_view::worklist::ls_of_state(&heads, now), wsp_view::worklist::ls_of_state(&whole, now));
        let rows = crate::mirror::rows_state(&store, crate::mirror::LOCAL);
        let picked = |s: &wsp_store_contract::State| wsp_view::task::ls_all(s, now);
        assert_eq!(picked(&rows), picked(&whole), "ls --json's rows");
    }

    /// `wsp-134`, Ed: configured when the group is created, with a sensible
    /// default. Said, it is taken; unsaid, the group before is inherited, so a
    /// list on opencode stays on opencode; with nothing before, `claude`.
    #[test]
    fn a_new_group_is_given_a_policy_said_inherited_or_the_default() {
        let store = scratch("policy");
        for id in ["p-1", "p-2", "p-3"] {
            task(&store, id, "todo");
        }
        assert_eq!(run(&store, &["new", "pol", "Policy"]), 0);
        assert_eq!(run(&store, &["add", "pol", "p-1"]), 0);
        assert_eq!(flagged(&store, &["add", "pol", "p-2"], &[("agent", "opencode  m/x ")]), 0);
        assert_eq!(run(&store, &["add", "pol", "p-3"]), 0);
        let g = store.worklist("pol").unwrap().groups();
        assert_eq!(g[0].agent, DEFAULT_POLICY);
        assert_eq!(g[1].agent, "opencode m/x", "said, and tidied");
        assert_eq!(g[2].agent, "opencode m/x", "inherited from the group before");
        assert_eq!(flagged(&store, &["group", "pol", "3"], &[("agent", MANUAL)]), 0);
        assert!(store.worklist("pol").unwrap().groups()[2].policy().is_none(), "and turned off");
    }

    /// `wsp-256`: each group carries its members' `after:` edges whole, an
    /// off-list one included, and `waiting` is only the run's holds — the
    /// same-group edges of members not yet started, on the group it stands at.
    #[test]
    fn show_json_carries_each_groups_edges_and_the_runs_holds() {
        let store = scratch("after-json");
        for (id, on) in [("e-1", vec![]), ("x-9", vec![]), ("e-2", vec!["e-1"]), ("e-3", vec!["x-9"]), ("e-4", vec!["e-1"])] {
            let mut t = Task::new(id, id);
            t.after = on.into_iter().map(String::from).collect();
            store.save_task(&t).unwrap();
        }
        assert_eq!(run(&store, &["new", "dep", "Dep"]), 0);
        assert_eq!(run(&store, &["add", "dep", "e-1", "e-2", "e-3"]), 0);
        assert_eq!(run(&store, &["add", "dep", "e-4"]), 0);
        let mut w = store.worklist("dep").unwrap();
        let draft = groups_json(&store, &w, &worklist::position(&store, &w, Reading::Settled), &store.tasks(), &History::default());
        assert_eq!(draft[0]["after"], json!({ "e-2": ["e-1"], "e-3": ["x-9"] }), "{draft}");
        assert_eq!(draft[0]["waiting"], json!({}), "a draft holds nothing");

        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        let v = groups_json(&store, &w, &worklist::position(&store, &w, Reading::Settled), &store.tasks(), &History::default());
        assert_eq!(v[0]["waiting"], json!({ "e-2": ["e-1"] }), "not e-3, whose edge is off the list: {v}");
        assert_eq!(v[1]["after"], json!({ "e-4": ["e-1"] }), "a cross-group edge is carried");
        assert_eq!(v[1]["waiting"], json!({}), "and held by the barrier, not by this");
    }

    /// `wsp-242`: every group has a stage and every member one, in the one
    /// call a graph makes — the barrier the run stands at with its work done
    /// is `standing` and says nobody has written, never its stop condition.
    #[test]
    fn show_json_gives_each_group_a_stage_and_each_member_one() {
        let store = scratch("stages");
        task(&store, "s-1", "review");
        task(&store, "s-2", "todo");
        assert_eq!(run(&store, &["new", "stg", "Stg"]), 0);
        assert_eq!(run(&store, &["add", "stg", "s-1"]), 0);
        assert_eq!(run(&store, &["add", "stg", "s-2"]), 0);
        let mut w = store.worklist("stg").unwrap();
        let mut groups = w.groups();
        groups[0].stop = "if the spike goes badly, flag Ed".into();
        w.set_groups(&groups);
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        let v = groups_json(&store, &w, &worklist::position(&store, &w, Reading::Settled), &store.tasks(), &History::default());
        assert_eq!(v[0]["stage"]["text"], "Standing — nobody has written", "{v}");
        assert_eq!(v[0]["stages"]["s-1"]["word"], "at review");
        assert_eq!(v[1]["stage"]["word"], "not reached");
        let made = store.task("s-2").unwrap().created;
        assert_eq!(v[1]["stages"], json!({ "s-2": { "word": "not started", "text": "Not started", "from": "status", "at": made, "since": made } }));
    }

    /// `wsp-255`: each member's timeline, and each group's three times, in
    /// the same call — a passed group started at the list's start, settled
    /// at its member's review and was decided at its verdict's instant; the
    /// group after it started at that instant and has neither of the others.
    #[test]
    fn show_json_gives_each_member_its_timeline_and_each_group_its_times() {
        let store = scratch("times");
        task(&store, "s-1", "review");
        task(&store, "s-2", "doing");
        for (id, log) in [
            ("s-1", "- 2026-10-08T08:00:00Z claimed by pane w1:p1\n- 2026-10-08T08:30:00Z review: built it\n"),
            ("s-2", "- 2026-10-08T09:01:00Z claimed by pane w1:p2\n"),
        ] {
            let mut t = store.task(id).unwrap();
            crate::model::set_section_in(&mut t.body, "Log", log);
            store.save_task(&t).unwrap();
        }
        assert_eq!(run(&store, &["new", "tms", "Tms"]), 0);
        assert_eq!(run(&store, &["add", "tms", "s-1"]), 0);
        assert_eq!(run(&store, &["add", "tms", "s-2"]), 0);
        let mut w = store.worklist("tms").unwrap();
        let mut groups = w.groups();
        groups[0].verdict = "2026-10-08T09:00:00Z Group passes.".into();
        w.set_groups(&groups);
        crate::model::set_section_in(&mut w.body, "Log", "- 2026-10-08T07:55:00Z started · go\n- 2026-10-08T09:00:00Z passed s-1 · Group passes.\n");
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        let w = store.worklist("tms").unwrap();
        let h = history::of(&w, &w.groups());
        let v = groups_json(&store, &w, &worklist::position(&store, &w, Reading::Settled), &store.tasks(), &h);

        let words: Vec<(&str, &str)> = v[0]["member_stages"]["s-1"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| (s["word"].as_str().unwrap(), s["at"].as_str().unwrap_or("")))
            .collect();
        assert_eq!(words[1..], [("working", "2026-10-08T08:00:00Z"), ("at review", "2026-10-08T08:30:00Z")], "{v}");
        assert_eq!(
            (&v[0]["started_at"], &v[0]["settled_at"], &v[0]["decided_at"]),
            (&json!("2026-10-08T07:55:00Z"), &json!("2026-10-08T08:30:00Z"), &json!("2026-10-08T09:00:00Z"))
        );
        assert_eq!(
            (&v[1]["started_at"], &v[1]["settled_at"], &v[1]["decided_at"]),
            (&json!("2026-10-08T09:00:00Z"), &json!(null), &json!(null)),
            "a member still working settles nothing, and nobody has written at its barrier"
        );
        assert_eq!(v[1]["stages"]["s-2"]["word"], "started", "wsp-242's map is as it was: {v}");
        assert_eq!(v[1]["member_stages"]["s-2"][1], json!({ "word": "started", "at": "2026-10-08T09:01:00Z" }), "claimed, nothing said, and the timeline ends there too");
        // `wsp-274`: each member's stage says since when, and it is the
        // timeline's last entry.
        for (g, m) in [(0, "s-1"), (1, "s-2")] {
            let last = v[g]["member_stages"][m].as_array().and_then(|a| a.last()).map(|s| s["at"].clone());
            assert_eq!(Some(v[g]["stages"][m]["since"].clone()), last, "{m}: {v}");
        }
    }

    /// The list half of the refusals, through the verbs: a member may not be
    /// put after a task that rests on it.
    #[test]
    fn add_and_mv_refuse_to_put_a_rested_on_task_in_a_later_group() {
        let store = scratch("after-order");
        task(&store, "o-1", "todo");
        let mut t = Task::new("o-2", "o-2");
        t.after = vec!["o-1".into()];
        store.save_task(&t).unwrap();
        assert_eq!(run(&store, &["new", "ord", "Ord"]), 0);
        assert_eq!(run(&store, &["add", "ord", "o-2"]), 0);
        assert_eq!(run(&store, &["add", "ord", "o-1"]), 1, "o-1 would be in group 2, after o-2");
        assert_eq!(flagged(&store, &["add", "ord", "o-1"], &[("group", "1")]), 0, "one group is in order");
        assert_eq!(flagged(&store, &["mv", "ord", "o-1"], &[("after", "1")]), 1);
        assert_eq!(store.worklist("ord").unwrap().groups().len(), 1, "refused, so unwritten");
    }

    /// A list from before groups had a line stays run by hand when it grows,
    /// because the rules it runs under live in its prose, not here.
    #[test]
    fn a_group_added_to_a_list_from_before_policies_stays_manual() {
        let store = scratch("legacy");
        for id in ["l-1", "l-2"] {
            task(&store, id, "todo");
        }
        let mut w = Worklist::new("old", "Old");
        w.set_groups(&[Group { members: vec!["l-1".into()], ..Group::default() }]);
        store.save_worklist(&w).unwrap();
        assert_eq!(run(&store, &["add", "old", "l-2"]), 0);
        assert_eq!(store.worklist("old").unwrap().groups()[1].agent, "", "no line, as before");

        // And in front of all of them: a new first group has nothing before
        // it, and still is not handed `claude` on a list from before this.
        assert_eq!(flagged(&store, &["mv", "old", "l-2"], &[("after", "0")]), 0);
        let g = store.worklist("old").unwrap().groups();
        assert_eq!(g[0].members, vec!["l-2"], "it moved to the front");
        assert_eq!(g[0].agent, "", "and inherits manual from the list it joined");
    }

    fn flagged(store: &Store, argv: &[&str], flags: &[(&str, &str)]) -> i32 {
        dispatch(store, &Args::synth("worklist", argv, flags))
    }

    /// `wsp-609`: a stop line wsp would not run as written — its label left at
    /// the front of the command, or a first word that is no program — is refused
    /// where it is written, and a several-word label is read as one.
    #[test]
    fn stop_checks_refuse_a_line_whose_label_would_run_and_read_a_label_of_several_words() {
        let store = scratch("stop-label");
        task(&store, "s-1", "todo");
        assert_eq!(run(&store, &["new", "stops", "stop lines"]), 0);
        assert_eq!(run(&store, &["add", "stops", "s-1"]), 0);
        let file = store.root.join("stops.md");
        let from = file.display().to_string();
        for bad in ["- web-chrome ctl (5 min): true\n", "- gate: wsp-no-such-program-anywhere\n"] {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(flagged(&store, &["stop-checks", "stops", "1"], &[("from", &from)]), 2, "{bad}");
            assert!(groups_of(&store, "stops")[0].stop_checks.is_empty(), "{bad} was written");
        }
        std::fs::write(&file, "- web-chrome ctl and workspace (1m): true\n").unwrap();
        assert_eq!(flagged(&store, &["stop-checks", "stops", "1"], &[("from", &from)]), 0);
        let items = &groups_of(&store, "stops")[0].stop_checks;
        let step = crate::check::step_of(&items[0], crate::check::Of::Project).unwrap();
        assert_eq!((step.name.as_str(), step.command.as_str()), ("web-chrome ctl and workspace", "true"));
    }

    fn groups_of(store: &Store, id: &str) -> Vec<Group> {
        store.worklist(id).expect("the list").groups()
    }

    fn list_log(store: &Store, id: &str) -> String {
        store.worklist(id).expect("the list").section("Log").unwrap_or_default()
    }

    const HOST_TCP: &str = "Likely files: crates/wire/src/host_tcp.rs (the accept loop).";

    /// `wsp-1009`: a list edit made after a member's wait is checked against
    /// it, and refused where the awaited list or row would then need the member.
    #[test]
    fn a_list_edit_that_leaves_a_wait_unable_to_finish_is_refused() {
        let store = scratch("stuck");
        for id in ["a-1", "b-1", "b-2", "c-1"] {
            store.save_task(&Task::new(id, id)).unwrap();
        }
        for (list, row) in [("mine", "a-1"), ("awaited", "b-1"), ("successor", "c-1")] {
            assert_eq!(run(&store, &["new", list, list]), 0);
            assert_eq!(run(&store, &["add", list, row]), 0);
        }
        let mut a1 = store.find_task("a-1").unwrap();
        a1.after = vec!["awaited".into(), "b-2".into()];
        store.save_task(&a1).unwrap();

        // The awaited list put behind the member's.
        assert_eq!(run(&store, &["after", "awaited", "mine"]), 1);
        assert!(store.worklist("awaited").unwrap().after.is_empty(), "and nothing written");
        let mut next = store.worklist("awaited").unwrap();
        next.after = vec!["mine".into()];
        let why = crate::after::refuse_stuck(&store, &[next]).unwrap_err();
        assert!(why.contains("a-1 rests on awaited") && why.contains("`mine`"), "{why}");

        // The awaited row added to a list that waits on the member's.
        assert_eq!(run(&store, &["after", "successor", "mine"]), 0);
        assert_eq!(run(&store, &["add", "successor", "b-2"]), 1);
        assert_eq!(groups_of(&store, "successor").len(), 1);
        // Through a row of the awaited list, too.
        assert_eq!(flagged(&store, &["add", "successor", "b-1"], &[("also", ""), ("why", "both")]), 1);
        assert_eq!(groups_of(&store, "successor").len(), 1);

        // A move out of the list behind is judged on where the row ends up.
        assert_eq!(run(&store, &["add", "awaited", "c-1"]), 1);
        assert_eq!(flagged(&store, &["add", "awaited", "c-1"], &[("move", "")]), 0);
    }

    /// `wsp-859`: two rows naming one file put in one group, by `add --group`
    /// or by `mv --group`, are warned and logged with the file and both rows.
    /// A warning, not a refusal: the edit goes through.
    #[test]
    fn rows_naming_one_file_put_in_one_group_are_warned_with_the_file_and_both_rows() {
        let (_env, store) = running("same-file");
        row_with(&store, "o-1", HOST_TCP);
        row_with(&store, "o-2", "Done when: crates/wire/src/host_tcp.rs reads the port from the config.");
        row_with(&store, "o-3", HOST_TCP);
        assert_eq!(run(&store, &["new", "sf", "Same file"]), 0);
        no_outputs(&store, "sf");
        assert_eq!(run(&store, &["add", "sf", "o-1"]), 0);
        assert_eq!(flagged(&store, &["add", "sf", "o-2"], &[("group", "1")]), 0, "warned, not refused");
        assert_eq!(groups_of(&store, "sf")[0].members, vec!["o-1", "o-2"]);
        let log = list_log(&store, "sf");
        assert!(log.contains("same file in group 1: o-1 ~ o-2 both name crates/wire/src/host_tcp.rs"), "{log}");

        assert_eq!(run(&store, &["add", "sf", "o-3"]), 0);
        assert_eq!(flagged(&store, &["mv", "sf", "o-3"], &[("group", "1")]), 0);
        let log = list_log(&store, "sf");
        assert!(log.contains("o-1 ~ o-3 both name crates/wire/src/host_tcp.rs"), "{log}");
        assert!(log.contains("o-2 ~ o-3 both name crates/wire/src/host_tcp.rs"), "{log}");
        assert_eq!(log.matches("o-1 ~ o-2").count(), 1, "a pair already in the group is not said again: {log}");

        // Typed together into one new group is the same thing.
        row_with(&store, "o-4", HOST_TCP);
        row_with(&store, "o-5", HOST_TCP);
        assert_eq!(run(&store, &["add", "sf", "o-4", "o-5"]), 0);
        assert!(list_log(&store, "sf").contains("same file in group 2: o-4 ~ o-5"), "{}", list_log(&store, "sf"));
    }

    /// `wsp-1165`: the warning offers to chain only the pair, one `wsp after`
    /// a pair, before the move to a later group.
    #[test]
    fn the_same_file_warning_offers_to_chain_only_the_pair() {
        let pairs = vec![
            ("o-1".to_string(), "o-2".to_string(), vec!["src/a.rs".to_string()]),
            ("o-3".to_string(), "o-4".to_string(), vec!["src/b.rs".to_string()]),
        ];
        let said = same_file_warning("sf", 2, &pairs).join("\n");
        assert!(said.contains("`wsp after o-2 o-1`") && said.contains("`wsp after o-4 o-3`"), "{said}");
        assert!(said.find("wsp after").unwrap() < said.find("wsp worklist mv sf o-2 --after 2").unwrap(), "the chain comes first: {said}");
        assert!(said.contains("o-1 ~ o-2 both name src/a.rs"), "{said}");
        assert!(same_file_warning("sf", 2, &[]).is_empty());
    }

    /// `wsp-859`: rows with disjoint files join one group as before, and the
    /// same two rows naming one file in consecutive groups are accepted
    /// without a word.
    #[test]
    fn disjoint_rows_share_a_group_and_one_file_in_consecutive_groups_is_said_nothing_of() {
        let (_env, store) = running("same-file-not");
        row_with(&store, "d-1", HOST_TCP);
        row_with(&store, "d-2", "Likely files: crates/wire/src/host_unix.rs.");
        assert_eq!(run(&store, &["new", "dj", "Disjoint"]), 0);
        no_outputs(&store, "dj");
        assert_eq!(run(&store, &["add", "dj", "d-1"]), 0);
        assert_eq!(flagged(&store, &["add", "dj", "d-2"], &[("group", "1")]), 0);
        assert_eq!(groups_of(&store, "dj")[0].members, vec!["d-1", "d-2"]);
        assert!(!list_log(&store, "dj").contains("same file"), "{}", list_log(&store, "dj"));

        row_with(&store, "c-1", HOST_TCP);
        row_with(&store, "c-2", HOST_TCP);
        assert_eq!(run(&store, &["new", "cg", "Consecutive"]), 0);
        no_outputs(&store, "cg");
        assert_eq!(run(&store, &["add", "cg", "c-1"]), 0);
        assert_eq!(run(&store, &["add", "cg", "c-2"]), 0);
        assert_eq!(groups_of(&store, "cg").len(), 2, "one group each");
        assert!(!list_log(&store, "cg").contains("same file"), "{}", list_log(&store, "cg"));
        let shared = crate::duplicate::shared_files(&store.task("c-1").unwrap(), &store.task("c-2").unwrap());
        assert_eq!(shared, vec!["crates/wire/src/host_tcp.rs"], "the pair does overlap; it is the groups that keep them apart");
    }

    /// `wsp-560`: the start names the groups a kind would narrow: not the last
    /// (always a full run), not one already finished, not one with a kind.
    #[test]
    fn the_start_names_the_groups_with_no_kind_that_a_kind_would_narrow() {
        let g = |kind: &str| Group { members: vec!["a-1".into()], kind: kind.into(), ..Default::default() };
        let groups = vec![g(""), g("components"), g(""), g(""), g("")];
        assert_eq!(unkinded_groups(&groups, 0), vec![1, 3, 4]);
        assert_eq!(unkinded_groups(&groups, 3), vec![4], "groups already finished are not asked about");
        assert!(unkinded_groups(&groups[..1], 0).is_empty(), "a lone group is the last one");
        let line = unkinded_line("fleet", &[1, 3]);
        assert!(line.contains("group 1, 3 of `fleet` has no kind") && line.contains("worklist group fleet N --kind"), "{line}");
    }

    /// `wsp-240`: a caption on the list at `new`, on a group where `add`
    /// makes one, and through `group` on a group the run has already passed —
    /// a caption is what the group is called and nothing the run reads, so
    /// the window that freezes its members does not freeze its name.
    #[test]
    fn a_caption_is_given_at_new_at_add_and_on_any_group_run_or_not() {
        let store = scratch("caption");
        for id in ["k-1", "k-2", "k-3", "k-4"] {
            task(&store, id, "todo");
        }
        assert_eq!(flagged(&store, &["new", "cap", "gpui migration: the chrome leaves imgui"], &[("caption", "Move the chrome to gpui")]), 0);
        assert_eq!(store.worklist("cap").unwrap().caption.as_deref(), Some("Move the chrome to gpui"));
        assert_eq!(flagged(&store, &["add", "cap", "k-1", "k-2"], &[("caption", "Three spikes: go or no-go")]), 0);
        assert_eq!(run(&store, &["add", "cap", "k-3"]), 0);
        assert_eq!(flagged(&store, &["add", "cap", "k-4"], &[("group", "1"), ("caption", "Joined")]), 2, "a caption names a new group");
        let g = groups_of(&store, "cap");
        assert_eq!(g[0].caption, "Three spikes: go or no-go");
        assert_eq!(g[1].caption, "");

        started(&store, "cap");
        crossed(&store, "cap", 1);
        assert_ne!(flagged(&store, &["group", "cap", "1"], &[("parallel", "2")]), 0, "group 1 has run");
        assert_eq!(flagged(&store, &["group", "cap", "1"], &[("caption", "Spikes decided gpui")]), 0, "and is still renamed");
        assert_eq!(groups_of(&store, "cap")[0].caption, "Spikes decided gpui");
        assert_eq!(flagged(&store, &["group", "cap", "1"], &[("caption", "none")]), 0);
        assert_eq!(groups_of(&store, "cap")[0].caption, "", "none takes it off");
        assert_eq!(flagged(&store, &["group", "cap", "2"], &[("caption", &"x".repeat(61))]), 2, "past sixty");
    }

    /// What `worklist show --json` and `ls --json` carry: the list's caption,
    /// and each group's, an unnamed group named by its members.
    #[test]
    fn the_json_carries_the_lists_caption_and_every_groups() {
        let store = scratch("caption-json");
        let mut t = Task::new("gpui: IME preedit (marked text) is not drawn in a pane — the wire has none", "k-392");
        t.caption = None;
        store.save_task(&t).unwrap();
        task(&store, "k-393", "todo");
        let mut w = Worklist::new("cj", "The chrome leaves imgui for gpui (compound-332)");
        w.set_groups(&[
            Group { members: vec!["k-392".into()], ..Group::default() },
            Group { members: vec!["k-392".into(), "k-393".into()], caption: "Close the gaps".into(), ..Group::default() },
            Group { members: vec!["k-392".into(), "k-393".into()], ..Group::default() },
        ]);
        store.save_worklist(&w).unwrap();

        let w = store.worklist("cj").unwrap();
        assert_eq!(worklist_json(&store, &w)["caption"], json!({ "text": "The chrome leaves imgui for gpui", "from": "title" }));
        let got: Vec<_> = group_captions(&store, &w.groups(), &std::cell::OnceCell::new()).iter().map(|c| c.json()).collect();
        assert_eq!(
            got,
            vec![
                json!({ "text": "IME preedit is not drawn in a pane", "from": "member" }),
                json!({ "text": "Close the gaps", "from": "authored" }),
                json!({ "text": "IME preedit is not drawn in a pane and 1 more", "from": "members" }),
            ]
        );
    }

    fn started(store: &Store, id: &str) {
        let mut w = store.worklist(id).expect("the list");
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
    }

    /// A barrier somebody passed, written the way `go` writes it.
    ///
    /// The position is the first group nobody has done this to, so a test that
    /// wants a run to be standing *at* group 2 has to say that a person took it
    /// past group 1. Members finishing does not do it and must not.
    fn crossed(store: &Store, id: &str, n: usize) {
        let mut w = store.worklist(id).expect("the list");
        let mut groups = w.groups();
        groups[n - 1].verdict = "2026-08-20T09:00:00Z passed".into();
        w.set_groups(&groups);
        store.save_worklist(&w).unwrap();
    }

    /// The shape the composing path actually takes: a list, then one call per
    /// group, in the order the groups run. Each call is a group of its own,
    /// because that is what "one group, then the next" means when you are
    /// typing it — and a member is stored under the id the store resolved it
    /// to, never the suffix somebody typed.
    #[test]
    fn each_add_is_a_group_and_a_member_is_stored_as_the_id_it_resolved_to() {
        let store = scratch("compose");
        for id in ["wl-001", "wl-002", "wl-003", "wl-004"] {
            task(&store, id, "todo");
        }
        assert_eq!(run(&store, &["new", "batch", "Overnight batch"]), 0);
        assert_eq!(run(&store, &["add", "batch", "001"]), 0);
        assert_eq!(run(&store, &["add", "batch", "wl-002", "wl-003"]), 0);

        let gs = groups_of(&store, "batch");
        assert_eq!(gs.len(), 2, "one call, one group");
        assert_eq!(gs[0].members, ["wl-001"], "a suffix is stored as the id it names");
        assert_eq!(gs[1].members, ["wl-002", "wl-003"], "in the order they were typed");

        assert_eq!(flagged(&store, &["add", "batch", "wl-004"], &[("group", "2")]), 0);
        assert_eq!(groups_of(&store, "batch")[1].members, ["wl-002", "wl-003", "wl-004"]);
    }

    /// The window is what a *run* imposes, and a draft has no run. A plan
    /// composed out of the backlog legitimately holds work already at `review`
    /// — design-only tasks reach it before anything is spawned — and refusing
    /// the edit because that group "is finished" would be a refusal on the
    /// reading pass the whole design exists to invite.
    #[test]
    fn a_draft_is_editable_all_the_way_down_however_its_members_stand() {
        let store = scratch("draft");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "done");
        task(&store, "wl-003", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);

        assert_eq!(run(&store, &["rm", "batch", "wl-001"]), 0, "nothing has started, so nothing is behind");
        assert_eq!(groups_of(&store, "batch").len(), 2, "and the emptied group went with it");
    }

    /// `worklist-051`. The promise every dry run in wsp makes: what `-n` says
    /// is what dropping it then does, asserted by doing exactly that.
    ///
    /// The consequence being previewed is the one nothing else prints. Removing
    /// the only member of group 2 drops the group, which **renumbers 3 into 2**
    /// — and a group number is what the reader has to type next, at `worklist
    /// mv --group N` and `worklist group <slug> N`. `wsp worklist show` can be
    /// read before and after and the renumbering worked out; it cannot be
    /// asked. So the preview names the group by the position it has *now*,
    /// which is the one on the screen the reader is looking at.
    ///
    /// And the store is untouched, which here is the whole verb: `rm` mutates a
    /// copy of the groups and saves once at the end, so the dry run is that
    /// function with the save skipped rather than a second account of it.
    #[test]
    fn what_a_dry_run_of_worklist_rm_says_is_what_the_removal_then_does() {
        let store = scratch("wl-foresee");
        for id in ["wl-001", "wl-002", "wl-003"] {
            task(&store, id, "todo");
        }
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);
        let before = groups_of(&store, "batch");
        let logged = store.worklist("batch").expect("the list").body.clone();

        assert_eq!(flagged(&store, &["rm", "batch", "wl-002"], &[("dry-run", "true")]), 0);
        assert_eq!(
            groups_of(&store, "batch").iter().map(|g| g.members.clone()).collect::<Vec<_>>(),
            before.iter().map(|g| g.members.clone()).collect::<Vec<_>>(),
            "a dry run took a member out"
        );
        assert_eq!(
            store.worklist("batch").expect("the list").body,
            logged,
            "a dry run wrote a line into the list's log"
        );

        // The same call without the word, and it has to agree.
        assert_eq!(run(&store, &["rm", "batch", "wl-002"]), 0);
        let after = groups_of(&store, "batch");
        assert_eq!(after.len(), 2, "the emptied group was not dropped");
        assert_eq!(after[1].members, ["wl-003"], "group 3 did not become group 2");
    }

    /// A dry run that reported a removal the verb would have refused would be
    /// lying in the one direction that costs work, so `-n` is read *after* both
    /// refusals rather than before them — the arrangement `checkout --rm -n`
    /// settled on, arriving here for the same reason.
    ///
    /// Both refusals: a member the list does not hold, and the frozen window.
    /// Neither is reachable by looking at the list, because the window is a
    /// fact about the *run* — where it is up to — rather than about the
    /// membership.
    #[test]
    fn a_dry_run_of_worklist_rm_refuses_everything_the_removal_would_refuse() {
        let store = scratch("wl-foresee-refuse");
        for id in ["wl-001", "wl-002", "wl-003"] {
            task(&store, id, "todo");
        }
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);
        started(&store, "batch");
        crossed(&store, "batch", 1);

        let dry = &[("dry-run", "true")];
        assert_eq!(flagged(&store, &["rm", "batch", "wl-001"], dry), 1, "behind the position: history");
        assert_eq!(flagged(&store, &["rm", "batch", "wl-002"], dry), 1, "at the position: the barrier");
        assert_eq!(flagged(&store, &["rm", "batch", "wl-404"], dry), 1, "not a member of this list");
        assert_eq!(flagged(&store, &["rm", "batch", "wl-003"], dry), 0, "ahead of the work, and open");
        assert_eq!(groups_of(&store, "batch").len(), 3, "a refused dry run moved something");
    }

    /// `wsp-150`: inside the group being run, a member's own line may change
    /// until that member starts — and only until. The run is a real one here:
    /// group 1 is wsp's, one member is at `doing` and another is claimed while
    /// still at `todo`, and the third has not been touched.
    #[test]
    fn a_member_not_yet_started_takes_a_new_agent_line_in_the_running_group_and_one_that_has_started_is_refused() {
        let (_env, store) = running("member-line");
        for (id, status) in [("ml-1", "doing"), ("ml-2", "todo"), ("ml-3", "todo"), ("ml-4", "todo")] {
            task(&store, id, status);
        }
        run(&store, &["new", "mix", "m"]);
        assert_eq!(flagged(&store, &["add", "mix", "ml-1", "ml-2", "ml-3"], &[("agent", "opencode m-free")]), 0);
        run(&store, &["add", "mix", "ml-4"]);
        started(&store, "mix");
        store.set_claim("ml-2", json!({ "workspace_id": "cpd-9" }));

        // The group's own line is changed with a reason (`wsp-629`), and not
        // without one; its cap and membership stay frozen with it.
        assert_eq!(flagged(&store, &["group", "mix", "1"], &[("agent", "claude")]), 2, "a reason is owed");
        assert_eq!(flagged(&store, &["group", "mix", "1"], &[("agent", "claude"), ("parallel", "2")]), 1, "the cap is still frozen");
        assert_eq!(groups_of(&store, "mix")[0].agent, "opencode m-free");
        assert_eq!(flagged(&store, &["group", "mix", "1"], &[("agent", "claude"), ("why", "the free model is gone")]), 0);
        assert_eq!(groups_of(&store, "mix")[0].agent, "claude");
        assert_eq!(flagged(&store, &["group", "mix", "1"], &[("agent", "opencode m-free"), ("why", "put back")]), 0);
        assert!(groups_of(&store, "mix")[0].member_agents.is_empty(), "no member's own line moved with it");

        assert_eq!(flagged(&store, &["member", "mix", "ml-3"], &[("agent", "claude opus high")]), 0, "not started: open");
        assert_eq!(groups_of(&store, "mix")[0].member_agents.get("ml-3").map(String::as_str), Some("claude opus high"));
        assert_eq!(groups_of(&store, "mix")[0].policy_for("ml-3").unwrap().kind, "claude", "and it is what the spawn reads");

        assert_eq!(flagged(&store, &["member", "mix", "ml-1"], &[("agent", "claude")]), 1, "doing: refused");
        assert_eq!(member_started(&store, "ml-1").as_deref(), Some("doing"), "and the reason names how it started");
        assert_eq!(flagged(&store, &["member", "mix", "ml-2"], &[("agent", "claude")]), 1, "claimed at todo: refused");
        assert_eq!(member_started(&store, "ml-2").as_deref(), Some("todo · claimed in cpd-9"));
        let g = &groups_of(&store, "mix")[0];
        assert!(!g.member_agents.contains_key("ml-1") && !g.member_agents.contains_key("ml-2"), "a refusal writes nothing");

        assert_eq!(flagged(&store, &["member", "mix", "ml-3"], &[("agent", "none")]), 0, "none puts it back on the group's");
        assert!(groups_of(&store, "mix")[0].member_agents.is_empty());
        assert_eq!(flagged(&store, &["member", "mix", "ml-3"], &[("agent", MANUAL)]), 2, "a member is not run by hand alone");

        // A group ahead of the work takes a member's line too, and so does
        // `add` joining a group: there it is the joining members' own line.
        assert_eq!(flagged(&store, &["member", "mix", "ml-4"], &[("agent", "claude")]), 0);
        task(&store, "ml-5", "todo");
        assert_eq!(flagged(&store, &["add", "mix", "ml-5"], &[("group", "2"), ("agent", "opencode m-free")]), 0);
        let g = &groups_of(&store, "mix")[1];
        assert_eq!(g.agent, "opencode m-free", "inherited by the new group");
        assert_eq!(g.member_agents.get("ml-4").map(String::as_str), Some("claude"));
        assert!(!g.member_agents.contains_key("ml-5"), "the group's own line said again is no override");

        // And it travels with the member.
        assert_eq!(flagged(&store, &["mv", "mix", "ml-4"], &[("after", "2")]), 0);
        assert_eq!(groups_of(&store, "mix")[2].member_agents.get("ml-4").map(String::as_str), Some("claude"));
    }

    /// The rule the whole verb set is built on: a group at or behind the
    /// position is frozen. Editing what has run rewrites history; editing what
    /// is running changes the membership of a barrier already being waited on,
    /// which is the `batch` handbook failure with the disagreement inside one
    /// record.
    #[test]
    fn a_running_list_refuses_every_edit_at_or_behind_where_it_is_up_to() {
        let store = scratch("frozen");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "doing");
        task(&store, "wl-003", "todo");
        task(&store, "wl-004", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);
        started(&store, "batch");
        crossed(&store, "batch", 1);

        // Group 1 has landed and its barrier was passed, group 2 is being
        // waited on, group 3 is ahead.
        assert_eq!(run(&store, &["rm", "batch", "wl-001"]), 1, "behind the position: history");
        assert_eq!(run(&store, &["rm", "batch", "wl-002"]), 1, "at the position: the barrier");
        assert_eq!(
            flagged(&store, &["add", "batch", "wl-004"], &[("group", "1")]),
            1,
            "and adding behind the position is the same edit from the other side"
        );
        assert_eq!(
            flagged(&store, &["group", "batch", "2"], &[("parallel", "2")]),
            1,
            "a cap on the group being run is a change to what is in flight"
        );

        assert_eq!(run(&store, &["rm", "batch", "wl-003"]), 0, "ahead of the work, and open");
        assert_eq!(
            run(&store, &["add", "batch", "wl-004"]),
            0,
            "and a new group at the end can never disagree with anything"
        );
    }

    /// `wsp-206`: a verifier found the live group's stop asserting something
    /// false, and the only place a correction could go was a decision on one
    /// member that the barrier agent was trusted to find. The stop is the
    /// one field of the running group nothing has read as a barrier yet, so it
    /// may be corrected. The reason is required, because the edit changes a
    /// running plan, and it goes in the list's log.
    #[test]
    fn the_running_groups_stop_is_corrected_with_a_logged_reason_and_nothing_else_of_it_is() {
        let store = scratch("amend-stop");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "doing");
        task(&store, "wl-003", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);
        flagged(&store, &["group", "batch", "2"], &[("stop", "sonnet is priced 3/15")]);
        started(&store, "batch");
        crossed(&store, "batch", 1);

        assert_eq!(
            flagged(&store, &["group", "batch", "2"], &[("stop", "sonnet stays at 2/10")]),
            2,
            "a running plan is not changed without saying why"
        );
        assert_eq!(groups_of(&store, "batch")[1].stop, "sonnet is priced 3/15");

        let why = "the vendor cancelled the step";
        assert_eq!(
            flagged(&store, &["group", "batch", "2"], &[("stop", "sonnet stays at 2/10"), ("why", why)]),
            0
        );
        let w = store.worklist("batch").unwrap();
        assert_eq!(w.groups()[1].stop, "sonnet stays at 2/10", "the barrier is handed the correction");
        let log = w.section("Log").unwrap_or_default();
        assert!(log.contains(why) && log.contains("amended while it runs"), "and the reason is on the record: {log}");

        assert_eq!(
            flagged(&store, &["group", "batch", "2"], &[("parallel", "2"), ("why", why)]),
            1,
            "a cap is still what is in flight, reason or none"
        );
        assert_eq!(
            flagged(&store, &["group", "batch", "1"], &[("stop", "rewritten"), ("why", why)]),
            1,
            "a barrier already passed is history"
        );
    }

    /// The window closes when the barrier row opens, because the barrier
    /// agent's work order is composed with the stop at that moment. A `hold`
    /// settles the row, and the recheck is composed afresh, so the window
    /// opens again for it.
    #[test]
    fn the_running_groups_stop_is_refused_once_its_barrier_is_being_checked() {
        let store = scratch("amend-at-barrier");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "review");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        started(&store, "batch");
        crossed(&store, "batch", 1);

        let mut row = Task::new(&crate::cycle::barrier_title("batch", 2), "wl-900");
        row.tags = vec![crate::cycle::BARRIER_TAG.to_string()];
        row.status_raw = "doing".into();
        store.save_task(&row).unwrap();

        let amend = [("stop", "corrected"), ("why", "it was wrong")];
        assert_eq!(flagged(&store, &["group", "batch", "2"], &amend), 1, "its agent was handed the stop as it was");
        assert_eq!(groups_of(&store, "batch")[1].stop, "");

        row.status_raw = "review".into();
        store.save_task(&row).unwrap();
        assert_eq!(flagged(&store, &["group", "batch", "2"], &amend), 0, "held: the recheck reads it afresh");
        assert_eq!(groups_of(&store, "batch")[1].stop, "corrected");
    }

    // ---- group --drop (`wsp-232`) ----

    /// gpui-migration's phantom group, rebuilt: group 1 passed, the run at a
    /// group 2 made of a verdict's words with two real rows in it — one
    /// done, one running and also in group 3, as compound-357 was. `rm`
    /// cannot take it out; `--drop` can, with a reason, and the run then
    /// stands at the group the plan said came next.
    #[test]
    fn a_group_made_in_error_is_dropped_while_it_runs_and_the_run_stands_at_the_next() {
        let store = scratch("drop-phantom");
        task(&store, "wl-001", "review");
        // Closed as superseded by the time anybody dropped it, as compound-196
        // was: done, in no other group, and no reason to keep the phantom.
        task(&store, "wl-196", "done");
        task(&store, "wl-357", "doing");
        task(&store, "wl-358", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-357", "wl-358"]);
        let mut w = store.worklist("batch").unwrap();
        let mut groups = w.groups();
        let words = ["Keystrokes", "in", "a", "field", "wl-196", "(hand", "cursor):", "wl-357", "owns"];
        groups.insert(1, Group { members: words.iter().map(|s| s.to_string()).collect(), ..Group::default() });
        w.set_groups(&groups);
        store.save_worklist(&w).unwrap();
        started(&store, "batch");
        crossed(&store, "batch", 1);
        let at = |store: &Store| worklist::position(store, &store.worklist("batch").unwrap(), Reading::Settled).at;
        assert_eq!(at(&store), Some(2), "the run stands at the phantom");

        assert_eq!(run(&store, &["rm", "batch", "wl-196"]), 1, "one member at a time is still the barrier being edited");
        assert_eq!(flagged(&store, &["group", "batch", "2"], &[("drop", "true")]), 2, "not without saying why");
        assert_eq!(groups_of(&store, "batch").len(), 3);

        let why = "made by wsp-232 from group 1's verdict";
        assert_eq!(flagged(&store, &["group", "batch", "2"], &[("drop", "true"), ("why", why)]), 0);
        let members: Vec<Vec<String>> = groups_of(&store, "batch").into_iter().map(|g| g.members).collect();
        assert_eq!(members, [vec!["wl-001"], vec!["wl-357", "wl-358"]], "the phantom is gone and nothing else moved");
        assert_eq!(at(&store), Some(2), "and the run stands at what the plan had next");
        let log = store.worklist("batch").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("dropped while it runs") && log.contains(why), "the reason is on the record: {log}");

        assert_eq!(
            flagged(&store, &["group", "batch", "1"], &[("drop", "true"), ("why", why)]),
            1,
            "a group already passed is history"
        );
    }

    /// What `--drop` will not do to a running group: take one whose barrier
    /// is being checked, or take a member that has started out of the run
    /// altogether. Ahead of the run it is `rm` of every member, and wants no
    /// reason.
    #[test]
    fn a_running_group_is_not_dropped_out_from_under_its_barrier_or_its_started_work() {
        let store = scratch("drop-refused");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "doing");
        task(&store, "wl-003", "todo");
        task(&store, "wl-004", "todo");
        run(&store, &["new", "batch", "b"]);
        for id in ["wl-001", "wl-002", "wl-003", "wl-004"] {
            run(&store, &["add", "batch", id]);
        }
        started(&store, "batch");
        crossed(&store, "batch", 1);
        let drop = [("drop", "true"), ("why", "a mistake")];

        assert_eq!(flagged(&store, &["group", "batch", "2"], &drop), 1, "wl-002 is doing and in no other group");
        assert_eq!(groups_of(&store, "batch").len(), 4);

        assert_eq!(flagged(&store, &["group", "batch", "4"], &[("drop", "true"), ("dry-run", "true")]), 0);
        assert_eq!(groups_of(&store, "batch").len(), 4, "-n looks and moves nothing");
        assert_eq!(flagged(&store, &["group", "batch", "4"], &[("drop", "true")]), 0, "ahead of the run, no reason owed");
        assert_eq!(groups_of(&store, "batch").len(), 3);

        let mut b = store.find_task("wl-002").unwrap();
        b.status_raw = "review".into();
        store.save_task(&b).unwrap();
        crossed(&store, "batch", 2);
        checking(&store, "batch", 3, "wl-900");
        assert_eq!(flagged(&store, &["group", "batch", "3"], &drop), 1, "its barrier agent is reading it");
        assert_eq!(groups_of(&store, "batch").len(), 3);
    }

    // ---- a settled barrier ends its own check (`wsp-230`) ----

    fn claimed(store: &Store, id: &str) {
        store.set_claim(id, json!({ "agent_id": format!("agent-{id}") }));
    }

    fn checks_ending() -> Vec<String> {
        crate::cycle::tests::CHECKS_ENDING.with(|s| s.borrow_mut().drain(..).collect())
    }

    /// A run of two groups, standing at barrier 1 with its check claimed.
    fn at_barrier_one(tag: &str) -> Store {
        let store = scratch(tag);
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        task(&store, "wl-003", "todo");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        run(&store, &["add", "run", "wl-002"]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");
        claimed(&store, "wl-900");
        checks_ending();
        store
    }

    /// On `gpui-migration` every barrier agent sat idle, holding its claim and
    /// its tree, until the *next* pass ended it, and the last until a person
    /// did. The pass is where its job ended, so the pass arranges its ending —
    /// this barrier's check, and not the next barrier's.
    #[test]
    fn a_go_that_passes_a_barrier_ends_the_check_whose_verdict_it_is() {
        let _env = util::isolated("check-ends-go");
        let store = at_barrier_one("check-ends-go");
        checking(&store, "run", 2, "wl-901");
        claimed(&store, "wl-901");

        assert_eq!(flagged(&store, &["go", "run", "it", "holds"], &[("dry-run", "true")]), 0);
        assert!(checks_ending().is_empty(), "-n passes nothing, so it ends nothing");

        assert_eq!(run(&store, &["go", "run", "it", "holds"]), 0);
        assert_eq!(checks_ending(), vec!["wl-900"], "barrier 1's check, and not barrier 2's");
    }

    /// The pass with no next pass behind it, which `end_behind` could never
    /// reach.
    #[test]
    fn the_last_pass_of_a_list_ends_its_own_check() {
        let _env = util::isolated("check-ends-last");
        let store = at_barrier_one("check-ends-last");
        assert_eq!(run(&store, &["go", "run", "it", "holds"]), 0);
        checks_ending();
        task(&store, "wl-002", "review");
        checking(&store, "run", 2, "wl-901");
        claimed(&store, "wl-901");

        assert_eq!(run(&store, &["go", "run", "the", "last", "holds"]), 0);
        assert_eq!(checks_ending(), vec!["wl-901"]);
    }

    /// `--next` is a pass like `go`, and `--blocking` hands the barrier to a
    /// fresh check once the follow-ups land, so the one that found them is
    /// finished either way — and so is that re-check, at its own pass.
    #[test]
    fn a_follow_up_ends_the_check_that_filed_it_and_a_re_check_ends_at_its_pass() {
        let _env = util::isolated("check-ends-followup");
        let store = at_barrier_one("check-ends-followup");
        let from = verdict("ends-next", "holds, with a tail");
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("next", "true"), ("from", &from)], &["wl-900"]), 0);
        assert_eq!(checks_ending(), vec!["wl-900"], "--next");

        let store = at_barrier_one("check-ends-blocking");
        let from = verdict("ends-blocking", "not yet: one fix first");
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("blocking", "true"), ("from", &from)], &["wl-900"]), 0);
        assert_eq!(checks_ending(), vec!["wl-900"], "--blocking");

        // The ending ran; the follow-up landed; the re-check reads the group.
        store.clear_claim("wl-900");
        task(&store, "wl-003", "review");
        let mut t = Task::new(&format!("{} (recheck 1)", crate::cycle::barrier_title("run", 1)), "wl-902");
        t.tags = vec![crate::cycle::BARRIER_TAG.to_string()];
        t.status_raw = "doing".into();
        store.save_task(&t).unwrap();
        claimed(&store, "wl-902");
        assert_eq!(run(&store, &["go", "run", "the", "fix", "holds"]), 0);
        assert_eq!(checks_ending(), vec!["wl-902"], "the re-check's pass");
    }

    /// A hold is not where a check's job ends — wsp-158 item 3's tick ends
    /// what a hold leaves with nothing to do — so it arranges nothing.
    #[test]
    fn a_hold_leaves_its_check_where_it_was() {
        let store = at_barrier_one("check-holds");
        assert_eq!(run(&store, &["hold", "run", "not", "yet"]), 0);
        assert!(checks_ending().is_empty());
        assert!(store.claims().contains_key("wl-900"));
    }

    /// A check with no row (`wsp-230`): an open entry on group `at`, seated.
    fn check_in(store: &Store, list: &str, at: usize, seat: &str) {
        let w = store.worklist(list).unwrap();
        assert!(crate::barrier::open(store, &w, at, None, Some("claude".into()), &|_| false).is_some());
        assert!(crate::barrier::name_seat(store, list, at, seat));
    }

    fn checks_on(store: &Store, at: usize) -> Vec<crate::barrier::Check> {
        groups_of(store, "run")[at - 1].checks.clone()
    }

    /// A run of two groups at barrier 1, its check a seat with no row.
    fn at_barrier_one_seated(tag: &str) -> Store {
        let store = scratch(tag);
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        task(&store, "wl-003", "todo");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        run(&store, &["add", "run", "wl-002"]);
        started(&store, "run");
        check_in(&store, "run", 1, "cpd-9");
        checks_ending();
        store
    }

    /// The verdict is on the group, where `--verdicts` reads it, and the seat
    /// that gave it is ended once its turn is over: no row is filed, so none
    /// is left at `review` for a `done` nobody owes it.
    #[test]
    fn a_go_records_the_pass_on_the_group_and_ends_the_check_seat() {
        let _env = util::isolated("seat-go");
        let store = at_barrier_one_seated("seat-go");
        assert_eq!(run(&store, &["go", "run", "it", "holds"]), 0);
        let c = checks_on(&store, 1);
        assert_eq!((c.len(), c[0].state), (1, crate::barrier::State::Passes), "{c:?}");
        assert_eq!(checks_ending(), vec!["cpd-9"], "its seat, once its turn is over");
        assert!(store.tasks().iter().all(|t| !t.tags.iter().any(|g| g == crate::cycle::BARRIER_TAG)), "and no row anywhere");
        let lines = crate::barrier::lines(&Paint::plain(), &groups_of(&store, "run")[0]).join("\n");
        assert!(lines.contains("passed") && lines.contains("in cpd-9"), "{lines}");
    }

    fn gate_stop(store: &Store, at: usize, stop: &str) {
        let mut w = store.worklist("run").unwrap();
        let mut groups = w.groups();
        groups[at - 1].stop = stop.into();
        w.set_groups(&groups);
        store.save_worklist(&w).unwrap();
    }

    /// What `wsp yours` lists, once the check's seat has ended.
    fn yours_after_the_seat(store: &Store, seat: &str) -> Vec<String> {
        crate::lapse::seat_ended(store, seat);
        crate::message::for_the_person(store).into_iter().map(|m| m.text).collect()
    }

    /// `wsp-614`: the check takes a gate's default, and the person still has it
    /// on `wsp yours` after the check's seat, the barrier and the list are gone.
    #[test]
    fn a_default_taken_stays_on_the_persons_list_after_the_check_and_the_list_end() {
        let _env = util::isolated("gate-default");
        let store = at_barrier_one_seated("gate-default");
        no_outputs(&store, "run");
        gate_stop(&store, 1, "Default: go if under 2.2 s");
        gate_stop(&store, 2, "Default: go if under 3 s");

        assert_eq!(run(&store, &["go", "run", "took", "go:", "1.9", "s"]), 0);
        let told = yours_after_the_seat(&store, "cpd-9");
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("took go: 1.9 s") && told[0].contains("`wsp worklist hold run \"why\"`"), "{told:?}");

        task(&store, "wl-002", "review");
        check_in(&store, "run", 2, "cpd-10");
        assert_eq!(run(&store, &["go", "run", "took", "go:", "2.5", "s"]), 0);
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Done);
        store.save_worklist(&w).unwrap();
        let told = yours_after_the_seat(&store, "cpd-10");
        assert_eq!(told.len(), 1, "the first is still there, and the last gate takes no default: {told:?}");
    }

    /// A default taken is reported, not asked: the run that went on is not
    /// waiting on the person, and the item holds nothing.
    #[test]
    fn a_go_by_default_leaves_the_running_list_waiting_on_nobody() {
        let _env = util::isolated("gate-notice");
        let store = at_barrier_one_seated("gate-notice");
        no_outputs(&store, "run");
        gate_stop(&store, 1, "Default: go if under 2.2 s");
        assert_eq!(run(&store, &["go", "run", "took", "go:", "1.9", "s"]), 0);

        let items = crate::message::for_the_person(&store);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(crate::cmd_message::unblocks(&store, &items[0]), None);
        let w = store.worklist("run").unwrap();
        let at = worklist::position(&store, &w, Reading::Landed);
        assert!(!worklist::phase(&store, &w, &at).flags.waiting_on_ed);
    }

    /// `followup --next` writes its group before it passes, and the last
    /// barrier is still the one its check was told takes no default.
    #[test]
    fn a_default_is_not_reported_by_a_followup_past_the_last_barrier() {
        let _env = util::isolated("gate-last-followup");
        let store = at_barrier_one_seated("gate-last-followup");
        no_outputs(&store, "run");
        assert_eq!(run(&store, &["go", "run", "holds"]), 0);
        task(&store, "wl-002", "review");
        check_in(&store, "run", 2, "cpd-10");
        gate_stop(&store, 2, "Default: go if under 3 s");
        task(&store, "wl-900", "todo");

        let from = verdict("gate-last-followup", "holds, with a tail");
        assert_eq!(follow(&store, &["followup", "run", "wl-900"], &[("next", "true"), ("from", &from)], &["cpd-10"]), 0);
        assert_eq!(store.worklist("run").unwrap().groups().len(), 3);
        let items = crate::message::for_the_person(&store);
        assert!(items.is_empty(), "{items:?}");
    }

    /// And a hold by the check says how to go on; a gate with no default, or one
    /// no check is reading, tells nothing.
    #[test]
    fn a_default_that_holds_is_told_and_a_gate_with_none_is_not() {
        let _env = util::isolated("gate-hold");
        let store = at_barrier_one_seated("gate-hold");
        gate_stop(&store, 1, "Default: stop unless under 2.2 s");
        assert_eq!(flagged(&store, &["hold", "run", "3.1 s. cause: work — too slow"], &[("caption", "3.1 s is too slow")]), 0);
        let told = yours_after_the_seat(&store, "cpd-9");
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("was held") && told[0].contains("`wsp worklist go run \"why\"`"), "{told:?}");

        assert_eq!(run(&store, &["go", "run", "go", "on"]), 0);
        assert_eq!(yours_after_the_seat(&store, "cpd-9").len(), 1, "the person's own turn back tells them nothing");

        let store = at_barrier_one_seated("gate-none");
        gate_stop(&store, 1, "the edit is under 2.2 s");
        assert_eq!(run(&store, &["go", "run", "it", "holds"]), 0);
        assert!(yours_after_the_seat(&store, "cpd-9").is_empty());
    }

    /// Follow-ups from a seat: the seat is the check's name in the log, the
    /// entry says what it decided, and both kinds end it.
    #[test]
    fn a_seated_check_files_follow_ups_under_its_seat_and_both_kinds_end_it() {
        let _env = util::isolated("seat-followup");
        let store = at_barrier_one_seated("seat-followup");
        let from = verdict("seat-next", "holds, with a tail");
        assert_eq!(
            follow(&store, &["followup", "run", "wl-003"], &[("next", "true"), ("from", &from)], &["cpd-other"]),
            1,
            "only the seat checking the barrier may"
        );
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("next", "true"), ("from", &from)], &["cpd-9"]), 0);
        assert_eq!(checks_on(&store, 1)[0].state, crate::barrier::State::Next);
        assert_eq!(checks_ending(), vec!["cpd-9"]);
        let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("follow-up by cpd-9 passes: wl-003"), "{log}");

        let store = at_barrier_one_seated("seat-blocking");
        let from = verdict("seat-blocking", "not yet: one fix first");
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("blocking", "true"), ("from", &from)], &["cpd-9"]), 0);
        assert_eq!(checks_on(&store, 1)[0].state, crate::barrier::State::Blocking);
        assert_eq!(checks_ending(), vec!["cpd-9"]);
    }

    /// `wsp-565`: `wsp-531` re-did `wsp-527`'s fix because nothing at `followup`
    /// looked for a row already on it. A follow-up that names a file or test an
    /// open row covers is refused with that row named; a different file, or
    /// `--anyway "why"`, goes through, and the why is logged.
    #[test]
    fn a_follow_up_for_work_an_open_row_already_covers_is_refused_unless_said_anyway() {
        let _env = util::isolated("followup-dup");
        let from = verdict("followup-dup", "holds, with a tail");
        let cover = "Fix fixtures/help.txt so a_help_fixture_carries_the_new_retro_block passes.";
        for (tag, mine, anyway) in [("refused", cover, None), ("other", "Fix fixtures/other.txt, which is another matter.", None), ("anyway", cover, Some("a different block"))] {
            let store = at_barrier_one_seated(&format!("followup-dup-{tag}"));
            row_with(&store, "wl-009", cover);
            let mut open = store.task("wl-009").unwrap();
            open.status_raw = "doing".into();
            store.save_task(&open).unwrap();
            let mut t = store.task("wl-003").unwrap();
            crate::model::set_section_in(&mut t.body, "Overview", mine);
            store.save_task(&t).unwrap();
            // Through `Args::parse`, as the command line goes: `anyway` is a
            // global boolean, and only `VALUED_ON` makes it carry its reason.
            let mut line: Vec<String> = ["worklist", "followup", "run", "wl-003", "--blocking", "--from", from.as_str()].map(String::from).to_vec();
            if let Some(why) = anyway {
                line.extend(["--anyway".to_string(), why.to_string()]);
            }
            let code = followup_by(&store, &Args::parse(line), &["cpd-9".to_string()]);
            let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
            match tag {
                "refused" => {
                    assert_eq!(code, 1);
                    assert!(!groups_of(&store, "run")[0].members.contains(&"wl-003".to_string()), "nothing attached");
                    assert!(checks_ending().is_empty(), "and the check is still open");
                }
                "other" => assert_eq!(code, 0, "{log}"),
                _ => {
                    assert_eq!(code, 0, "{log}");
                    assert!(log.contains("anyway: wl-003 ~ wl-009 (doing)") && log.contains("a different block"), "{log}");
                }
            }
        }
    }

    /// `wsp-565`: `--anyway "why"` is read off the command line with its reason
    /// as its value, wherever it sits among the flags, and the reason is not
    /// left behind as a row or a stray word. A bare `--anyway` still parses and
    /// carries no reason (so the refusal stands).
    #[test]
    fn anyway_on_a_worklist_line_carries_its_reason_and_leaves_the_rows_alone() {
        let parse = |line: &[&str]| Args::parse(line.iter().map(|s| s.to_string()).collect());
        for line in [
            &["worklist", "followup", "run", "wl-003", "--blocking", "--anyway", "a different block", "--caption", "x"][..],
            &["worklist", "followup", "run", "wl-003", "--anyway", "a different block", "--blocking", "--caption", "x"][..],
        ] {
            let a = parse(line);
            assert_eq!(a.get("anyway").as_deref(), Some("a different block"), "{line:?}");
            assert_eq!(a.rest, ["followup", "run", "wl-003"], "{line:?}");
            assert!(a.has("blocking") && a.get("caption").as_deref() == Some("x"), "{line:?}");
        }
        let bare = parse(&["worklist", "followup", "run", "wl-003", "--blocking", "--anyway"]);
        assert_eq!(bare.rest, ["followup", "run", "wl-003"]);
        assert_eq!(bare.get("anyway").as_deref(), Some("true"), "no reason given");
    }

    /// `wsp-538`: the barrier owns the full suite, so a follow-up whose
    /// done-when requires it of the member is refused, naming the scoped check.
    #[test]
    fn a_follow_up_whose_done_when_requires_the_full_workspace_run_is_refused() {
        let _env = util::isolated("followup-full");
        let store = at_barrier_one_seated("followup-full");
        let from = verdict("followup-full", "holds, with a tail");
        let mut t = store.task("wl-003").unwrap();
        t.body = format!("{}\n\n## Overview\nFix it. Done when: `cargo nextest run --workspace` runs to its end.\n", t.body);
        store.save_task(&t).unwrap();
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("next", "true"), ("from", &from)], &["cpd-9"]), 1, "refused");
        assert!(checks_ending().is_empty(), "and the check is not ended by it");
        t.body = "## Overview\nFix it. Done when: `cargo nextest run -E 'test(=a::b)'` passes.\n".into();
        store.save_task(&t).unwrap();
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("next", "true"), ("from", &from)], &["cpd-9"]), 0);
    }

    /// `wsp-254`: a follow-up group goes in ahead of a planned one, which is
    /// renumbered and keeps its id, and `show --json` says who made the new
    /// group, at which barrier, and what each of its rows follows up.
    #[test]
    fn a_follow_up_group_put_in_ahead_leaves_every_id_as_it_was_and_says_who_made_it() {
        let _env = util::isolated("id-followup");
        let store = at_barrier_one_seated("id-followup");
        let mut t = store.task("wl-003").unwrap();
        t.parent = Some("wl-001".into());
        store.save_task(&t).unwrap();
        let before: Vec<_> = groups_of(&store, "run").iter().map(|g| (g.members.clone(), g.id)).collect();
        let from = verdict("id-followup", "holds, with a tail");
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("next", "true"), ("own-group", "true"), ("from", &from)], &["cpd-9"]), 0);

        let after = groups_of(&store, "run");
        assert_eq!(after[2].members, ["wl-002"], "the planned group is renumbered from 2 to 3");
        assert_eq!((after[0].id, after[2].id), (before[0].1, before[1].1), "and keeps the id it had");
        assert!(after[1].id.is_some_and(|id| id > 2), "the new group has a number nobody had: {:?}", after[1].id);

        let w = store.worklist("run").unwrap();
        let past = history::of(&w, &after);
        let v = groups_json(&store, &w, &worklist::position(&store, &w, Reading::Settled), &store.tasks(), &past);
        assert_eq!(v[2]["id"], json!(before[1].1));
        assert_eq!(v[1]["made"]["by"], "cpd-9");
        assert_eq!(v[1]["made"]["via"], "followup");
        assert_eq!(v[1]["made"]["barrier"], json!(after[0].id), "made at the barrier after group 1");
        assert_eq!(v[1]["follow_up_of"], json!({ "wl-003": "wl-001" }));
        assert_eq!(v[0]["checks"][0]["verdict"], "next");
        assert_eq!(v[0]["events"][0]["kind"], "followup", "{}", v[0]["events"]);
        assert_eq!(v[0]["events"][0]["by"], "cpd-9");
    }

    /// Q-6: who joined a member to a running list is on the line `add`
    /// writes, so `joined.by` names them; with no seat at all it is a person.
    #[test]
    fn a_member_added_to_a_running_list_is_joined_by_whoever_ran_add() {
        let _env = util::isolated("id-joined");
        let store = at_barrier_one_seated("id-joined");
        // `go` writes the start; the fixture only sets the status.
        let mut w = store.worklist("run").unwrap();
        crate::log::note_to_list(&store, &mut w, "started · go").unwrap();
        task(&store, "wl-004", "todo");
        task(&store, "wl-005", "todo");
        std::env::set_var(crate::base::seat::SEAT_ENV, "cpd-77");
        assert_eq!(flagged(&store, &["add", "run", "wl-004"], &[("group", "2")]), 0);
        std::env::remove_var(crate::base::seat::SEAT_ENV);
        let backend = std::env::var_os("WSP_BACKEND_PANE_ID");
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        assert_eq!(flagged(&store, &["add", "run", "wl-005"], &[("group", "2")]), 0);
        if let Some(h) = backend {
            std::env::set_var("WSP_BACKEND_PANE_ID", h);
        }
        let w = store.worklist("run").unwrap();
        let groups = w.groups();
        let joined = &history::of(&w, &groups).groups[1].joined;
        let by = |m: &str| joined.get(m).and_then(|j| j.by.clone());
        assert_eq!((by("wl-004").as_deref(), by("wl-005").as_deref()), (Some("cpd-77"), Some("person")), "{joined:?}");
    }

    /// A hold is recorded on the group and leaves the seat to the tick.
    #[test]
    fn a_hold_records_the_check_as_holding_and_leaves_its_seat_to_the_tick() {
        let store = at_barrier_one_seated("seat-hold");
        assert_eq!(run(&store, &["hold", "run", "not", "yet"]), 0);
        let c = checks_on(&store, 1);
        assert_eq!(c[0].state, crate::barrier::State::Holds);
        assert!(checks_ending().is_empty());
        assert_eq!(c[0].standing(), Some("cpd-9"), "still seated until the tick finds it idle");
    }

    /// `wsp-1140`: the hold's event names who took it, as a park's does: this
    /// process, or the seat wsp holds for from its verdict file.
    #[test]
    fn a_hold_event_names_who_took_it() {
        let by = |store: &Store| {
            let log = std::fs::read_to_string(store.state_file("events.jsonl")).unwrap();
            let last = log.lines().rfind(|l| l.contains("\"worklist-held\"")).expect("a hold event").to_string();
            serde_json::from_str::<serde_json::Value>(&last).unwrap()["data"]["by"].as_str().map(str::to_string)
        };
        let store = at_barrier_one_seated("hold-by");
        let me = crate::cmd_message::caller(&store);
        assert_eq!(run(&store, &["hold", "run", "not", "yet"]), 0);
        assert_eq!(by(&store).as_deref(), Some(me.as_str()));

        let store = at_barrier_one_seated("hold-for");
        assert_eq!(hold_for(&store, &Args::synth("worklist", &["hold", "run", "not", "yet"], &[]), "cpd-9"), 0);
        assert_eq!(by(&store).as_deref(), Some("cpd-9"));
    }

    // ---- followup (`wsp-210`) ----

    /// `wsp-1156`: a blocking follow-up without `--start-now` holds the list,
    /// and its event says so, by whoever filed it; with it nothing is held.
    #[test]
    fn a_blocking_follow_up_that_holds_the_list_logs_the_hold() {
        let _env = util::isolated("followup-hold-event");
        let held = |store: &Store| -> Vec<serde_json::Value> {
            let log = std::fs::read_to_string(store.state_file("events.jsonl")).unwrap();
            log.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()).filter(|e| e["kind"] == "worklist-held").map(|e| e["data"].clone()).collect()
        };
        let store = at_barrier_one_seated("followup-hold-event");
        let from = verdict("followup-hold-event", "not yet: one fix first");
        let me = crate::cmd_message::caller(&store);
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("blocking", "true"), ("from", &from)], &["cpd-9"]), 0);
        let events = held(&store);
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!((events[0]["id"].as_str(), events[0]["by"].as_str()), (Some("run"), Some(me.as_str())));
        assert_eq!(events[0]["why"], "follow-ups wl-003 wait for a go · not yet: one fix first");
        // And `go` writes the event that closes it.
        assert_eq!(run(&store, &["go", "run", "the", "fix", "can", "start"]), 0);
        let log = std::fs::read_to_string(store.state_file("events.jsonl")).unwrap();
        let after = log.lines().skip_while(|l| !l.contains("\"worklist-held\""));
        assert!(after.skip(1).any(|l| l.contains("\"worklist-go\"") || l.contains("\"worklist-resumed\"")), "{log}");

        let store = at_barrier_one_seated("followup-start-now");
        let from = verdict("followup-start-now", "not yet: one fix first");
        let before = held(&store).len();
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("blocking", "true"), ("start-now", "true"), ("from", &from)], &["cpd-9"]), 0);
        assert_eq!(held(&store).len(), before, "{:?}", held(&store));
    }

    /// A run standing at group `at`'s barrier, with its check open on `row`.
    fn checking(store: &Store, list: &str, at: usize, row: &str) {
        let mut t = Task::new(&crate::cycle::barrier_title(list, at), row);
        t.tags = vec![crate::cycle::BARRIER_TAG.to_string()];
        t.status_raw = "doing".into();
        store.save_task(&t).unwrap();
    }

    /// A verdict in a file, the way a check writes one.
    fn hold_as(store: &Store, words: &[&str], here: &[&str]) -> i32 {
        let here: Vec<String> = here.iter().map(|s| s.to_string()).collect();
        let mut argv = vec!["hold", "run"];
        argv.extend_from_slice(words);
        hold_by(store, &Args::synth("worklist", &argv, &[]), Some(&here))
    }

    /// `wsp-530`: the check on pieces' group 5 filed a fix and held with its id
    /// in the reason, so the fix stood on no list. From the seat checking the
    /// barrier, that reason is refused and the verb is named; the same row
    /// attached with `followup --blocking` is on the list and the hold goes
    /// through; a row from before the check, or somebody else's hold, is not
    /// the check's to attach.
    #[test]
    fn a_check_cannot_hold_on_a_row_it_filed_and_left_off_the_list() {
        let _env = util::isolated("hold-unattached");
        let store = at_barrier_one_seated("hold-unattached");
        // Filed during the check: stamped after it opened, not left to the clock
        // happening to tick past the second it opened in.
        let mut t = store.task("wl-003").unwrap();
        t.created = "2999-01-01T00:00:00Z".into();
        store.save_task(&t).unwrap();
        assert_eq!(hold_as(&store, &["wl-003", "has", "to", "land", "first"], &["cpd-9"]), 1);
        assert_eq!(store.worklist("run").unwrap().status(), WorklistStatus::Running, "nothing was held");

        // The row is older than the check: not filed in it.
        t.created = "2000-01-01T00:00:00Z".into();
        store.save_task(&t).unwrap();
        assert!(unattached_named(&store, &store.worklist("run").unwrap(), 1, "wl-003 first").is_empty());
        // Unless it is a sub-task of a member.
        t.parent = Some("wl-001".into());
        store.save_task(&t).unwrap();
        assert_eq!(unattached_named(&store, &store.worklist("run").unwrap(), 1, "wl-003 first"), ["wl-003"]);
        t.parent = None;
        // Or a follow-up found on one (`wsp-345`), as the barrier order files it.
        t.found_by = Some("wl-001".into());
        store.save_task(&t).unwrap();
        assert_eq!(unattached_named(&store, &store.worklist("run").unwrap(), 1, "wl-003 first"), ["wl-003"]);
        t.found_by = None;
        t.created = "2999-01-01T00:00:00Z".into();
        store.save_task(&t).unwrap();

        // Attached, it is on the list, and the reason may name it.
        let from = verdict("hold-unattached", "not yet: one fix first");
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("blocking", "true"), ("from", &from)], &["cpd-9"]), 0);
        assert!(unattached_named(&store, &store.worklist("run").unwrap(), 1, "wl-003 first").is_empty());
    }

    #[test]
    fn a_hold_from_anyone_but_the_check_may_name_any_row() {
        let _env = util::isolated("hold-named");
        let store = at_barrier_one_seated("hold-named");
        assert_eq!(hold_as(&store, &["wl-003", "waits", "on", "Ed"], &["cpd-other"]), 0);
        assert_eq!(store.worklist("run").unwrap().status(), WorklistStatus::Held);
    }

    /// A held group's membership is not being waited on, so a person or the
    /// primary can attach to it — `add --group`, or `followup --blocking` —
    /// and a seat on a row or a barrier cannot.
    #[test]
    fn a_person_attaches_to_a_held_group_and_a_running_one_still_refuses() {
        let _env = util::isolated("hold-attach");
        let store = at_barrier_one_seated("hold-attach");
        // Running at the barrier: the group is being waited on, so the row
        // gets a group after it (`wsp-979`).
        task(&store, "wl-005", "todo");
        assert_eq!(flagged(&store, &["add", "run", "wl-005"], &[("group", "1")]), 0);
        assert_eq!(store.worklist("run").unwrap().groups()[0].members, ["wl-001"]);
        assert_eq!(hold_as(&store, &["wl-003", "waits", "on", "Ed"], &["cpd-other"]), 0);
        assert!(!may_edit_held(&store, &["cpd-9".to_string()]), "the check seat is not a hand");
        assert!(!may_edit_held(&store, &["wl-001".to_string()]), "nor is a seat on a row");
        assert!(may_edit_held(&store, &[]));

        let from = verdict("hold-attach", "attached by hand");
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("next", "true"), ("from", &from)], &[]), 1, "only --blocking");
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("blocking", "true"), ("from", &from)], &["cpd-9"]), 1);
        assert_eq!(follow(&store, &["followup", "run", "wl-003"], &[("blocking", "true"), ("from", &from)], &[]), 0);
        let w = store.worklist("run").unwrap();
        assert_eq!(w.groups()[0].members, ["wl-001", "wl-003"]);
        assert_eq!(w.status(), WorklistStatus::Held, "still held until go");
        assert!(w.section("Log").unwrap_or_default().contains("attached to held group 1 · wl-003"));

        task(&store, "wl-004", "todo");
        assert_eq!(flagged(&store, &["add", "run", "wl-004"], &[("group", "1"), ("why", "found in the read")]), 0);
        let w = store.worklist("run").unwrap();
        assert_eq!(w.groups()[0].members, ["wl-001", "wl-003", "wl-004"]);
        let log = w.section("Log").unwrap_or_default();
        assert!(log.contains("attached to held group 1") && log.contains("found in the read"), "{log}");
    }

    #[test]
    fn next_on_a_held_list_names_a_row_its_reason_leaves_off_every_list() {
        let _env = util::isolated("hold-next");
        let store = at_barrier_one_seated("hold-next");
        let mut t = store.task("wl-003").unwrap();
        t.created = "2999-01-01T00:00:00Z".into();
        store.save_task(&t).unwrap();
        assert_eq!(hold_as(&store, &["wl-003", "has", "to", "land", "first"], &["cpd-other"]), 0);
        let w = store.worklist("run").unwrap();
        let pos = worklist::position(&store, &w, Reading::Landed);
        let lines = unattached_lines(&store, &w, &pos, "wl-003 has to land first");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].contains("names wl-003, which no list holds") && lines[0].contains("followup run wl-003 --blocking"),
            "{lines:?}"
        );
        assert!(unattached_lines(&store, &w, &pos, "wl-001 landed").is_empty());
        assert_eq!(run(&store, &["next", "run"]), 0);
    }

    fn verdict(tag: &str, text: &str) -> String {
        let path = std::env::temp_dir().join(format!("wsp-wl-verdict-{tag}-{}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    }

    fn follow(store: &Store, argv: &[&str], flags: &[(&str, &str)], here: &[&str]) -> i32 {
        let here: Vec<String> = here.iter().map(|s| s.to_string()).collect();
        followup_by(store, &Args::synth("worklist", argv, flags), &here)
    }

    fn told() -> Vec<String> {
        crate::cycle::tests::TOLD.with(|t| t.borrow().clone())
    }

    /// A row with a done-when, as `wsp add --from` files one.
    fn row_with(store: &Store, id: &str, overview: &str) {
        let mut t = Task::new(id, id);
        t.status_raw = "todo".into();
        crate::model::set_section_in(&mut t.body, "Overview", overview);
        store.save_task(&t).unwrap();
    }

    /// `--next --own-group` (`wsp-1172`): the check passes the barrier, and the
    /// rows it found are the group straight after, **ahead of the group already
    /// planned**, never at the end. The new group runs on the line of the group
    /// that found it, and its barrier reads each row against that row's own
    /// done-when.
    #[test]
    fn an_own_group_follow_up_becomes_the_next_group_ahead_of_a_planned_one() {
        // `--next` goes on to `go_with`, whose sweep asks backend who is standing
        // in each tree, so this one needs a backend of its own — it passed only
        // while another test's guard happened to be up in the same process.
        let _env = util::isolated("followup-next");
        let store = scratch("followup-next");
        task(&store, "wl-001", "review");
        task(&store, "wl-003", "todo");
        row_with(&store, "wl-002", "Fix the thing.\n\n**Done when:** it prints hello\n- and exits 0\n\nLater prose.");
        run(&store, &["new", "run", "r"]);
        flagged(&store, &["add", "run", "wl-001"], &[("agent", "claude opus high")]);
        flagged(&store, &["add", "run", "wl-003"], &[("agent", "opencode m/x")]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");

        let from = verdict("next", "group 1 holds; one small fix is owed after it");
        assert_eq!(follow(&store, &["followup", "run", "wl-002"], &[("next", "true"), ("own-group", "true"), ("from", &from)], &["wl-900"]), 0);

        let g = groups_of(&store, "run");
        assert_eq!(g.len(), 3);
        assert_eq!(g[1].members, vec!["wl-002"], "straight after the group that found it");
        assert_eq!(g[2].members, vec!["wl-003"], "and the planned group behind it");
        assert_eq!(g[1].agent, "claude opus high", "on the line of the group that found it, not the planned one");
        assert!(g[1].stop.contains("wl-002: it prints hello and exits 0"), "its stop is the row's done-when: {}", g[1].stop);
        assert!(!g[1].stop.contains("Later prose"), "and only the done-when: {}", g[1].stop);
        assert!(
            g[0].verdict.contains("passes, with follow-ups wl-002") && g[0].verdict.contains("one small fix is owed"),
            "the barrier is passed, and its verdict says how: {}",
            g[0].verdict
        );
        let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("follow-up by wl-900 passes: wl-002"), "the row that added it is on the record: {log}");
        assert!(log.contains("group 2 (new), --own-group, ahead of 1 planned"), "{log}");
        let pos = worklist::position(&store, &store.worklist("run").unwrap(), Reading::Settled);
        assert_eq!(pos.at, Some(2), "and the run stands at the follow-up group");
    }

    /// `wsp-1172`: `--next` with a group planned after the barrier puts the
    /// rows at the head of that group. They share its work, its agent line and
    /// its barrier, whose stop now reads each row against its done-when, and the
    /// log names the group they joined.
    #[test]
    fn a_non_blocking_follow_up_joins_the_head_of_the_next_planned_group() {
        let _env = util::isolated("followup-join");
        let store = scratch("followup-join");
        task(&store, "wl-001", "review");
        task(&store, "wl-003", "todo");
        row_with(&store, "wl-002", "Fix the thing.\n\n**Done when:** it prints hello\n\nLater prose.");
        run(&store, &["new", "run", "r"]);
        flagged(&store, &["add", "run", "wl-001"], &[("agent", "claude opus high")]);
        flagged(&store, &["add", "run", "wl-003"], &[("agent", "opencode m/x")]);
        started(&store, "run");
        let mut w = store.worklist("run").unwrap();
        let mut gs = w.groups();
        gs[1].stop = "group 2 reads clean".into();
        w.set_groups(&gs);
        store.save_worklist(&w).unwrap();
        checking(&store, "run", 1, "wl-900");

        let from = verdict("join", "group 1 holds; one small fix is owed after it");
        assert_eq!(follow(&store, &["followup", "run", "wl-002"], &[("next", "true"), ("from", &from)], &["wl-900"]), 0);

        let g = groups_of(&store, "run");
        assert_eq!(g.len(), 2, "no group of their own");
        assert_eq!(g[1].members, vec!["wl-002", "wl-003"], "at the head of the planned group");
        assert_eq!(g[1].agent, "opencode m/x", "on that group's line, not the one that found them");
        assert!(g[1].stop.starts_with("group 2 reads clean"), "its own stop stays: {}", g[1].stop);
        assert!(g[1].stop.contains("wl-002: it prints hello"), "and reads the row's done-when: {}", g[1].stop);
        assert!(!g[1].stop.contains("Later prose"), "{}", g[1].stop);
        assert!(g[0].verdict.contains("passes, with follow-ups wl-002 joining group 2"), "{}", g[0].verdict);
        let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("follow-up by wl-900 passes: wl-002 · join group 2, the head of 1 planned"), "names the group: {log}");
        let pos = worklist::position(&store, &store.worklist("run").unwrap(), Reading::Settled);
        assert_eq!(pos.at, Some(2), "and the run stands at the group they joined");
    }

    /// `wsp-1172`: at the last barrier no group is planned, so the rows are a
    /// group of their own, as before.
    #[test]
    fn a_follow_up_at_the_last_barrier_is_a_group_of_its_own() {
        let _env = util::isolated("followup-last");
        let store = scratch("followup-last");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");
        let from = verdict("last", "holds, with a tail");
        assert_eq!(follow(&store, &["followup", "run", "wl-002"], &[("next", "true"), ("from", &from)], &["wl-900"]), 0);
        let g = groups_of(&store, "run");
        assert_eq!(g.len(), 2);
        assert_eq!(g[1].members, vec!["wl-002"]);
        let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("passes: wl-002 · group 2 (new), the last barrier"), "{log}");
    }

    /// `wsp-1172`: rows that joined a group spent its one round, read off the
    /// log by member id, so its own barrier is refused a second.
    #[test]
    fn a_group_a_follow_up_joined_has_spent_its_one_round() {
        let _env = util::isolated("followup-join-round");
        let store = scratch("followup-join-round");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        task(&store, "wl-003", "todo");
        task(&store, "wl-004", "todo");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        flagged(&store, &["add", "run", "wl-003"], &[("group", "2")]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");
        let from = verdict("join-round", "holds, with a tail");
        assert_eq!(follow(&store, &["followup", "run", "wl-002"], &[("next", "true"), ("from", &from)], &["wl-900"]), 0);
        assert_eq!(groups_of(&store, "run")[1].members, vec!["wl-002", "wl-003"]);

        for id in ["wl-002", "wl-003"] {
            let mut t = store.find_task(id).unwrap();
            t.status_raw = "review".into();
            store.save_task(&t).unwrap();
        }
        checking(&store, "run", 2, "wl-901");
        let from = verdict("join-round-2", "the joined group holds, and found one more");
        for mode in ["next", "blocking"] {
            assert_eq!(
                follow(&store, &["followup", "run", "wl-004"], &[(mode, "true"), ("from", &from)], &["wl-901"]),
                1,
                "--{mode}: the group the rows joined adds none of its own"
            );
        }
        assert!(groups_of(&store, "run").iter().all(|g| !g.members.contains(&"wl-004".to_string())));
        assert!(told().iter().any(|s| s.contains("A decision for you") && s.contains("wl-004")));
        let w = store.worklist("run").unwrap();
        assert_eq!(spent_by(&w, &["wl-002".to_string(), "wl-003".to_string()]).as_deref(), Some("wl-900"), "read by member id");
    }

    /// One round. A follow-up group's own barrier finds more: nothing is
    /// attached, the rows and the verdict reach the governor as a decision,
    /// and the check is told it still ends with `go` or `hold`.
    #[test]
    fn a_follow_up_groups_barrier_is_refused_more_and_its_findings_reach_the_governor() {
        // `--next` goes on to `go_with`, whose sweep asks backend who is standing
        // in each tree, so this one needs a backend of its own.
        let _env = util::isolated("followup-round");
        let store = scratch("followup-round");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        task(&store, "wl-004", "todo");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");
        let from = verdict("round", "holds, with a tail");
        assert_eq!(follow(&store, &["followup", "run", "wl-002"], &[("next", "true"), ("from", &from)], &["wl-900"]), 0);

        let mut t = store.find_task("wl-002").unwrap();
        t.status_raw = "review".into();
        store.save_task(&t).unwrap();
        checking(&store, "run", 2, "wl-901");
        let from = verdict("round-2", "the follow-up holds, and found one more");
        for mode in ["next", "blocking"] {
            assert_eq!(
                follow(&store, &["followup", "run", "wl-004"], &[(mode, "true"), ("from", &from)], &["wl-901"]),
                1,
                "--{mode}: a follow-up group's barrier adds none of its own"
            );
        }
        let g = groups_of(&store, "run");
        assert_eq!(g.len(), 2, "nothing was attached");
        assert!(g.iter().all(|g| !g.members.contains(&"wl-004".to_string())));
        assert!(g[1].verdict.is_empty(), "nor was the barrier passed: the check still owes go or hold");
        let said = told();
        assert!(
            said.iter().any(|s| s.contains("A decision for you") && s.contains("wl-004") && s.contains("found one more")),
            "the governor is handed the rows and the verdict: {said:?}"
        );
        let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("follow-ups refused to wl-901: wl-004"), "{log}");
        assert_eq!(followups(&store.worklist("run").unwrap()).len(), 1, "and a refused round is not read as a round taken");
    }

    /// `--after-plan` (`wsp-1173`, the person's pick on `wsp-1170`): a red step
    /// that is not the group's work is queued after every planned group, as a
    /// group of its own on the line of the group that found it. The barrier is
    /// passed, so the run stands at the next planned group, not at the tail.
    #[test]
    fn an_after_plan_follow_up_is_a_new_last_group_and_passes_the_barrier() {
        let _env = util::isolated("followup-after-plan");
        let store = scratch("followup-after-plan");
        task(&store, "wl-001", "review");
        task(&store, "wl-003", "todo");
        task(&store, "wl-004", "todo");
        row_with(&store, "wl-002", "Fix the race.\n\n**Done when:** the port test is green\n\nLater prose.");
        run(&store, &["new", "run", "r"]);
        flagged(&store, &["add", "run", "wl-001"], &[("agent", "claude opus high")]);
        flagged(&store, &["add", "run", "wl-003"], &[("agent", "opencode m/x")]);
        flagged(&store, &["add", "run", "wl-004"], &[("group", "3"), ("agent", "opencode m/y")]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");

        let from = verdict("after-plan", "group 1 is clean; a test port race failed the suite");
        assert_eq!(follow(&store, &["followup", "run", "wl-002"], &[("after-plan", "true"), ("from", &from)], &["wl-900"]), 0);

        let g = groups_of(&store, "run");
        assert_eq!(g.len(), 4, "a new group");
        assert_eq!(g[1].members, vec!["wl-003"], "the planned groups keep their place");
        assert_eq!(g[2].members, vec!["wl-004"]);
        assert_eq!(g[3].members, vec!["wl-002"], "after every planned group");
        assert_eq!(g[3].agent, "claude opus high", "on the line of the group that found it");
        assert!(g[3].stop.contains("wl-002: the port test is green"), "{}", g[3].stop);
        assert!(!g[3].stop.contains("Later prose"), "{}", g[3].stop);
        assert!(
            g[0].verdict.contains("passes, with follow-ups wl-002 as group 4") && g[0].verdict.contains("port race"),
            "the barrier is passed: {}",
            g[0].verdict
        );
        let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("follow-up by wl-900 passes: wl-002 · queued after the plan, group 4 (new)"), "{log}");
        let pos = worklist::position(&store, &store.worklist("run").unwrap(), Reading::Settled);
        assert_eq!(pos.at, Some(2), "and the run stands at the next planned group");
    }

    /// `wsp-1173`: with no group planned after the barrier, `--after-plan` makes
    /// the group `--next` would: straight after it, at the last barrier.
    #[test]
    fn an_after_plan_follow_up_with_no_group_planned_is_the_group_next_makes() {
        let _env = util::isolated("followup-after-plan-last");
        let store = scratch("followup-after-plan-last");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");
        let from = verdict("after-plan-last", "a red step that is not the group's work");
        assert_eq!(follow(&store, &["followup", "run", "wl-002"], &[("after-plan", "true"), ("from", &from)], &["wl-900"]), 0);
        let g = groups_of(&store, "run");
        assert_eq!(g.len(), 2);
        assert_eq!(g[1].members, vec!["wl-002"]);
        assert!(g[0].verdict.contains("passes, with follow-ups wl-002 as group 2"), "{}", g[0].verdict);
        let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("passes: wl-002 · group 2 (new), the last barrier"), "{log}");
        let pos = worklist::position(&store, &store.worklist("run").unwrap(), Reading::Settled);
        assert_eq!(pos.at, Some(2));
    }

    /// `wsp-1173`: a group of `--after-plan` rows is a follow-up group, so its
    /// own barrier has no second round, and a call gives one placement.
    #[test]
    fn an_after_plan_group_has_spent_its_one_round_and_a_call_gives_one_placement() {
        let _env = util::isolated("followup-after-plan-round");
        let store = scratch("followup-after-plan-round");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        task(&store, "wl-003", "todo");
        task(&store, "wl-004", "todo");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        flagged(&store, &["add", "run", "wl-003"], &[("group", "2")]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");
        let from = verdict("after-plan-round", "holds, with a tail");
        for both in [("next", "true"), ("blocking", "true"), ("own-group", "true")] {
            assert_eq!(
                follow(&store, &["followup", "run", "wl-002"], &[("after-plan", "true"), both, ("from", &from)], &["wl-900"]),
                2,
                "--after-plan with --{}: one placement",
                both.0
            );
        }
        assert_eq!(groups_of(&store, "run").len(), 2, "none of those attached anything");
        assert_eq!(follow(&store, &["followup", "run", "wl-002"], &[("after-plan", "true"), ("from", &from)], &["wl-900"]), 0);
        assert_eq!(groups_of(&store, "run")[2].members, vec!["wl-002"]);

        // The run stands at group 2; its check passes, then the tail's check finds more.
        for id in ["wl-003", "wl-002"] {
            let mut t = store.find_task(id).unwrap();
            t.status_raw = "review".into();
            store.save_task(&t).unwrap();
        }
        let mut w = store.worklist("run").unwrap();
        let mut gs = w.groups();
        gs[1].verdict = "passes — clean".into();
        w.set_groups(&gs);
        store.save_worklist(&w).unwrap();
        checking(&store, "run", 3, "wl-901");
        let from = verdict("after-plan-round-2", "the tail holds, and found one more");
        for mode in ["next", "blocking", "after-plan"] {
            assert_eq!(
                follow(&store, &["followup", "run", "wl-004"], &[(mode, "true"), ("from", &from)], &["wl-901"]),
                1,
                "--{mode}: an after-plan group adds none of its own"
            );
        }
        assert!(groups_of(&store, "run").iter().all(|g| !g.members.contains(&"wl-004".to_string())));
        assert!(told().iter().any(|s| s.contains("A decision for you") && s.contains("wl-004")));
        let w = store.worklist("run").unwrap();
        assert_eq!(spent_by(&w, &["wl-002".to_string()]).as_deref(), Some("wl-900"), "read by member id");
    }

    #[test]
    fn a_fifth_follow_up_is_refused() {
        let store = scratch("followup-five");
        task(&store, "wl-001", "review");
        for id in ["wl-011", "wl-012", "wl-013", "wl-014", "wl-015"] {
            task(&store, id, "todo");
        }
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");
        let from = verdict("five", "holds pending fixes");
        let five = ["followup", "run", "wl-011", "wl-012", "wl-013", "wl-014", "wl-015"];
        assert_eq!(follow(&store, &five, &[("blocking", "true"), ("from", &from)], &["wl-900"]), 2, "five is a plan, not a tail");
        assert_eq!(groups_of(&store, "run")[0].members, vec!["wl-001"], "and nothing joined");
        assert_eq!(follow(&store, &five[..6], &[("blocking", "true"), ("from", &from)], &["wl-900"]), 0, "four is a tail");
        assert_eq!(groups_of(&store, "run")[0].members.len(), 5);
    }

    /// Only the check, during its own barrier. A member, a verifier and a
    /// person at the CLI hold no open check row of the group being run, and a
    /// check that has already reviewed its row has given its verdict.
    #[test]
    fn a_caller_that_is_not_the_barrier_check_is_refused() {
        let store = scratch("followup-who");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        started(&store, "run");
        let from = verdict("who", "holds");
        let argv = ["followup", "run", "wl-002"];
        let flags = [("blocking", "true"), ("from", from.as_str())];

        assert_eq!(follow(&store, &argv, &flags, &["wl-900"]), 1, "no barrier is being checked at all");
        checking(&store, "run", 1, "wl-900");
        assert_eq!(follow(&store, &argv, &flags, &[]), 1, "a person at the CLI holds no row");
        assert_eq!(follow(&store, &argv, &flags, &["wl-001"]), 1, "a member, or its verifier, holds the member");
        let mut t = store.find_task("wl-900").unwrap();
        t.status_raw = "review".into();
        store.save_task(&t).unwrap();
        assert_eq!(follow(&store, &argv, &flags, &["wl-900"]), 1, "a check that has reviewed has given its verdict");
        assert_eq!(groups_of(&store, "run")[0].members, vec!["wl-001"], "and nothing joined");
        assert!(told().is_empty(), "nor was anybody told anything");
    }

    #[test]
    fn a_done_when_is_read_off_the_overview_and_a_row_without_one_has_none() {
        let mut t = Task::new("t", "t-1");
        crate::model::set_section_in(&mut t.body, "Overview", "Intro.\n\n**Done when:** tests cover:\n- one\n- two\n\nLand it.");
        assert_eq!(done_when(&t).as_deref(), Some("tests cover: one two"));
        crate::model::set_section_in(&mut t.body, "Overview", "Nothing said about it.");
        assert_eq!(done_when(&t), None);
    }

    /// The window **at** a barrier, which is the moment the next group is
    /// composed.
    ///
    /// A group whose barrier nobody has passed is where the run is standing,
    /// and the group after it has not started: nothing is spawned for it,
    /// because `next` will not name it until somebody writes a verdict. So it
    /// is open — and that is the point rather than a leniency. The barrier is
    /// exactly when the same-file report arrives and the next group gets
    /// composed, and `go` re-checks the at-most-one-running rule at every
    /// barrier precisely because a group ahead of the work is hand-editable
    /// between two of them.
    ///
    /// It used to be shut, because the position had already walked past the
    /// unread barrier onto that group and frozen it there.
    #[test]
    fn the_group_after_a_standing_barrier_is_open_because_nothing_has_started_in_it() {
        let store = scratch("barrier-window");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        task(&store, "wl-003", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        started(&store, "batch");

        let w = store.worklist("batch").unwrap();
        let win = window(&store, &w);
        assert_eq!(win.at, Some(1), "group 1 is finished and nobody has passed its barrier");
        assert_eq!(win.first_open(), 2, "so group 2 — which nothing has run for — is editable");
        assert!(!win.allows(1), "and group 1, whose barrier is being read, is not");
        assert_eq!(
            flagged(&store, &["add", "batch", "wl-003"], &[("group", "2")]),
            0,
            "composing the next group is what a governor does standing at a barrier"
        );

        // Once the barrier is behind the run, group 2 is what the run is at and
        // shuts on the ordinary rule.
        crossed(&store, "batch", 1);
        let w = store.worklist("batch").unwrap();
        assert_eq!(window(&store, &w).first_open(), 3, "the verdict is what closes it");
    }

    /// A refusal that only says no sends somebody to edit the file by hand,
    /// which is the failure the window exists to prevent, arrived at from the
    /// other end. So it names the group, what is holding it, and what is open.
    #[test]
    fn a_refusal_names_the_group_being_run_and_what_may_be_edited_instead() {
        let store = scratch("refusal");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "doing");
        task(&store, "wl-003", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);
        started(&store, "batch");
        crossed(&store, "batch", 1);

        let w = store.worklist("batch").unwrap();
        let win = window(&store, &w);
        assert_eq!(win.first_open(), 3, "the position is 2, so 3 is the first open group");
        assert!(!win.allows(1) && !win.allows(2) && win.allows(3));
        assert_eq!(
            win.members.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            ["wl-002"],
            "the refusal has what is holding it already in hand, and asks the store no second time"
        );
    }

    /// **`worklist-047`.** The house rule printed in every brief is *give a
    /// wsp verb its prose through a file*, and this field took a quoted string
    /// or a stream and nothing else — so the documented spelling meant `cat`ing
    /// the file into a pipe in order to name it, and that friction is what ends
    /// with the sentence going between double quotes after all. A stop
    /// condition is the case that makes it worst: it is composed *ahead* of the
    /// run, in a file, by whoever is composing the list.
    ///
    /// Three readings are asserted and they are one token apart. `--from` after
    /// `--stop` is the file. `--from` with no `--stop` names no field on a verb
    /// that sets two, and is answered with the shape. `--from` beside a typed
    /// sentence is two stop conditions for one barrier, and choosing between
    /// them is the silent loss in a smaller hat.
    #[test]
    fn a_stop_condition_comes_out_of_the_file_from_names() {
        let store = scratch("stopfile");
        task(&store, "wl-001", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);

        let file = store.root.join("g1.md");
        let path = file.to_str().expect("a utf-8 temp dir").to_string();
        std::fs::write(&file, "If any of the three goes badly,\n\nflag and stop rather\nthan push through.\n")
            .unwrap();

        assert_eq!(flagged(&store, &["group", "batch", "1"], &[("stop", "true"), ("from", &path)]), 0);
        assert_eq!(
            groups_of(&store, "batch")[0].stop,
            "If any of the three goes badly, flag and stop rather than push through.",
            "a `stop:` block is one line, and the paragraph was not folded onto it"
        );

        assert_eq!(
            flagged(&store, &["group", "batch", "1"], &[("from", &path)]),
            2,
            "a --from naming no field, on a verb that sets two"
        );
        assert_eq!(
            flagged(&store, &["group", "batch", "1"], &[("stop", "typed"), ("from", &path)]),
            2,
            "two stop conditions for one barrier"
        );

        // An empty file reads exactly like `--stop none`, and the two want
        // different things done about them: one is a caller taking the
        // condition off, the other is a caller whose sentence went nowhere.
        std::fs::write(&file, "   \n\n").unwrap();
        assert_eq!(flagged(&store, &["group", "batch", "1"], &[("stop", "true"), ("from", &path)]), 2);
        assert!(
            groups_of(&store, "batch")[0].stop.starts_with("If any"),
            "a refused read took the condition off anyway"
        );
    }

    /// The check every other typed intake in the CLI makes — `add`, `rename`,
    /// `say`, `flag`'s row text, `project set`, `note` and its neighbours — and
    /// that these two did not. It is what catches the substitution the caller
    /// cannot see: the backticks a stop condition is written in ran before wsp
    /// was handed anything, and what arrives is fluent.
    ///
    /// The carriage return is the case that makes the ordering matter. It is
    /// whitespace, so `fold` destroys the evidence, which is why the check is
    /// made on the text before anything trims or folds it.
    #[test]
    fn a_stop_condition_that_is_captured_terminal_output_is_refused() {
        let store = scratch("stopctl");
        task(&store, "wl-001", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        assert_eq!(
            flagged(&store, &["group", "batch", "1"], &[("stop", "alone 87/745  \ralone 88/745")]),
            2
        );
        assert_eq!(groups_of(&store, "batch")[0].stop, "", "and it was not stored");
    }

    /// `--sub` is a resolution, not a rule. It puts in what was open when it
    /// was typed, and a sub-task filed under that parent tomorrow is not in the
    /// list — a group that grows under a governor at 3am is the stale-plan
    /// failure inverted.
    #[test]
    fn sub_resolves_when_it_is_typed_and_takes_only_what_is_open() {
        let store = scratch("sub");
        task(&store, "wl-010", "todo");
        for (id, status) in [("wl-011", "todo"), ("wl-012", "done"), ("wl-013", "review")] {
            let mut t = Task::new(id, id);
            t.status_raw = status.into();
            t.parent = Some("wl-010".into());
            store.save_task(&t).unwrap();
        }
        run(&store, &["new", "fork", "f"]);
        assert_eq!(flagged(&store, &["add", "fork", "wl-010"], &[("sub", "true")]), 0);

        let gs = groups_of(&store, "fork");
        assert_eq!(gs.len(), 1, "its sub-tasks are one group");
        assert_eq!(gs[0].members, ["wl-011", "wl-013"], "the open ones, and `done` is not one");

        // Filed after the fact, and deliberately not picked up.
        let mut later = Task::new("wl-014", "wl-014");
        later.parent = Some("wl-010".into());
        store.save_task(&later).unwrap();
        assert_eq!(groups_of(&store, "fork")[0].members.len(), 2, "resolved then, not live");
    }

    /// A row with this overview, at todo.
    fn big_task(store: &Store, id: &str, overview: &str) {
        let mut t = Task::new(id, id);
        crate::model::set_section_in(&mut t.body, "Overview", overview);
        store.save_task(&t).unwrap();
    }

    fn size_mode(store: &Store, word: &str) {
        assert_eq!(run(store, &["size-check", word]), 0);
    }

    fn size_events(store: &Store) -> Vec<serde_json::Value> {
        std::fs::read_to_string(store.state_file("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v["kind"] == "size-check")
            .collect()
    }

    /// `wsp-499`: each signal is warned at `add` while the check only warns, the
    /// hit is logged with its signal and nothing is refused; in `refuse` the same
    /// row is refused and nothing written, and in `off` it is not read.
    #[test]
    fn the_size_check_warns_then_refuses_on_each_signal_and_off_reads_nothing() {
        let store = scratch("size-signals");
        let fixtures = [
            ("a", "Done when: the rail places; the task page opens; the Board drop lands."),
            ("b", "Build the shell, 15 to 20 minutes, then drive the rail."),
            ("c", "This is an exception to the small-row size."),
        ];
        run(&store, &["new", "batch", "b"]);
        for (i, (signal, overview)) in fixtures.iter().enumerate() {
            let id = format!("sz-{i}");
            big_task(&store, &id, overview);
            // The default is warn: the add goes through, and it is logged.
            assert_eq!(run(&store, &["add", "batch", &id]), 0, "{signal}: warn goes on");
            let last = size_events(&store).pop().expect("a hit is logged");
            assert_eq!((last["data"]["row"].as_str(), last["data"]["signals"][0].as_str(), last["data"]["outcome"].as_str()), (Some(id.as_str()), Some(*signal), Some("warn")));
        }
        assert!(run(&store, &["size-check"]) == 0);

        size_mode(&store, "refuse");
        for (i, (signal, overview)) in fixtures.iter().enumerate() {
            let id = format!("sz-r{i}");
            big_task(&store, &id, overview);
            assert_eq!(run(&store, &["add", "batch", &id]), 1, "{signal}: refuse stops");
            assert!(!groups_of(&store, "batch").iter().any(|g| g.members.contains(&id)), "{signal}: nothing was written");
        }
        size_mode(&store, "off");
        let before = size_events(&store).len();
        big_task(&store, "sz-off", fixtures[0].1);
        assert_eq!(run(&store, &["add", "batch", "sz-off"]), 0);
        assert_eq!(size_events(&store).len(), before, "off reads nothing");
        assert_eq!(run(&store, &["size-check", "sometimes"]), 2);
    }

    /// `wsp-499`: in `refuse`, a row passes with legs, with pieces, with open
    /// sub-tasks, or with `--whole --why`, which writes `## Whole` for the
    /// verifier; and a small row passes with none.
    #[test]
    fn a_big_row_passes_the_size_check_with_legs_sub_tasks_or_whole_and_a_small_one_with_nothing() {
        let store = scratch("size-ways");
        size_mode(&store, "refuse");
        run(&store, &["new", "batch", "b"]);
        let big = "Build the shell, 15 to 20 minutes, then drive the rail.";

        big_task(&store, "sz-1", big);
        assert_eq!(run(&store, &["add", "batch", "sz-1"]), 1);

        big_task(&store, "sz-legs", big);
        let mut t = store.find_task("sz-legs").unwrap();
        crate::model::set_section_in(&mut t.body, "Legs", "- build · claude sonnet medium · pending\n  order: build it");
        store.save_task(&t).unwrap();
        assert_eq!(run(&store, &["add", "batch", "sz-legs"]), 0, "legs");

        big_task(&store, "sz-pieces", big);
        let mut t = store.find_task("sz-pieces").unwrap();
        crate::model::set_section_in(&mut t.body, "Pieces", "- piece");
        store.save_task(&t).unwrap();
        assert_eq!(run(&store, &["add", "batch", "sz-pieces"]), 0, "pieces");

        big_task(&store, "sz-parent", big);
        let mut kid = Task::new("sz-kid", "sz-kid");
        kid.parent = Some("sz-parent".into());
        store.save_task(&kid).unwrap();
        assert_eq!(run(&store, &["add", "batch", "sz-parent"]), 0, "a row with sub-tasks");

        big_task(&store, "sz-whole", big);
        assert_eq!(flagged(&store, &["add", "batch", "sz-whole"], &[("whole", "true")]), 2, "--whole wants its why");
        assert!(store.find_task("sz-whole").unwrap().section("Whole").is_none());
        assert_eq!(flagged(&store, &["add", "batch", "sz-whole"], &[("whole", "true"), ("why", "one tree, one reader")]), 0);
        let kept = store.find_task("sz-whole").unwrap();
        assert!(kept.section("Whole").unwrap().contains("one tree, one reader"));
        assert!(crate::size_check::whole_line(&kept).contains("one tree, one reader"), "the verifier is told");
        assert_eq!(size_events(&store).last().unwrap()["data"]["outcome"], "whole");

        big_task(&store, "sz-small", "Fix the typo. Done when: it reads right.");
        assert_eq!(run(&store, &["add", "batch", "sz-small"]), 0);
        assert!(store.find_task("sz-small").unwrap().section("Whole").is_none(), "a small row records nothing");
    }

    /// `wsp-499`: the check runs again at `status <list> planned`, for each
    /// member, and a row that took `--whole` there passes.
    #[test]
    fn the_size_check_runs_at_planned_for_each_member() {
        let store = scratch("size-planned");
        run(&store, &["new", "batch", "b"]);
        big_task(&store, "sz-1", "Done when: a; b; c");
        task(&store, "sz-2", "todo");
        assert_eq!(run(&store, &["add", "batch", "sz-1", "sz-2"]), 0, "the default only warns");
        size_mode(&store, "refuse");
        assert_eq!(run(&store, &["status", "batch", "planned"]), 1, "refused at planned");
        assert_ne!(status_of(&store, "batch").0, "planned");
        assert_eq!(flagged(&store, &["status", "batch", "planned"], &[("whole", "true"), ("why", "one reader")]), 0);
        assert_eq!(status_of(&store, "batch").0, "planned");
        assert!(store.find_task("sz-1").unwrap().section("Whole").is_some());
        assert!(store.find_task("sz-2").unwrap().section("Whole").is_none(), "only the row that tripped");
    }

    /// A task in two groups of one list holds two barriers, and the second
    /// could never open on work that landed for the first.
    #[test]
    fn a_task_cannot_be_in_two_groups_of_the_same_list() {
        let store = scratch("dup");
        task(&store, "wl-001", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        assert_eq!(run(&store, &["add", "batch", "wl-001"]), 1);
        assert_eq!(groups_of(&store, "batch").len(), 1, "and nothing was written");
    }

    /// Moving the only member of a group leaves a numbered blank that every
    /// reading of the queue would count as a group, and that a barrier would
    /// pass on the first look. It goes — and the destination it was named
    /// against moves up with it.
    #[test]
    fn a_group_emptied_by_a_move_is_dropped_and_the_destination_follows() {
        let store = scratch("mv");
        for id in ["wl-001", "wl-002", "wl-003"] {
            task(&store, id, "todo");
        }
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);

        assert_eq!(flagged(&store, &["mv", "batch", "wl-002"], &[("group", "3")]), 0);
        let gs = groups_of(&store, "batch");
        assert_eq!(gs.len(), 2, "the group it left was emptied");
        assert_eq!(gs[1].members, ["wl-003", "wl-002"], "and it landed in the one that was group 3");
    }

    /// `--after` is how a group is made between two that exist, which is the
    /// edit a plan wants when a piece of work turns out to need staging.
    #[test]
    fn after_makes_a_group_where_group_joins_one() {
        let store = scratch("after");
        for id in ["wl-001", "wl-002", "wl-003"] {
            task(&store, id, "todo");
        }
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);

        assert_eq!(flagged(&store, &["mv", "batch", "wl-002"], &[("after", "1")]), 0);
        let gs = groups_of(&store, "batch");
        assert_eq!(gs.len(), 3);
        assert_eq!(gs[0].members, ["wl-001"]);
        assert_eq!(gs[1].members, ["wl-002"], "a group of its own, between the two");
        assert_eq!(gs[2].members, ["wl-003"]);
    }

    /// The prose survives the file it is written into, wrapped and read back as
    /// the one paragraph it was — `## Groups` is parsed line by line, so this
    /// is the round trip that matters.
    #[test]
    fn a_stop_condition_and_a_cap_round_trip_through_the_record() {
        let store = scratch("stop");
        task(&store, "wl-001", "todo");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001", "wl-002"]);

        let prose = "if any of the three goes badly, flag and stop rather than push through — \
                     the whole night's spawning depends on it landing clean";
        assert_eq!(flagged(&store, &["group", "batch", "1"], &[("stop", prose), ("parallel", "2")]), 0);

        let g = groups_of(&store, "batch").remove(0);
        assert_eq!(g.cap, Some(2));
        assert_eq!(g.stop, prose, "wrapped on the way out and joined on the way back");

        assert_eq!(flagged(&store, &["group", "batch", "1"], &[("parallel", "none")]), 0);
        assert_eq!(groups_of(&store, "batch")[0].cap, None, "and a cap comes off again");
        assert_eq!(
            flagged(&store, &["group", "batch", "1"], &[("parallel", "0")]),
            2,
            "x0 has two readings, so it has none"
        );
    }

    /// One key space, because a governor seat is keyed on it: a hand raised at
    /// 3am must not route to whichever of a project and a worklist the map
    /// happened to hold.
    #[test]
    fn a_worklist_cannot_take_a_name_a_project_already_answers_to() {
        let store = scratch("scope");
        store.save_project(&crate::model::Project::new("render")).unwrap();
        assert_eq!(run(&store, &["new", "render", "clash"]), 1);
        assert!(store.worklist("render").is_none(), "and nothing was written");

        assert_eq!(run(&store, &["new", "Overnight Batch", "b"]), 0);
        assert!(store.worklist("overnight-batch").is_some(), "slugified, as a project id is");
        assert_eq!(run(&store, &["new", "overnight-batch", "again"]), 1, "and it holds its own name");
    }

    /// An archived task is the one member nothing else here may touch: the
    /// record keeps saying the id it was given, and `rm` is how a person takes
    /// it out. Resolving through the store first would have made it unremovable
    /// at exactly the moment somebody needs to remove it.
    #[test]
    fn a_member_the_store_has_forgotten_can_still_be_removed_by_hand() {
        let store = scratch("dangling");
        task(&store, "wl-001", "todo");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001", "wl-002"]);
        std::fs::remove_file(store.task_path("wl-002")).unwrap();

        assert_eq!(worklist::dangling(&store, &store.worklist("batch").unwrap()), ["wl-002"]);
        assert_eq!(run(&store, &["rm", "batch", "wl-002"]), 0);
        assert_eq!(groups_of(&store, "batch")[0].members, ["wl-001"]);
    }
    /// A store of its own **and** an environment of its own, which the verbs
    /// above do not need and the verbs below do.
    ///
    /// `go` reaches `cmd_checkout::Occupied::now`, which asks backend who is
    /// standing in a tree — and on a machine where backend is answering, that is
    /// a test talking to whoever is working today. `util::isolated` points the
    /// socket at nothing and the store at a directory of its own; it holds an
    /// environment lock, so these run one at a time, which is the price of the
    /// running verbs touching the world at all.
    fn running(tag: &str) -> (util::Isolated, Store) {
        let env = util::isolated(&format!("wlrun-{tag}"));
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        (env, store)
    }

    /// Where a run is, read the way the barrier reads it. `Settled` because
    /// these tests are about the queue and not about git — the landed reading
    /// has its own tests, in `worklist`, against real branches.
    fn at(store: &Store, id: &str) -> (Worklist, Position) {
        let w = store.worklist(id).expect("the list");
        let p = worklist::position(store, &w, Reading::Settled);
        (w, p)
    }

    /// A store of its own **and** a repository beside it, the project rooted
    /// there — the shape `worklist.rs`'s `scratch` builds, because the evidence
    /// block is the first thing in this file asked to read what a member put on
    /// a trunk. Members made against it carry `project: wsp`; [`task`] does not
    /// set one.
    ///
    /// Like `running`, this isolates the environment too: landing reads real
    /// worktrees under the repository, and the verbs around them ask backend who
    /// is standing where.
    fn grounded(tag: &str) -> (util::Isolated, Store, std::path::PathBuf) {
        let env = util::isolated(&format!("wlground-{tag}"));
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();

        let repo = env.path("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::testkit::repo(&repo);
        std::fs::write(repo.join("kept.txt"), "one\n").unwrap();
        git_run(&repo, &["add", "kept.txt"]);
        git_run(&repo, &["commit", "--quiet", "-m", "first"]);

        let mut p = crate::model::Project::new("wsp");
        p.roots = vec![repo.display().to_string()];
        store.save_project(&p).unwrap();

        (env, store, repo)
    }

    fn member(store: &Store, id: &str, status: &str) {
        let mut t = Task::new(id, id);
        t.project = Some("wsp".into());
        t.status_raw = status.into();
        store.save_task(&t).unwrap();
    }

    fn git_run(dir: &std::path::Path, args: &[&str]) {
        let out = wsp_base::calls::Command::new("git")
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

    /// A tree on a branch of the task's name with one commit in it, which is
    /// what an agent that has committed and not landed leaves behind.
    fn committed(repo: &std::path::Path, id: &str) -> std::path::PathBuf {
        let dir = repo.join(crate::cmd_checkout::WORKTREES).join(id);
        let from = crate::cmd_checkout::trunk_branch(repo).expect("the repository is on a branch");
        git_run(repo, &["worktree", "add", "--quiet", "-b", id, &dir.display().to_string(), &from]);
        std::fs::write(dir.join(format!("{id}.txt")), "mine\n").unwrap();
        git_run(&dir, &["add", "."]);
        git_run(&dir, &["commit", "--quiet", "-m", id]);
        dir
    }

    /// What `land` is underneath: rebase onto the trunk, fast-forward it. The
    /// reflog entry that names the branch is what the evidence walk reads.
    fn land(repo: &std::path::Path, id: &str) {
        git_run(repo, &["merge", "--ff-only", "--quiet", id]);
    }

    fn gate_of(store: &Store, id: &str) -> String {
        let (w, p) = at(store, id);
        match state(store, &w, &p) {
            State::Ready(f) => format!("ready {}", f.ready.join(" ")),
            State::Waiting(f) => format!("waiting {}", f.waiting.len()),
            State::Shut { gate: Gate::Start, prose, .. } => format!("start {prose}"),
            State::Shut { gate: Gate::Held, prose, .. } => format!("held {prose}"),
            State::Shut { gate: Gate::Parked, prose, .. } => format!("parked {prose}"),
            State::Shut { gate: Gate::After(n), prose, .. } => format!("after {n} {prose}"),
            State::Nothing => "nothing".to_string(),
        }
    }

    fn verdicts(store: &Store, id: &str) -> Vec<String> {
        groups_of(store, id).into_iter().map(|g| g.verdict).collect()
    }

    /// The real one, kept whole: phase four's group-2 verdict as it was
    /// written, whose opening sentence is about where the record had to be
    /// filed rather than about how the group went.
    const G2: &str = "2026-08-20T08:34:12Z **THIS IS THE G2 VERDICT.** The barrier passed \
                      without one; the verb would not amend a barrier already behind it, so \
                      it is recorded here. G2 was `worklist-041` alone, and it is the group \
                      that falsified the predicate the seat carried into it. **FOUR COMMITS, \
                      1106 GREEN, LANDED AT `8e8fd8f` AND CONFIRMED FROM THE TRUNK RATHER \
                      THAN FROM `land`'s OUTPUT.** Only the first was the row; the other \
                      three came out of driving it. The row specified `stopped && standing > \
                      0 && seat`. Driven against the live store first, it fires on every \
                      healthy seat on this machine — 51 of the 52 levels standing on the two \
                      of them are `review`, and a seat cannot take review down. So the \
                      predicate would have marked both working governors as permanently \
                      stalled. The obligation is named instead: an unsettled member of a \
                      running worklist.";

    fn verdict_group(verdict: &str) -> Group {
        Group { members: vec!["wl-001".into()], verdict: verdict.into(), ..Group::default() }
    }

    fn stop_group(stop: &str) -> Group {
        Group { members: vec!["wl-001".into()], stop: stop.into(), ..Group::default() }
    }

    /// Longer than the cap at any of the widths tested, and about the work —
    /// the way a real condition is written, not filler.
    fn long_stop() -> String {
        "every member lands inside its own module and nothing reaches \
         into a neighbour's; the trunk builds green before `go` is given; \
         any red flag on a member stops the group rather than the member. "
            .repeat(6)
    }

    /// `worklist-046`, and the reason the answer is a count and not a longer
    /// cut: **there is no first sentence of this verdict that is not a lie
    /// about it.** Read to its first sentence the group's own record says the
    /// group has no record, which is what the wsp seat reported off it. So the
    /// abridged form says the two things nothing can misread — that the
    /// barrier was passed, and when — and names what prints the rest.
    #[test]
    fn a_verdict_too_long_to_draw_is_counted_rather_than_cut_to_a_sentence_that_denies_it() {
        let p = Paint::new();
        let drawn = verdict_lines(&p, &verdict_group(G2), "phase-four", 62, false);
        assert_eq!(drawn.len(), 1, "one line, whatever the verdict runs to: {drawn:?}");
        let line = &drawn[0];
        assert!(line.contains("2026-08-20"), "the date the barrier was passed survives: {line}");
        assert!(line.contains("lines"), "and the weight of what is not drawn: {line}");
        assert!(
            line.contains("wsp worklist show phase-four --verdicts"),
            "with the command that prints it, so nothing has to be hunted for: {line}",
        );
        assert!(
            !line.contains("THIS IS THE G2 VERDICT"),
            "and no lead is promoted to standing for the whole: {line}",
        );
    }

    /// The other half of the cap, and it is not symmetry for its own sake: a
    /// `passed` announcing itself as one line held elsewhere is a round trip
    /// bought for nothing, and a cap that fires for no gain is the one a
    /// reader learns to type past every time.
    #[test]
    fn a_verdict_short_enough_to_draw_is_drawn_and_not_announced() {
        let p = Paint::new();
        let drawn = verdict_lines(&p, &verdict_group("2026-08-20T09:00:00Z passed"), "batch", 62, false);
        assert_eq!(drawn.len(), 1, "still one line");
        assert!(drawn[0].contains("passed"), "but it is the verdict, not a count of it: {:?}", drawn[0]);
        assert!(!drawn[0].contains("--verdicts"), "and nothing to go and fetch: {:?}", drawn[0]);
    }

    /// Nothing is lost, which is what makes the cap safe to take. `--verdicts`
    /// is the same block with the cap off, in the place it was abridged in —
    /// `--log` also holds the words, in the entry `go` wrote, but only here do
    /// they sit under the group they are a judgement on.
    #[test]
    fn the_flag_draws_the_verdict_whole_where_it_was_abridged() {
        let p = Paint::new();
        let drawn = verdict_lines(&p, &verdict_group(G2), "phase-four", 62, true);
        assert!(drawn.len() > PROSE_LINES, "the cap is off: {} lines", drawn.len());
        let whole = drawn.join(" ");
        assert!(whole.contains("THIS IS THE G2 VERDICT"), "the lead is there");
        assert!(whole.contains("falsified the predicate"), "and so is the middle of it");
    }

    // ---- stop conditions, split by position and never by length ----------

    /// `worklist-053`. Behind the position a stop condition is history — its
    /// barrier was passed, `at` moves forward only — so over the cap it draws
    /// as a count with the command that prints it whole, the verdict's rule
    /// one group later.
    #[test]
    fn a_stop_condition_behind_the_position_is_counted_rather_than_drawn() {
        let p = Paint::new();
        let long = long_stop();
        let drawn = stop_lines(&p, &stop_group(&long), "phase-five", Some(3), 1, 62, false);
        assert_eq!(drawn.len(), 1, "one line, whatever the condition runs to: {drawn:?}");
        let line = &drawn[0];
        assert!(
            line.contains("wsp worklist show phase-five --stops"),
            "with the command that prints it: {line}",
        );
        assert!(
            !line.contains("lands inside"),
            "and none of the prose is promoted to standing for the block: {line}",
        );
    }

    /// The rule this row exists to get right, asserted from both sides at
    /// once. The group AT the position is the live barrier: its condition is
    /// what a governor weighs before passing it, and a summary there has them
    /// pass on words nobody read. Same length that drew as a count one line
    /// up; here it draws whole.
    #[test]
    fn the_stop_at_the_live_barrier_reads_whole_however_long_it_runs() {
        let p = Paint::new();
        let long = long_stop();
        let counted = stop_lines(&p, &stop_group(&long), "phase-five", Some(2), 1, 62, false);
        assert_eq!(counted.len(), 1, "the same prose one barrier back draws as a count");
        let whole = stop_lines(&p, &stop_group(&long), "phase-five", Some(1), 1, 62, false);
        assert!(whole.len() > PROSE_LINES, "at the position the cap does not apply");
        assert!(
            whole.join(" ").contains("lands inside"),
            "and it is the prose itself, not a summary of it",
        );
    }

    /// Ahead of the position the prose is the only text on the page nobody
    /// has read yet — the most useful writing in the plan reading, not the
    /// least. Length is irrelevant there too, and this is the arm that makes
    /// the split positional rather than a second verdict cap.
    #[test]
    fn a_group_ahead_of_the_position_has_unread_prose_and_it_draws_whole() {
        let p = Paint::new();
        let long = long_stop();
        let drawn = stop_lines(&p, &stop_group(&long), "phase-six", Some(1), 2, 62, false);
        assert!(drawn.len() > PROSE_LINES, "no cap in front of the run");
        assert!(drawn.join(" ").contains("any red flag"), "and it is the prose");
    }

    /// The other half of the cap, on the verdicts' reasoning: announcing a
    /// short condition costs the line the condition itself would have cost,
    /// and carries none of it. A round trip bought for nothing teaches the
    /// reader to type past every cap they meet.
    #[test]
    fn a_short_stop_behind_the_position_still_draws_rather_than_announces() {
        let p = Paint::new();
        let drawn =
            stop_lines(&p, &stop_group("it has to land clean"), "batch", Some(4), 1, 62, false);
        assert_eq!(drawn.len(), 1, "one line either way");
        assert!(drawn[0].contains("land clean"), "but it is the condition: {:?}", drawn[0]);
        assert!(!drawn[0].contains("--stops"), "and nothing to go and fetch: {:?}", drawn[0]);
    }

    /// Nothing is lost behind the position either, which is what makes the
    /// positional cap safe to take: `--stops` is the block with the cap off,
    /// in the place it was counted.
    #[test]
    fn the_flag_draws_a_counted_stop_whole_where_it_was_counted() {
        let p = Paint::new();
        let long = long_stop();
        let drawn = stop_lines(&p, &stop_group(&long), "phase-five", Some(3), 1, 62, true);
        assert!(drawn.len() > PROSE_LINES, "the cap is off: {} lines", drawn.len());
        assert!(drawn.join(" ").contains("trunk builds green"), "and it is the prose");
    }

    /// A finished run stands past every barrier, so `at` is none and every
    /// condition on the page is history — the state phase-four and phase-five
    /// were actually read in, 88 lines of crossed prose between them.
    #[test]
    fn once_every_barrier_is_passed_every_condition_on_the_page_is_history() {
        let p = Paint::new();
        let long = long_stop();
        for ordinal in [1usize, 2, 7] {
            let drawn = stop_lines(&p, &stop_group(&long), "phase-four", None, ordinal, 62, false);
            assert_eq!(
                drawn.len(),
                1,
                "group {ordinal} of a finished list counts like any other behind"
            );
            assert!(drawn[0].contains("--stops"));
        }
    }

    /// And the state that forbids the cut entirely: a draft stands in front
    /// of group 1, nothing is behind anything, and no barrier on the page has
    /// been read by anybody.
    #[test]
    fn a_draft_has_no_history_so_no_condition_is_counted() {
        let p = Paint::new();
        let long = long_stop();
        let drawn = stop_lines(&p, &stop_group(&long), "fork-next", Some(1), 1, 62, false);
        assert!(drawn.len() > PROSE_LINES, "group 1 of a draft is the live position");
        let drawn = stop_lines(&p, &stop_group(&long), "fork-next", Some(1), 3, 62, false);
        assert!(drawn.len() > PROSE_LINES, "and so is everything after it");
    }

    /// The writer's end of the same fact. A verdict is composed by somebody who
    /// then reads it back whole and never learns that the surface everybody
    /// else reads draws a count of it — so `go` says so, once, and only when
    /// the two differ.
    #[test]
    fn the_writer_is_told_when_what_they_wrote_is_not_what_will_be_drawn() {
        let (_, said) = verdict_parts(G2);
        let notice = verdict_notice("phase-four", said, 4).expect("a verdict over the cap is reported");
        assert!(notice.contains("--verdicts"), "naming what draws it whole: {notice}");
        assert_eq!(
            verdict_notice("batch", "passed", 4),
            None,
            "and a verdict drawn as written is not remarked on at all",
        );
    }

    /// The two ends agree because they are one rule read twice. A count taken
    /// at a different width is a number about nothing, and the width follows
    /// the widest ordinal, so both sides ask `prose_width` rather than each
    /// wrapping to a constant of its own.
    #[test]
    fn what_go_counts_and_what_show_draws_are_the_same_lines() {
        let p = Paint::new();
        let (_, said) = verdict_parts(G2);
        for groups in [1usize, 9, 10, 100] {
            let width = prose_width(groups);
            let whole = verdict_lines(&p, &verdict_group(G2), "phase-four", width, true);
            let notice = verdict_notice("phase-four", said, groups).expect("over the cap at every width");
            assert!(
                notice.contains(&format!("{} lines", whole.len())),
                "{groups} groups: go says `{notice}` and show draws {} lines",
                whole.len(),
            );
        }
    }

    /// The design's one piece of machinery around judgement, and the whole of
    /// what wsp contributes to it. wsp does not make the call — `fork`'s real
    /// rule was *"if any of the three goes badly, flag and stop rather than
    /// push through"*, which no boolean expresses. What it contributes is the
    /// obligation to make one, and the record that one was made.
    #[test]
    fn a_barrier_with_prose_at_it_will_not_pass_until_somebody_writes_a_sentence() {
        let (_env, store) = running("verdict");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        flagged(&store, &["group", "batch", "1"], &[("stop", "it has to land clean")]);
        started(&store, "batch");

        assert_eq!(gate_of(&store, "batch"), "after 1 it has to land clean");
        assert_eq!(run(&store, &["go", "batch"]), 1, "no sentence, no passage");
        assert_eq!(verdicts(&store, "batch")[0], "", "and nothing was written");

        assert_eq!(run(&store, &["go", "batch", "it", "landed", "clean"]), 0);
        assert!(
            verdicts(&store, "batch")[0].ends_with("it landed clean"),
            "the sentence is on the group the barrier is behind, dated"
        );
        assert_eq!(gate_of(&store, "batch"), "ready wl-002", "and now the next group is named");
    }

    /// The other half of `worklist-047`: the sentence `go` and `hold` take.
    ///
    /// A verdict is composed before it is given — often while the last member
    /// is still landing — and where it is composed is a file, so the same
    /// argument the stop condition makes is made here by the two verbs that
    /// read one. And an empty file is refused rather than recorded: no words at
    /// all is a legal thing to say to `go`, since a barrier with no prose at it
    /// asks for no judgement, but a named source that turned out to hold
    /// nothing is `worklist-036` exactly — the message lost inside the record,
    /// under a success receipt nobody reads at three in the morning.
    /// `wsp-232`: group 10 of gpui-migration passed with a verdict that
    /// quoted bullets and named two task ids, and the run then stood at a
    /// group 11 made of the verdict's words, with those two ids as members.
    /// The verdict is a sentence about the group it passes; nothing in it is
    /// ever a member — not when `go` writes it, and not on the next write,
    /// which is where the phantom became a line of its own in the file.
    #[test]
    fn a_verdict_from_a_file_naming_task_ids_passes_with_no_group_added() {
        let (_env, store) = running("verdictids");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        task(&store, "wl-003", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002", "wl-003"]);
        started(&store, "batch");

        // A word as long as it takes for the bullet after it to be wrapped to
        // the start of a line: `go` stamps the verdict, and a stamp is always
        // twenty characters, so the wrap can be worked out ahead of it.
        let said = |n: usize| format!("PASSES. {}. - wl-002 is blocked; carry wl-003", "x".repeat(n));
        let n = (1..60)
            .find(|&n| {
                util::wrap(&format!("2026-01-01T00:00:00Z {}", said(n)), 78 - "  verdict: ".len())
                    .iter()
                    .any(|l| l.starts_with("- "))
            })
            .expect("some length wraps the bullet");
        let file = store.root.join("verdict.md");
        let path = file.to_str().expect("a utf-8 temp dir").to_string();
        std::fs::write(&file, format!("{}\n", said(n))).unwrap();
        assert_eq!(flagged(&store, &["go", "batch"], &[("from", &path), ("caption", "wl-001 holds, so on")]), 0);

        let raw = std::fs::read_to_string(store.root.join("worklists/batch.md")).unwrap();
        assert!(
            raw.lines().any(|l| l.starts_with(' ') && l.trim_start().starts_with("- ")),
            "the fixture has to wrap a bullet to a line start, or it proves nothing:\n{raw}"
        );
        let members = |store: &Store| -> Vec<Vec<String>> {
            store.worklist("batch").unwrap().groups().into_iter().map(|g| g.members).collect()
        };
        assert_eq!(members(&store), [vec!["wl-001"], vec!["wl-002", "wl-003"]], "no group made of the verdict");
        assert!(verdicts(&store, "batch")[0].ends_with("carry wl-003"), "and the verdict is whole");

        // The next write is what put the phantom in the file as a group line.
        flagged(&store, &["group", "batch", "2"], &[("stop", "both land")]);
        assert_eq!(members(&store), [vec!["wl-001"], vec!["wl-002", "wl-003"]], "and a write after it adds none");
        assert!(worklist::dangling(&store, &store.worklist("batch").unwrap()).is_empty(), "nothing is gone");
    }

    #[test]
    fn a_verdict_and_a_hold_come_out_of_the_file_from_names() {
        let (_env, store) = running("verdictfile");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        flagged(&store, &["group", "batch", "1"], &[("stop", "it has to land clean")]);
        started(&store, "batch");

        let file = store.root.join("verdict.md");
        let path = file.to_str().expect("a utf-8 temp dir").to_string();
        std::fs::write(&file, "All three landed.\n\n`worklist-045` carries the fix.\n").unwrap();

        assert_eq!(
            flagged(&store, &["go", "batch", "the three landed"], &[("from", &path)]),
            2,
            "two verdicts arrived for one barrier"
        );
        assert_eq!(verdicts(&store, "batch")[0], "", "and neither of them was written");

        assert_eq!(flagged(&store, &["go", "batch"], &[("from", &path)]), 2, "two sentences, and no caption");
        assert_eq!(verdicts(&store, "batch")[0], "", "and nothing was written for it");
        assert_eq!(flagged(&store, &["go", "batch"], &[("from", &path), ("caption", "all three landed")]), 0);
        assert!(
            verdicts(&store, "batch")[0]
                .ends_with("All three landed. `worklist-045` carries the fix."),
            "the backticks did not survive a shell they never met, or it was not folded: {:?}",
            verdicts(&store, "batch")[0]
        );

        std::fs::write(&file, "  \n\n").unwrap();
        assert_eq!(flagged(&store, &["hold", "batch"], &[("from", &path)]), 2, "an empty file");
        assert_eq!(
            store.worklist("batch").unwrap().status(),
            WorklistStatus::Running,
            "a hold with no reason on it is a run nobody can restart, and it was taken"
        );

        std::fs::write(&file, "wl-002 is blocked on a decision\nthat is Ed's.\n").unwrap();
        assert_eq!(flagged(&store, &["hold", "batch"], &[("from", &path)]), 0);
        let w = store.worklist("batch").unwrap();
        assert_eq!(w.status(), WorklistStatus::Held);
        assert_eq!(
            gate_of(&store, "batch"),
            "held wl-002 is blocked on a decision that is Ed's.",
            "the reason somebody walking up hours later reads"
        );
    }

    /// `wsp-241`: `go` and `hold` refuse a verdict longer than one short
    /// sentence without `--caption`, before anything is written. With one, it
    /// is beside the verdict on the group and on the hold's log line, the
    /// hold's sentence reads back without it, and `show --json` carries both —
    /// a verdict written before captions as its date and length.
    #[test]
    fn a_barrier_verdict_needs_a_caption_and_it_is_kept_beside_the_verdict() {
        let (_env, store) = running("caption");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        task(&store, "wl-003", "todo");
        run(&store, &["new", "batch", "b"]);
        for m in ["wl-001", "wl-002", "wl-003"] {
            run(&store, &["add", "batch", m]);
        }
        flagged(&store, &["group", "batch", "1"], &[("stop", "it has to land clean")]);
        started(&store, "batch");

        let long = verdict("caption-go", "All three landed at 55c4839. `wl-001` carries the fix.");
        assert_eq!(flagged(&store, &["go", "batch"], &[("from", &long)]), 2, "two sentences and no caption");
        assert_eq!(verdicts(&store, "batch")[0], "", "and the barrier was not passed");
        assert_eq!(flagged(&store, &["go", "batch"], &[("from", &long), ("caption", "the fix is in and it builds")]), 0);
        let raw = std::fs::read_to_string(store.root.join("worklists/batch.md")).unwrap();
        assert!(raw.contains("\n  verdict-caption: the fix is in and it builds\n"), "{raw}");
        let w = store.worklist("batch").unwrap();
        let g = groups_json(&store, &w, &worklist::position(&store, &w, Reading::Settled), &store.tasks(), &History::default());
        assert!(g[0]["verdict"].as_str().unwrap().ends_with("`wl-001` carries the fix."), "the verdict is still its string");
        assert_eq!(g[0]["verdict_caption"]["text"], "Passed — the fix is in and it builds");
        assert_eq!(g[0]["verdict_caption"]["word"], "passed");
        assert!(g[1]["verdict_caption"].is_null(), "a barrier nobody passed has no verdict to caption");

        // A verdict from before captions: its date and the lines `show` draws.
        let mut w = store.worklist("batch").unwrap();
        let mut groups = w.groups();
        groups[0].verdict = format!("2026-10-08T07:16:00Z PASSES. {}", "checked 55c4839 and it holds. ".repeat(12));
        groups[0].verdict_caption.clear();
        w.set_groups(&groups);
        store.save_worklist(&w).unwrap();
        let w = store.worklist("batch").unwrap();
        let g = groups_json(&store, &w, &worklist::position(&store, &w, Reading::Settled), &store.tasks(), &History::default());
        let lines = util::wrap(groups[0].verdict.split_once(' ').unwrap().1, prose_width(3)).len();
        let want = format!("Passed · {} · {lines} lines", util::local_ymd("2026-10-08T07:16:00Z"));
        assert_eq!(g[0]["verdict_caption"]["text"], want.as_str(), "never `PASSES. checked 55c4839…`");

        let why = verdict("caption-hold", "wl-002 needs a design call. Ed has the question.");
        assert_eq!(flagged(&store, &["hold", "batch"], &[("from", &why)]), 2);
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Running, "and it was not held");
        assert!(hold_caption(&store.worklist("batch").unwrap()).is_none());
        let cap = [("from", why.as_str()), ("caption", "waiting on Ed's read of the design")];
        assert_eq!(flagged(&store, &["hold", "batch"], &cap), 0);
        let w = store.worklist("batch").unwrap();
        assert!(w.section("Log").unwrap().contains("Ed has the question. · caption: waiting on Ed's read of the design"));
        assert_eq!(gate_of(&store, "batch"), "held wl-002 needs a design call. Ed has the question.", "the sentence without its caption");
        let held = hold_caption(&w).unwrap();
        assert_eq!(held.text, "Held — waiting on Ed's read of the design");
        assert_eq!(held.from, "hold");

        // One short sentence is its own caption, at a terminal.
        assert_eq!(run(&store, &["go", "batch", "Ed", "settled", "it"]), 0);
        assert!(store.worklist("batch").unwrap().section("Log").unwrap().contains("started again · Ed settled it · caption: Ed settled it"));
    }

    /// And `followup`, the barrier check's third answer, the same way: refused
    /// before the rows are attached, and its caption on the log line.
    #[test]
    fn a_follow_up_needs_a_caption_before_anything_is_attached() {
        let store = scratch("followup-caption");
        task(&store, "wl-001", "review");
        row_with(&store, "wl-002", "Fix it.\n\n**Done when:** it prints hello");
        run(&store, &["new", "run", "r"]);
        flagged(&store, &["add", "run", "wl-001"], &[("agent", "claude")]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");

        let from = verdict("caption-follow", "wl-001 is short of its done-when. wl-002 closes it.");
        let argv = ["followup", "run", "wl-002"];
        assert_eq!(follow(&store, &argv, &[("blocking", "true"), ("from", &from)], &["wl-900"]), 2);
        assert_eq!(groups_of(&store, "run")[0].members, vec!["wl-001"], "nothing attached");
        let cap = [("blocking", "true"), ("from", from.as_str()), ("caption", "one small fix is owed first")];
        assert_eq!(follow(&store, &argv, &cap, &["wl-900"]), 0);
        let log = store.worklist("run").unwrap().section("Log").unwrap();
        assert!(log.contains("wl-002 closes it. · caption: one small fix is owed first"), "{log}");
        assert_eq!(followups(&store.worklist("run").unwrap()), vec![("wl-900".to_string(), vec!["wl-002".to_string()])]);
    }

    /// `-n` is a dry run of the whole verb. Half a dry run — the verdict
    /// written for real and the trees only imagined — is a state nobody typing
    /// it is asking for, and it is one that leaves the barrier passed with the
    /// cleanup still to do.
    #[test]
    fn a_dry_run_passes_nothing_and_writes_nothing() {
        let (_env, store) = running("dry");
        task(&store, "wl-001", "todo");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);

        assert_eq!(flagged(&store, &["go", "batch"], &[("dry-run", "true")]), 0);
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Draft, "not started");

        run(&store, &["go", "batch"]);
        task(&store, "wl-001", "review");
        assert_eq!(gate_of(&store, "batch"), "after 1 ", "group 1 landed and the barrier is shut");
        assert_eq!(flagged(&store, &["go", "batch"], &[("dry-run", "true")]), 0);
        assert_eq!(verdicts(&store, "batch")[0], "", "and it is still shut");
        assert_eq!(gate_of(&store, "batch"), "after 1 ");
    }

    /// A group with no stop condition asks for no judgement — and it is still a
    /// barrier, because passing one is three other things as well: the
    /// at-most-one-running check, the sweep of the trees behind it, and the
    /// same-file report. The whole argument for the sweep being automatic is
    /// that a step nobody is made to run happened zero times in two nights and
    /// left 18 worktrees, so `next` must not walk past one.
    #[test]
    fn a_barrier_with_nothing_written_at_it_is_still_a_barrier_and_still_takes_go() {
        let (_env, store) = running("silent");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        started(&store, "batch");

        assert_eq!(gate_of(&store, "batch"), "after 1 ", "shut, with nothing to read at it");
        assert_eq!(run(&store, &["go", "batch"]), 0, "and three words pass it");
        assert_eq!(gate_of(&store, "batch"), "ready wl-002");
    }

    /// `wsp-233`: **held on you.** A question only the person may answer,
    /// about the group a barrier closes, holds that barrier against `go` —
    /// a governor passing it would be answering for the person — and the
    /// person's answer is what lets the same `go` through.
    #[test]
    fn a_barrier_with_the_persons_question_open_on_its_group_refuses_go_until_it_is_answered() {
        use crate::message::{self, About, Kind, Message, Party, Waiting};
        let (_env, store) = running("held-on-you");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        started(&store, "batch");
        let q = Message::question(Party::seat("batch"), Kind::Note, "read parity.md first", Waiting::new("w1:p1", ""))
            .about(About::Group { scope: "batch".into(), group: 1 })
            .for_the_person();
        message::raise(&store, &q).unwrap();

        assert_eq!(gate_of(&store, "batch"), "after 1 ");
        assert_eq!(run(&store, &["go", "batch"]), 1, "held on the person");
        assert_eq!(gate_of(&store, "batch"), "after 1 ", "and still shut");
        message::answer(&store, &q.id, &Party::Human(None), "read it; go").unwrap();
        assert_eq!(run(&store, &["go", "batch"]), 0, "answered, the same go passes");
        assert_eq!(gate_of(&store, "batch"), "ready wl-002");
    }

    /// `wsp-1067`: a member's question the asker filed with `--no-hold` is
    /// still the person's, and the barrier passes with it open — pa1-tell's
    /// group 3 waited 615 minutes overnight on a yes that undid nothing in it.
    /// The same question without the flag still holds.
    #[test]
    fn a_member_question_filed_without_a_hold_does_not_stop_the_barrier() {
        use crate::message::{self, About, Kind, Message, Party, Waiting};
        let (_env, store) = running("lets-pass");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        started(&store, "batch");
        let q = Message::question(Party::pane("w1:p1", "w1"), Kind::Note, "should both repos add unicode-security?", Waiting::new("w1:p1", "wl-001"))
            .about(About::Task("wl-001".into()))
            .for_the_person()
            .letting_the_barrier_pass();
        message::raise(&store, &q).unwrap();
        assert!(message::holding_group(&store, "batch", 1).is_empty(), "it holds nothing");
        assert_eq!(message::for_the_person(&store).len(), 1, "and is still on the person's list");
        assert_eq!(crate::cmd_message::yours_holds(&store, &q).as_deref(), Some("holds nothing"), "yours says it holds nothing");
        assert_eq!(run(&store, &["go", "batch"]), 0, "the barrier passes with it open");
        assert_eq!(gate_of(&store, "batch"), "ready wl-002");
        assert_eq!(message::for_the_person(&store).len(), 1, "still the person's to answer");
    }

    /// `wsp-233`: a member's question for the person holds its group too —
    /// `wsp yours` says it does (compound-391's Touch Bar close, owed by
    /// gpui-migration group 12), and a `go` that passed it would make that
    /// line a lie. A question about a row in a later group holds nothing yet.
    #[test]
    fn a_members_question_for_the_person_holds_its_groups_barrier_and_no_earlier_one() {
        use crate::message::{self, About, Kind, Message, Party, Waiting};
        let (_env, store) = running("held-on-a-member");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        started(&store, "batch");
        let later = Message::question(Party::pane("w1:p2", "w1"), Kind::Note, "keep the VERSION bump?", Waiting::new("w1:p2", "wl-002"))
            .about(About::Task("wl-002".into()))
            .for_the_person();
        message::raise(&store, &later).unwrap();
        assert!(message::holding_group(&store, "batch", 1).is_empty(), "wl-002 is group 2's, not barrier 1's");

        let q = Message::question(Party::pane("w1:p1", "w1"), Kind::Note, "close it on the Touch Bar", Waiting::new("w1:p1", "wl-001"))
            .about(About::Task("wl-001".into()))
            .for_the_person();
        message::raise(&store, &q).unwrap();
        assert_eq!(run(&store, &["go", "batch"]), 1, "held on the person, through its member");
        assert_eq!(gate_of(&store, "batch"), "after 1 ");
        message::answer(&store, &q.id, &Party::Human(None), "closed clean").unwrap();
        assert_eq!(run(&store, &["go", "batch"]), 0, "answered, the same go passes");
    }

    /// **A list governor's own question, with nobody seated above it, is the
    /// person's — and holds its group** (`wsp-283`). `wsp-263` sends a seat's
    /// question about its own work one step up the walk; this is the end of the
    /// walk, where the list's home project has no governor. The asker is not
    /// woken on its own words, and the question is a member's item for the
    /// person, so `go` refuses the barrier it is owed before — where before
    /// `wsp-275` a governor's plain ask held nothing.
    #[test]
    fn a_list_governors_own_question_with_nobody_seated_above_is_the_persons_and_holds_its_group() {
        use crate::message::{self, About};
        let (_env, store) = running("own-at-the-top");
        for (id, status) in [("wl-001", "review"), ("wl-002", "todo")] {
            let mut t = Task::new(id, id);
            t.status_raw = status.into();
            t.project = Some("wsp".into());
            store.save_task(&t).unwrap();
        }
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        started(&store, "batch");
        store.set_governor("batch", serde_json::json!({ "workspace": "w1", "pane": "w1:p1" }));
        assert_eq!(worklist::home_of_scope(&store, "batch").as_deref(), Some("wsp"), "the walk has a home to climb");
        assert!(crate::worklist::seat_above_in(&store, "batch").is_none(), "and nobody seated on it");

        // The walk reaches the asker's own list first.
        crate::cycle::install_tests::ANSWERS.with(|a| *a.borrow_mut() = Some("batch".into()));
        std::env::set_var(crate::base::seat::SEAT_ENV, "w1:p1");
        let asked = crate::cmd_message::ask(&store, &Args::synth("ask", &["wl-001", "ship it with the panic unexplained?"], &[]));
        std::env::remove_var(crate::base::seat::SEAT_ENV);
        assert_eq!(asked, 0);

        let q = message::raised(&store).pop().expect("the question");
        assert_eq!(q.from.scope(), Some("batch"), "asked from the list's seat");
        assert_eq!(q.about, About::Task("wl-001".into()));
        assert_eq!(q.to_json()["for"], "person", "nobody above, so the person");
        assert_eq!(q.for_seat, None);
        assert!(q.for_person);
        let ids = |v: Vec<message::Message>| v.into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(ids(message::raised_to_the_person(&store)), vec![q.id.clone()], "flag --person lists it");
        assert_eq!(ids(crate::cmd_message::yours_in(&store, None)), vec![q.id.clone()], "and so does yours");
        let woken = crate::cycle::install_tests::SAID_TO.with(|s| s.borrow().clone());
        assert!(woken.is_empty(), "no spool woken, the asker's least of all: {woken:?}");
        assert!(!q.handed_to("batch"));

        assert_eq!(ids(message::holding_group(&store, "batch", 1)), vec![q.id.clone()]);
        assert_eq!(gate_of(&store, "batch"), "after 1 ");
        assert_eq!(run(&store, &["go", "batch"]), 1, "held on the person, through the governor's own member");
        assert_eq!(gate_of(&store, "batch"), "after 1 ", "and still shut");
        message::answer(&store, &q.id, &message::Party::Human(None), "explain it in the log; ship").unwrap();
        assert_eq!(run(&store, &["go", "batch"]), 0, "answered, the same go passes");
    }

    /// The far side of a barrier is answered where the barrier is passed, not
    /// pointed at (`core-049`). Every turn an agent spends polling is a whole
    /// context re-read, and `go` runs exactly when "what may start now"
    /// changes — so what this asserts is that the state `go` prints is the
    /// state `next` would have been polled for: same walk, same shape, computed
    /// after the write. The printing itself is `report`, shared unchanged; the
    /// dry run keeps its pointer because nothing moved.
    #[test]
    fn go_answers_what_may_start_instead_of_sending_the_reader_to_next() {
        let (_env, store) = running("answered");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        started(&store, "batch");

        // Through the flags parameter rather than the argv words: anything
        // typed after the slug is the verdict's prose by the time `go` sees
        // it, which is the whole point of that grammar.
        assert_eq!(dispatch(&store, &Args::synth("worklist", &["go", "batch"], &[("dry-run", "true")])), 0);
        let mut w = store.worklist("batch").unwrap();
        // A dry run moved nothing: the barrier still stands, so there is no
        // far side to print and the pointer is what remains.
        assert!(
            matches!(state(&store, &w, &worklist::position(&store, &w, Reading::Landed)), State::Shut { .. }),
            "the dry run left the barrier shut"
        );

        assert_eq!(run(&store, &["go", "batch"]), 0);
        w = store.worklist("batch").unwrap();
        let pos = worklist::position(&store, &w, Reading::Landed);
        let st = state(&store, &w, &pos);
        match st {
            State::Ready(f) => {
                assert_eq!(f.ready, vec!["wl-002".to_string()], "the answer go now carries");
                let v = next_json(&w, &pos, &State::Ready(f), &[], None);
                assert_eq!(v["start"], json!(["wl-002"]), "and the JSON key the next reader parses");
                assert_eq!(v["state"], json!("ready"));
            }
            other => panic!("the far side of the barrier is startable, got {other:?}"),
        }
    }

    /// Per `wsp-092`, a start condition on group N is stop prose on group N−1 —
    /// except for group 1, whose start condition is the worklist's own
    /// `## Overview`. That is the one nobody is made to read, because there is
    /// no barrier in front of it. This is that barrier, on exactly the
    /// machinery every other barrier uses, and it is what `worklist edit`
    /// exists to be able to write.
    #[test]
    fn the_overview_is_group_ones_start_condition_and_a_list_that_has_one_stops_at_it() {
        let (_env, store) = running("overview");
        task(&store, "wl-001", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);

        assert_eq!(gate_of(&store, "batch"), "ready wl-001", "nothing written, nothing to read");

        let mut w = store.worklist("batch").unwrap();
        crate::model::set_section_in(&mut w.body, "Overview", "wait for the tuning table");
        store.save_worklist(&w).unwrap();

        assert_eq!(gate_of(&store, "batch"), "start wait for the tuning table");
        assert_eq!(run(&store, &["go", "batch"]), 1, "a start condition is a sentence too");
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Draft);

        assert_eq!(run(&store, &["go", "batch", "the", "table", "is", "agreed"]), 0);
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Running);
        assert_eq!(gate_of(&store, "batch"), "ready wl-001");
    }

    /// A list with no seat routes its members' raised hands to their own
    /// projects' seats, and `go` is where somebody is present to hear it said.
    ///
    /// `robustness-088` is the first member ever referenced across a project
    /// boundary rather than moved, and its routing check arrived at the `wsp`
    /// seat four minutes after it was spawned. Every step of that walk was
    /// correct — its list had no seat, so `seat_for` fell through to the
    /// project chain. What is wrong is the silence: referencing rather than
    /// moving only has its benefit once the list has a seat, and without one it
    /// has the cost of moving with none of the gain while looking like it
    /// works.
    ///
    /// Said, never refused. A list may legitimately be run by somebody who has
    /// not taken the seat, and `go` does not take one either — taking a seat
    /// stands a workspace down from whatever it held before.
    #[test]
    fn a_list_with_no_seat_says_where_its_hands_go_and_still_passes_the_barrier() {
        let (_env, store) = running("seatless");
        task(&store, "wl-001", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);

        let w = store.worklist("batch").unwrap();
        assert!(matches!(seat_on(&store, &w), SeatOn::Nobody), "no record is nobody");
        assert_eq!(run(&store, &["go", "batch"]), 0, "and it is said rather than refused");
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Running);

        // A post standing empty answers the same, because what routing asks is
        // who is in it *now* — `cmd_govern::vacate` keeps the slot and drops
        // the occupancy.
        store.set_governor("batch", json!({ "since": util::now_iso() }));
        assert!(matches!(seat_on(&store, &w), SeatOn::Nobody), "an empty post is nobody");

        // And a seat held from another machine is not one a hand raised here
        // reaches: `seat_of` reads it as absent, so this must too, and it says
        // which machine rather than claiming the list never had a seat.
        store.set_governor("batch", json!({ "workspace": "w1", "host": "another-box" }));
        assert!(matches!(seat_on(&store, &w), SeatOn::Elsewhere(h) if h == "another-box"));

        store.set_governor("batch", json!({ "workspace": "w1", "host": util::hostname() }));
        assert!(matches!(seat_on(&store, &w), SeatOn::Held), "and this is the quiet case");
    }

    /// The constraint the routing step rests on: a hand raised at 3am reaches
    /// whoever is running the list this task is in tonight, and two running
    /// lists holding it is a question with no answer. Checked at `go`, which is
    /// the moment somebody can act on it, and named rather than counted.
    #[test]
    fn a_task_running_in_one_worklist_will_not_start_in_a_second() {
        let (_env, store) = running("exclusive");
        task(&store, "wl-001", "todo");
        run(&store, &["new", "night", "n"]);
        run(&store, &["add", "night", "wl-001"]);
        run(&store, &["new", "other", "o"]);
        flagged(&store, &["add", "other", "wl-001"], &[("also", "true"), ("why", "a plan over the same row")]);

        assert_eq!(run(&store, &["go", "night"]), 0);
        assert_eq!(run(&store, &["go", "other"]), 1, "the same task, in a second run");
        assert_eq!(store.worklist("other").unwrap().status(), WorklistStatus::Draft);

        // A plan is not a run: holding the first frees the task for the second.
        assert_eq!(run(&store, &["hold", "night", "not", "tonight"]), 0);
        assert_eq!(run(&store, &["go", "other"]), 0);
    }

    /// `hold` means *start nothing more* and means nothing stronger. Work in
    /// flight cannot be unwound, and a verb that pretended otherwise would be
    /// promising the one part of this design that could not be built.
    #[test]
    fn holding_starts_nothing_more_and_takes_nothing_back() {
        let (_env, store) = running("hold");
        task(&store, "wl-001", "doing");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["go", "batch"]);

        assert_eq!(run(&store, &["hold", "batch"]), 2, "a stop with no reason on it");
        assert_eq!(run(&store, &["hold", "batch", "the", "table", "moved"]), 0);
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Held);
        assert_eq!(gate_of(&store, "batch"), "held the table moved", "and the reason is readable back");
        assert_eq!(
            store.task("wl-001").unwrap().status_raw,
            "doing",
            "what was already going is untouched — holding is about what starts next"
        );

        assert_eq!(run(&store, &["go", "batch", "settled", "again"]), 0);
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Running);
    }

    /// `wsp-095`: a hold says what it waits on — a time, rows, the person's
    /// act — and a held list's wait is described again without a new hold.
    #[test]
    fn a_hold_records_what_it_waits_on_and_a_held_list_is_given_a_new_wait() {
        let (_env, store) = running("hold-wait");
        task(&store, "wl-001", "doing");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["go", "batch"]);
        let flags = [("until", "2026-11-19T15:15:00Z"), ("on", "wsp-093"), ("for", "rebuild web-chrome")];
        assert_eq!(flagged(&store, &["hold", "batch", "a", "day", "on", "the", "trunk"], &flags), 0);
        let w = store.worklist("batch").unwrap();
        assert_eq!(w.held_until.as_deref(), Some("2026-11-19T15:15:00Z"));
        assert_eq!(w.held_on, vec!["wsp-093".to_string()]);
        assert_eq!(w.held_for.as_deref(), Some("rebuild web-chrome"));

        // The person's step done: what is left is the day, and nothing else.
        assert_eq!(flagged(&store, &["hold", "batch"], &[("until", "24h")]), 0, "no reason needed to re-describe");
        let w = store.worklist("batch").unwrap();
        assert!(w.held_until.as_deref().is_some_and(|u| util::epoch_of(u) > util::epoch_secs() + 86_000));
        assert!(w.held_on.is_empty() && w.held_for.is_none(), "the new wait replaces the old");
        assert_eq!(flagged(&store, &["hold", "batch"], &[("until", "soon")]), 2, "a time it cannot read");

        // Passing the barrier ends the hold, and its wait with it.
        assert_eq!(run(&store, &["go", "batch", "a", "day", "passed"]), 0);
        let w = store.worklist("batch").unwrap();
        assert!(w.held_until.is_none() && w.held_on.is_empty() && w.held_for.is_none());
    }

    #[test]
    fn until_reads_a_time_a_date_or_a_span_from_now() {
        assert_eq!(until_of("2026-11-19T15:15:00Z", 0).unwrap(), "2026-11-19T15:15:00Z");
        assert_eq!(until_of("2026-11-19", 0).unwrap(), "2026-11-19T00:00:00Z");
        assert_eq!(until_of("24h", 1_000).unwrap(), util::iso_at(1_000 + 86_400));
        assert_eq!(until_of("2d", 0).unwrap(), util::iso_at(2 * 86_400));
        assert_eq!(until_of("90m", 0).unwrap(), util::iso_at(5_400));
        assert!(until_of("tomorrow", 0).is_err());
        assert!(until_of("0h", 0).is_err());
    }

    /// `wsp-106`: every ISO form reads as the instant meant — `19:37Z` was
    /// stored as the date's midnight — and a form it does not take is refused
    /// naming the ones it does.
    #[test]
    fn until_reads_each_iso_form_as_the_instant_meant_or_refuses_it_naming_the_forms() {
        let reads = [
            ("2026-11-19T19:37Z", "2026-11-19T19:37:00Z"),
            ("2026-11-19T19:37:05Z", "2026-11-19T19:37:05Z"),
            ("2026-11-19t19:37z", "2026-11-19T19:37:00Z"),
            ("2026-11-19T19:37+01:00", "2026-11-19T18:37:00Z"),
            ("2026-11-19T19:37:05+01:00", "2026-11-19T18:37:05Z"),
            ("2026-11-19T19:37-0230", "2026-11-19T22:07:00Z"),
            ("2026-11-19T00:30+02:00", "2026-11-18T22:30:00Z"),
            ("2026-11-19T23:45-01:00", "2026-11-20T00:45:00Z"),
            ("2026-11-19", "2026-11-19T00:00:00Z"),
            ("  2026-11-19T19:37Z  ", "2026-11-19T19:37:00Z"),
        ];
        for (said, meant) in reads {
            assert_eq!(until_of(said, 0).as_deref(), Ok(meant), "{said}");
        }
        let refused = [
            "2026-11-19T19:37",       // no zone: whose 19:37?
            "2026-11-19T19:37:05",    // no zone
            "2026-11-19T19Z",         // no minutes
            "2026-11-19T19:37:5Z",    // one-digit seconds
            "2026-11-19T19:37:05.5Z", // fractions
            "2026-11-19T24:00Z",
            "2026-11-19T19:60Z",
            "2026-11-19T19:37:60Z",
            "2026-11-19T19:37+1:00",
            "2026-11-19T19:37+01",
            "2026-11-19T19:37+25:00",
            "2026-11-19 19:37Z",
            "2026-13-01",
            "2026-02-30",
            "2026-11-19x",
            "2026-1-19",
            "2026-11-19T19:37+1é1",   // é straddles the offset's byte 2: refused, no panic
            "2026-11-19T19:37+é1:00",
            "2026-11-19T19:37+01:é",
            "2026-11-19Té9:37Z",
            "2026-11-19T19:37:éZ",
            "2026-11-19T19:é7Z",
            "é026-11-19",
        ];
        for said in refused {
            let e = until_of(said, 0).expect_err(said);
            assert!(e.contains("2026-11-19T19:37Z") && e.contains("+01:00") && e.contains("24h"), "{said}: {e}");
        }
    }

    /// `wsp-173`'s done-when: a person's pause at a barrier, and the way back
    /// from it, leave that barrier exactly as owed as they found it.
    ///
    /// The failure it is written against is a resume that passes: on
    /// 2026-10-05 the only pause was `hold`, the only way back was `go`, and
    /// `go` at a barrier is the pass — wsp-process group 3 was passed
    /// unchecked by a governor who meant to carry on. So the verbs that could
    /// pass it are refused while it is parked, and the resume is checked for
    /// what it did *not* write as much as for what it did.
    #[test]
    fn a_list_parked_at_a_barrier_resumes_with_the_barrier_still_owed_and_no_verdict() {
        let (_env, store) = running("park");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        flagged(&store, &["group", "batch", "1"], &[("stop", "it has to land clean")]);
        started(&store, "batch");
        assert_eq!(gate_of(&store, "batch"), "after 1 it has to land clean", "standing at the barrier");

        assert_eq!(run(&store, &["park", "batch"]), 2, "a pause with no reason on it");
        assert_eq!(run(&store, &["park", "batch", "Ed", "is", "away"]), 0);
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Parked);
        assert_eq!(gate_of(&store, "batch"), "parked Ed is away", "and the reason reads back");

        // The two verbs that would decide the barrier, both refused, and
        // neither leaves a mark.
        assert_eq!(run(&store, &["go", "batch", "carry", "on"]), 1, "go passes barriers; a pause is not one");
        assert_eq!(run(&store, &["hold", "batch", "not", "yet"]), 1, "nobody is deciding a barrier while it is paused");
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Parked);
        assert_eq!(verdicts(&store, "batch")[0], "", "neither wrote at the barrier");

        assert_eq!(run(&store, &["resume", "batch"]), 0);
        let w = store.worklist("batch").unwrap();
        assert_eq!(w.status(), WorklistStatus::Running);
        assert_eq!(verdicts(&store, "batch")[0], "", "a resume records no verdict");
        assert_eq!(
            gate_of(&store, "batch"),
            "after 1 it has to land clean",
            "the same barrier, still owed and still asking its question"
        );
        let log = w.section("Log").unwrap_or_default();
        assert!(!log.contains("passed"), "nothing was passed: {log}");
        assert!(log.contains("resumed"), "and the resume is on the record: {log}");

        // Resuming what is not parked does nothing.
        assert_eq!(run(&store, &["resume", "batch"]), 0, "running already");
        assert_eq!(verdicts(&store, "batch")[0], "");
    }

    /// The stand-in case `wsp-173` names: native-window was *held* by a
    /// governor because `hold` was the only pause there was. Parking a held
    /// list takes the hold back, and resuming it lands on the barrier with the
    /// check owed — never on `go`'s side of it. And `resume` refuses a hold,
    /// whose way back is a verdict.
    #[test]
    fn a_held_list_parked_and_resumed_owes_its_barrier_rather_than_passing_it() {
        let (_env, store) = running("parkheld");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        flagged(&store, &["group", "batch", "1"], &[("stop", "it has to land clean")]);
        started(&store, "batch");

        assert_eq!(run(&store, &["hold", "batch", "a", "pause", "really"]), 0);
        assert_eq!(run(&store, &["resume", "batch"]), 1, "a hold is a barrier's, and `go` answers it");
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Held);

        assert_eq!(run(&store, &["park", "batch", "Ed", "said", "so"]), 0);
        assert_eq!(gate_of(&store, "batch"), "parked Ed said so", "the pause's reason, not the hold's");
        assert_eq!(run(&store, &["resume", "batch"]), 0);
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Running);
        assert_eq!(verdicts(&store, "batch")[0], "");
        assert_eq!(gate_of(&store, "batch"), "after 1 it has to land clean");
    }

    /// A draft has nothing running to pause, and a done list nothing left.
    #[test]
    fn only_a_list_that_has_started_and_not_finished_can_be_parked() {
        let (_env, store) = running("parkdraft");
        task(&store, "wl-001", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        assert_eq!(run(&store, &["park", "batch", "not", "yet"]), 1, "a draft starts nothing until go");
        assert_eq!(store.worklist("batch").unwrap().status(), WorklistStatus::Draft);
        no_outputs(&store, "batch");
        assert_eq!(run(&store, &["done", "batch"]), 0);
        assert_eq!(run(&store, &["park", "batch", "too", "late"]), 1);
        assert_eq!(run(&store, &["resume", "batch"]), 1);
    }

    /// Passing a barrier sweeps the trees behind it, and sweeping a tree
    /// deletes its branch — so a member that landed but never reached `review`
    /// reads as *never started* the moment its tree goes, and the position
    /// slips back onto a group already passed. `next` would then offer to start
    /// work that is on the trunk: a second agent on landed work, caused by the
    /// barrier's own cleanup. The verdict is what stops it, and the member that
    /// caused it is named rather than covered up.
    #[test]
    fn the_run_does_not_go_back_past_a_barrier_somebody_passed_and_says_who_made_it_try() {
        let (_env, store) = running("floor");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["go", "batch"]);
        run(&store, &["go", "batch"]);
        assert_eq!(at(&store, "batch").1.at, Some(2), "group 1 is behind it");

        // The member of the passed group stops looking finished.
        task(&store, "wl-001", "doing");
        let (_, p) = at(&store, "batch");
        assert_eq!(p.at, Some(2), "the run stays where somebody put it");
        assert_eq!(
            p.slipped.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["wl-001"],
            "and the member that would have dragged it back is named"
        );
    }

    /// The record is as much the point of passing a barrier as the verdict is:
    /// `go` writes what each member put on the trunk onto the group it crossed
    /// — one entry per member, surviving the write back to the file — and a
    /// dry run writes nothing at all. Starting a list records nothing either:
    /// it crosses no barrier, so there is no group behind it to have landed.
    #[test]
    fn passing_a_barrier_records_what_its_members_landed_and_a_dry_run_writes_nothing() {
        let (_env, store) = running("record");
        task(&store, "wl-001", "todo");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);

        // Starting: no barrier behind anything, so no record anywhere.
        assert_eq!(run(&store, &["go", "batch"]), 0);
        assert!(groups_of(&store, "batch")[0].landed.is_empty(), "starting crossed nothing");

        // Group 1 finishes on the store — no repository here to land in, which
        // is the design-only shape — and its barrier shuts.
        task(&store, "wl-001", "review");

        assert_eq!(flagged(&store, &["go", "batch"], &[("dry-run", "true")]), 0);
        assert!(groups_of(&store, "batch")[0].landed.is_empty(), "-n wrote nothing");

        assert_eq!(run(&store, &["go", "batch"]), 0);
        let gs = groups_of(&store, "batch");
        assert_eq!(
            gs[0].landed.iter().map(|e| e.member.as_str()).collect::<Vec<_>>(),
            ["wl-001"],
            "one entry per member of the group whose barrier was crossed"
        );
        assert_eq!(
            gs[0].landed[0].commit, None,
            "no repository to look in here, and unknown is said rather than dropped"
        );
        assert!(gs[1].landed.is_empty(), "the group ahead of the barrier is untouched");
    }

    /// The report phase five's stop conditions tell the reader to consult, on
    /// the verb a governor polls **while composing the verdict** — not only on
    /// `go`, which printed it after the verdict was written and the sweep had
    /// run, so reading the evidence required passing the barrier first.
    ///
    /// Two members share a file (room left in it, so they rebase clean), an
    /// unrelated land sits between theirs, and the next group has not started:
    /// the arrangement the reflog walk exists for.
    #[test]
    fn a_shut_barrier_names_which_members_touched_one_file_while_it_stands_shut() {
        let (_env, store, repo) = grounded("evidence");
        std::fs::write(repo.join("shared.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n").unwrap();
        git_run(&repo, &["add", "shared.txt"]);
        git_run(&repo, &["commit", "--quiet", "-m", "shared"]);

        for (id, line) in [("wl-001", 0usize), ("wl-002", 9)] {
            member(&store, id, "review");
            let dir = committed(&repo, id);
            let mut lines: Vec<String> =
                std::fs::read_to_string(dir.join("shared.txt")).unwrap().lines().map(String::from).collect();
            lines[line] = id.to_string();
            std::fs::write(dir.join("shared.txt"), lines.join("\n") + "\n").unwrap();
            git_run(&dir, &["commit", "--quiet", "--all", "--message", "shared"]);
            git_run(&dir, &["rebase", "--quiet", "master"]);
            land(&repo, id);
        }
        // The group ahead: never started, which is what makes this a barrier
        // somebody is standing in front of rather than a finished run.
        member(&store, "wl-003", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);
        started(&store, "batch");
        assert_eq!(gate_of(&store, "batch"), "after 1 ", "the work is over and nobody has passed it");

        let w = store.worklist("batch").unwrap();
        let pos = worklist::position(&store, &w, Reading::Landed);
        let st = state(&store, &w, &pos);
        let t = barrier_evidence(&store, &w, &pos, &st)
            .expect("the gate is shut over a finished group, so the evidence is read");
        let lines = touched_lines(&Paint::plain(), &t);
        assert!(
            lines.iter().any(|l| l.contains("same file") && l.contains("shared.txt")
                && l.contains("wl-001") && l.contains("wl-002")),
            "the file two of them shared, named before anybody judges the group: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("landed") && l.contains("wl-001") && l.contains("wl-002")),
            "and the receipts beside it — the whole block `go` prints, from one walk: {lines:?}"
        );

        // The verb itself runs to completion with all of it in view.
        assert_eq!(run(&store, &["next", "batch"]), 0);

        // And nowhere else. Once the barrier is passed there is no shut gate,
        // so a second poll reads nothing rather than reporting on a group
        // whose trees are already gone.
        run(&store, &["go", "batch", "clean"]);
        let w = store.worklist("batch").unwrap();
        let pos = worklist::position(&store, &w, Reading::Landed);
        let st = state(&store, &w, &pos);
        assert!(barrier_evidence(&store, &w, &pos, &st).is_none(), "no shut barrier, no walk");
    }

    /// The honest half of the report, on the surface the verdict is composed
    /// at. A member whose change cannot be read back contributes no overlaps,
    /// so a report that skipped it would turn *we could not look* into *we
    /// looked and it was clean* — here, in front of the person about to judge
    /// the group, not only afterwards in `go`'s receipt.
    #[test]
    fn a_member_nobody_can_read_back_is_named_at_the_barrier_rather_than_counted_clean() {
        let (_env, store, _repo) = grounded("unread");
        // At `review`, so both members are settled and the barrier stands
        // open-able; but nothing ever ran for either, so no reflog places
        // what either of them changed.
        member(&store, "wl-001", "review");
        member(&store, "wl-002", "review");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001", "wl-002"]);
        started(&store, "batch");

        let w = store.worklist("batch").unwrap();
        let pos = worklist::position(&store, &w, Reading::Landed);
        let st = state(&store, &w, &pos);
        let t =
            barrier_evidence(&store, &w, &pos, &st).expect("both settled, and the gate still shut");
        let lines = touched_lines(&Paint::plain(), &t);
        assert!(
            lines.iter().any(|l| l.contains("could not be read back") && l.contains("wl-001") && l.contains("wl-002")),
            "named where silence would read as a clean bill: {lines:?}"
        );
    }

    /// `wsp-777`: the narrower half of the same report. A member whose own
    /// submission said it had nothing to land — daemon-ticks' wsp-771, a
    /// sample — is not one nobody could read: the receipt says it landed no
    /// commit, and only the member that never said anything stays unread.
    #[test]
    fn a_member_that_said_it_had_nothing_to_land_is_no_commit_not_unread() {
        let (_env, store, repo) = grounded("no-commit");
        member(&store, "wl-001", "review");
        committed(&repo, "wl-001");
        land(&repo, "wl-001");
        member(&store, "wl-002", "review");
        let mut t = store.find_task("wl-002").unwrap();
        crate::log::note(&store, &mut t, crate::repair::NOTHING_TO_LAND).unwrap();
        member(&store, "wl-003", "review");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001", "wl-002", "wl-003"]);
        started(&store, "batch");

        let w = store.worklist("batch").unwrap();
        let pos = worklist::position(&store, &w, Reading::Landed);
        let st = state(&store, &w, &pos);
        let t = barrier_evidence(&store, &w, &pos, &st).expect("all settled, and the gate still shut");
        assert_eq!(t.overlap.unread, ["wl-003"], "only the one with no account of itself");
        let lines = touched_lines(&Paint::plain(), &t);
        let unread = lines.iter().find(|l| l.contains("could not be read back")).expect("wl-003 is still named");
        assert!(!unread.contains("wl-002"), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("wl-002 no commit") && l.contains("wl-003@?")), "{lines:?}");
        let v = landed_json(&t.landed);
        assert_eq!(v[1]["no_commit"], json!(true), "{v}");
    }

    /// The machine half of the same evidence, under the key names `go --json`
    /// already established — present exactly where a walk ran, absent
    /// otherwise. A governor parsing this must not be able to read an empty
    /// array as *checked and clean* on a poll where nothing was checked.
    #[test]
    fn the_json_carries_the_evidence_at_the_barrier_and_omits_it_where_no_walk_ran() {
        let (_env, store) = running("json-evidence");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        started(&store, "batch");

        let w = store.worklist("batch").unwrap();
        let pos = worklist::position(&store, &w, Reading::Landed);
        let st = state(&store, &w, &pos);
        let t = barrier_evidence(&store, &w, &pos, &st).expect("shut over a settled group");
        let v = next_json(&w, &pos, &st, &[], Some(&t));
        assert_eq!(v["gate"], json!("after 1"));
        assert_eq!(v["same_file"], json!([]), "the walk ran and found nothing shared");
        assert_eq!(
            v["landed"][0],
            json!({ "member": "wl-001", "commit": null, "files": [], "no_commit": false }),
            "design-only work is a plain entry, not an unreadable one"
        );
        assert_eq!(v["unread"], json!([]), "and unreadable means something narrower than no repository");

        task(&store, "wl-001", "doing");
        let pos = worklist::position(&store, &w, Reading::Landed);
        let st = state(&store, &w, &pos);
        let t = barrier_evidence(&store, &w, &pos, &st);
        assert!(t.is_none(), "the group is held again: nothing is read");
        let v = next_json(&w, &pos, &st, &[], t.as_ref());
        assert!(v.get("same_file").is_none(), "absent, not empty: {v}");
        assert!(v.get("unread").is_none() && v.get("landed").is_none(), "{v}");
    }

    /// The plan drawing draws a count and never the mapping — there is no lead
    /// of this record that can stand in for it, so the two numbers that cannot
    /// mislead are all that is drawn, and an unplaced member keeps the placed
    /// count below the membership instead of vanishing from it.
    #[test]
    fn the_plan_draws_a_count_of_what_landed_and_never_the_mapping() {
        let p = Paint::plain();
        let mut g = Group { members: vec!["wl-001".into(), "wl-002".into()], ..Group::default() };
        assert!(landed_lines(&p, &g).is_empty(), "nothing recorded, nothing drawn");

        g.landed = vec![
            Landed {
                member: "wl-001".into(),
                commit: Some("e3f1c2ade4b5960f8d21c7ba44f0e6d9a1b2c3d4".into()),
                files: (0..11).map(|i| format!("src/dir{i}/file{i}.rs")).collect(),
                no_commit: false,
            },
            Landed { member: "wl-002".into(), commit: None, files: Vec::new(), no_commit: false },
        ];

        let drawn = landed_lines(&p, &g);
        assert_eq!(drawn.len(), 1, "one line whatever the mapping holds: {drawn:?}");
        let line = &drawn[0];
        assert!(line.contains("1 of 2"), "placed, of members — the gap is visible: {line}");
        assert!(line.contains("11 files"), "and the weight of what landed: {line}");
        assert!(
            !line.contains("src/"),
            "never the mapping itself: {line}",
        );

        let solo = Group {
            landed: vec![Landed { member: "wl-001".into(), commit: Some("e3f1c2a".into()), files: vec!["one.rs".into()], no_commit: false }],
            ..Group::default()
        };
        let line = &landed_lines(&p, &solo)[0];
        assert!(line.contains("1 of 1 member") && line.contains("1 file"), "singular reads as one: {line}");
    }


    /// The receipt for the floor, and who is told about it.
    ///
    /// `report` was the only one of four callers that printed anything: `show`
    /// drew a passed group holding a member left behind with the same `✓` as
    /// one that genuinely landed, and neither `--json` object mentioned it. The
    /// mark and the words are one thing now, so a caller that prints neither is
    /// a caller that did not ask.
    #[test]
    fn a_member_the_floor_stepped_over_is_named_and_the_group_it_slipped_in_is_marked() {
        let (_env, store) = running("behind");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["go", "batch"]);
        run(&store, &["go", "batch"]);
        task(&store, "wl-001", "doing");

        let (_, p) = at(&store, "batch");
        let paint = Paint::plain();
        let marks: Vec<String> =
            (1..=p.of).map(|n| group_mark(&paint, p.at, n, &flagged_in(&p))).collect();
        assert_eq!(marks, ["!", "→"], "the group it slipped in is not a group that landed");

        let block = behind_lines(&paint, &p.slipped, "behind", 8).join("\n");
        assert!(block.starts_with("behind  wl-001"), "the member is named: {block}");
        assert!(block.contains("already passed"), "and what that means is said: {block}");
        assert!(
            block.lines().all(|l| l.chars().count() <= 80),
            "inside eighty however deep the column is: {block}"
        );

        assert_eq!(
            behind_json(&p.slipped),
            serde_json::json!([{ "id": "wl-001", "status": "doing" }]),
            "and the machine half carries the disagreement, not only the id"
        );
        assert!(behind_lines(&paint, &[], "behind", 8).is_empty(), "silent in an ordinary run");
    }

    /// The barrier half of the same receipt. `phase-two` group 2 was passed in
    /// silence and every surface drew it as an ordinary passed group until
    /// `ls` learned to draw `!` on the row — at which point the two surfaces
    /// disagreed, and none of them said *which* group or what was wrong with
    /// it. The plan's mark and this block come off one `Position` read, so
    /// they cannot part again.
    #[test]
    fn a_barrier_passed_without_a_verdict_is_marked_and_named_where_behind_is_named() {
        let (_env, store) = running("unwritten");
        for id in ["wl-001", "wl-002", "wl-003"] {
            task(&store, id, "review");
        }
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["add", "batch", "wl-003"]);
        started(&store, "batch");
        crossed(&store, "batch", 1);
        // Group 3 answered over group 2's silence: `phase-two`'s shape.
        crossed(&store, "batch", 3);

        let (_, p) = at(&store, "batch");
        assert_eq!(p.unwritten, [2], "the walk names the group nobody wrote at");

        let paint = Paint::plain();
        let marks: Vec<String> =
            (1..=p.of).map(|n| group_mark(&paint, p.at, n, &flagged_in(&p))).collect();
        assert_eq!(marks, ["✓", "!", "✓"], "group 2 is not a group that landed cleanly: {marks:?}");

        let block = unwritten_lines(&paint, &p.unwritten, "unwritten", 8).join("\n");
        assert!(block.starts_with("unwritten  group 2"), "which group: {block}");
        assert!(block.contains("crossed"), "and what is wrong with it: {block}");
        assert!(
            block.lines().all(|l| l.chars().count() <= 80),
            "inside eighty however deep the column is: {block}"
        );
        assert!(
            unwritten_lines(&paint, &[2, 5], "unwritten", 8)[0].contains("groups 2, 5"),
            "and more than one is said as a list: {:?}",
            unwritten_lines(&paint, &[2, 5], "unwritten", 8)[0]
        );

        // Closing over it says so, once, where the decision is written down.
        no_outputs(&store, "batch");
        assert_eq!(run(&store, &["done", "batch"]), 0);
        let log = store.worklist("batch").unwrap().section("Log").unwrap_or_default();
        assert!(
            log.contains("every barrier passed · unwritten 2"),
            "\"every barrier passed\" without this line is how phase-two got its tick: {log}"
        );
    }

    /// `done` is a decision and it says what it is closing over. A member of a
    /// group already passed is the half of that nobody is waiting on — no
    /// barrier will mention it again, and marking the list finished used to be
    /// the moment it stopped being said anywhere — so the decision is the last
    /// place it can be written down.
    #[test]
    fn done_names_what_slipped_behind_it_and_not_only_what_was_still_open() {
        let (_env, store) = running("donebehind");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["go", "batch"]);
        run(&store, &["go", "batch"]);
        task(&store, "wl-001", "doing");

        no_outputs(&store, "batch");
        assert_eq!(run(&store, &["done", "batch"]), 0);
        let log = store.worklist("batch").unwrap().section("Log").unwrap_or_default();
        assert!(
            log.contains("done at group 2 of 2 — wl-002 · behind wl-001"),
            "what was open and what was left behind are different facts: {log}"
        );
    }

    /// `xN` is a cap on the work — "only two of these at once, they sit near
    /// each other" — and the number that is held back is reported, because a
    /// governor told "1 may start now" about a group of three otherwise goes
    /// looking for the two that are missing.
    #[test]
    fn a_groups_cap_holds_back_what_it_will_not_run_at_once_and_says_how_many() {
        let (_env, store) = running("cap");
        for id in ["wl-001", "wl-002", "wl-003"] {
            task(&store, id, "todo");
        }
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001", "wl-002", "wl-003"]);
        flagged(&store, &["group", "batch", "1"], &[("parallel", "1")]);
        run(&store, &["go", "batch"]);

        let (w, p) = at(&store, "batch");
        let State::Ready(f) = state(&store, &w, &p) else { panic!("nothing has started") };
        assert_eq!(f.ready, ["wl-001"], "one at a time, in the order the group names them");
        assert_eq!(f.capped, 2, "and the other two are said to be held back, not lost");
    }

    /// `wsp-269`: a member resting on one of its own group that has not landed
    /// is not something `next` may hand to `wsp spawn`. It is waiting, in the
    /// words `worklist show` uses for it, on both surfaces — and it takes no
    /// slot of the cap, which is for work in flight.
    #[test]
    fn next_lists_a_member_held_by_after_as_waiting_on_it_until_it_lands() {
        let (_env, store) = running("held");
        for id in ["h-1", "h-2", "h-3"] {
            task(&store, id, "todo");
        }
        let mut t = store.find_task("h-2").unwrap();
        t.after = vec!["h-1".into()];
        store.save_task(&t).unwrap();
        run(&store, &["new", "dep", "d"]);
        run(&store, &["add", "dep", "h-1", "h-2", "h-3"]);
        flagged(&store, &["group", "dep", "1"], &[("parallel", "2")]);
        run(&store, &["go", "dep"]);
        let read = |store: &Store| {
            let w = store.worklist("dep").unwrap();
            let pos = worklist::position(store, &w, Reading::Landed);
            let st = state(store, &w, &pos);
            let v = next_json(&w, &pos, &st, &[], None);
            let (State::Ready(f) | State::Waiting(f)) = st else { panic!("a group is being run: {v}") };
            (front_lines(&Paint::plain(), &w, &pos, &f, true), v)
        };

        let (lines, v) = read(&store);
        assert_eq!(v["start"], json!(["h-1", "h-3"]), "not h-2, and the cap of two is not spent on it: {v}");
        assert_eq!(v["waiting"], json!([{ "id": "h-2", "status": "todo", "note": "waiting on h-1" }]));
        assert!(lines[0].contains("h-2 waiting on h-1"), "{lines:?}");
        assert_eq!(lines[1], "h-1  h-3", "the spawn line names only what may start");

        // h-1 going is not h-1 landed: h-2 is still held, beside it in flight.
        store.set_claim("h-1", json!({ "agent_id": "agent-h-1" }));
        store.set_claim("h-3", json!({ "agent_id": "agent-h-3" }));
        let (lines, v) = read(&store);
        assert_eq!(v["state"], "waiting", "{v}");
        assert_eq!(v["waiting"][2], json!({ "id": "h-2", "status": "todo", "note": "waiting on h-1" }), "{v}");
        assert!(lines[0].contains("waiting on 3"), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("h-2") && l.ends_with("waiting on h-1")), "{lines:?}");

        // Landed, and it is ready.
        let mut t = store.find_task("h-1").unwrap();
        t.status_raw = "review".into();
        crate::log::note(&store, &mut t, &format!("{} 1234567abc on master", crate::repair::LANDED)).unwrap();
        let (_, v) = read(&store);
        assert_eq!(v["start"], json!(["h-2"]), "{v}");
        assert!(v["waiting"].as_array().unwrap().iter().all(|m| m["id"] != "h-2"), "{v}");
    }

    /// `done` is somebody's decision that there is nothing left to want, not a
    /// check that the list finished — a run abandoned two groups from the end
    /// is an ordinary thing to be finished with. What it owes is saying what it
    /// closed over, at the moment it happens.
    #[test]
    fn done_is_a_decision_and_names_what_was_still_open_when_it_was_taken() {
        let (_env, store) = running("done");
        task(&store, "wl-001", "doing");
        task(&store, "wl-002", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        run(&store, &["go", "batch"]);

        assert_eq!(run(&store, &["done"]), 2, "and it is named rather than taken from the seat");
        no_outputs(&store, "batch");
        assert_eq!(run(&store, &["done", "batch"]), 0);
        let w = store.worklist("batch").unwrap();
        assert_eq!(w.status(), WorklistStatus::Done);
        assert!(
            w.section("Log").unwrap_or_default().contains("done at group 1 of 2 — wl-001"),
            "the log says where it was closed and what was open in it"
        );
    }


    // ---- the list of lists ------------------------------------------------

    /// A run that is over: the status `wsp worklist done` records, set directly
    /// because the verb refuses where a barrier is still shut and these tests
    /// are about the reading rather than about the decision.
    fn finished(store: &Store, id: &str) {
        let mut w = store.worklist(id).expect("the list");
        w.set_status(WorklistStatus::Done);
        store.save_worklist(&w).unwrap();
    }

    fn drawn(store: &Store, all: bool) -> Vec<String> {
        list_lines(store, &Paint::new(), &worklist::listing(store, store.worklists()), all)
    }

    fn row<'a>(lines: &'a [String], id: &str) -> Option<&'a String> {
        lines.iter().find(|l| l.starts_with(id))
    }

    /// The collapse, and the notice that keeps it honest. A closed segment
    /// taken out of the table reads exactly like a table that never had one —
    /// so it is counted, and the flag that draws it is on the same line, which
    /// is `cmd_project.rs`'s abridged-decision shape.
    ///
    /// **The count is what pays for this**: nothing removes a worklist, they
    /// arrive at roughly one a night, and this is the only place they are ever
    /// managed.
    #[test]
    fn the_closed_segment_is_counted_rather_than_quietly_dropped() {
        let store = scratch("segments");
        task(&store, "wl-001", "done");
        task(&store, "wl-002", "review");
        for (list, member) in [("shut", "wl-001"), ("open", "wl-002")] {
            run(&store, &["new", list, list]);
            run(&store, &["add", list, member]);
            crossed(&store, list, 1);
            finished(&store, list);
        }

        let lines = drawn(&store, false);
        assert!(row(&lines, "open").is_some(), "the unjudged list is drawn: {lines:?}");
        assert!(row(&lines, "shut").is_none(), "the closed one is not: {lines:?}");
        assert!(
            lines.iter().any(|l| l.contains("⋯ 1 closed · wsp worklist ls --all")),
            "and the table says so, and says what draws it: {lines:?}",
        );
        assert!(
            lines.iter().any(|l| l.contains("unjudged — the run is over")),
            "the segment is named where a reader would otherwise read `done` as finished: {lines:?}",
        );

        let all = drawn(&store, true);
        assert!(row(&all, "shut").is_some(), "--all draws it: {all:?}");
        assert!(!all.iter().any(|l| l.contains("⋯")), "and has nothing left to announce: {all:?}");
    }

    /// `worklist-049` drew a tick on a barrier nobody had read, and this is the
    /// same tick one storey up: `phase-two` group 2 was passed in silence, and
    /// because the floor is the group after the *last* one carrying a verdict,
    /// `at` steps over the hole and the row drew `✓` — the same glyph as a run
    /// somebody read every barrier of. The design read it off `wsp worklist ls`
    /// and said one of the five ticks was not true.
    #[test]
    fn a_run_that_walked_past_a_barrier_in_silence_does_not_draw_a_tick() {
        let store = scratch("silent");
        task(&store, "wl-001", "done");
        task(&store, "wl-002", "done");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        crossed(&store, "batch", 2);
        finished(&store, "batch");

        let lines = drawn(&store, false);
        let line = row(&lines, "batch").expect("the row is drawn").clone();
        assert!(line.contains(" ! "), "the mark says a barrier went unread: {line}");
        assert!(!line.contains('✓'), "and not that every one was read: {line}");
        assert!(
            !lines.iter().any(|l| l.contains("closed")),
            "and it is not closed either, however done its rows are: {lines:?}",
        );
    }

    /// A member that has gone keeps a finished run out of `Closed` and adds
    /// nothing to the count of rows anybody can act on — so with everything
    /// else `done` the row would read `✓` and `·` and sit under a heading
    /// saying something is still somebody's, with nothing on it saying what.
    /// The mark is that sentence.
    #[test]
    fn a_finished_run_holding_a_member_that_has_gone_says_so_on_the_row() {
        let store = scratch("gone-row");
        task(&store, "wl-001", "done");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        // Named in the plan, and no task answers to it: the shape `wsp archive`
        // left behind on 2026-08-20 when 266 tasks went at once.
        let mut w = store.worklist("batch").unwrap();
        let mut groups = w.groups();
        groups[0].members.push("wl-404".into());
        w.set_groups(&groups);
        store.save_worklist(&w).unwrap();
        crossed(&store, "batch", 1);
        finished(&store, "batch");

        let lines = drawn(&store, false);
        let line = row(&lines, "batch").expect("the row is drawn").clone();
        assert!(line.contains(" ! "), "the mark stands for the member that is gone: {line}");
        assert!(line.contains(" · "), "and the count is honest: there is no row left to judge: {line}");
    }

    /// The number no surface showed: how many rows on a list are still
    /// somebody's. Zero is a mark rather than a `0`, because a column of counts
    /// with a nought in it is read as a small number when what is meant is that
    /// there is nothing there.
    #[test]
    fn the_row_carries_the_number_of_rows_still_standing_on_it() {
        let store = scratch("open-count");
        task(&store, "wl-001", "review");
        task(&store, "wl-002", "done");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "wl-001"]);
        run(&store, &["add", "batch", "wl-002"]);
        crossed(&store, "batch", 1);
        crossed(&store, "batch", 2);
        finished(&store, "batch");

        let lines = drawn(&store, false);
        assert!(lines[0].contains("OPEN"), "the column is named: {:?}", lines[0]);
        let line = row(&lines, "batch").expect("the row is drawn").clone();
        assert!(line.contains(" 1 "), "one row is still Ed's: {line}");

        task(&store, "wl-001", "done");
        let line = row(&drawn(&store, true), "batch").expect("still drawn").clone();
        assert!(line.contains(" · "), "and none is drawn as nothing, not as a nought: {line}");
    }

    // ---- where a list stands (`wsp-263`) ----

    fn projects(store: &Store, of: &[(&str, Option<&str>)]) {
        for (id, parent) in of {
            let mut p = crate::model::Project::new(id);
            p.parent = parent.map(str::to_string);
            store.save_project(&p).unwrap();
        }
    }

    fn in_project(store: &Store, id: &str, project: Option<&str>) {
        let mut t = Task::new(id, id);
        t.status_raw = "todo".into();
        t.project = project.map(str::to_string);
        store.save_task(&t).unwrap();
    }

    fn home_of(store: &Store, id: &str) -> Option<(String, worklist::HomeFrom)> {
        worklist::home(store, &store.worklist(id).unwrap()).map(|h| (h.project, h.from))
    }

    /// `-p` states it, and a stated home is the answer whatever the members
    /// share — the person who said it knew which custodian the run is for.
    #[test]
    fn a_list_made_with_a_project_stands_in_it_whatever_its_members_share() {
        let store = scratch("home-stated");
        projects(&store, &[("wsp", None), ("render", Some("wsp")), ("data", Some("wsp"))]);
        in_project(&store, "d-1", Some("data"));
        assert_eq!(flagged(&store, &["new", "run", "r"], &[("project", "render")]), 0);
        assert_eq!(run(&store, &["add", "run", "d-1"]), 0);
        assert_eq!(home_of(&store, "run"), Some(("render".into(), worklist::HomeFrom::Stated)));
        let json = worklist_json(&store, &store.worklist("run").unwrap());
        assert_eq!(json["project"], json!({ "id": "render", "from": "stated" }), "{json}");

        assert_eq!(flagged(&store, &["new", "other", "o"], &[("project", "nosuch")]), 1, "a project nobody has is refused");
        assert!(store.worklist("other").is_none(), "and nothing is made");
    }

    /// One `edit` call with `--project`, `--prio` and `--alone` sets all three
    /// (wsp-417: the project branch returned first and dropped the rest).
    #[test]
    fn edit_sets_project_prio_and_alone_in_one_call() {
        let store = scratch("edit-both");
        projects(&store, &[("wsp", None), ("render", Some("wsp"))]);
        assert_eq!(run(&store, &["new", "run", "r"]), 0);
        assert_eq!(flagged(&store, &["edit", "run"], &[("project", "render"), ("alone", "true")]), 0);
        let w = store.worklist("run").unwrap();
        assert_eq!(w.project.as_deref(), Some("render"));
        assert_eq!(w.alone, Some(true));

        assert_eq!(flagged(&store, &["edit", "run"], &[("project", "wsp"), ("prio", "high"), ("no-alone", "true")]), 0);
        let w = store.worklist("run").unwrap();
        assert_eq!((w.project.as_deref(), w.prio.as_deref(), w.alone), (Some("wsp"), Some("high"), Some(false)));

        // A bad queue flag refuses the whole call: the project stays.
        assert_eq!(flagged(&store, &["edit", "run"], &[("project", "render"), ("prio", "urgent")]), 2);
        assert_eq!(store.worklist("run").unwrap().project.as_deref(), Some("wsp"));
    }

    /// Unstated, the members say: the deepest project every one of them stands
    /// in, read as the list is read, so it follows them as they are added — and
    /// `edit --project` states one later, and `none` hands it back to them.
    #[test]
    fn an_unstated_home_is_the_project_its_members_share_and_follows_them() {
        let store = scratch("home-members");
        projects(&store, &[("wsp", None), ("render", Some("wsp")), ("data", Some("wsp"))]);
        in_project(&store, "r-1", Some("render"));
        in_project(&store, "d-1", Some("data"));
        assert_eq!(run(&store, &["new", "run", "r"]), 0);
        assert_eq!(run(&store, &["add", "run", "r-1"]), 0);
        assert_eq!(home_of(&store, "run"), Some(("render".into(), worklist::HomeFrom::Members)));
        assert_eq!(run(&store, &["add", "run", "d-1"]), 0);
        assert_eq!(
            home_of(&store, "run"),
            Some(("wsp".into(), worklist::HomeFrom::Members)),
            "render and data share wsp, the one custodian that answers for both"
        );

        assert_eq!(flagged(&store, &["edit", "run"], &[("project", "data")]), 0);
        assert_eq!(home_of(&store, "run"), Some(("data".into(), worklist::HomeFrom::Stated)));
        let log = store.worklist("run").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("under data"), "the move is on the list's record: {log}");
        assert_eq!(flagged(&store, &["edit", "run"], &[("project", "none")]), 0);
        assert_eq!(home_of(&store, "run"), Some(("wsp".into(), worklist::HomeFrom::Members)), "back to its members' answer");
    }

    /// No project stated, no member in one, and nothing to say where it was
    /// made: it stands nowhere, and `show --json` says so as `null` rather than
    /// guessing — and `made_in` is the last answer, under a member in no project.
    #[test]
    fn a_list_with_no_home_stands_nowhere_and_one_made_by_a_seat_stands_where_it_was_made() {
        let _env = util::isolated("home-nowhere");
        let store = scratch("home-nowhere");
        projects(&store, &[("wsp", None)]);
        in_project(&store, "i-1", None);
        std::env::remove_var(crate::base::seat::SEAT_ENV);
        std::env::remove_var("WSP_BACKEND_PANE_ID");
        assert_eq!(run(&store, &["new", "run", "r"]), 0);
        assert_eq!(home_of(&store, "run"), None, "nothing to read a home off");
        assert_eq!(run(&store, &["add", "run", "i-1"]), 0);
        assert_eq!(home_of(&store, "run"), None, "a member in no project shares none");
        assert_eq!(worklist_json(&store, &store.worklist("run").unwrap())["project"], serde_json::Value::Null);
        assert!(home_line(&Paint::plain(), "run", None).contains("nowhere"));

        // The seat that runs `new` is remembered, and answers when nothing else does.
        store.set_governor("wsp", json!({ "workspace": "w1", "pane": "cpd-1" }));
        std::env::set_var(crate::base::seat::SEAT_ENV, "cpd-1");
        assert_eq!(run(&store, &["new", "made", "m"]), 0);
        std::env::remove_var(crate::base::seat::SEAT_ENV);
        assert_eq!(store.worklist("made").unwrap().made_in.as_deref(), Some("wsp"));
        assert_eq!(flagged(&store, &["add", "made", "i-1"], &[("also", "true"), ("why", "a second list over the same row")]), 0);
        assert_eq!(home_of(&store, "made"), Some(("wsp".into(), worklist::HomeFrom::Maker)));
    }

    fn heard() -> Vec<String> {
        crate::cycle::tests::HEARD.with(|h| h.borrow_mut().drain(..).collect())
    }

    /// **The project's governor hears its lists** (`wsp-263`): one line for a
    /// barrier passed and one for the list closed, each pointing at `show`.
    #[test]
    fn a_pass_and_a_done_are_each_one_line_to_the_governor_above_the_list() {
        let _env = util::isolated("heard-pass");
        let store = at_barrier_one("heard-pass");
        heard();
        assert_eq!(run(&store, &["go", "run", "it", "holds"]), 0);
        let h = heard();
        assert_eq!(h.len(), 1, "{h:?}");
        assert!(h[0].contains("run list passed barrier 1 of 2") && h[0].contains("it holds"), "{h:?}");
        no_outputs(&store, "run");
        assert_eq!(run(&store, &["done", "run"]), 0);
        let h = heard();
        assert_eq!(h.len(), 1, "{h:?}");
        assert!(h[0].contains("run list was closed at group 2 of 2"), "{h:?}");
    }

    #[test]
    fn a_hold_is_one_line_to_the_governor_above_the_list() {
        let _env = util::isolated("heard-hold");
        let store = at_barrier_one("heard-hold");
        heard();
        assert_eq!(run(&store, &["hold", "run", "not", "yet"]), 0);
        let h = heard();
        assert_eq!(h.len(), 1, "{h:?}");
        assert!(h[0].contains("run list was held at its barrier"), "{h:?}");
    }

    /// `wsp-375`, end to end through `go`: the last barrier writes the effort
    /// report and then the work report, and holds on a declared output a member
    /// owes; once it is there the same `go` passes.
    #[test]
    fn the_last_barrier_goes_through_go_and_holds_on_a_missing_declared_output() {
        let _env = util::isolated("last-out");
        let store = scratch("last-out");
        task(&store, "wl-001", "review");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        started(&store, "run");
        checking(&store, "run", 1, "wl-900");
        claimed(&store, "wl-900");
        checks_ending();
        let out = crate::outputs::dir("run");
        assert_eq!(dispatch(&store, &Args::synth("worklist", &["output", "run", "add", "notes"], &[("kind", "md"), ("from", "wl-001")])), 0);

        // a dry run is refused as the real one is, and writes nothing
        assert_eq!(flagged(&store, &["go", "run", "it", "holds"], &[("dry-run", "true")]), 1, "notes.md is owed");
        assert!(!out.join("effort.html").exists() && !out.join("work.html").exists());

        assert_eq!(run(&store, &["go", "run", "it", "holds"]), 1, "notes.md is owed");
        assert!(out.join("effort.html").is_file() && out.join("effort.json").is_file(), "effort first");
        assert!(out.join("work.html").is_file(), "then the work report");
        assert!(checks_on(&store, 1).is_empty(), "and the barrier is still shut");
        assert!(!checks_ending().contains(&"wl-900".to_string()), "its check is not ended");

        std::fs::write(out.join("notes.md"), "from the member").unwrap();
        assert_eq!(run(&store, &["go", "run", "it", "holds"]), 0);
        assert!(store.worklist("run").unwrap().groups()[0].verdict.contains("it holds"), "passed, with its sentence on the group");
    }

    /// `wsp-819`: a dry `go`, given no words, reads the check's verdict file and
    /// stays dry, and it refuses an output named as wsp's own are but of a kind
    /// no writer produces.
    #[test]
    fn a_dry_go_at_the_last_barrier_passes_nothing_and_refuses_an_output_no_writer_produces() {
        let _env = util::isolated("last-dry");
        let store = scratch("last-dry");
        task(&store, "wl-001", "review");
        run(&store, &["new", "run", "r"]);
        run(&store, &["add", "run", "wl-001"]);
        started(&store, "run");
        let w = store.worklist("run").unwrap();
        assert!(crate::barrier::open_within(&store, &w, 1, None, None, crate::barrier::Mechanical::No, &|_: &str| false, &|| true).is_some());
        let file = crate::closing::verdict_path(&store, &crate::barrier::subject("run", 1), crate::closing::Kind::Check);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "go\nIt holds.\n").unwrap();
        let dry = || flagged(&store, &["go", "run"], &[("dry-run", "true")]);
        let output = |rest: &[&str], flags: &[(&str, &str)]| assert_eq!(dispatch(&store, &Args::synth("worklist", rest, flags)), 0);

        // `effort.json` is one the writers leave, as `work.html` is.
        output(&["output", "run", "add", "effort"], &[("kind", "json")]);
        let before = store.worklist("run").unwrap().body;
        assert_eq!(dry(), 0);
        assert_eq!(store.worklist("run").unwrap().body, before, "a dry run passed the barrier");
        assert!(!crate::outputs::dir("run").join("work.html").exists());

        for (name, kind) in [("work", "md"), ("effort", "md")] {
            output(&["output", "run", "add", name], &[("kind", kind)]);
            assert_eq!(dry(), 1, "nobody writes {name}.{kind}");
            assert_eq!(run(&store, &["go", "run", "it", "holds"]), 1, "{name}.{kind} is owed");
            output(&["output", "run", "rm", name], &[]);
        }
    }

    // ---- wsp-382: the status field -----------------------------------------

    /// A list on disk as an older build wrote it: the old word, a log, and
    /// nothing else this build has added.
    fn old_list(store: &Store, id: &str, status: &str, member: &str) {
        run(store, &["new", id, id]);
        run(store, &["add", id, member]);
        no_outputs(store, id);
        let mut w = store.worklist(id).unwrap();
        w.status_raw = status.into();
        crate::log::note_to_list(store, &mut w, "a line from before, with `backticks` and  odd   spacing").unwrap();
    }

    fn status_of(store: &Store, id: &str) -> (String, serde_json::Value) {
        let w = store.worklist(id).unwrap();
        let pos = worklist::position(store, &w, Reading::Settled);
        let v = worklist_json_at(&w, &pos, worklist::phase(store, &w, &pos));
        (v["status"].as_str().unwrap().to_string(), v["flags"].clone())
    }

    /// Each old word is read as its new one — draft→init, running→executing,
    /// done with rows still standing→complete, done with nothing standing→
    /// closed — and reading rewrites nothing: the file, log and all, is the
    /// same bytes after `ls`, `show` and both `--json`s as before.
    #[test]
    fn each_old_status_is_read_as_its_new_one_and_the_file_is_untouched() {
        let (_env, store) = running("migrate");
        task(&store, "m-1", "todo");
        task(&store, "m-2", "todo");
        task(&store, "m-3", "review");
        task(&store, "m-4", "done");
        old_list(&store, "a-draft", "draft", "m-1");
        old_list(&store, "b-running", "running", "m-2");
        old_list(&store, "c-unjudged", "done", "m-3");
        old_list(&store, "d-closed", "done", "m-4");
        crossed(&store, "c-unjudged", 1);
        crossed(&store, "d-closed", 1);

        let before: Vec<String> = ["a-draft", "b-running", "c-unjudged", "d-closed"]
            .iter()
            .map(|id| std::fs::read_to_string(store.worklist_path(id)).unwrap())
            .collect();

        assert_eq!(status_of(&store, "a-draft").0, "init");
        assert_eq!(status_of(&store, "b-running").0, "executing");
        assert_eq!(status_of(&store, "c-unjudged").0, "complete");
        assert_eq!(status_of(&store, "d-closed").0, "closed");

        assert_eq!(run(&store, &["ls", "--all"]), 0);
        assert_eq!(flagged(&store, &["ls"], &[("json", "true")]), 0);
        for id in ["a-draft", "b-running", "c-unjudged", "d-closed"] {
            assert_eq!(flagged(&store, &["show", id], &[("json", "true")]), 0);
            assert_eq!(run(&store, &["show", id]), 0);
        }
        let after: Vec<String> = ["a-draft", "b-running", "c-unjudged", "d-closed"]
            .iter()
            .map(|id| std::fs::read_to_string(store.worklist_path(id)).unwrap())
            .collect();
        assert_eq!(before, after, "reading a list does not rewrite it");
        assert!(after[0].contains("a line from before, with `backticks` and  odd   spacing"));

        let lines = drawn(&store, true);
        for (id, word) in [("a-draft", "init"), ("b-running", "executing"), ("c-unjudged", "complete"), ("d-closed", "closed")] {
            let r = row(&lines, id).unwrap_or_else(|| panic!("{id} is drawn: {lines:?}"));
            assert!(r.contains(word), "{id} reads {word}: {r}");
        }
    }

    /// `executing` carries its three stand-stills as flags: held, parked, and
    /// waiting on Ed (a manual group at the run's position).
    #[test]
    fn executing_carries_held_parked_and_waiting_on_ed_as_flags() {
        let (_env, store) = running("flags");
        for (i, id) in ["f-1", "f-2", "f-3", "f-4"].iter().enumerate() {
            task(&store, id, "todo");
            old_list(&store, &format!("l-{i}"), "running", id);
        }
        let set = |id: &str, word: &str| {
            let mut w = store.worklist(id).unwrap();
            w.status_raw = word.into();
            store.save_worklist(&w).unwrap();
        };
        set("l-1", "held");
        set("l-2", "parked");
        let mut w3 = store.worklist("l-3").unwrap();
        let mut gs = w3.groups();
        gs[0].agent = MANUAL.into();
        w3.set_groups(&gs);
        store.save_worklist(&w3).unwrap();

        let (s0, f0) = status_of(&store, "l-0");
        assert_eq!(s0, "executing");
        assert_eq!(f0, json!({ "held": false, "waiting_on_ed": false, "parked": false }));
        let (s1, f1) = status_of(&store, "l-1");
        assert_eq!((s1.as_str(), f1["held"].as_bool()), ("executing", Some(true)));
        let (s2, f2) = status_of(&store, "l-2");
        assert_eq!((s2.as_str(), f2["parked"].as_bool()), ("executing", Some(true)));
        let (s3, f3) = status_of(&store, "l-3");
        assert_eq!((s3.as_str(), f3["waiting_on_ed"].as_bool()), ("executing", Some(true)));

        let lines = drawn(&store, true);
        assert!(row(&lines, "l-1").unwrap().contains("held"), "{lines:?}");
        assert!(row(&lines, "l-3").unwrap().contains("waiting on Ed"), "{lines:?}");
        assert_eq!(run(&store, &["status", "l-3"]), 0, "no word says the status");
    }

    /// A hand sets init, planned and cancelled. executing, complete and closed
    /// are the run's, and are refused with the verb that reaches them.
    #[test]
    fn a_hand_sets_init_planned_and_cancelled_and_not_the_runs_three() {
        let (_env, store) = running("verb");
        task(&store, "v-1", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "v-1"]);

        for word in ["executing", "complete", "closed"] {
            assert_eq!(run(&store, &["status", "batch", word]), 1, "{word} is refused");
            assert_eq!(status_of(&store, "batch").0, "init", "and nothing moved");
        }
        assert_eq!(run(&store, &["status", "batch", "bogus"]), 2);

        assert_eq!(run(&store, &["status", "batch", "planned"]), 0);
        assert_eq!(status_of(&store, "batch").0, "planned");
        let w = store.worklist("batch").unwrap();
        assert!(w.planned.is_some(), "when it was planned is on the record");
        assert_eq!(w.status(), WorklistStatus::Draft, "a planned list has started nothing");
        assert_eq!(run(&store, &["status", "batch", "init"]), 0);
        assert_eq!(status_of(&store, "batch").0, "init");

        assert_eq!(run(&store, &["go", "batch"]), 0);
        assert_eq!(status_of(&store, "batch").0, "executing");
        assert_eq!(run(&store, &["status", "batch", "planned"]), 1, "a started list is not planned again");
        assert_eq!(run(&store, &["status", "batch", "init"]), 1);
    }

    /// `wsp-383`: `ls` draws the planned lists as a segment of their own, in
    /// queue order (priority, then when planned), each with what it waits on;
    /// `next <slug>` says the same for one; the verbs set prio, alone and after.
    #[test]
    fn ls_draws_planned_lists_in_queue_order_each_with_what_it_waits_on() {
        let (_env, store) = running("queue");
        for id in ["q-1", "q-2", "q-3", "q-4"] {
            task(&store, id, "todo");
        }
        for (slug, member) in [("early", "q-1"), ("late", "q-2"), ("urgent", "q-3"), ("blocked", "q-4")] {
            assert_eq!(run(&store, &["new", slug, slug]), 0);
            assert_eq!(run(&store, &["add", slug, member]), 0);
            assert_eq!(run(&store, &["status", slug, "planned"]), 0);
            // Planned at distinct times, in the order named.
            let mut w = store.worklist(slug).unwrap();
            w.planned = Some(format!("2026-11-05T1{}:00:00Z", ["early", "late", "urgent", "blocked"].iter().position(|s| *s == slug).unwrap()));
            store.save_worklist(&w).unwrap();
        }
        assert_eq!(flagged(&store, &["edit", "urgent"], &[("prio", "high")]), 0);
        assert_eq!(flagged(&store, &["edit", "late"], &[("prio", "low")]), 0);
        assert_eq!(flagged(&store, &["edit", "early"], &[("prio", "urgent")]), 2, "not a priority");
        assert_eq!(run(&store, &["after", "blocked", "early"]), 0);
        assert_eq!(run(&store, &["after", "early", "blocked"]), 1, "a chain that comes round is refused");
        assert_eq!(run(&store, &["after", "early", "early"]), 1, "and so is a list after itself");
        assert_eq!(run(&store, &["after", "early", "nothing-by-that-name"]), 1);

        let lines = drawn(&store, false);
        let at = |id: &str| lines.iter().position(|l| l.starts_with(id)).unwrap_or_else(|| panic!("{id} in {lines:?}"));
        assert!(lines.iter().any(|l| l.contains("planned — in queue order")), "{lines:?}");
        assert!(at("urgent") < at("early") && at("early") < at("blocked") && at("blocked") < at("late"), "{lines:?}");
        assert!(lines[at("urgent")].contains("may start"), "{lines:?}");
        assert!(lines[at("blocked")].contains("after early"), "{lines:?}");

        // `next <slug>` says the same, and the JSON carries it.
        assert_eq!(run(&store, &["next", "blocked"]), 0);
        let w = store.worklist("blocked").unwrap();
        assert_eq!(w.after, ["early"]);
        assert_eq!(run(&store, &["after", "blocked", "none"]), 0);
        assert!(store.worklist("blocked").unwrap().after.is_empty());

        // Several lists (`wsp-734`): commas, more words, a repeat counted once;
        // the list waits for every one, and a ring through any is refused.
        assert_eq!(run(&store, &["after", "blocked", "early,late"]), 0);
        assert_eq!(store.worklist("blocked").unwrap().after, ["early", "late"]);
        assert_eq!(run(&store, &["after", "blocked", "late", "urgent", "late"]), 0);
        assert_eq!(store.worklist("blocked").unwrap().after, ["late", "urgent"]);
        assert_eq!(run(&store, &["after", "urgent", "early,blocked"]), 1, "a ring through the second is refused");
        assert_eq!(run(&store, &["after", "blocked", "late,nothing-by-that-name"]), 1, "one unknown refuses the lot");
        assert_eq!(store.worklist("blocked").unwrap().after, ["late", "urgent"], "and writes nothing");
        let lines = drawn(&store, false);
        let at = |id: &str| lines.iter().position(|l| l.starts_with(id)).unwrap_or_else(|| panic!("{id} in {lines:?}"));
        assert!(lines[at("blocked")].contains("after late, urgent"), "{lines:?}");
        assert_eq!(run(&store, &["after", "blocked", "none"]), 0);
        assert!(store.worklist("blocked").unwrap().after.is_empty());

        // alone and not alone are stored; both together are refused.
        assert_eq!(flagged(&store, &["edit", "late"], &[("alone", "true")]), 0);
        assert_eq!(store.worklist("late").unwrap().alone, Some(true));
        assert_eq!(flagged(&store, &["edit", "late"], &[("no-alone", "true")]), 0);
        assert_eq!(store.worklist("late").unwrap().alone, Some(false));
        assert_eq!(flagged(&store, &["edit", "late"], &[("alone", "true"), ("no-alone", "true")]), 2);
    }

    /// An executing list on the same project holds a planned one that runs
    /// alone, and the room under the seat's cap is counted against the first
    /// group and a verifier.
    #[test]
    fn a_planned_list_is_held_by_an_executing_one_on_its_project_and_by_the_cap() {
        let (_env, store) = running("queue-world");
        for id in ["w-1", "w-2", "w-3"] {
            task(&store, id, "todo");
        }
        assert_eq!(run(&store, &["new", "running-one", "r", "-p", "proj"]), 0);
        let _ = run(&store, &["add", "running-one", "w-1"]);
        let _ = run(&store, &["new", "next-one", "n"]);
        let mut p = crate::model::Project::new("proj");
        p.name = "proj".into();
        store.save_project(&p).unwrap();
        let mut w = store.worklist("running-one").unwrap();
        w.project = Some("proj".into());
        w.status_raw = "running".into();
        store.save_worklist(&w).unwrap();
        let mut n = store.worklist("next-one").unwrap();
        n.project = Some("proj".into());
        store.save_worklist(&n).unwrap();
        assert_eq!(run(&store, &["add", "next-one", "w-2", "w-3"]), 0);
        assert_eq!(run(&store, &["status", "next-one", "planned"]), 0);

        let line = |store: &Store| drawn(store, false).into_iter().find(|l| l.starts_with("next-one")).unwrap();
        assert!(line(&store).contains("may start"), "no --alone and not wsp's source: {}", line(&store));
        assert_eq!(flagged(&store, &["edit", "next-one"], &[("alone", "true")]), 0);
        assert!(line(&store).contains("alone: running-one executing"), "{}", line(&store));

        assert_eq!(flagged(&store, &["edit", "next-one"], &[("no-alone", "true")]), 0);
        // Two members and a verifier is three places, and no more than the cap
        // is ever asked for: a list bigger than the seat is not held for ever.
        store.set_seat_cap(Some(2)).unwrap();
        assert!(line(&store).contains("may start"), "{}", line(&store));
        store.set_seat_cap(Some(3)).unwrap();
        assert!(line(&store).contains("may start"), "{}", line(&store));
    }

    /// `cancelled` puts the open rows back to todo, unclaimed, and logs the
    /// why; a row already done is left alone.
    #[test]
    fn cancelled_puts_open_rows_back_to_todo_unclaimed_and_logs_why() {
        let (_env, store) = running("cancel");
        task(&store, "x-1", "doing");
        task(&store, "x-2", "blocked");
        task(&store, "x-3", "done");
        task(&store, "x-4", "todo");
        run(&store, &["new", "batch", "b"]);
        run(&store, &["add", "batch", "x-1", "x-2", "x-3", "x-4"]);
        store.set_claim("x-1", json!({ "pane": "p-1" }));
        store.set_claim("x-4", json!({ "pane": "p-4" }));
        let mut w = store.worklist("batch").unwrap();
        w.set_planned();
        store.save_worklist(&w).unwrap();

        let code = flagged(&store, &["status", "batch", "cancelled"], &[("why", "Ed changed his mind")]);
        assert_eq!(code, 0);

        assert_eq!(status_of(&store, "batch").0, "cancelled");
        for id in ["x-1", "x-2", "x-4"] {
            assert_eq!(store.task(id).unwrap().status(), Status::Todo, "{id} is back to todo");
        }
        assert_eq!(store.task("x-3").unwrap().status(), Status::Done, "done work stays done");
        let claims = store.claims();
        assert!(!claims.contains_key("x-1") && !claims.contains_key("x-4"), "unclaimed: {claims:?}");
        let log = store.worklist("batch").unwrap().section("Log").unwrap_or_default();
        assert!(log.contains("cancelled — Ed changed his mind"), "{log}");
        assert!(store.task("x-1").unwrap().body.contains("put back to todo"));

        assert_eq!(run(&store, &["status", "batch", "init"]), 1, "a cancelled list does not come back by a word");
        assert_eq!(run(&store, &["status", "batch", "cancelled"]), 1, "nor is it cancelled twice");
        assert!(row(&drawn(&store, true), "batch").unwrap().contains("cancelled"));
    }

    /// `ls --json` and `show --json` read every status and the three flags.
    #[test]
    fn json_reads_every_status_and_the_flags_beside_it() {
        let (_env, store) = running("json");
        task(&store, "j-1", "todo");
        old_list(&store, "j", "running", "j-1");
        let w = store.worklist("j").unwrap();
        let pos = worklist::position(&store, &w, Reading::Settled);
        let v = show_json(&store, &w, &ShowShared::read(&store, &[&w]), &pos);
        assert_eq!(v["worklist"]["status"], "executing");
        assert_eq!(v["worklist"]["flags"], json!({ "held": false, "waiting_on_ed": false, "parked": false }));
        assert_eq!(v["worklist"]["stored"], "running");
        let l = wsp_view::worklist::ls_of_state(&crate::mirror::state_of(&store, crate::mirror::LOCAL), 0)[0].clone();
        assert_eq!(l["status"], "executing");
        assert!(l["flags"].is_object());
    }

    // ---- a row is in one open list (wsp-419) ----------------------------

    fn two_lists(tag: &str) -> Store {
        let store = scratch(tag);
        for id in ["r-1", "r-2", "r-3"] {
            task(&store, id, "todo");
        }
        assert_eq!(run(&store, &["new", "first", "First"]), 0);
        assert_eq!(run(&store, &["add", "first", "r-1"]), 0);
        assert_eq!(run(&store, &["add", "first", "r-2"]), 0);
        assert_eq!(run(&store, &["new", "second", "Second"]), 0);
        store
    }

    fn log_of(store: &Store, id: &str) -> String {
        store.worklist(id).unwrap().section("Log").unwrap_or_default()
    }

    /// Ed, 2026-11-05: delivery-fixes was built over rows delivery-time-cut
    /// held, and wsp took them without a word. Now it names the list and group
    /// and changes nothing.
    #[test]
    fn adding_a_row_another_open_list_holds_is_refused_and_changes_nothing() {
        let store = two_lists("held-refused");
        let (first, second) = (store.worklist("first").unwrap().body, store.worklist("second").unwrap().body);
        assert_eq!(run(&store, &["add", "second", "r-3", "r-1"]), 1);
        assert_eq!(store.worklist("first").unwrap().body, first);
        assert_eq!(store.worklist("second").unwrap().body, second, "r-3 did not go in either: nothing changed");
        assert!(groups_of(&store, "second").is_empty());
        // A row nobody else holds is as free as ever.
        assert_eq!(run(&store, &["add", "second", "r-3"]), 0);
        // And a list's own row is the old refusal, not this one.
        assert_eq!(run(&store, &["add", "second", "r-3"]), 1);
        // `--move` and `--also` together say nothing clear.
        assert_eq!(flagged(&store, &["add", "second", "r-1"], &[("move", "true"), ("also", "true")]), 2);
    }

    #[test]
    fn move_takes_the_row_out_of_the_other_list_and_logs_it_there() {
        let store = two_lists("held-move");
        assert_eq!(flagged(&store, &["add", "second", "r-1"], &[("move", "true")]), 0);
        assert_eq!(groups_of(&store, "second")[0].members, vec!["r-1"]);
        let first = groups_of(&store, "first");
        assert_eq!(first.len(), 1, "the group it left was emptied and dropped");
        assert_eq!(first[0].members, vec!["r-2"]);
        assert!(log_of(&store, "first").contains("r-1 moved to second group 1"), "{}", log_of(&store, "first"));
        assert!(log_of(&store, "second").contains("r-1 moved here from first group 1"), "{}", log_of(&store, "second"));
    }

    #[test]
    fn move_is_refused_once_the_other_lists_group_has_started() {
        let store = two_lists("held-move-started");
        let mut w = store.worklist("first").unwrap();
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        let (first, second) = (store.worklist("first").unwrap().body, store.worklist("second").unwrap().body);
        assert_eq!(flagged(&store, &["add", "second", "r-1"], &[("move", "true")]), 1);
        assert_eq!(store.worklist("first").unwrap().body, first, "the row's history stays where it is");
        assert_eq!(store.worklist("second").unwrap().body, second);
    }

    #[test]
    fn also_keeps_the_row_in_both_lists_and_needs_a_reason_logged_in_both() {
        let store = two_lists("held-also");
        assert_eq!(flagged(&store, &["add", "second", "r-1"], &[("also", "true")]), 2, "no --why");
        assert!(groups_of(&store, "second").is_empty());
        assert_eq!(flagged(&store, &["add", "second", "r-1"], &[("also", "true"), ("why", "follow-up pass on the same row")]), 0);
        assert_eq!(groups_of(&store, "second")[0].members, vec!["r-1"]);
        assert_eq!(groups_of(&store, "first")[0].members, vec!["r-1"], "still there");
        for (list, other) in [("first", "second"), ("second", "first")] {
            let log = log_of(&store, list);
            assert!(log.contains(&format!("r-1 also in {other} group 1")), "{list}: {log}");
            assert!(log.contains("follow-up pass on the same row"), "{list}: {log}");
        }
    }

    /// A list that finished its row, or was cancelled, no longer has it; a
    /// complete list with the row still standing does.
    #[test]
    fn a_finished_or_cancelled_lists_row_is_free_and_an_unfinished_ones_is_not() {
        let store = two_lists("held-free");
        let end = |id: &str, cancelled: bool| {
            let mut w = store.worklist(id).unwrap();
            if cancelled {
                w.set_cancelled();
            } else {
                w.set_status(WorklistStatus::Done);
            }
            store.save_worklist(&w).unwrap();
        };
        // Done with r-1 still at todo: complete, not closed. It holds both.
        end("first", false);
        assert_eq!(run(&store, &["add", "second", "r-1"]), 1);
        // r-1 finished there, r-2 not: the finished one is free, the other is held.
        task(&store, "r-1", "done");
        assert_eq!(run(&store, &["add", "second", "r-2"]), 1);
        assert_eq!(run(&store, &["add", "second", "r-1"]), 0);
        // Cancelled holds nothing, finished or not.
        end("first", true);
        assert_eq!(run(&store, &["add", "second", "r-2"]), 0);
    }

    /// `mv` moves a member between the groups of one list; it never adds a row
    /// to a list, so a row another list holds does not touch it.
    #[test]
    fn mv_within_a_list_is_not_stopped_by_the_row_being_in_another() {
        let store = two_lists("held-mv");
        assert_eq!(flagged(&store, &["add", "second", "r-1"], &[("also", "true"), ("why", "both")]), 0);
        assert_eq!(run(&store, &["add", "second", "r-3"]), 0);
        assert_eq!(flagged(&store, &["mv", "second", "r-3"], &[("group", "1")]), 0);
        assert_eq!(groups_of(&store, "second")[0].members, vec!["r-1", "r-3"]);
    }

    /// `wsp-495`: the run takes in a row a member rests on, and a hand without
    /// `--start-now` (`wsp-979`) puts nothing in the group being run: the same
    /// `add --group` leaves its members as they were and makes a group after.
    #[test]
    fn only_the_run_adds_a_prerequisite_and_a_hand_adding_to_the_running_group_puts_the_row_after_it() {
        let (_env, store) = running("prerequisite-refusal");
        for id in ["pr-1", "pr-2", "pr-3"] {
            task(&store, id, "todo");
        }
        run(&store, &["new", "pre", "p"]);
        assert_eq!(run(&store, &["add", "pre", "pr-1"]), 0);
        started(&store, "pre");

        assert_eq!(flagged(&store, &["add", "pre", "pr-2"], &[("group", "1")]), 0);
        assert_eq!(groups_of(&store, "pre")[0].members, vec!["pr-1"], "the running group takes no row without the flag");
        assert_eq!(groups_of(&store, "pre")[1].members, vec!["pr-2"]);
        // Even one a member rests on: that is for the run to take in, not a hand.
        let mut m = store.find_task("pr-1").unwrap();
        m.after = vec!["pr-3".into()];
        store.save_task(&m).unwrap();
        assert_eq!(flagged(&store, &["add", "pre", "pr-3"], &[("group", "1")]), 1, "after its member is out of order");
        assert_eq!(groups_of(&store, "pre")[0].members, vec!["pr-1"]);
    }

    // ---- cut, the verb (`wsp-515`) ----

    /// A running list `cl` standing at group 2 of three, whose group 2 has the
    /// agent line, cap and stop a cut copies: c-1 | c-2 c-3 c-4 | c-5, with
    /// c-3 resting on c-2 and c-4 on nothing.
    fn cut_store(tag: &str) -> (util::Isolated, Store) {
        let (env, store) = running(tag);
        for id in ["c-1", "c-2", "c-3", "c-4", "c-5"] {
            task(&store, id, "todo");
        }
        let mut t = store.find_task("c-3").unwrap();
        t.after = vec!["c-2".into()];
        store.save_task(&t).unwrap();
        let mut w = Worklist::new("cl", "Cut");
        w.set_groups(&[
            Group { members: vec!["c-1".into()], ..Group::default() },
            Group {
                members: vec!["c-2".into(), "c-3".into(), "c-4".into()],
                agent: "claude opus high".into(),
                cap: Some(2),
                stop: "no row waits on a lock".into(),
                member_agents: BTreeMap::from([("c-3".to_string(), "claude sonnet low".to_string())]),
                caption: "The middle".into(),
                ..Group::default()
            },
            Group { members: vec!["c-5".into()], ..Group::default() },
        ]);
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        crossed(&store, "cl", 1);
        (env, store)
    }

    fn cut_as(store: &Store, row: &str, why: Option<&str>, here: &[&str], governs: Option<&str>) -> i32 {
        let here: Vec<String> = here.iter().map(|s| s.to_string()).collect();
        let flags: Vec<(&str, &str)> = why.map(|w| ("why", w)).into_iter().collect();
        cut_by(store, &Args::synth("worklist", &["cut", "cl", row], &flags), &here, governs.map(String::from))
    }

    #[test]
    fn a_cut_writes_a_new_group_straight_after_the_running_one_with_its_line_cap_and_stop() {
        let (_env, store) = cut_store("cut-write");
        assert_eq!(cut_as(&store, "c-2", Some("c-2 waits on a lock nobody holds"), &[], None), 0);
        let g = groups_of(&store, "cl");
        assert_eq!(g.len(), 4, "one group more");
        assert_eq!(g[1].members, ["c-4"], "the running group keeps what did not rest on the row");
        assert_eq!(g[1].caption, "The middle");
        assert_eq!(g[2].members, ["c-2", "c-3"], "the row and what rests on it, in the group's order");
        assert_eq!((g[2].agent.as_str(), g[2].cap, g[2].stop.as_str()), ("claude opus high", Some(2), "no row waits on a lock"));
        assert_eq!(g[2].member_agents.get("c-3").map(String::as_str), Some("claude sonnet low"), "a member's own line goes with it");
        assert!(g[1].member_agents.is_empty());
        assert!(g[2].verdict.is_empty() && g[2].checks.is_empty() && g[2].caption.is_empty());
        assert_eq!(g[3].members, ["c-5"], "the planned group renumbers to 4");
        assert_eq!(g[0].members, ["c-1"]);
        assert!(g[2].id.is_some() && g[2].id != g[1].id && g[2].id != g[3].id, "a group of its own, by name");
    }

    /// `wsp-629`: cutting a row out of a `manual` group leaves the group
    /// manual with rows in it, which is said with the way to switch it, and the
    /// group made for the cut row is manual with its stop.
    #[test]
    fn a_cut_out_of_a_manual_group_keeps_the_new_group_manual_and_says_the_old_one_stays_so() {
        let (_env, store) = cut_store("cut-manual");
        let mut w = store.worklist("cl").unwrap();
        let mut g = w.groups();
        g[1].agent = "manual".into();
        g[1].stop = "Ed's results are in".into();
        w.set_groups(&g);
        store.save_worklist(&w).unwrap();
        assert_eq!(cut_as(&store, "c-2", Some("Ed's sitting holds the group up"), &[], None), 0);
        let g = groups_of(&store, "cl");
        assert_eq!((g[1].members.as_slice(), g[1].agent.as_str()), (["c-4".to_string()].as_slice(), "manual"));
        assert_eq!((g[2].agent.as_str(), g[2].stop.as_str()), ("manual", "Ed's results are in"), "the person's row stays manual, with its stop");

        let usual = crate::cycle::usual_line(&g, 2);
        assert_eq!(usual, DEFAULT_POLICY, "no group has a line, so the default is offered");
        let lines = manual_left_lines("cl", 2, &["c-4".to_string()], &usual, false);
        assert!(lines[0].contains("group 2 stays `manual` with c-4"), "{lines:?}");
        assert!(lines[1].contains("wsp worklist group cl 2 --agent") && lines[1].contains("--why"), "{lines:?}");
    }

    /// `wsp-629`: the group `mv` makes for a row taken out of a `manual` group
    /// is manual with that group's stop, and not the list's line, which would
    /// start an agent on a person's row. A line said stays what is said.
    #[test]
    fn a_mv_into_a_new_group_from_a_manual_one_keeps_the_row_manual_and_its_stop() {
        for said in [None, Some("claude sonnet high")] {
            let store = scratch(&format!("mv-manual-{}", said.is_some()));
            for id in ["p-1", "p-2", "p-3"] {
                task(&store, id, "todo");
            }
            let mut w = Worklist::new("pl", "Plan");
            w.set_groups(&[
                Group { members: vec!["p-1".into()], agent: "claude sonnet high".into(), ..Group::default() },
                Group { members: vec!["p-2".into(), "p-3".into()], agent: "manual".into(), stop: "Ed's results are in".into(), ..Group::default() },
            ]);
            store.save_worklist(&w).unwrap();
            let flags: Vec<(&str, &str)> = [("after", "2")].into_iter().chain(said.map(|a| ("agent", a))).collect();
            assert_eq!(flagged(&store, &["mv", "pl", "p-3"], &flags), 0);
            let g = groups_of(&store, "pl");
            assert_eq!(g.len(), 3);
            assert_eq!(g[1].members, ["p-2"], "the group left keeps its line and stop");
            assert_eq!((g[1].agent.as_str(), g[1].stop.as_str()), ("manual", "Ed's results are in"));
            match said {
                None => assert_eq!((g[2].agent.as_str(), g[2].stop.as_str()), ("manual", "Ed's results are in")),
                Some(a) => assert_eq!((g[2].agent.as_str(), g[2].stop.as_str()), (a, "")),
            }
        }
    }

    #[test]
    fn a_cut_is_logged_with_its_reason_and_show_log_says_so() {
        let (_env, store) = cut_store("cut-log");
        assert_eq!(cut_as(&store, "c-2", Some("waits on a lock nobody holds"), &[], None), 0);
        let w = store.worklist("cl").unwrap();
        let log = crate::model::section_of(&crate::model::localise_dates(&w.body), "Log").unwrap_or_default();
        assert!(
            log.contains("cut c-2 c-3 from group 2 into group 3 (new), ahead of 1 planned, by the person — why: waits on a lock nobody holds"),
            "{log}"
        );
        assert_eq!(run(&store, &["show", "cl", "--log"]), 0);
        assert_eq!(flagged(&store, &["show", "cl"], &[("log", "true")]), 0);
    }

    #[test]
    fn a_cut_keeps_the_cut_rows_history_and_does_not_despawn() {
        let (_env, store) = cut_store("cut-history");
        let mut t = store.find_task("c-2").unwrap();
        t.status_raw = "blocked".into();
        t.tags = vec!["lock".into()];
        store.save_task(&t).unwrap();
        let claimed = t.clone();
        assert_eq!(cut_as(&store, "c-2", Some("blocked on a lock"), &[], None), 0);
        let after = store.find_task("c-2").unwrap();
        assert_eq!(after.status_raw, claimed.status_raw);
        assert_eq!(after.tags, claimed.tags);
        assert_eq!(after.after, claimed.after);
        assert_eq!(store.find_task("c-3").unwrap().after, ["c-2"], "the edge between the cut rows stands");
    }

    #[test]
    fn a_person_item_about_a_cut_row_points_at_the_new_group() {
        use crate::message::{self, About, Kind, Message, Party, Waiting};
        let (_env, store) = cut_store("cut-item");
        let q = Message::question(Party::seat("cl"), Kind::Note, "c-2 is blocked on a lock: wait, or cut?", Waiting::new("w3R:p1", ""))
            .about(About::Task("c-2".into()))
            .for_the_person();
        message::raise(&store, &q).unwrap();
        assert_eq!(crate::cmd_message::unblocks(&store, &q).as_deref(), Some("cl group 2"));
        assert_eq!(cut_as(&store, "c-2", Some("blocked on a lock"), &[], None), 0);
        assert_eq!(crate::cmd_message::unblocks(&store, &q).as_deref(), Some("cl group 3"));
    }

    #[test]
    fn a_member_seat_does_not_cut_and_the_governor_does() {
        let (_env, store) = cut_store("cut-who");
        assert_eq!(cut_as(&store, "c-2", Some("blocked"), &["c-4"], None), 1, "a seat on a row");
        assert_eq!(cut_as(&store, "c-2", Some("blocked"), &["cpd-9"], Some("other")), 1, "a governor of another list");
        assert_eq!(groups_of(&store, "cl").len(), 3, "nothing was written");
        assert_eq!(cut_as(&store, "c-2", Some("blocked"), &[], Some("cl")), 0, "its governor");
    }

    /// wsp-553: the primary is a seat in the governors' record under the
    /// reserved scope, so it reaches the verb as `governs == "primary"` — the
    /// shape that was refused as a governor of another list on first use.
    #[test]
    fn the_primary_cuts_and_the_log_says_it_was_the_primary() {
        let (_env, store) = cut_store("cut-who-2");
        let primary = Some(crate::governors::PRIMARY);
        assert_eq!(cut_as(&store, "c-2", Some("blocked on a missing field"), &["w1:p1"], primary), 0, "the primary, bound to no row");
        assert_eq!(groups_of(&store, "cl").len(), 4, "and the cut was written");
        let w = store.worklist("cl").unwrap();
        let log = crate::model::section_of(&crate::model::localise_dates(&w.body), "Log").unwrap_or_default();
        assert!(log.contains("ahead of 1 planned, by the primary — why: blocked on a missing field"), "{log}");
    }

    #[test]
    fn a_member_seat_is_refused_even_when_it_is_the_primary_s_pane() {
        // A row bound here outranks the governors' record: the window exists to
        // stop a member editing the plan it is judged by.
        let (_env, store) = cut_store("cut-who-3");
        assert_eq!(cut_as(&store, "c-2", Some("blocked"), &["c-4", "w1:p1"], Some(crate::governors::PRIMARY)), 1);
        assert_eq!(groups_of(&store, "cl").len(), 3, "nothing was written");
    }

    #[test]
    fn the_governor_s_cut_is_logged_with_its_scope() {
        let (_env, store) = cut_store("cut-who-4");
        assert_eq!(cut_as(&store, "c-2", Some("blocked"), &[], Some("cl")), 0);
        let w = store.worklist("cl").unwrap();
        assert!(w.body.contains("by `cl`'s governor — why: blocked"), "{}", w.body);
    }

    fn argv(words: &[&str]) -> Args {
        Args::parse(std::iter::once("worklist").chain(words.iter().copied()).map(String::from).collect())
    }

    /// The fault on first use: `--why -` printed the usage, because the parser
    /// leaves the dash a positional and the verb counted it as a fourth word.
    #[test]
    fn why_dash_reads_the_reason_from_stdin() {
        let (_env, store) = cut_store("cut-stdin");
        let a = argv(&["cut", "cl", "c-2", "--why", "-"]);
        assert_eq!(a.rest.last().map(String::as_str), Some("-"), "the shape the verb has to read");
        let stdin = || Ok("waits on a lock\nnobody holds\n".to_string());
        assert_eq!(cut_by_reading(&store, &a, &[], None, &stdin), 0);
        let w = store.worklist("cl").unwrap();
        assert!(w.body.contains("why: waits on a lock nobody holds"), "{}", w.body);
        assert_eq!(groups_of(&store, "cl").len(), 4);
    }

    #[test]
    fn why_dash_with_nothing_piped_or_empty_is_refused_and_writes_nothing() {
        let (_env, store) = cut_store("cut-stdin-2");
        let a = argv(&["cut", "cl", "c-2", "--why", "-"]);
        assert_eq!(cut_by_reading(&store, &a, &[], None, &|| Err("nothing is piped in".into())), 2);
        assert_eq!(cut_by_reading(&store, &a, &[], None, &|| Ok("  \n".into())), 2);
        assert_eq!(groups_of(&store, "cl").len(), 3);
        // A second dash is still a stray word, not the reason's.
        let two = argv(&["cut", "cl", "c-2", "c-3", "--why", "-"]);
        assert_eq!(cut_by_reading(&store, &two, &[], None, &|| Ok("x".into())), 2);
        assert_eq!(groups_of(&store, "cl").len(), 3);
    }

    #[test]
    fn why_from_file_reads_the_reason_out_of_the_file() {
        let (env, store) = cut_store("cut-file");
        let file = env.path("why.txt");
        std::fs::write(&file, "the field `x` is missing\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let stdin = || -> Result<String, String> { panic!("a file reason reads no stdin") };
        // A sentence and a file are two reasons, refused before either is used.
        let both = argv(&["cut", "cl", "c-2", "--why", "typed", "--from", &path]);
        assert_eq!(cut_by_reading(&store, &both, &[], None, &stdin), 2);
        assert_eq!(groups_of(&store, "cl").len(), 3);
        let a = argv(&["cut", "cl", "c-2", "--why", "--from", &path]);
        assert_eq!(cut_by_reading(&store, &a, &[], None, &stdin), 0);
        assert!(store.worklist("cl").unwrap().body.contains("why: the field `x` is missing"));
    }

    /// `-n` names the row and what rests on it, says nothing was written, and
    /// changes nothing — and it needs no reason, since it decides nothing.
    #[test]
    fn dry_run_names_what_would_move_and_changes_nothing() {
        let (_env, store) = cut_store("cut-dry");
        let before = store.worklist("cl").unwrap().body;
        let a = argv(&["cut", "cl", "c-2", "-n"]);
        assert!(a.has("dry-run"));
        assert_eq!(cut_by_reading(&store, &a, &[], None, &|| panic!("no reason is read")), 0);
        assert_eq!(store.worklist("cl").unwrap().body, before, "nothing was written, not even the log");
        let got = Cut { group: 2, takes: vec!["c-2".into(), "c-3".into()], stays: vec!["c-4".into()] };
        let lines = cut_lines("cl", &got, 4, true);
        assert_eq!(lines[0], "cl would cut c-2, and c-3 resting on it, from group 2 into group 3 (new) · 4 groups · c-4 stay");
        assert!(lines[1].contains("nothing was written"), "{lines:?}");
        assert_eq!(cut_lines("cl", &got, 4, false).len(), 1, "a real cut has no dry-run line");
        // main's gate lets `worklist cut -n` through: main.rs's `a_verb_that_does_look_first_is_let_through_with_its_aliases`.
    }

    #[test]
    fn a_cut_needs_its_reason_and_a_refusal_writes_nothing() {
        let (_env, store) = cut_store("cut-refused");
        assert_eq!(cut_as(&store, "c-2", None, &[], None), 2);
        assert_eq!(cut_as(&store, "c-1", Some("x"), &[], None), 1, "a row behind the run is `rm`, ahead of it");
        assert_eq!(cut_as(&store, "c-5", Some("x"), &[], None), 1);
        assert_eq!(groups_of(&store, "cl").len(), 3);
        // The dry run says and writes nothing.
        let flags = [("why", "x"), ("dry-run", "true")];
        assert_eq!(cut_by(&store, &Args::synth("worklist", &["cut", "cl", "c-2"], &flags), &[], None), 0);
        assert_eq!(groups_of(&store, "cl").len(), 3);
    }

    /// `wsp-819`: from a check seat, an exit and a `--from` file whose `cause:`
    /// line is last both record the hold, and `submit --dry-run` refuses what
    /// the submit refuses — here a reason naming a row left off the list.
    #[test]
    fn a_checks_hold_with_its_cause_last_is_recorded_both_ways_and_a_dry_run_refuses_as_the_real_one_does() {
        let env = crate::util::isolated("check-hold-cause-last");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        task(&store, "h-1", "done");
        task(&store, "h-2", "todo");
        assert_eq!(run(&store, &["new", "run", "run"]), 0);
        assert_eq!(run(&store, &["add", "run", "h-1"]), 0);
        assert_eq!(run(&store, &["add", "run", "h-2"]), 0);
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        assert!(crate::barrier::open_within(&store, &w, 1, None, None, crate::barrier::Mechanical::No, &|_: &str| false, &|| true).is_some());
        assert!(crate::barrier::name_seat(&store, "run", 1, "cpd-4"));
        std::env::set_var(crate::throttle::SEAT_KIND, "check");

        let file = env.path("exit.md");
        let from = file.display().to_string();
        let submit = |account: &str, dry: bool| {
            std::fs::write(&file, format!("verdict: hold\nsummary: the suite is red\n\n{account}\n\nchecked:\n- suite (2m): cargo test — fail\n\ncause: work — a test fails\n")).unwrap();
            let mut flags = vec![("from", from.as_str())];
            if dry {
                flags.push(("dry-run", "true"));
            }
            crate::cmd_submit::submit_from(&store, &Args::synth("submit", &["run"], &flags), Some("check"), Some("cpd-4".into()))
        };
        let before = store.worklist("run").unwrap().body;
        assert_eq!(submit("It read group one.", true), 0);
        assert_eq!(store.worklist("run").unwrap().body, before, "a dry run wrote");
        assert_eq!(store.worklist("run").unwrap().status(), WorklistStatus::Running);

        assert_eq!(submit("It read group one.", false), 0);
        assert_eq!(store.worklist("run").unwrap().status(), WorklistStatus::Held);
        assert!(list_log(&store, "run").contains("cause: work — a test fails"));

        // The same file through `worklist hold --from`, on the list running again.
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Running);
        store.save_worklist(&w).unwrap();
        std::fs::write(&file, "It read group one.\nThe suite is red.\n\ncause: env — no toolchain\n").unwrap();
        assert_eq!(flagged(&store, &["hold", "run"], &[("from", &from), ("caption", "No toolchain")]), 0);
        assert_eq!(store.worklist("run").unwrap().status(), WorklistStatus::Held);
        assert!(list_log(&store, "run").contains("It read group one. The suite is red. cause: env — no toolchain"));

        // A parked list takes no hold: the dry run says so too.
        let mut w = store.worklist("run").unwrap();
        w.set_status(WorklistStatus::Parked);
        store.save_worklist(&w).unwrap();
        let refused = submit("It read group one.", false);
        assert_ne!(refused, 0);
        assert_eq!(submit("It read group one.", true), refused);
    }
}
