//! Durable store (`~/wsp`, git) and ephemeral state (`~/.local/state/wsp`).
//!
//! Every mutation goes through here so that ID allocation, atomic writes and
//! git commits stay in one place — that is the whole reason agents are told to
//! use the CLI rather than editing files.
//!
//! Reading is where the panel's time goes, and [`Store::cached_dir`] is why it
//! no longer does: a process that asks for the tasks twice pays a `stat` per
//! file for the second answer rather than a read and a parse.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::fm;
use crate::message::{self, Message, Refused};
use crate::model::{Machine, Project, Task, TaskHead, Worklist, WorkspaceId};
use crate::util;

thread_local! {
    /// How deep we are in nested `locked` calls, so the lock can be taken once
    /// around a whole claim and again by each file it touches.
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    /// How deep we are in [`strictly`]: inside it, `locked` waits for the lock
    /// rather than carrying on without it (`wsp-663`).
    static STRICT: Cell<usize> = const { Cell::new(0) };
}

/// Run `f` with every state lock inside it taken for real (`wsp-663`).
///
/// Outside this, [`Store::locked`] gives up after two seconds and carries on,
/// because `wsp claim` never returning is worse than a lost update. A step of
/// a list is the other way round: what it does without the lock is spawn or
/// tell twice, and neither is undone by the next write. So inside `f` the lock
/// is waited for until it is free or its holder is broken as stale — the wait
/// is said, and `carrying on without it` never is. `docs/step-lock.md`.
pub fn strictly<T>(f: impl FnOnce() -> T) -> T {
    STRICT.with(|s| s.set(s.get() + 1));
    struct Out;
    impl Drop for Out {
        fn drop(&mut self) {
            STRICT.with(|s| s.set(s.get() - 1));
        }
    }
    let _out = Out;
    f()
}

/// How a `locked` call came by the lock.
#[derive(Debug, PartialEq, Eq)]
enum Taken {
    /// Ours, and ours to remove.
    Took,
    /// Busy past patience, outside [`strictly`]: carried on, and the file is
    /// left to whoever holds it.
    Without,
    /// The state directory would not take the file at all.
    Unwritable,
}

/// Take the lock file at `path`. A holder older than `stale` is broken; past
/// `patience` the caller carries on without it unless `strict`, in which case
/// it waits on, saying so every ten seconds.
fn take_lock(path: &Path, patience: Duration, stale: Duration, strict: bool) -> Taken {
    let start = Instant::now();
    let mut said = Duration::ZERO;
    loop {
        match fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut fh) => {
                let _ = write!(fh, "{} {}\n", std::process::id(), util::now_iso());
                return Taken::Took;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let held = fs::metadata(path)
                    .and_then(|m| m.modified())
                    .map(|t| t.elapsed().unwrap_or_default())
                    .unwrap_or_default();
                if held > stale {
                    // Whoever held this is not coming back.
                    let _ = fs::remove_file(path);
                    continue;
                }
                let waited = start.elapsed();
                if waited > patience {
                    if !strict {
                        eprintln!("wsp: state lock busy for 2s — carrying on without it");
                        return Taken::Without;
                    }
                    if waited >= said + Duration::from_secs(10) {
                        said = waited;
                        eprintln!("wsp: state lock busy for {}s — a step waits for it", waited.as_secs());
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            // An unwritable state directory is a problem, but not one to
            // discover by refusing to work.
            Err(_) => return Taken::Unwritable,
        }
    }
}

/// The id prefix for a task filed nowhere.
///
/// Reserved: no project may take it as a slug or a code, because a project that
/// did would share a numbering space with the inbox and the two would hand out
/// the same id. [`Store::code_taken`] is where that is enforced.
pub const INBOX_CODE: &str = "inbox";

/// What a user-typed id came to, or why it came to nothing.
///
/// `Ambiguous` exists because "no such task" was a lie the moment ids stopped
/// being unique per day. A bare `022` matched two open tasks, so the lookup
/// returned nothing and every caller printed `no such task 022` — about a
/// suffix that names two, one of which Ed then spent time reading. Under
/// per-project ids a bare number is ambiguous *more* often, not less, so the
/// answer has to be the candidates rather than a shrug.
pub enum Found {
    One(Box<Task>),
    Ambiguous(Vec<Task>),
    /// Not in the live store, but the archive holds it — the task, and the
    /// file it is in.
    ///
    /// A separate variant rather than a second kind of `One` because the
    /// difference is not cosmetic. Counted 2026-08-20: twenty-three places
    /// outside this file resolve a typed id, and seventeen of them go on to
    /// write — `claim`, `done`, `edit`, `mv`, `rm`, `prio`, `decide`, `flag`,
    /// `release`, `spawn`, `ask`, `--tell`, `add --parent`, `resume` and the
    /// three worklist composers. Every one ends at [`Store::save_task`], which
    /// writes `tasks/<id>.md` while the archived file stays where it is, so
    /// resolving an archived task *into* `One` would make `wsp claim wsp-020`
    /// quietly produce two files answering to one name — the exact failure
    /// [`Store::file_away`]'s `~2` and [`Store::highest_seq`]'s live-or-archived
    /// scan exist to prevent, and one `doctor` has a check for.
    ///
    /// So the id resolves as far as the sentence and no further. The six
    /// readers — `show`, `detail`, `peek`, `attempts` and the two lookups —
    /// lose nothing by it: one of them wants the record and asks for this
    /// variant by name, and the rest were asking whether there is live work
    /// here, which there is not.
    Archived(Box<Task>, PathBuf),
    Nothing,
}

impl Found {
    /// The message to print when this is not a single task, ready to hand to
    /// `eprintln!`. `None` when it is one and there is nothing to say.
    pub fn why(&self, needle: &str) -> Option<String> {
        match self {
            Found::One(_) => None,
            Found::Nothing => Some(format!("wsp: no such task `{needle}`")),
            // `no such task` is a true statement about the live set and a false
            // one about the world. This project reads by citation — source
            // comments and task prose name ids by the dozen — so the answer
            // that matters is not "no" but *where it went*: a reader who
            // followed a reference has to be able to tell "this never existed"
            // from "this was swept last Tuesday", and only one of those is
            // worth going and looking at a file for.
            Found::Archived(t, path) => Some(format!(
                "wsp: `{}` is archived — {}",
                t.id,
                util::contract(path)
            )),
            Found::Ambiguous(ts) => {
                let mut s = format!("wsp: `{needle}` names {} tasks:", ts.len());
                for t in ts {
                    let title: String = t.title.chars().take(48).collect();
                    s.push_str(&format!("\n  {}  {}", t.id, title));
                }
                Some(s)
            }
        }
    }
}

/// Where each kind of record stands, as a number that moves whenever any file
/// of that kind is new, changed or gone since this `Store` last read it.
///
/// **The index's answer to "what changed"** (`wsp-320`, ## Details). Two of
/// these compare equal exactly when nothing a derived reading could have read
/// has moved, so a reading remembered against one is good until they differ —
/// see [`Store::remembered`]. Each number is local to its `Store`: they are
/// for comparing a store with itself a moment ago, not for writing down.
///
/// Every field is brought up to date by a `stat` of each file and nothing
/// more — about 2 ms on an 1800-task store — so a hand edit, a `git checkout`
/// or another process's write moves it as surely as this process's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Generations {
    pub tasks: u64,
    pub projects: u64,
    pub worklists: u64,
    /// Every state JSON file's stamp, folded: these are one file each, and
    /// the stamp is the whole of what changed about one.
    pub state: u64,
}

pub struct Store {
    pub root: PathBuf,
    pub state: PathBuf,
    /// Environment every git child of this store is given on top of the
    /// process's own (`None` removes the variable). Empty outside tests, which
    /// use it to give one store a different git identity without mutating the
    /// process environment other tests are reading.
    git_env: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)>,
    /// Files this process has written to the store, waiting for the commit
    /// that names them. See `git_commit`.
    written: RefCell<BTreeSet<PathBuf>>,
    /// The last reading of `tasks/` and `projects/`, kept so a second reading
    /// costs a `stat` per file instead of an `open`, a `read` and a parse.
    /// See [`Store::cached_dir`] for what makes that sound.
    tasks_cache: RefCell<Cache<Task>>,
    projects_cache: RefCell<Cache<Project>>,
    /// `worklists/`, on the same rule as `tasks/` — see [`Store::worklists`]
    /// for why it stopped being the one record kind read cold every time.
    worklists_cache: RefCell<Cache<Worklist>>,
    /// Bumped whenever a reading of `worklists/` found a file new, changed or
    /// gone — the key [`Store::running`] is remembered against.
    worklists_gen: Cell<u64>,
    /// The same for `tasks/`, and the shared list [`Store::tasks_shared`]
    /// answers from while it has not moved.
    tasks_gen: Cell<u64>,
    tasks_memo: RefCell<Option<(u64, std::rc::Rc<Vec<Task>>)>>,
    projects_gen: Cell<u64>,
    /// The persisted task index as last read or written by this `Store`, by
    /// file name. See [`Store::task_heads`].
    heads_index: RefCell<Option<BTreeMap<String, (Stamp, TaskHead)>>>,
    /// How deep we are in [`Store::steady`], and the generations it pinned,
    /// with the write count they were read at.
    steady_depth: Cell<usize>,
    pinned: Cell<Option<(u64, Generations)>>,
    /// Derived readings, by name, and the [`Generations`] each was derived at.
    /// See [`Store::remembered`].
    memos: RefCell<BTreeMap<&'static str, (Generations, std::rc::Rc<dyn std::any::Any>)>>,
    running_memo: RefCell<Option<(u64, std::rc::Rc<dyn std::any::Any>)>>,
    /// The last parse of each state JSON file, by name, and the stamp it was
    /// parsed at. See [`Store::read_json`].
    json_cache: RefCell<BTreeMap<String, (Stamp, std::rc::Rc<Value>)>>,
    /// `messages.json` as built into [`Message`]s, and the stamp it was built at
    /// (`wsp-741`): 2 MB, and `worklist ls` asked for it once per list.
    messages_memo: RefCell<Option<(Stamp, std::rc::Rc<BTreeMap<String, Message>>)>>,
    /// `ids.json`, parsed, at its stamp (`wsp-741`).
    renamed_memo: RefCell<Option<(Option<Stamp>, std::rc::Rc<BTreeMap<String, String>>)>>,
}

/// What a file looked like when we last parsed it: modified time in
/// nanoseconds, and length.
///
/// The length is not redundant. mtime alone misses a rewrite that lands inside
/// one timestamp tick, and while APFS keeps nanoseconds and `write_atomic`
/// renames a freshly written temp file into place — so the mtime is always the
/// moment of the write — a filesystem that keeps whole seconds would make that
/// window a second wide. Two facts that would both have to collide are cheap
/// insurance against a panel painting a task whose text has moved on.
type Stamp = (u128, u64);

/// The persisted index's own format. Bumped by hand when its shape changes;
/// what a head *means* is covered by the build stamp beside it.
const INDEX_SCHEMA: u32 = 1;

/// path -> what it was when we read it, and what it parsed to.
type Cache<T> = BTreeMap<PathBuf, (Stamp, T)>;

fn stamp_of(m: &fs::Metadata) -> Option<Stamp> {
    let mtime = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((mtime.as_nanos(), m.len()))
}

/// What the daemon last saw of one machine. The ephemeral half of a
/// [`Machine`]; see `Store::machines_live` for why the halves are apart.
///
/// A struct rather than a bare `Value` because four different things read this
/// — the tunnel supervisor that writes it, `backend::call` picking a socket, the
/// panel, and the reap guard that must not mistake unreachable for empty — and
/// a field name mistyped in one of them would read as `false` rather than as
/// an error.
#[derive(Debug, Clone, Default)]
pub struct MachineLive {
    /// Answering *now*, as of `last_seen`. The third state — "unreachable" as
    /// distinct from "answering with nothing" — is this being false, and it is
    /// the distinction wsp-048 exists to protect.
    pub reachable: bool,
    /// When it last answered. Kept across a drop, so an offline row can say how
    /// long it has been offline rather than just that it is.
    pub last_seen: String,
    /// When a far seat's beat last got an answer (`docs/remote-agents.md`
    /// section 3). Empty: never. Not `last_seen`, which is the probe's: a link
    /// can answer a probe while the seat's supervisor does not answer a beat,
    /// and the lease runs on this one.
    pub heard: String,
    /// Far seat -> when its last lease beat was answered (`wsp machine show`).
    /// A seat that never answered is not in it.
    pub leases: BTreeMap<String, String>,
    /// `up` | `down` | `starting` | `retrying`. The ssh connection, which can
    /// be down while the machine itself is fine and is worth telling apart when
    /// you are looking at why nothing is arriving.
    pub tunnel: String,
    /// The forwarded socket, as `Store::machine_socket` named it. Recorded
    /// rather than recomputed so a reader is talking to the socket the daemon
    /// actually made, not the one it would have made.
    pub socket: String,
    /// What the far `compound-sup` answered to `wire-version`, on the last
    /// probe that got an answer (`docs/remote-agents.md` section 2). `None` is
    /// no answer: not probed yet, or the command ran and failed (then `error`
    /// says why). A protocol that has moved under us is worth seeing in a list
    /// before it is worth handling, and `spawn --on` refuses on it.
    pub wire: Option<u32>,
    /// The bottom of the range the far `compound-sup` accepts (`OLDEST` of
    /// `OLDEST VERSION`). `None`: an older build that printed a bare version,
    /// which accepts only that one (`wire`), or no answer.
    pub wire_oldest: Option<u32>,
    /// `wsp machine check` last passed. Written by that command, carried across
    /// the tick (which rewrites this record) by `Supervisor::tick`.
    pub ready: bool,
    /// When `wsp machine check` last ran, pass or fail. Empty: never.
    pub checked: String,
    /// Which step of the last check failed, and what it said. Empty when it
    /// passed or never ran.
    pub check_error: String,
    /// What the last check found shadowing the shim: a `wsp` on the far default
    /// PATH that is not `<exec_dir>/bin/wsp` (`wsp-563`). Empty: none, or not
    /// looked. A warning, never a reason the machine is not ready: a seat's own
    /// PATH puts the shim first.
    pub shim_warning: String,
    /// Why it is not reachable, in the words of whatever failed. Empty when it
    /// is. This is the whole diagnostic surface for "why is mb2 grey", so it
    /// keeps the message rather than a code.
    pub error: String,
    /// How far apart the daemon's ticks have lately run, in seconds (wsp-639).
    /// A beat is sent from the tick, so a loaded daemon beats as slowly as it
    /// ticks, and a reader that allowed only the lease would call a working seat
    /// silent between two slow beats. `0`: not measured yet.
    pub tick_secs: i64,
    /// When the daemon last sent a beat, answered or not (wsp-639). A reader
    /// judges how long a seat has gone unheard by what the daemon sent since
    /// `heard`, not by the wall clock: a daemon stalled for longer than any
    /// allowance has sent nothing, and a seat that was not asked is not silent.
    /// Empty: no beat sent, and the wall clock is the measure.
    pub beat_at: String,
}

impl MachineLive {
    pub fn from_value(v: &Value) -> MachineLive {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        MachineLive {
            reachable: v.get("reachable").and_then(|x| x.as_bool()).unwrap_or(false),
            last_seen: s("last_seen"),
            heard: s("heard"),
            leases: v
                .get("leases")
                .and_then(|x| x.as_object())
                .map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect())
                .unwrap_or_default(),
            tunnel: s("tunnel"),
            socket: s("socket"),
            wire: v.get("wire").and_then(|x| x.as_u64()).map(|n| n as u32),
            wire_oldest: v.get("wire_oldest").and_then(|x| x.as_u64()).map(|n| n as u32),
            ready: v.get("ready").and_then(|x| x.as_bool()).unwrap_or(false),
            checked: s("checked"),
            check_error: s("check_error"),
            shim_warning: s("shim_warning"),
            error: s("error"),
            tick_secs: v.get("tick_secs").and_then(|x| x.as_i64()).unwrap_or(0),
            beat_at: s("beat_at"),
        }
    }

    pub fn to_value(&self) -> Value {
        json!({
            "reachable": self.reachable,
            "last_seen": self.last_seen,
            "heard": self.heard,
            "leases": self.leases,
            "tunnel": self.tunnel,
            "socket": self.socket,
            "wire": self.wire,
            "wire_oldest": self.wire_oldest,
            "ready": self.ready,
            "checked": self.checked,
            "check_error": self.check_error,
            "shim_warning": self.shim_warning,
            "error": self.error,
            "tick_secs": self.tick_secs,
            "beat_at": self.beat_at,
        })
    }
}

/// The build stamp of the binary that links this crate. `build.rs` writes the
/// variables it is made of for the root package only, so the binary hands the
/// function over once, at start (`main`), and the index key reads it here.
pub static BUILD_STAMP: std::sync::OnceLock<fn() -> String> = std::sync::OnceLock::new();

thread_local! {
    static WORKLIST_READS: Cell<u64> = const { Cell::new(0) };
}

/// How many times this thread has asked [`Store::worklists`]: the count a test
/// reads to pin that a loop over every task reads the lists once (`wsp-768`).
pub fn worklist_reads() -> u64 {
    WORKLIST_READS.with(|n| n.get())
}

/// Which user each row is allocated to through a list: the `for:` of the
/// first list (by slug) that holds the row, has not finished and has a `for:`.
/// A row's own `for:` wins over this — [`Allocations::of`] asks it first —
/// which is [`Store::allocated_to`]'s whole meaning, read once for a loop.
#[derive(Debug, Default, Clone)]
pub struct Allocations(BTreeMap<String, String>);

impl Allocations {
    pub fn from_lists(lists: &[Worklist]) -> Self {
        let mut by_row = BTreeMap::new();
        for w in lists.iter().filter(|w| w.status() != crate::model::WorklistStatus::Done) {
            let Some(user) = w.for_user.as_ref() else { continue };
            for g in w.groups() {
                for m in &g.members {
                    by_row.entry(m.clone()).or_insert_with(|| user.clone());
                }
            }
        }
        Allocations(by_row)
    }

    /// The user `task` is allocated to: its own `for:`, else its list's.
    pub fn of(&self, task: &Task) -> Option<String> {
        self.of_row(&task.id, task.for_user.as_deref())
    }

    /// [`Allocations::of`] for a row known by id and its own `for:`.
    pub fn of_row(&self, row: &str, own: Option<&str>) -> Option<String> {
        own.map(str::to_string).or_else(|| self.0.get(row).cloned())
    }
}

impl Store {
    pub fn open() -> Store {
        // The default store is the developer's own, at `~/wsp`, and a test that
        // opens it is reading whoever is working today — which is how two tests
        // of a fake backend backend came to fail on a laptop being switched on.
        // The argument, and the helper, are in [`crate::util::isolated`];
        // this is the line that makes a test that reads the live store
        // impossible to write by accident rather than merely discouraged. It
        // compiles out of the binary entirely, so no shipped path can tell.
        #[cfg(any(test, feature = "test-support"))]
        assert!(
            std::env::var_os("WSP_HOME").is_some() && std::env::var_os("WSP_STATE").is_some(),
            "a test opened the live store — take crate::util::isolated() instead"
        );
        let root = match std::env::var_os("WSP_HOME") {
            Some(v) => PathBuf::from(v),
            None => util::home().join("wsp"),
        };
        let state = match std::env::var_os("WSP_STATE") {
            Some(v) => PathBuf::from(v),
            None => Store::default_state(),
        };
        Store::at(root, state)
    }

    /// This store's git children run with `key` set to `value`, or removed
    /// when `None`. Replaces mutating the process environment, which every
    /// other thread in the process reads.
    pub fn with_git_env(mut self, key: &str, value: Option<&std::ffi::OsStr>) -> Store {
        self.git_env.push((key.into(), value.map(Into::into)));
        self
    }

    pub fn at(root: PathBuf, state: PathBuf) -> Store {
        Store {
            root,
            state,
            git_env: Vec::new(),
            written: RefCell::new(BTreeSet::new()),
            tasks_cache: RefCell::new(Cache::new()),
            projects_cache: RefCell::new(Cache::new()),
            worklists_cache: RefCell::new(Cache::new()),
            worklists_gen: Cell::new(0),
            tasks_gen: Cell::new(0),
            tasks_memo: RefCell::new(None),
            projects_gen: Cell::new(0),
            heads_index: RefCell::new(None),
            steady_depth: Cell::new(0),
            pinned: Cell::new(None),
            memos: RefCell::new(BTreeMap::new()),
            running_memo: RefCell::new(None),
            json_cache: RefCell::new(BTreeMap::new()),
            messages_memo: RefCell::new(None),
            renamed_memo: RefCell::new(None),
        }
    }

    pub fn projects_dir(&self) -> PathBuf {
        self.root.join("projects")
    }
    pub fn tasks_dir(&self) -> PathBuf {
        self.root.join("tasks")
    }
    pub fn archive_dir(&self) -> PathBuf {
        self.root.join("archive/tasks")
    }
    pub fn archive_projects_dir(&self) -> PathBuf {
        self.root.join("archive/projects")
    }

    /// Every directory in the store that holds records, archive months
    /// expanded — the list a walk over *the whole store* is to be written
    /// against.
    ///
    /// # Why this exists rather than a list at each call site
    ///
    /// The store has gained record kinds — `machines/`, then `worklists/` —
    /// and each walk over it was written against the directories its author
    /// knew about at the time. Nobody went back to the walks. Measured
    /// 2026-08-19: [`Store::rename_tasks`] rewrote every reference to a
    /// renumbered task except the ones inside a worklist, so a running list
    /// went on naming a member by an id nothing answered to, read it as
    /// `Settlement::Gone` — which is *settled* — and opened its barrier on
    /// work still sitting on its branch. [`Store::fingerprint`] had been blind
    /// to `worklists/` and to `machines/` for the same reason, and is written
    /// against [`Store::live_record_dirs`] now — that was `worklist-009`.
    ///
    /// So the next record kind is one line here instead of a hunt for the
    /// walks that need telling. A caller wanting a subset **excludes** from
    /// this, visibly, rather than listing what it happens to remember: an
    /// omission is invisible in review and an exclusion is not.
    ///
    /// The archive is in it because an archived record holds ids in the same
    /// space as a live one and is cited by live prose. The state directory is
    /// not: it is ephemeral, uncommitted JSON rather than records, and
    /// `rename_tasks` names its files one by one for that reason. Neither are
    /// the `.md` files at the store root — `agents.md`, `committing.md`,
    /// `README.md` are standing instructions to agents, not records of work.
    pub fn record_dirs(&self) -> Vec<PathBuf> {
        let mut out = self.live_record_dirs();
        out.push(self.archive_projects_dir());
        // One directory per month, and a record whose `updated` is wrong lands
        // in any of them — the same reason `highest_seq` reads them all.
        if let Ok(months) = fs::read_dir(self.archive_dir()) {
            out.extend(months.flatten().map(|m| m.path()).filter(|p| p.is_dir()));
        }
        out
    }

    /// [`Store::record_dirs`] with the archive left out — the directories that
    /// hold *open* work.
    ///
    /// This is the excluding half the doc above asks for, and it is written as
    /// the base that `record_dirs` adds the archive to rather than as a second
    /// list of kinds, so a record kind is still named in exactly one place. A
    /// sibling list that merely happened to agree would be the original
    /// mistake with one more copy of it.
    ///
    /// It exists because [`Store::fingerprint`] is on a tick: expanding the
    /// archive months costs a `read_dir` per call to throw the result away, and
    /// walking the months themselves costs a `stat` per task ever finished.
    pub fn live_record_dirs(&self) -> Vec<PathBuf> {
        vec![self.projects_dir(), self.tasks_dir(), self.machines_dir(), self.worklists_dir()]
    }

    /// Every state file that holds a task id, and therefore every file a
    /// renumbering has to rewrite — the state half of [`Store::record_dirs`].
    ///
    /// # Why this exists rather than a list inside `rename_tasks`
    ///
    /// It is the same lesson one storey down, and the store half proved it
    /// costs a barrier: `worklist-015` was a hand-kept list of *record
    /// directories* that nobody revisited when `worklists/` was added, so a
    /// renumbered member read as gone — which is *settled* — and a barrier
    /// opened on work still sitting on a branch. The live trigger was `wsp mv`,
    /// an ordinary verb, not `wsp migrate`.
    ///
    /// State is exposed to exactly the same thing and had exactly the same
    /// shape of list. `messages.json` is the case that would have repeated it:
    /// a message names the task it is about and the task somebody is waiting
    /// on, and both are dead references the moment a task is renumbered — a
    /// question whose `waiting.task` no longer resolves cannot have its answer
    /// written to a task log, which is the one write in the whole design that
    /// is not best-effort.
    ///
    /// A caller wanting a subset **excludes** from this, visibly, rather than
    /// listing what it happens to remember: an omission is invisible in review
    /// and an exclusion is not.
    ///
    /// Files that hold no id are deliberately absent rather than harmless
    /// passengers — `daemon.json`, `said.json`, `.lock`.
    /// Adding one costs a read and a token scan of a file that can never match.
    ///
    /// `watches.json` is here for what is *nested* in it rather than for its
    /// own keys, which are watch names and scopes. The daemon's attention
    /// ledger lives inside one of those records, keyed `<level>:<task>` with
    /// the id repeated in `subject`, and it is the memory of which levels have
    /// already been told to somebody. Left behind by a renumbering it makes the
    /// level appear to *fall* under the old id and *rise* under the new one on
    /// the next tick, so a person is notified twice about one blocked task —
    /// and the falling half is addressed to everybody, because
    /// `attention::addressee` cannot find the task it names. Both halves go
    /// away by rewriting the id, which is why the fix is here and not a
    /// resolving read at the addressee: a `Down` on a subject that really has
    /// gone is still addressed to everybody, correctly.
    ///
    /// `resumable.json` is the one file that carries a `task` and is still
    /// absent on purpose: the daemon overwrites it whole from live bindings on
    /// every tick, so a stale id in it has a life of twenty seconds. Its frozen
    /// copy `resume-held.json` is here for the opposite reason — it is written
    /// once, when a restart is found to have killed everything, and nothing
    /// keeps it current until a person has answered. Measured 2026-08-20: a
    /// member renumbered between the freeze and the answer read as
    /// `Stale::Forgotten`, came up unticked and labelled "no longer in the
    /// store", and the hand this file had raised on it could not be lowered
    /// afterwards, because `messages.json` *had* been rewritten and the held
    /// row naming the old id no longer matched it.
    ///
    /// A test asserts *through* this list and never against its own copy of
    /// it: a test that keeps its own copy of a hand-kept list is the same
    /// mistake with a green tick over it.
    pub fn state_files_with_ids() -> &'static [&'static str] {
        &[
            "bindings.json",
            "claims.json",
            "worked.json",
            "flags.json",
            "messages.json",
            "governors.json",
            "mandates.json",
            "pins.json",
            "detail.json",
            "panel-view.json",
            "panels.json",
            "resume-held.json",
            "watches.json",
            "events.jsonl",
        ]
    }

    /// Every collection this store keeps, whatever it is keyed by — read by a
    /// test that walks it rather than trusts a count taken by grepping
    /// "workspace" in a design doc, which is exactly how `compound-092`
    /// missed `pins.json`. Wider than [`Store::state_files_with_ids`], which
    /// is only the files a task renumbering has to rewrite; this is every
    /// file, whatever shape its keys are in.
    pub fn files() -> &'static [&'static str] {
        &[
            "agents.json",
            "bindings.json",
            "capped.json",
            "claims.json",
            "daemon.json",
            "detail.json",
            "events.jsonl",
            "flags.json",
            "governors.json",
            "handovers.json",
            "machines.json",
            "mandates.json",
            "messages.json",
            "panel-view.json",
            "panels.json",
            "pins.json",
            "resumable.json",
            "resume-held.json",
            "said.json",
            "spawned.json",
            "watches.json",
            "worked.json",
        ]
    }

    pub fn exists(&self) -> bool {
        self.projects_dir().is_dir() || self.tasks_dir().is_dir()
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(self.projects_dir())?;
        fs::create_dir_all(self.tasks_dir())?;
        fs::create_dir_all(&self.state)?;
        Ok(())
    }

    // ---- reading a directory of records, without re-reading it ------------

    /// Every `.md` in `dir`, parsed — re-parsing only the files whose bytes
    /// have moved since the last call.
    ///
    /// # Why this exists
    ///
    /// The panel is a long-lived process that reads the whole store to draw a
    /// frame, and it draws a lot of frames. Measured 2026-08-17 against the
    /// live store — 285 tasks, 978 KB — a release build spends **8.8 ms** in
    /// `tasks()`, and `read_to_string` is **5.4 ms** of it. `fm::parse` is 1.3
    /// and `Task::from_doc` 0.4: nothing here is a slow function, and there is
    /// no faster parse to write. The cost is the reading.
    ///
    /// It is paid four times a second in the panel somebody is looking at.
    /// Every backend `pane.updated` marks that panel dirty — two a second per
    /// working agent — and its 250 ms gate then rebuilds the frame from a
    /// fresh reading of all 285 files. That is what "the panel feels laggy"
    /// was, and the focused panel measured 4.1% of a core against 1.2% for the
    /// ones nobody is looking at.
    ///
    /// So: stat instead. A `stat` walk of the same directory is **1.4 ms**,
    /// against 8.8 for reading it, and the store changes about once a minute —
    /// so nearly every one of those readings is asking again for bytes that
    /// have not moved.
    ///
    /// # Why an mtime is trustworthy here
    ///
    /// Every write to the store goes through `write_atomic`, which renames a
    /// freshly written temp file over the target — so the mtime is the moment
    /// of the write, never an inherited one. Nothing in wsp preserves an mtime
    /// across a write.
    ///
    /// The case worth naming is git, because the store is a git repository and
    /// a checkout, a reset or a `wsp migrate` can rewrite the whole tree
    /// underneath a running panel. git does not restore mtimes either: a file
    /// it rewrites gets the time it rewrote it, and a file it leaves alone is
    /// byte-identical to what we parsed. Both answers are the right one.
    ///
    /// A file we cannot `stat` is read, and is not cached — an answer we cannot
    /// check is not one to keep.
    ///
    /// # What it costs
    ///
    /// One `stat` per file on the cold path, which the CLI pays and never gets
    /// back: about 0.9 ms added to a `wsp ls`, against 17 ms for the whole
    /// command including process start. And the parsed records stay resident —
    /// roughly 1 MB for today's store, which the panel was allocating and
    /// freeing on every frame regardless.
    fn cached_dir<T: Clone>(
        dir: &Path,
        cache: &RefCell<Cache<T>>,
        build: impl Fn(&fm::Doc, &str) -> T,
    ) -> Vec<T> {
        Store::cached_dir_noting(dir, cache, build, &Cell::new(0), true)
    }

    /// [`Store::cached_dir`], bumping `generation` when the reading was not
    /// the last one's: a file parsed afresh, or one gone from the directory.
    /// With `collect` false it only brings the cache up to date and hands
    /// nothing back, for a caller that wants to know whether anything moved
    /// without paying for a copy of every record.
    fn cached_dir_noting<T: Clone>(
        dir: &Path,
        cache: &RefCell<Cache<T>>,
        build: impl Fn(&fm::Doc, &str) -> T,
        generation: &Cell<u64>,
        collect: bool,
    ) -> Vec<T> {
        DIR_WALKS.with(|n| n.set(n.get() + 1));
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(dir) else {
            if !cache.borrow().is_empty() {
                cache.borrow_mut().clear();
                generation.set(generation.get() + 1);
            }
            return out;
        };
        let mut cache = cache.borrow_mut();
        let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let stem = path.file_stem().and_then(|x| x.to_str()).unwrap_or("").to_string();
            let stamp = e.metadata().ok().as_ref().and_then(stamp_of);

            if let Some(stamp) = stamp {
                if let Some((was, parsed)) = cache.get(&path) {
                    if *was == stamp {
                        if collect {
                            out.push(parsed.clone());
                        }
                        seen.insert(path);
                        continue;
                    }
                }
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            generation.set(generation.get() + 1);
            let parsed = build(&fm::parse(&text), &stem);
            if collect {
                out.push(parsed.clone());
            }
            match stamp {
                Some(stamp) => {
                    cache.insert(path.clone(), (stamp, parsed));
                }
                None => {
                    cache.remove(&path);
                }
            }
            seen.insert(path);
        }
        // A task archived or a project removed is a file that will never be
        // asked for again; without this the map only ever grows.
        let before = cache.len();
        cache.retain(|p, _| seen.contains(p));
        if cache.len() != before {
            generation.set(generation.get() + 1);
        }
        out
    }

    // ---- projects -------------------------------------------------------

    pub fn projects(&self) -> Vec<Project> {
        let mut out = Store::cached_dir_noting(
            &self.projects_dir(),
            &self.projects_cache,
            Project::from_doc,
            &self.projects_gen,
            true,
        );
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    pub fn project(&self, id: &str) -> Option<Project> {
        let path = self.projects_dir().join(format!("{id}.md"));
        let text = fs::read_to_string(path).ok()?;
        Some(Project::from_doc(&fm::parse(&text), id))
    }

    pub fn save_project(&self, p: &Project) -> std::io::Result<()> {
        self.same_workspace_as_parent("project", &p.id, &p.workspace, p.parent.as_deref())?;
        fs::create_dir_all(self.projects_dir())?;
        let path = self.projects_dir().join(format!("{}.md", p.id));
        write_atomic(&path, &p.render())?;
        self.wrote(path);
        Ok(())
    }

    // ---- machines ---------------------------------------------------------
    //
    // Which machines exist is durable and committed, one file each as a
    // project is. How they are *doing* is not: see `machines_live` further
    // down, and the note there on why the two halves are deliberately apart.

    pub fn machines_dir(&self) -> PathBuf {
        self.root.join("machines")
    }

    pub fn machine_path(&self, name: &str) -> PathBuf {
        self.machines_dir().join(format!("{name}.md"))
    }

    /// Every machine in the store, retired ones included, by name.
    ///
    /// Retired ones are here rather than filtered out because the only caller
    /// that wants them gone — the daemon, which will not dial a retired
    /// machine — can say so, and every caller that draws a list wants them:
    /// that is the whole reason retiring is not deleting.
    pub fn machines(&self) -> Vec<Machine> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(self.machines_dir()) else {
            return out;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let stem = path.file_stem().and_then(|x| x.to_str()).unwrap_or("").to_string();
            if let Ok(text) = fs::read_to_string(&path) {
                out.push(Machine::from_doc(&fm::parse(&text), &stem));
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn machine(&self, name: &str) -> Option<Machine> {
        let text = fs::read_to_string(self.machine_path(name)).ok()?;
        Some(Machine::from_doc(&fm::parse(&text), name))
    }

    pub fn save_machine(&self, m: &Machine) -> std::io::Result<()> {
        fs::create_dir_all(self.machines_dir())?;
        let path = self.machine_path(&m.name);
        write_atomic(&path, &m.render())?;
        self.wrote(path);
        Ok(())
    }

    // ---- the seat ----------------------------------------------------------
    //
    // The machine everything runs on, which has no record in `machines/`
    // because it is not an executor of itself — and everything there is
    // dialled by the daemon. `wsp-231`: it has one number, how many agents it
    // bears at once, and a file of its own to keep it in. Committed, like a
    // machine's, because it is a decision somebody made and not a reading.

    pub fn seat_path(&self) -> PathBuf {
        self.root.join("seat.md")
    }

    /// How many agents may be working on this seat at once. `None` is no
    /// number, read the way [`Machine::agents`] is: absent, empty, zero and
    /// unreadable all mean nobody has decided.
    pub fn seat_cap(&self) -> Option<usize> {
        let text = fs::read_to_string(self.seat_path()).ok()?;
        fm::parse(&text).opt("agents").and_then(|v| v.trim().parse().ok()).filter(|n| *n > 0)
    }

    /// Write the seat's cap, or take it off with `None`, keeping whatever
    /// else a hand put in the file.
    pub fn set_seat_cap(&self, n: Option<usize>) -> std::io::Result<()> {
        let path = self.seat_path();
        let mut doc = fs::read_to_string(&path).map(|t| fm::parse(&t)).unwrap_or_default();
        doc.fields.retain(|(k, _)| k != "agents");
        if let Some(n) = n {
            doc.set_str("agents", &n.to_string());
        }
        if doc.get("schema").is_none() {
            doc.set_str("schema", crate::model::SCHEMA);
        }
        write_atomic(&path, &fm::emit(&doc))?;
        self.wrote(path);
        Ok(())
    }

    /// `pickup.json`: what the daemon's pickup of planned lists has seen and
    /// done (`wsp-384`) — [`crate::pickup`] owns its shape.
    pub fn pickup(&self) -> Value {
        self.read_json("pickup.json")
    }

    pub fn update_pickup(&self, f: impl FnOnce(&mut serde_json::Map<String, Value>)) {
        self.update_json("pickup.json", f)
    }

    /// list -> what the run is holding back at the seat's cap, and since when:
    /// so `cycle.log` says each one once and not on every tick. `wsp-231`.
    pub fn capped(&self) -> BTreeMap<String, Value> {
        match self.read_json("capped.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    pub fn set_capped(&self, list: &str, value: Option<Value>) {
        self.update_json("capped.json", |m| match value {
            Some(v) => {
                m.insert(list.to_string(), v);
            }
            None => {
                m.remove(list);
            }
        });
    }

    /// member id or `row · leg` -> how many of its starts did not take, and
    /// when the last one failed: [`crate::starts`], `wsp-335`.
    pub fn starts(&self) -> BTreeMap<String, Value> {
        match self.read_json("starts.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    pub fn update_starts(&self, f: impl FnOnce(&mut serde_json::Map<String, Value>)) {
        self.update_json("starts.json", f);
    }

    // ---- worklists --------------------------------------------------------
    //
    // The fifth kind, on the `machines/` pattern and for the same reason: a
    // plan is durable and committed, one file each. Read through `cached_dir`
    // like `tasks/` and `projects/`, since `wsp-320`: this said a store holds
    // a handful of worklists read once at a barrier, and by 2026-10-31 it held
    // sixty (3.2 MB), read in full several times per scope by every attention
    // pass the daemon makes.

    pub fn worklists_dir(&self) -> PathBuf {
        self.root.join("worklists")
    }

    pub fn worklist_path(&self, id: &str) -> PathBuf {
        self.worklists_dir().join(format!("{id}.md"))
    }

    /// Every worklist in the store, by slug — `done` ones included, for the
    /// reason a retired machine is still a row: a worklist is a plan, and the
    /// history of a plan is the thing worth keeping about it.
    pub fn worklists(&self) -> Vec<Worklist> {
        WORKLIST_READS.with(|n| n.set(n.get() + 1));
        let mut out = Store::cached_dir_noting(
            &self.worklists_dir(),
            &self.worklists_cache,
            Worklist::from_doc,
            &self.worklists_gen,
            true,
        );
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// What `derive` makes of this store's lists — the engine's `Running` is the
    /// one asker — derived again only when a list file has moved since the last
    /// answer (`wsp-320`).
    ///
    /// The wake walk asks it once per seat, and each asking was every list
    /// copied out and re-read for an answer that had not changed. The reading
    /// of `worklists/` still happens — a `stat` per file, which is what notices
    /// a hand edit — and only the copying and deriving are saved. One memo: a
    /// second kind of answer replaces the first.
    pub fn derived_from_worklists<T: 'static>(&self, derive: impl Fn(&[Worklist]) -> T) -> std::rc::Rc<T> {
        let generation = self.generations().worklists;
        if let Some((g, r)) = &*self.running_memo.borrow() {
            if *g == generation {
                if let Ok(r) = r.clone().downcast::<T>() {
                    return r;
                }
            }
        }
        let r = std::rc::Rc::new(derive(&self.worklists()));
        *self.running_memo.borrow_mut() = Some((generation, r.clone()));
        r
    }

    /// Where every kind stands now. See [`Generations`].
    ///
    /// Inside [`Store::steady`] this is read once and then trusted until this
    /// process writes something, rather than walked again on every asking.
    pub fn generations(&self) -> Generations {
        if self.steady_depth.get() == 0 {
            return self.walk_generations();
        }
        let now = writes();
        if let Some((at, g)) = self.pinned.get() {
            if at == now {
                return g;
            }
        }
        let g = self.walk_generations();
        self.pinned.set(Some((now, g)));
        g
    }

    /// Run `f` as one pass over a store held still: the store is walked once
    /// for the whole of it, and again only after a write of this thread's
    /// own, rather than once per reading (`wsp-320`).
    ///
    /// **What it gives up, and why that is the right trade for a pass.** A file
    /// another process writes during `f` is seen by the next pass instead of
    /// the rest of this one. A pass was never a transaction anyway — it reads
    /// the store a piece at a time — and the daemon's attention pass asks for
    /// the tasks once per seat: forty-three `stat` walks of 1800 files a minute
    /// was most of what an idle daemon still cost once the parsing was cached.
    /// This thread's own writes are noticed at once, because every one of
    /// them goes through `replace` or [`Store::wrote`].
    pub fn steady<T>(&self, f: impl FnOnce() -> T) -> T {
        self.steady_depth.set(self.steady_depth.get() + 1);
        let out = f();
        self.steady_depth.set(self.steady_depth.get() - 1);
        if self.steady_depth.get() == 0 {
            self.pinned.set(None);
        }
        out
    }

    fn walk_generations(&self) -> Generations {
        Store::cached_dir_noting(&self.tasks_dir(), &self.tasks_cache, Task::from_doc, &self.tasks_gen, false);
        Store::cached_dir_noting(
            &self.projects_dir(),
            &self.projects_cache,
            Project::from_doc,
            &self.projects_gen,
            false,
        );
        Store::cached_dir_noting(
            &self.worklists_dir(),
            &self.worklists_cache,
            Worklist::from_doc,
            &self.worklists_gen,
            false,
        );
        Generations {
            tasks: self.tasks_gen.get(),
            projects: self.projects_gen.get(),
            worklists: self.worklists_gen.get(),
            state: self.state_stamps(),
        }
    }

    /// The JSON files of the state directory and of the store's root
    /// (`ids.json`, which says what was renumbered into what), and the records
    /// in `machines/`, by path and stamp, folded into one number. The logs and spools beside them are not
    /// JSON and not in it: nothing derived reads them.
    fn state_stamps(&self) -> u64 {
        let machines = self.machines_dir();
        let mut stamps: Vec<(PathBuf, Stamp)> = [&self.state, &self.root, &machines]
            .into_iter()
            .filter_map(|d| fs::read_dir(d).ok())
            .flat_map(|entries| entries.flatten())
            .filter(|e| match e.path().extension().and_then(|x| x.to_str()) {
                Some("json") => true,
                // `machines/` has no cache of its own to keep a generation, so
                // its records are stamped here with the rest.
                Some("md") => e.path().parent() == Some(machines.as_path()),
                _ => false,
            })
            .filter_map(|e| Some((e.path(), e.metadata().ok().as_ref().and_then(stamp_of)?)))
            .collect();
        stamps.sort();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |v: u64| h = (h ^ v).wrapping_mul(0x0100_0000_01b3);
        for (name, (mtime, len)) in stamps {
            for b in name.as_os_str().as_encoded_bytes() {
                mix(*b as u64);
            }
            mix(mtime as u64);
            mix((mtime >> 64) as u64);
            mix(len);
        }
        h
    }

    /// A derived reading, remembered under `name` until [`Generations`] moves.
    ///
    /// **For a reading that reads the store and its state and nothing else** —
    /// no clock, no backend, no git, no environment. That is the caller's
    /// promise, and the reason the key is every kind at once rather than the
    /// kinds this reading happens to touch today: a memo keyed on its inputs
    /// goes stale the day one more is read, and keyed on all of them it is only
    /// ever recomputed too often. A write the reading itself makes moves the
    /// generations too, so the next asking derives afresh.
    pub fn remembered<T: 'static>(&self, name: &'static str, derive: impl FnOnce() -> T) -> std::rc::Rc<T> {
        let now = self.generations();
        if let Some((at, v)) = self.memos.borrow().get(name) {
            if *at == now {
                if let Ok(v) = v.clone().downcast::<T>() {
                    return v;
                }
            }
        }
        let v = std::rc::Rc::new(derive());
        // Stamped with what was true *before* deriving, so a reading that
        // raced a write is derived again rather than kept.
        self.memos.borrow_mut().insert(name, (now, v.clone()));
        v
    }

    pub fn worklist(&self, id: &str) -> Option<Worklist> {
        let text = fs::read_to_string(self.worklist_path(id)).ok()?;
        Some(Worklist::from_doc(&fm::parse(&text), id))
    }

    pub fn save_worklist(&self, w: &Worklist) -> std::io::Result<()> {
        fs::create_dir_all(self.worklists_dir())?;
        let path = self.worklist_path(&w.id);
        write_atomic(&path, &w.render())?;
        self.wrote(path);
        // A list going done or parked, or a verdict passing a barrier, is the
        // moment what was asked about it stops mattering (`wsp-308`).
        crate::lapse::list_moved(self, w);
        Ok(())
    }

    /// Whether a name is already spoken for as a **scope** — the key space a
    /// worklist slug and a project id share.
    ///
    /// They share one because `governors.json` is keyed on the scope and a
    /// running worklist takes a seat of its own: routing asks the worklist
    /// first, then the project. Two things answering to one key would send a
    /// hand raised at 3am to whichever the map happened to hold.
    ///
    /// The project half is checked **by id**, and that is the correction the
    /// design needed. [`Store::code_taken`] compares against project *codes*,
    /// and [`Project::code`] falls back to the id only where no code is set —
    /// so a project with an explicit code would have let a slug collide with
    /// its id and pass. Both are asked here: the id because that is the
    /// routing key, and `code_taken` because a slug that is some project's
    /// code, or a prefix ids have already been handed out under, is a name
    /// that means something else to everyone reading it.
    ///
    /// Occupancy only. That a name is *shaped* like a scope is the caller's —
    /// `project add` slugifies what it is given, and a worklist has to be
    /// created the same way, because a key space where one side can name
    /// something the other cannot is not one key space.
    ///
    /// `excluding` is the scope keeping its own name: a rename to what it is
    /// already called is not a collision.
    pub fn scope_taken(&self, scope: &str, excluding: Option<&str>) -> Option<String> {
        if Some(scope) == excluding {
            return None;
        }
        if crate::governors::is_primary(scope) {
            return Some("the primary interface's seat is keyed on it".into());
        }
        if crate::governors::is_primary_key(scope) {
            return Some("`primary:<user>` names a user's primary and is reserved".into());
        }
        if self.worklist(scope).is_some() {
            return Some(format!("worklist `{scope}` uses it"));
        }
        if self.projects().iter().any(|p| p.id == scope) {
            return Some(format!("project `{scope}` uses it"));
        }
        self.code_taken(scope, excluding)
    }

    // ---- tasks ----------------------------------------------------------

    /// Every task in the store, by id. Re-reads only what has changed since
    /// the last call — see [`Store::cached_dir`], which is where the whole
    /// argument for that lives.
    pub fn tasks(&self) -> Vec<Task> {
        let mut out =
            Store::cached_dir_noting(&self.tasks_dir(), &self.tasks_cache, Task::from_doc, &self.tasks_gen, true);
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// [`Store::tasks`], shared: the same list, by id, handed out again without
    /// a copy for as long as no task file has moved (`wsp-320`).
    ///
    /// Every task is still `stat`ed on every call — that is what notices a hand
    /// edit — but the 16 MB of parsed records is copied out once per change,
    /// not once per reader. The daemon's passes ask for the tasks a dozen times
    /// a minute each, and before this every asking was a full copy.
    pub fn tasks_shared(&self) -> std::rc::Rc<Vec<Task>> {
        let generation = self.generations().tasks;
        if let Some((g, t)) = &*self.tasks_memo.borrow() {
            if *g == generation {
                return t.clone();
            }
        }
        let t = std::rc::Rc::new(self.tasks());
        *self.tasks_memo.borrow_mut() = Some((generation, t.clone()));
        t
    }

    // ---- the persisted task index (`wsp-320`, leg 3) ----------------------
    //
    // What a one-shot command reads instead of opening every task: a file per
    // machine, `$WSP_STATE/index/tasks.json`, holding each task file's stamp
    // and its [`TaskHead`]. It is never the truth and never trusted unchecked:
    // every reading `stat`s every task file, answers the ones whose stamp
    // matches from the index, and opens only the rest — so a hand edit, a
    // `git checkout` or another machine's sync is read exactly as it would be
    // without an index, and a missing, partial or foreign index costs one
    // cold reading and is written again. A `wsp` built from other code
    // ignores an index it did not write (the build stamp is in it), because
    // what a head holds is whatever *its* `Task::from_doc` made of the file.

    fn heads_path(&self) -> PathBuf {
        self.state.join("index").join("tasks.json")
    }

    fn heads_key() -> String {
        format!("{INDEX_SCHEMA}:{}", BUILD_STAMP.get().map(|f| f()).unwrap_or_default())
    }

    fn load_heads(&self) -> BTreeMap<String, (Stamp, TaskHead)> {
        let Ok(text) = fs::read_to_string(self.heads_path()) else { return BTreeMap::new() };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return BTreeMap::new() };
        let ours = v.get("key").and_then(Value::as_str) == Some(Store::heads_key().as_str())
            && v.get("dir").and_then(Value::as_str) == Some(self.tasks_dir().display().to_string().as_str());
        if !ours {
            return BTreeMap::new();
        }
        let Some(rows) = v.get("rows").and_then(Value::as_object) else { return BTreeMap::new() };
        rows.iter()
            .filter_map(|(name, row)| {
                let mtime: u128 = row.get("mtime")?.as_str()?.parse().ok()?;
                let len = row.get("len")?.as_u64()?;
                Some((name.clone(), ((mtime, len), TaskHead::from_json(row.get("head")?)?)))
            })
            .collect()
    }

    fn save_heads(&self, index: &BTreeMap<String, (Stamp, TaskHead)>) {
        let rows: serde_json::Map<String, Value> = index
            .iter()
            .map(|(name, ((mtime, len), head))| {
                (name.clone(), json!({ "mtime": mtime.to_string(), "len": len, "head": head.to_json() }))
            })
            .collect();
        let doc = json!({ "key": Store::heads_key(), "dir": self.tasks_dir().display().to_string(), "rows": rows });
        // Unsynced: it is a cache, and one lost to a power cut is rebuilt by
        // the next reading.
        let _ = write_atomic_unsynced(&self.heads_path(), &serde_json::to_string(&doc).unwrap_or_default());
    }

    /// Every task's [`TaskHead`], by id, without opening a task file that has
    /// not moved since the index last saw it. See the section above.
    ///
    /// A file that cannot be `stat`ed is read and not indexed, the rule
    /// [`Store::cached_dir`] keeps. A file parsed here also lands in the
    /// in-process cache, so a later [`Store::tasks`] does not read it twice.
    pub fn task_heads(&self) -> Vec<TaskHead> {
        self.heads_by_path().into_iter().map(|(_, h)| h).collect()
    }

    /// Every task, read from the index — except those whose body has one of
    /// `sections`, which are read in full.
    ///
    /// **For a reader whose only use of a body is those sections** — `Here`
    /// reads a verifier's seat off `## Verification` and nothing else. Every
    /// other task comes back [`TaskHead::bodiless`], so this is only right for
    /// a reader that has been checked to read nothing more; the list of names
    /// at the call is that check, written down.
    pub fn tasks_with_sections(&self, sections: &[&str]) -> Vec<Task> {
        self.tasks_read_where(|h| sections.iter().any(|s| h.has_section(s)))
    }

    /// Every task: read in full where `full` says so of its head, and
    /// [`TaskHead::bodiless`] everywhere else. The general form of
    /// [`Store::tasks_with_sections`], under the same rule: the predicate is
    /// the caller's written-down claim about which bodies it reads.
    pub fn tasks_read_where(&self, full: impl Fn(&TaskHead) -> bool) -> Vec<Task> {
        self.heads_by_path()
            .into_iter()
            .map(|(path, h)| match full(&h) {
                true => self.task_at(&path).unwrap_or_else(|| h.bodiless()),
                false => h.bodiless(),
            })
            .collect()
    }

    /// One task file, through the in-process cache.
    fn task_at(&self, path: &Path) -> Option<Task> {
        let stamp = fs::metadata(path).ok().as_ref().and_then(stamp_of);
        if let Some(st) = stamp {
            if let Some((was, t)) = self.tasks_cache.borrow().get(path) {
                if *was == st {
                    return Some(t.clone());
                }
            }
        }
        let text = fs::read_to_string(path).ok()?;
        let stem = path.file_stem().and_then(|x| x.to_str()).unwrap_or("").to_string();
        let t = Task::from_doc(&fm::parse(&text), &stem);
        if let Some(st) = stamp {
            self.tasks_cache.borrow_mut().insert(path.to_path_buf(), (st, t.clone()));
            self.tasks_gen.set(self.tasks_gen.get() + 1);
        }
        Some(t)
    }

    /// [`Store::task_heads`], with the file each came from, by id.
    fn heads_by_path(&self) -> Vec<(PathBuf, TaskHead)> {
        let mut held = self.heads_index.borrow_mut();
        let index = held.get_or_insert_with(|| self.load_heads());
        let mut out = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut moved = false;
        if let Ok(entries) = fs::read_dir(self.tasks_dir()) {
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) != Some("md") {
                    continue;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                let stamp = e.metadata().ok().as_ref().and_then(stamp_of);
                if let (Some(stamp), Some((was, head))) = (stamp, index.get(&name)) {
                    if *was == stamp {
                        out.push((path.clone(), head.clone()));
                        seen.insert(name);
                        continue;
                    }
                }
                let cached = stamp.and_then(|st| {
                    self.tasks_cache.borrow().get(&path).filter(|(was, _)| *was == st).map(|(_, t)| TaskHead::of(t))
                });
                let head = match cached {
                    Some(h) => h,
                    None => {
                        let Ok(text) = fs::read_to_string(&path) else { continue };
                        let stem = path.file_stem().and_then(|x| x.to_str()).unwrap_or("").to_string();
                        let task = Task::from_doc(&fm::parse(&text), &stem);
                        let head = TaskHead::of(&task);
                        if let Some(st) = stamp {
                            self.tasks_cache.borrow_mut().insert(path.clone(), (st, task));
                            self.tasks_gen.set(self.tasks_gen.get() + 1);
                        }
                        head
                    }
                };
                match stamp {
                    Some(st) => {
                        index.insert(name.clone(), (st, head.clone()));
                        moved = true;
                    }
                    None => {
                        moved |= index.remove(&name).is_some();
                    }
                }
                seen.insert(name);
                out.push((path, head));
            }
        }
        let before = index.len();
        index.retain(|name, _| seen.contains(name));
        moved |= index.len() != before;
        if moved {
            self.save_heads(index);
        }
        out.sort_by(|a, b| a.1.id.cmp(&b.1.id));
        out
    }

    /// One task, by id, through the in-process cache: `stat`ed, and read and
    /// parsed only when its file has moved since this process last parsed it
    /// (`wsp-763`). The daemon's `spend` reading asks for every row written in
    /// the week, every minute, and each asking was a fresh read of the file.
    pub fn task(&self, id: &str) -> Option<Task> {
        self.task_at(&self.task_path(id))
    }

    /// The user `row` is allocated to (`wsp allocate`, wsp-414): its own `for:`,
    /// else the `for:` of a list that holds it and has not finished, else
    /// `None`. The one reading of it — `cmd_allocate::allocated_to` is this —
    /// here so the escalation chain (`message::escalate`, wsp-418) can ask it.
    pub fn allocated_to(&self, row: &str) -> Option<String> {
        if let Some(t) = self.task(row) {
            if t.for_user.is_some() {
                return t.for_user;
            }
        }
        self.allocations().of_row(row, None)
    }

    /// Every row's allocation by a list, read once (`wsp-768`): the daemon's
    /// attention tick asks [`Store::allocated_to`] of every task, twice, and
    /// each asking cloned every worklist. A loop takes this once and asks
    /// [`Allocations::of`] per task.
    pub fn allocations(&self) -> Allocations {
        Allocations::from_lists(&self.worklists())
    }

    pub fn task_path(&self, id: &str) -> PathBuf {
        self.tasks_dir().join(format!("{id}.md"))
    }

    /// The task an id **written down earlier** names, following a renumbering.
    ///
    /// The middle rung between [`Store::task`] and [`Store::resolve_task`], and
    /// it exists because the two ends are both wrong for an id a machine
    /// recorded. `task` is the raw path read and a renumbered task is not at
    /// the path its old id names, so it answers `None` for work that is plainly
    /// there. `resolve_task` answers, but it also falls through to bare
    /// suffixes and to title substrings — guessing, which is right for an id a
    /// person typed and wrong for one wsp wrote itself, where the only
    /// ambiguity possible is the one a renumbering introduced. Guessing there
    /// resumes, or waits on, work nobody named.
    ///
    /// One hop is the whole lookup: [`Store::rename_tasks`] collapses chains as
    /// it writes them, so no entry in the map points at an id that was itself
    /// renamed, and a lookup can never land on a name that has moved on again.
    ///
    /// The map is a parameter rather than read here because the callers that
    /// matter are loops — every member of a group, every row of a census — and
    /// `renamed_ids` is a file read. A caller with one id to check passes
    /// `&self.renamed_ids()` and pays it once.
    ///
    /// # Why this is a method and not a line at each call site
    ///
    /// It is the same enumeration `record_dirs` and `state_files_with_ids`
    /// exist for, one storey lower still: **a raw path read standing in for the
    /// resolving one**, found three times in two days and never by the person
    /// it happened to, because each site fails by *discarding* rather than by
    /// complaining. `worklist::member` read a renumbered member as
    /// `Settlement::Gone` — which is settled — and opened a barrier on work
    /// still on its branch; `Repos::branches` got it right and is the model;
    /// `cmd_resume::stale` read one as `Stale::Forgotten` and took it off the
    /// list a restart offers back. A shorter list is not an error message.
    pub fn task_now(&self, renamed: &BTreeMap<String, String>, id: &str) -> Option<Task> {
        self.task(id).or_else(|| renamed.get(id).and_then(|now| self.task(now)))
    }

    /// Resolve a user-typed id: exact, then a retired id, then bare suffix
    /// (`003`), then unique case-insensitive title substring — and, when the
    /// live store has nothing at all, the archive.
    ///
    /// The retired-id step is what keeps three days of git history, every
    /// agent's notes and Ed's own memory working after the renumbering. See
    /// [`Store::renamed_ids`].
    ///
    /// The archive step is the same obligation one storey down, and it is last
    /// on purpose: a live task always wins, so nothing that resolves today
    /// starts resolving to something else. It answers with
    /// [`Found::Archived`] rather than [`Found::One`] — see that variant for
    /// why the difference is load-bearing rather than presentational. What it
    /// buys is that every caller stops saying `no such task` about a file
    /// sitting on disk without any of them being edited: measured on the store
    /// on 2026-08-20, `render-026`'s prose cites `render-018` and `render-009`
    /// cites `audio-001`, both archived, and following either reference got
    /// `no such task` with no sweep and no accident involved.
    pub fn resolve_task(&self, needle: &str) -> Found {
        if let Some(t) = self.task(needle) {
            return Found::One(Box::new(t));
        }
        if let Some(now) = self.renamed_ids().get(needle) {
            if let Some(t) = self.task(now) {
                return Found::One(Box::new(t));
            }
        }
        // Shared, not copied (wsp-741): a miss used to clone all ~3200 parsed
        // tasks (~90 ms) to read their ids and titles, and the daemon missed
        // once per pane that was no task's.
        let all = self.tasks_shared();
        let open: Vec<&Task> = all.iter().filter(|t| t.status().is_open()).collect();

        // A suffix must land on a `-` boundary. Without that `022` also
        // matched `wsp-1022`, and — worse under the new scheme — `rob` matched
        // every id in a project whose code ended in those letters.
        let by_suffix: Vec<Task> = open
            .iter()
            .filter(|t| t.id == needle || t.id.strip_suffix(needle).is_some_and(|h| h.ends_with('-')))
            .map(|t| (*t).clone())
            .collect();
        match by_suffix.len() {
            1 => return Found::One(Box::new(by_suffix.into_iter().next().expect("just checked"))),
            0 => {}
            _ => return Found::Ambiguous(by_suffix),
        }

        // **A whole id that names an archived task is that task**, before any
        // title that happens to mention it. `wsp-188` archived the Verify rows
        // and `wsp show wsp-174` printed wsp-176 — whose title is about "ending
        // wsp-174" — so every log and handover citing the old id was pointed at
        // the row that discussed it. Asked only of a needle shaped like an id,
        // so a title search does not read the archive on the way.
        if looks_like_id(needle) {
            if let Some((t, path)) = self.archived_task(needle) {
                return Found::Archived(Box::new(t), path);
            }
        }

        let lower = needle.to_ascii_lowercase();
        let by_title: Vec<Task> = open
            .iter()
            .filter(|t| t.title.to_ascii_lowercase().contains(&lower))
            .map(|t| (*t).clone())
            .collect();
        match by_title.len() {
            1 => Found::One(Box::new(by_title.into_iter().next().expect("just checked"))),
            0 => match self.archived_task(needle) {
                Some((t, path)) => Found::Archived(Box::new(t), path),
                None => Found::Nothing,
            },
            _ => Found::Ambiguous(by_title),
        }
    }

}

/// `<code>-<digits>`: the shape every id has had, the dated `t-YYMMDD-NNN`
/// included, and one a phrase from a title almost never has.
fn looks_like_id(needle: &str) -> bool {
    needle.rsplit_once('-').is_some_and(|(code, n)| {
        !code.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && !code.contains(' ')
    })
}

/// `<a>-<n>-<m>` with `n` and `m` all digits: piece `m` of row `<a>-<n>`.
///
/// Shape only. Whether the row exists, and whether it has that piece, is the
/// resolver's. What keeps the shape unambiguous is [`piece_reading`]: no
/// project id or code ends in `-<digits>`, so the row half never reads as a
/// piece.
pub fn split_piece_id(id: &str) -> Option<(&str, u32)> {
    let (row, m) = id.rsplit_once('-')?;
    if m.is_empty() || !m.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (code, n) = row.rsplit_once('-')?;
    if code.is_empty() || n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((row, m.parse().ok()?))
}

/// Why a project slug or code may not end in `-<digits>`, or `None` if it does not.
///
/// `foo-2` as a slug would number its tasks `foo-2-001`, and a piece id would
/// read that as piece 1 of row `foo-2`.
pub fn piece_reading(name: &str) -> Option<String> {
    let ends = name.rsplit_once('-').is_some_and(|(head, n)| {
        !head.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
    });
    ends.then(|| {
        format!("`{name}` ends in `-<digits>`, and a piece id (`<row>-<n>`) would read it as a row")
    })
}

/// One line per project whose id or code ends in `-<digits>`, for `wsp doctor`.
pub fn piece_ambiguous_projects(projects: &[Project]) -> Vec<String> {
    let mut out = Vec::new();
    for p in projects {
        if let Some(why) = piece_reading(&p.id) {
            out.push(format!("project {}: id {why}", p.id));
        }
        if let Some(why) = piece_reading(p.code()) {
            if p.code() != p.id {
                out.push(format!("project {}: code {why}", p.id));
            }
        }
    }
    out
}

impl Store {
    /// The task a needle names, or the message saying why it named none.
    ///
    /// What every command a person types at should use. The `Err` is a ready
    /// sentence, so a caller cannot accidentally flatten "names two tasks, here
    /// they are" back into "no such task" — which is what the store told Ed
    /// when he typed `022`, and is why he read the wrong one.
    pub fn task_or_why(&self, needle: &str) -> Result<Task, String> {
        match self.resolve_task(needle) {
            Found::One(t) => Ok(*t),
            other => Err(other.why(needle).unwrap_or_default()),
        }
    }

    /// [`Store::resolve_task`] for the callers that only want the task, with
    /// an ambiguous match reading as no match.
    ///
    /// Prefer `task_or_why` in anything a person types at: this drops the one
    /// piece of information they need to type something better.
    pub fn find_task(&self, needle: &str) -> Option<Task> {
        match self.resolve_task(needle) {
            Found::One(t) => Some(*t),
            _ => None,
        }
    }

    /// The workspace the record `id` lives in, or `None` where nothing is
    /// called that: a row, a list, a project, or a piece of a row (`<row>-<n>`),
    /// which lives where its row does (wsp-169). A record with no `workspace:`
    /// is `Private`.
    ///
    /// What the sync worker and publish ask to decide where a record goes, and
    /// what the guards ask before they let one write touch another's.
    pub fn workspace_of(&self, id: &str) -> Option<WorkspaceId> {
        if let Some(t) = self.task(id) {
            return Some(t.workspace);
        }
        if let Some(w) = self.worklist(id) {
            return Some(w.workspace);
        }
        if let Some(p) = self.project(id) {
            return Some(p.workspace);
        }
        let (row, _) = split_piece_id(id)?;
        self.task(row).map(|t| t.workspace)
    }

    /// Refuses a record that names a parent living in another workspace: a
    /// sub-task, a leg and a piece live in their parent's, so a save that says
    /// otherwise names both and writes nothing. No such parent is no refusal;
    /// that is the parent's absence, which other checks own.
    fn same_workspace_as_parent(&self, what: &str, id: &str, own: &WorkspaceId, parent: Option<&str>) -> std::io::Result<()> {
        let Some(parent) = parent.filter(|p| !p.is_empty()) else {
            return Ok(());
        };
        let theirs = match what {
            "project" => self.project(parent).map(|p| p.workspace),
            _ => self.task(parent).map(|p| p.workspace),
        };
        match theirs {
            Some(theirs) if theirs != *own => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{what} {id} is in workspace {own} but its parent {parent} is in {theirs}: \
                     a sub-task, a leg and a piece live in their parent's workspace"
                ),
            )),
            _ => Ok(()),
        }
    }

    pub fn save_task(&self, t: &Task) -> std::io::Result<()> {
        self.same_workspace_as_parent("task", &t.id, &t.workspace, t.parent.as_deref())?;
        // A piece id (`<row>-<n>`) names its row, which it lives with.
        if self.task(&t.id).is_none() {
            self.same_workspace_as_parent("task", &t.id, &t.workspace, split_piece_id(&t.id).map(|(row, _)| row))?;
        }
        fs::create_dir_all(self.tasks_dir())?;
        let path = self.task_path(&t.id);
        // Read before the write, and only for a status that finishes the row:
        // this is the write every `wsp note` makes too, and what stale asks
        // close on is a row *entering* review, done or parked (`wsp-308`) —
        // so a reopen, which writes no such status, closes and reopens nothing.
        let entering = crate::lapse::finishes(t.status())
            && self.task(&t.id).map(|was| was.status() != t.status()).unwrap_or(true);
        write_atomic(&path, &t.render())?;
        self.wrote(path);
        if entering {
            crate::lapse::row_moved(self, &t.id, &format!("row went to {}", t.status().as_str()));
        }
        Ok(())
    }

    // ---- renaming, and the ids that were left behind ----------------------
    //
    // An id must never change. Two things break that rule on purpose, and both
    // pay for it here: the migration off dated ids, and a task leaving the
    // inbox for a project whose space it must join.
    //
    // What makes it payable is that the old id keeps resolving for ever.
    // `ids.json` is the record of what became what, it is committed with the
    // store, and `resolve_task` reads it before it gives up. So three days of
    // git history, every note an agent wrote and whatever a person still has in
    // their head go on working — which is also the thing that closes the
    // disagreement Ed accepted when he chose to leave git history unrewritten.

    pub fn ids_path(&self) -> PathBuf {
        self.root.join("ids.json")
    }

    /// Retired id -> the id it became. Never has an entry whose value is itself
    /// a key: see [`Store::rename_tasks`] for why chains are collapsed.
    pub fn renamed_ids(&self) -> BTreeMap<String, String> {
        // Memoised on the file's stamp: a caller per member of every list read it
        // again each time (wsp-741). A missing file is a stamp of `None`.
        let stamp = fs::metadata(self.ids_path()).ok().as_ref().and_then(stamp_of);
        if let Some((was, m)) = &*self.renamed_memo.borrow() {
            if *was == stamp && stamp.is_some() {
                return (**m).clone();
            }
        }
        let Ok(text) = fs::read_to_string(self.ids_path()) else {
            return BTreeMap::new();
        };
        let map: BTreeMap<String, String> = match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(m)) => m
                .into_iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                .collect(),
            _ => BTreeMap::new(),
        };
        *self.renamed_memo.borrow_mut() = Some((stamp, std::rc::Rc::new(map.clone())));
        map
    }

    /// Every id the row now called `id` has answered to: `id` first, then each
    /// retired one that [`Store::renamed_ids`] points at it. For what is named
    /// by an id and left behind by a rename: a tree's directory, a record filed
    /// under the id's name. A retired id that a task is filed under again is
    /// left out, since what is under that name may be the other task's.
    pub fn ids_had(&self, id: &str) -> Vec<String> {
        let retired = self.renamed_ids().into_iter().filter(|(old, now)| now == id && self.task(old).is_none()).map(|(old, _)| old);
        std::iter::once(id.to_string()).chain(retired).collect()
    }

    /// Rename tasks wholesale, rewriting every reference to them in one pass.
    ///
    /// One pass rather than one per task, because the alternative is
    /// quadratic: 267 renamings over a 300-file store is 80,000 file reads to
    /// do what a single walk does once.
    ///
    /// Substitution is by token, not by text search. Every maximal run of
    /// `[A-Za-z0-9_-]` is looked up whole, so `wspt-260815-005` is one token
    /// that matches nothing rather than a hit inside a longer word — the same
    /// boundary rule the prose scanner in `cmd_brief` already had to learn —
    /// and no rewritten id can be rewritten again by a later entry in the same
    /// map.
    ///
    /// Returns what it rewrote: (files touched, references rewritten).
    pub fn rename_tasks(&self, map: &BTreeMap<String, String>) -> std::io::Result<(usize, usize)> {
        if map.is_empty() {
            return Ok((0, 0));
        }
        let mut files = 0usize;
        let mut refs = 0usize;

        // The record of what became what goes down before any file moves: a
        // reader (`resolve_task`, another process's `wsp show <old>`) finds
        // the old file until it moves and the new one through `ids.json`
        // after, never neither. Written last, as it was, a reader between a
        // file's move and the end of the walk below found no task by either
        // id. A move that fails puts the record back as it was.
        let ids_before = fs::read(self.ids_path()).ok();
        self.record_renamed(map)?;

        // The task files themselves move next, so that nothing below is
        // reading a path that is about to stop existing. `id:` inside the file
        // is rewritten by the same substitution as everything else.
        let moved = (|| -> std::io::Result<()> {
        for (from, to) in map {
            let (a, b) = (self.task_path(from), self.task_path(to));
            if a.exists() {
                // An *empty* file at the destination is a reservation that
                // `alloc_task_id` has already won with O_EXCL, and renaming
                // onto it is how the reservation gets filled. Anything with
                // content in it is a real task and a real collision.
                if b.exists() && fs::metadata(&b).map(|m| m.len() > 0).unwrap_or(true) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        format!("{from} cannot become {to}: {to} already exists"),
                    ));
                }
                fs::rename(&a, &b)?;
                self.wrote(a);
                self.wrote(b);
            }
        }
        Ok(())
        })();
        if let Err(e) = moved {
            match &ids_before {
                Some(bytes) => {
                    let _ = fs::write(self.ids_path(), bytes);
                }
                None => {
                    let _ = fs::remove_file(self.ids_path());
                }
            }
            return Err(e);
        }
        // The archive holds ids in the same space and is cited by live prose,
        // so it moves too. A `~2` suffix marks a record filed beside an earlier
        // one of the same name and has to survive the move intact.
        if let Ok(months) = fs::read_dir(self.archive_dir()) {
            for m in months.flatten() {
                let Ok(entries) = fs::read_dir(m.path()) else { continue };
                for e in entries.flatten() {
                    let path = e.path();
                    let Some(stem) = path.file_stem().and_then(|x| x.to_str()) else { continue };
                    let (id, tail) = match stem.split_once('~') {
                        Some((id, n)) => (id, format!("~{n}")),
                        None => (stem, String::new()),
                    };
                    if let Some(to) = map.get(id) {
                        let dest = m.path().join(format!("{to}{tail}.md"));
                        fs::rename(&path, &dest)?;
                        self.wrote(path);
                        self.wrote(dest);
                    }
                }
            }
        }

        // Now the references, in everything that can hold one.
        let mut targets: Vec<PathBuf> = Vec::new();
        let collect = |dir: PathBuf, out: &mut Vec<PathBuf>| {
            if let Ok(entries) = fs::read_dir(dir) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.extension().and_then(|x| x.to_str()) == Some("md") {
                        out.push(p);
                    }
                }
            }
        };
        // Every record directory, from the one place that knows them all —
        // see [`Store::record_dirs`]. Written against a hand-kept list, this
        // rewrote tasks, projects and the archive and left `worklists/` alone,
        // which is how a running list came to name a member by an id nothing
        // answered to and open its barrier on it.
        for dir in self.record_dirs() {
            collect(dir, &mut targets);
        }
        for path in targets {
            let Ok(text) = fs::read_to_string(&path) else { continue };
            let (out, n) = substitute_tokens(&text, map);
            if n > 0 {
                write_atomic(&path, &out)?;
                self.wrote(path);
                files += 1;
                refs += n;
            }
        }

        // The moved files now say their new ids inside.
        #[cfg(test)]
        AFTER_MOVE.with(|h| {
            if let Some(f) = h.borrow().as_ref() {
                f(self)
            }
        });

        // Ephemeral state keys tasks by id too — a claim, a binding, a raised
        // hand, a message, the event log. It is not committed, so it is
        // rewritten under the same lock everything else takes rather than with
        // the store. Rewriting the raw text is sound here precisely because an
        // id can hold no JSON metacharacter: there is nothing to escape and
        // nothing to reparse. It is also why every id that is *not* a task id
        // must be unable to look like one — see `crate::message::new_id`.
        //
        // The list is [`Store::state_files_with_ids`] and not written out here,
        // for the reason [`Store::record_dirs`] exists: this is the same
        // hand-kept list one storey down, and the failure it produces is the
        // same one — a record kind added, the walk not told, and an id nothing
        // answers to left sitting in a file somebody reads.
        self.locked(|| {
            for name in Store::state_files_with_ids() {
                let path = self.state_file(name);
                let Ok(text) = fs::read_to_string(&path) else { continue };
                let (out, n) = substitute_tokens(&text, map);
                if n > 0 {
                    let _ = write_atomic(&path, &out);
                    files += 1;
                    refs += n;
                }
            }
        });

        Ok((files, refs))
    }

    /// `map` added to `ids.json`, the record of what became what. Chains are
    /// collapsed as they are added: if `inbox-003` already pointed at
    /// `data-014` and `data-014` is now becoming something else, `inbox-003`
    /// is repointed at the end of the chain rather than at a link in it, so a
    /// lookup stays one step and can never land on an id that no longer exists.
    fn record_renamed(&self, map: &BTreeMap<String, String>) -> std::io::Result<()> {
        let mut ids = self.renamed_ids();
        for (_, v) in ids.iter_mut() {
            if let Some(end) = map.get(v.as_str()) {
                *v = end.clone();
            }
        }
        for (from, to) in map {
            ids.insert(from.clone(), to.clone());
        }
        ids.retain(|k, v| k != v);
        let json = Value::Object(
            ids.into_iter().map(|(k, v)| (k, Value::String(v))).collect(),
        );
        write_atomic(&self.ids_path(), &serde_json::to_string_pretty(&json).unwrap_or_default())?;
        self.wrote(self.ids_path());
        Ok(())
    }

    /// Renumber `map` and file what it renamed in `workspace` (wsp-185, the
    /// last step of `wsp publish`): [`Store::rename_tasks`], then `workspace:`
    /// stamped on every row the map made, and on each list in `lists`.
    ///
    /// Parents first. `save_task` refuses a child whose parent is in another
    /// workspace, so a sub-task or a piece is stamped only after its row; the
    /// order is by depth, a piece counting as a child of its row.
    pub fn renumber_into(&self, map: &BTreeMap<String, String>, workspace: &WorkspaceId, lists: &[String]) -> std::io::Result<(usize, usize)> {
        let done = self.rename_tasks(map)?;
        let mut made: Vec<Task> = map.values().filter_map(|id| self.task(id)).collect();
        let depth = |t: &Task| {
            let (mut d, mut at) = (0usize, t.clone());
            while d < 64 {
                let up = at.parent.clone().filter(|p| !p.is_empty()).or_else(|| split_piece_id(&at.id).map(|(r, _)| r.to_string()));
                match up.and_then(|p| self.task(&p)) {
                    Some(p) => {
                        d += 1;
                        at = p;
                    }
                    None => break,
                }
            }
            d
        };
        made.sort_by_key(|t| (depth(t), t.id.clone()));
        for mut t in made {
            t.workspace = workspace.clone();
            self.save_task(&t)?;
        }
        for id in lists {
            if let Some(mut w) = self.worklist(id) {
                w.workspace = workspace.clone();
                self.save_worklist(&w)?;
            }
        }
        Ok(done)
    }

    /// Whether a code is already spoken for — by a project, by the inbox, or by
    /// ids that have already been handed out under it.
    ///
    /// The last clause is the one that matters and the one that is easy to miss.
    /// A code freed by a project being renamed is *not* free: the tasks it
    /// numbered still exist and still answer to it, so handing it to a second
    /// project would put two tasks under one name, which is the exact failure
    /// the archive already carries scars from.
    pub fn code_taken(&self, code: &str, excluding: Option<&str>) -> Option<String> {
        if code == INBOX_CODE {
            return Some("the inbox numbers under it".into());
        }
        for p in self.projects() {
            if Some(p.id.as_str()) == excluding {
                continue;
            }
            if p.code() == code {
                return Some(format!("project `{}` uses it", p.id));
            }
        }
        // Ids already handed out under it. Which project they belong to is the
        // whole question: a project reclaiming a code it used before is fine,
        // and a *different* project taking it would put two tasks under one
        // name for ever.
        let prefix = format!("{code}-");
        let held: Vec<Task> = self
            .tasks()
            .into_iter()
            .chain(self.archived_tasks())
            .filter(|t| {
                t.id.strip_prefix(&prefix).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            })
            .filter(|t| t.project.as_deref() != excluding)
            .collect();
        match held.first() {
            Some(t) => Some(format!(
                "{} already answers to it, in {}",
                t.id,
                t.project.clone().unwrap_or_else(|| "the inbox".into())
            )),
            None => None,
        }
    }

    /// The highest number ever handed out under a day's prefix, live *or*
    /// archived.
    ///
    /// The id space is everything that has ever existed, and `tasks/` is only
    /// the part of it still open. Archiving moves a file out, which frees its
    /// name — so probing for the first free *filename* handed the next task
    /// the id of one that had just been retired. Two tasks answered to one
    /// name, and every record keyed on it — the log, the claim, the ghost, a
    /// `parent` pointing at it — silently described both.
    fn highest_seq(&self, prefix: &str) -> usize {
        let mut top = 0;
        let mut scan = |dir: PathBuf| {
            let Ok(entries) = fs::read_dir(dir) else { return };
            for e in entries.flatten() {
                let name = e.file_name();
                let Some(stem) = Path::new(&name).file_stem().and_then(|x| x.to_str()) else {
                    continue;
                };
                if let Some(seq) = stem.strip_prefix(prefix).and_then(|r| r.parse::<usize>().ok()) {
                    top = top.max(seq);
                }
            }
        };
        scan(self.tasks_dir());
        // One directory per month. A task archived today lands under this one,
        // but a task whose `updated` is wrong lands anywhere, so read them all
        // — it is a handful of directories once a year.
        if let Ok(months) = fs::read_dir(self.archive_dir()) {
            for m in months.flatten() {
                scan(m.path());
            }
        }
        top
    }

    /// Every task the archive holds, read in full.
    ///
    /// The migration needs their `project` and not just their names: an
    /// archived task numbers in the same space as a live one, and giving a live
    /// task a number an archived one already answers to is the collision the
    /// archive exists to have survived.
    pub fn archived_tasks(&self) -> Vec<Task> {
        self.archived_tasks_filed().into_iter().map(|(t, _)| t).collect()
    }

    /// The same, each with the file it is in — the shape [`Store::archived_task`]
    /// needs, because "it is archived" is not a useful answer without the path
    /// the reader is to go and look at.
    ///
    /// `archived_projects` is the same pair for the same reason, and the two
    /// are deliberately alike: a record that has left the live list is found by
    /// the same move whichever kind it is.
    pub fn archived_tasks_filed(&self) -> Vec<(Task, PathBuf)> {
        let mut out = Vec::new();
        let Ok(months) = fs::read_dir(self.archive_dir()) else { return out };
        for m in months.flatten() {
            let Ok(entries) = fs::read_dir(m.path()) else { continue };
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) != Some("md") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|x| x.to_str()) else { continue };
                let id = stem.split('~').next().unwrap_or(stem).to_string();
                if let Ok(text) = fs::read_to_string(&path) {
                    out.push((Task::from_doc(&fm::parse(&text), &id), path));
                }
            }
        }
        out.sort_by(|a, b| a.0.id.cmp(&b.0.id).then(a.1.cmp(&b.1)));
        out
    }

    /// The archived task an id names, and the file it is in.
    ///
    /// Exact id, then one hop through [`Store::renamed_ids`] — and no further.
    /// The guessing steps in [`Store::resolve_task`] are deliberately not
    /// repeated here: the archive is the largest set in the store and the one
    /// nobody is looking at, so a title substring matched against it would let
    /// a typo for open work land on something finished a year ago. An id is
    /// what a citation carries, and an id is what this answers to.
    ///
    /// Filed twice under one name — `wsp-020` and `wsp-020~2` — the later
    /// filing wins, because [`Store::file_away`] appends rather than
    /// overwriting and the later one is the record the reader is most likely
    /// after. `doctor` is what reports that there are two; this is not the
    /// place to argue about it.
    pub fn archived_task(&self, id: &str) -> Option<(Task, PathBuf)> {
        let filed = self.archived_tasks_filed();
        let hit = |want: &str| filed.iter().filter(|(t, _)| t.id == want).next_back().cloned();
        hit(id).or_else(|| self.renamed_ids().get(id).and_then(|now| hit(now)))
    }

    /// The projects the archive holds, each with the file it is in.
    ///
    /// Read when a project cannot be found: "no project matching `batch`" is
    /// the wrong answer when `batch` is sitting in the archive with its
    /// handbook intact, and the person asking is usually asking *because* it
    /// is gone from the live list.
    pub fn archived_projects(&self) -> Vec<(Project, PathBuf)> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(self.archive_projects_dir()) else { return out };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("md") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|x| x.to_str()) else { continue };
            // `batch~2` is still `batch`'s record, filed beside an earlier one.
            let id = stem.split('~').next().unwrap_or(stem).to_string();
            if let Ok(text) = fs::read_to_string(&path) {
                out.push((Project::from_doc(&fm::parse(&text), &id), path));
            }
        }
        out.sort_by(|a, b| a.0.id.cmp(&b.0.id));
        out
    }

    /// Ids the archive holds. `doctor` reads it to catch a name that belongs to
    /// two pieces of work.
    pub fn archived_ids(&self) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(months) = fs::read_dir(self.archive_dir()) else { return out };
        for m in months.flatten() {
            let Ok(entries) = fs::read_dir(m.path()) else { continue };
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) != Some("md") {
                    continue;
                }
                // `strata-prototype-001~2` is still that id's record, filed beside an
                // earlier one. Reporting the name on disk would hide exactly
                // the collision this is read to find.
                if let Some(stem) = path.file_stem().and_then(|x| x.to_str()) {
                    out.push(stem.split('~').next().unwrap_or(stem).to_string());
                }
            }
        }
        out.sort();
        out
    }

    /// Allocate `<code>-NNN` in the project's own numbering space.
    ///
    /// Two things settle the id, and only one of them is the counter. The
    /// project's `seq` says where to *start* looking, which turns the O(n)
    /// directory scan into an O(1) field read; `O_EXCL` on the file is what
    /// actually decides who gets the number, exactly as it did under the dated
    /// scheme. Keeping those apart is the whole reason the counter is allowed
    /// to live in a file two machines may both be writing: a `seq` that is
    /// stale, missing or hand-edited costs one scan and can never hand the same
    /// id to two tasks.
    ///
    /// The scan is taken lazily — only once the hint has been proved wrong —
    /// so the cost of a fresh clone, whose project files carry a `seq` of 0, is
    /// one wasted `open` rather than one per task the project already holds.
    ///
    /// A task with no project numbers in `inbox`, which has no file to hold a
    /// counter and so always takes the scan. That is affordable because the
    /// inbox is meant to be emptied, and it is the only space whose ids are not
    /// permanent: see [`Store::rename_task`], which renumbers a task into its
    /// project's space when it is finally filed.
    pub fn alloc_task_id(&self, project: Option<&str>) -> std::io::Result<String> {
        fs::create_dir_all(self.tasks_dir())?;
        let proj = project.and_then(|p| self.project(p));
        let code = proj.as_ref().map(|p| p.code().to_string());
        let prefix = format!("{}-", code.as_deref().unwrap_or(INBOX_CODE));

        // Past everything the space has already used, rather than into the
        // first gap. A gap means something was retired, and reusing its number
        // is how one name comes to mean two things.
        let mut n = proj.as_ref().map(|p| p.seq).unwrap_or(0) + 1;
        let mut scanned = proj.is_none();
        if scanned {
            n = self.highest_seq(&prefix) + 1;
        }
        loop {
            let id = format!("{prefix}{n:03}");
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.task_path(&id))
            {
                Ok(_) => {
                    if let Some(mut p) = proj {
                        // Written back after the id is won, not before, so a
                        // process that dies mid-allocation leaves a counter
                        // that is behind rather than ahead — behind costs a
                        // scan, ahead silently skips numbers for ever.
                        p.seq = n;
                        let _ = self.save_project(&p);
                    }
                    return Ok(id);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if scanned {
                        n += 1;
                    } else {
                        // The hint was wrong. One scan replaces what would
                        // otherwise be one failed `open` per task in the way.
                        scanned = true;
                        n = self.highest_seq(&prefix) + 1;
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Retire a task to `archive/tasks/YYYY-MM/`, and return the name it took.
    /// A month directory because tasks arrive in their hundreds and carry the
    /// date to file by; see [`Store::file_away`] for the rest.
    pub fn archive_task(&self, t: &Task) -> std::io::Result<String> {
        let month = if t.updated.len() >= 7 { &t.updated[0..7] } else { "unknown" };
        let dir = self.archive_dir().join(month);
        let filed = self.file_away(&dir, &t.id, &t.render(), self.task_path(&t.id))?;
        // What was raised by or about a retired row has no row to be about
        // (`wsp-308`).
        crate::lapse::row_moved(self, &t.id, "row was archived");
        Ok(filed)
    }

    /// [`Store::archive_task`] for a sweep: files each task, then closes what
    /// was raised about all of them in one pass instead of one scan per row.
    /// Returns the ids that were filed.
    pub fn archive_tasks(&self, ts: &[Task]) -> Vec<String> {
        let mut filed = Vec::new();
        for t in ts {
            let month = if t.updated.len() >= 7 { &t.updated[0..7] } else { "unknown" };
            let dir = self.archive_dir().join(month);
            if self.file_away(&dir, &t.id, &t.render(), self.task_path(&t.id)).is_ok() {
                filed.push(t.id.clone());
            }
        }
        crate::lapse::rows_moved(self, &filed, "row was archived");
        filed
    }

    /// Retire a project to `archive/projects/`, on the same terms as a task.
    ///
    /// A project file is the only place its handbook, its decisions and its
    /// brief exist — tasks carry their own prose out with them under `wsp mv`,
    /// and those three fields have no such escape. Deleting the file was
    /// therefore the one removal in the store that destroyed writing nobody
    /// could get back, and it said nothing while doing it: `wsp project rm
    /// batch` took an eleven-lane table with it and reported success. So the
    /// container is retired rather than deleted, which is what `wsp rm` has
    /// always done for the smaller thing it held.
    ///
    /// No month directory here. Tasks are archived in their hundreds and are
    /// dated by `updated`; projects are few and have no such field, so a flat
    /// directory is both the honest shape and the one you can read with `ls`.
    pub fn archive_project(&self, p: &Project) -> std::io::Result<String> {
        let dir = self.archive_projects_dir();
        let live = self.projects_dir().join(format!("{}.md", p.id));
        self.file_away(&dir, &p.id, &p.render(), live)
    }

    /// Copy a rendered record into `dir` under a name nothing there is using,
    /// remove the live file, and return the name it took.
    ///
    /// Never overwrites. The archive is keyed by id, so an id handed out twice
    /// filed the second task directly on top of the first — which is how four
    /// tasks came to share one archived file, three of them recoverable only
    /// from git. Ids are unique going forward, but an archive that can destroy
    /// the record it exists to keep should not be one bug away from doing it,
    /// so a name already taken gets a `~2` rather than a casualty.
    fn file_away(
        &self,
        dir: &Path,
        id: &str,
        rendered: &str,
        live: PathBuf,
    ) -> std::io::Result<String> {
        fs::create_dir_all(dir)?;

        let mut name = id.to_string();
        for n in 2..100 {
            if !dir.join(format!("{name}.md")).exists() {
                break;
            }
            name = format!("{id}~{n}");
        }
        if dir.join(format!("{name}.md")).exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("archive already holds {id} and 98 renamings of it"),
            ));
        }

        let filed = dir.join(format!("{name}.md"));
        write_atomic(&filed, rendered)?;
        let _ = fs::remove_file(&live);
        // Both halves of the move. A commit holding the arrival without the
        // departure is a store with the record in two places.
        self.wrote(filed);
        self.wrote(live);
        Ok(name)
    }

    /// Newest mtime and file count across the store; the daemon and the panel
    /// poll this to notice out-of-band edits without a filesystem-watch
    /// dependency.
    ///
    /// The count is here because an mtime cannot see a file leave: archiving a
    /// task removes `tasks/x.md`, and the newest mtime left behind is the same
    /// one as before. So both halves have to reach the answer, which is why
    /// they are counted apart and mixed at the end. Folding the count into the
    /// same accumulator — `max` with each mtime, then `+1` per file — let one
    /// absorb the other: two files at `T` and one file at `T+1` both came out
    /// `T+2`, and that is precisely the pair `wsp done` writes when it
    /// archives one task and saves another a second later. Nothing compares
    /// fingerprints for order, only for equality, so a collision is silent —
    /// the panel keeps painting a task that is no longer there.
    ///
    /// Nanoseconds rather than seconds for the same reason: two writes to one
    /// task inside a second are two changes, and a store that rewrites a file
    /// the moment it claims it hits that window constantly. Filesystems that
    /// only keep whole seconds degrade to the old resolution rather than break.
    ///
    /// # What is in the stamp, and what is not
    ///
    /// **Every live record kind, and the archive is the only exclusion.** This
    /// read `[projects_dir(), tasks_dir()]` for as long as those were the only
    /// two kinds; `machines/` arrived, then `worklists/`, and nobody came back
    /// — so adding a machine moved nothing any panel could see, and a worklist
    /// row would have sat stale through a group finishing, a barrier opening
    /// and a `status` going to `held` until an unrelated task happened to be
    /// written. That is `worklist-009`, and the shape of the bug is worse than
    /// the bug: it is diagnosed once at the surface as "the row is wrong" and
    /// again, later, in here as "the refresh is wrong". So the list is
    /// [`Store::live_record_dirs`] and the next kind is already in it.
    ///
    /// The archive is left out on purpose and not by omission — and not on
    /// today's cost, which is nothing: walking it too measured 4.06ms, the same
    /// number again, because 26 archived tasks are a rounding error. It is left
    /// out because it is the one directory that grows without bound, by every
    /// task ever finished, while buying a fact the stamp already has: `wsp
    /// done` takes the file *out of* `tasks/`, and the count half of this is
    /// there precisely so a departure is visible. So the stamp stays
    /// proportional to open work, which is what a panel draws.
    ///
    /// Ephemeral state is out for a different reason and has stamps of its own
    /// where it needs them: a raised hand, a message and a panel's own scroll
    /// are not changes to the work, and a surface that wants them reads
    /// [`Store::attention_stamp`] beside this rather than widening this. A
    /// surface in *another process* reads both from `wsp stamp`, which also
    /// answers for the half neither of them can — the agent census, which is
    /// no file's to answer and is asked of [`crate::place::Place`] instead.
    /// That is [`crate::cmd_stamp`].
    ///
    /// **This number is published.** `wsp stamp` puts it on the CLI, so
    /// changing what goes into the mix makes every such client see one spurious
    /// change — harmless, because nothing compares these for order, and worth
    /// knowing before widening it.
    ///
    /// **Cost, measured rather than assumed** — it is on the panel's tick, so
    /// widening it is a bill paid several times a second. Against the live
    /// store on 2026-08-20, each figure the mean of 500 warm calls in a process
    /// with nothing else in it: 4.24ms for the two directories this walked
    /// before, 4.09ms for the four it walks now. The added directories are not
    /// free, they are *below the noise* — an empty directory costs 50µs to
    /// open, `tasks/` alone is 4.09ms of the total at 468 files, and
    /// `worklists/` and `machines/` hold single figures between them. The shape
    /// to remember is a ~50µs constant per directory and the rest linear in
    /// files, so what would make this expensive is a directory that *grows*.
    pub fn fingerprint(&self) -> u64 {
        let mut newest = 0u64;
        let mut files = 0u64;
        for dir in self.live_record_dirs() {
            let Ok(entries) = fs::read_dir(dir) else { continue };
            for e in entries.flatten() {
                files += 1;
                if let Ok(meta) = e.metadata() {
                    if let Ok(m) = meta.modified() {
                        if let Ok(d) = m.duration_since(std::time::UNIX_EPOCH) {
                            newest = newest.max(d.as_nanos() as u64);
                        }
                    }
                }
            }
        }
        newest.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(files)
    }

    // ---- ephemeral state ------------------------------------------------

    pub fn state_file(&self, name: &str) -> PathBuf {
        self.state.join(name)
    }

    // ---- the state lock ---------------------------------------------------
    //
    // Every state file is read, changed in memory and written back whole.
    // `write_atomic` makes the *write* indivisible, which is not the same
    // thing: two agents claiming at the same moment both read the old map,
    // both insert their own key, and the second write drops the first. One
    // binding simply vanishes, and the agent that lost it goes on believing it
    // holds a task the store has never heard of.
    //
    // Three agents ran in this tree on 2026-08-15 and the window is a
    // millisecond wide, so this has probably already happened and been read as
    // "backend lost my claim". A lock file makes the whole cycle indivisible.

    fn lock_path(&self) -> PathBuf {
        self.state.join(".lock")
    }

    /// Run `f` with the state files to ourselves.
    ///
    /// Reentrant: a claim locks once around the several files it touches, and
    /// the mutators it calls take the same lock without deadlocking on it.
    ///
    /// It gives up rather than hangs. A critical section here is a couple of
    /// file writes — microseconds — so a lock still held after `PATIENCE` is
    /// not contention but a process that died holding it, and the only choices
    /// are to break it or to wedge every agent on the machine behind a corpse.
    /// A lost update is recoverable; `wsp claim` never returning is not.
    pub fn locked<T>(&self, f: impl FnOnce() -> T) -> T {
        const PATIENCE: Duration = Duration::from_millis(2000);
        const STALE: Duration = Duration::from_secs(30);

        if DEPTH.with(|d| d.get()) > 0 {
            return f();
        }
        let _ = fs::create_dir_all(&self.state);
        let path = self.lock_path();
        let strict = STRICT.with(|s| s.get()) > 0;
        let taken = take_lock(&path, PATIENCE, STALE, strict);

        DEPTH.with(|d| d.set(d.get() + 1));
        let out = f();
        DEPTH.with(|d| d.set(d.get() - 1));
        // Only a lock this call took is this call's to remove. One that
        // carried on without it removed the holder's file as it left, and the
        // next process in took the lock from under that holder (`wsp-663`).
        if taken == Taken::Took {
            let _ = fs::remove_file(&path);
        }
        out
    }

    /// Read a state file, change it, write it back — all inside the lock, so
    /// the read and the write cannot be split by another process.
    fn update_json(&self, name: &str, f: impl FnOnce(&mut serde_json::Map<String, Value>)) {
        self.locked(|| {
            let mut m = match self.read_json(name) {
                Value::Object(m) => m,
                _ => serde_json::Map::new(),
            };
            let was = m.clone();
            f(&mut m);
            // Unchanged is not written, as in `update_watch` (`wsp-320`): the
            // daemon's passes re-assert records every minute, and each of these
            // files is rewritten whole with an `fsync`.
            if m != was {
                self.write_json(name, &Value::Object(m));
            }
        })
    }

    fn read_json(&self, name: &str) -> Value {
        (*self.read_json_shared(name)).clone()
    }

    /// One state file's parse, shared, and re-read only when its stamp moved.
    ///
    /// **`wsp-320`, and the reason this exists.** `watches.json` is about a
    /// megabyte, and the attention pass's wake walk asked for it once per
    /// scope per scope — 43 scopes, so roughly a thousand parses of the same
    /// unchanged megabyte a minute, which was 90% of the daemon's CPU and the
    /// fan Ed could hear. Every write to a state file is `write_atomic`'s
    /// rename, from this process or any other, so a write always moves the
    /// stamp and the next reading here is a fresh parse; the rule and its one
    /// accepted miss are [`Stamp`]'s.
    ///
    /// A file that cannot be stat'd is read and not kept, as in
    /// [`Store::cached_dir`]; a file that is not there reads as `{}`, and is
    /// not kept either, so its appearance is noticed on the next call.
    pub fn read_json_shared(&self, name: &str) -> std::rc::Rc<Value> {
        let path = self.state_file(name);
        let stamp = fs::metadata(&path).ok().as_ref().and_then(stamp_of);
        if let Some(stamp) = stamp {
            if let Some((was, v)) = self.json_cache.borrow().get(name) {
                if *was == stamp {
                    return v.clone();
                }
            }
        }
        let parsed = fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok());
        let v = std::rc::Rc::new(parsed.clone().unwrap_or_else(|| json!({})));
        let mut cache = self.json_cache.borrow_mut();
        match (stamp, parsed) {
            (Some(stamp), Some(_)) => {
                cache.insert(name.to_string(), (stamp, v.clone()));
            }
            _ => {
                cache.remove(name);
            }
        }
        v
    }

    fn write_json(&self, name: &str, v: &Value) {
        let _ = fs::create_dir_all(&self.state);
        let _ = write_atomic(
            &self.state_file(name),
            &serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".into()),
        );
    }

    // ---- the daemon marker ------------------------------------------------
    //
    // Which process is *the* daemon for this store. It lives beside the
    // bindings and not in `~/wsp`, because the pair of daemons that must not
    // coexist is the pair pointed at one state directory: a sandbox sets
    // `WSP_STATE` and gets its own marker, its own bindings and its own right
    // to a daemon. The argument for what a second one does about it is in
    // [`crate::daemon`].

    /// The pid that last claimed this store, and when it said so.
    pub fn daemon_holder(&self) -> Option<(u32, String)> {
        let v = self.read_json("daemon.json");
        let pid = v.get("pid").and_then(|x| x.as_u64())? as u32;
        let since = v.get("since").and_then(|x| x.as_str()).unwrap_or("").to_string();
        Some((pid, since))
    }

    /// Claim it. Last writer wins, deliberately: two daemons starting in the
    /// same millisecond both read an empty marker, and the one that does not
    /// end up in it stands down at its next tick rather than needing to have
    /// been stopped here.
    pub fn set_daemon_holder(&self, pid: u32) {
        let since = util::now_iso();
        self.update_json("daemon.json", |m| {
            m.insert("pid".into(), json!(pid));
            m.insert("since".into(), json!(since));
        });
    }

    /// The file the daemon writes at the top of every pass of its loop,
    /// holding the epoch second the pass began (wsp-035). `cycle.log` is
    /// written only when a tick has something to say, so an idle fleet's log
    /// is quiet for hours under a daemon that is ticking; this is written
    /// whether or not anything happens, and is what `wip` under
    /// `WSP_HOST=manager` (no `ps`) reads the daemon's liveness by. A plain
    /// file, not a field of `daemon.json`: written every tick, it takes no lock.
    pub const DAEMON_TICK: &'static str = "daemon.tick";

    /// Stamp [`Store::DAEMON_TICK`] as of `now`. Best effort: a stamp that
    /// could not be written is a daemon that reads as quiet, which is said,
    /// never a tick lost.
    pub fn stamp_daemon_tick(&self, now: i64) {
        let _ = std::fs::write(self.state_file(Self::DAEMON_TICK), format!("{now}\n"));
    }

    /// The epoch second of the last pass the daemon stamped, or `None` where no
    /// daemon new enough to write one has run against this store.
    pub fn daemon_tick(&self) -> Option<i64> {
        std::fs::read_to_string(self.state_file(Self::DAEMON_TICK)).ok()?.trim().parse().ok()
    }

    /// Where a store with nothing said about it keeps its state. The daemon
    /// needs it to read another process's environment the way [`Store::open`]
    /// read its own — a `wsp daemon` with no `WSP_STATE` is on this one.
    pub fn default_state() -> PathBuf {
        util::home().join(".local/state/wsp")
    }

    /// pane_id -> binding object
    pub fn bindings(&self) -> BTreeMap<String, Value> {
        match self.read_json("bindings.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    pub fn set_binding(&self, pane: &str, value: Value) {
        self.update_json("bindings.json", |b| {
            b.insert(pane.to_string(), value);
        });
    }

    /// Every pane bound to a task. A list rather than an option because the
    /// state file can hold two — briefly, while work is being taken off one
    /// agent and given to another — and the callers that free a task have to
    /// free all of them.
    pub fn panes_for_task(&self, task: &str) -> Vec<String> {
        self.bindings()
            .iter()
            .filter(|(_, b)| b.get("task_id").and_then(|x| x.as_str()) == Some(task))
            .map(|(pane, _)| pane.clone())
            .collect()
    }

    pub fn clear_binding(&self, pane: &str) -> bool {
        let mut removed = false;
        self.update_json("bindings.json", |b| removed = b.remove(pane).is_some());
        // The one place a seat's agent is let go of, whichever road led here:
        // `release`, `despawn`, a pane that exited, a claim moved to another
        // pane. What it asked from there has nobody to answer to (`wsp-308`).
        if removed {
            crate::lapse::seat_ended(self, pane);
        }
        removed
    }

    /// Drop bindings whose pane no longer exists.
    // ---- claims -----------------------------------------------------------
    //
    // A binding says which *pane* is on a task, and a pane is the most
    // perishable identifier backend has: it dies with its workspace, and one
    // cascade of `pane.exited` once cleared every binding on this machine at a
    // stroke.
    //
    // A claim says which *workspace* the task is being worked in, keyed on
    // things backend persists in its own session file: the workspace id, and as a
    // fallback its label and cwd. The fallback is load-bearing in both
    // directions — it finds a workspace rebuilt under a new id, and it is the
    // only thing that can tell a workspace apart from a later one that was
    // handed its id (`robustness-084`). Claims outlive panes; bindings are
    // derived from them and are free to be lost.

    /// task id -> claim record
    pub fn claims(&self) -> BTreeMap<String, Value> {
        match self.read_json("claims.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    // ---- agents -----------------------------------------------------------
    //
    // The agent itself, under an id wsp minted (`compound-092`). This is the
    // record `compound` d9 describes without naming a file: wsp mints and holds
    // the id, and a backend's own name for the thing — its seat, its session —
    // is an ATTRIBUTE here rather than the identity.
    //
    // It exists because the two things it replaces could not carry an identity
    // that survives. A claim is per TASK, so an agent holding none has no row
    // in it at all, and a mandate was keyed by WORKSPACE precisely because a
    // mandate is pinned to a room before anybody is in it. Neither survives a
    // session ending, which is the one property Ed's decision requires.
    //
    // A row here is not a claim to work: an agent with a row and no claim is
    // exactly what `cmd_govern::occupant` is going to look for when it stops
    // asking which workspace somebody is in — *unassigned* is a fact about
    // wsp's own record, where "the same workspace" was a fact about backend's
    // furniture.

    /// agent id -> agent record
    pub fn agents_held(&self) -> BTreeMap<String, Value> {
        match self.read_json("agents.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    /// Every seat a binding or a claim's agent holds.
    pub fn held_seats(&self) -> std::collections::BTreeSet<String> {
        let mut out: std::collections::BTreeSet<String> = self.bindings().into_keys().collect();
        let agents = self.agents_held();
        for claim in self.claims().values() {
            let seat = claim.get("agent_id").and_then(|a| a.as_str()).and_then(|a| agents.get(a)).and_then(|a| a.get("seat")?.as_str());
            out.extend(seat.map(str::to_string));
        }
        out
    }

    pub fn set_agent(&self, id: &str, value: Value) {
        self.update_json("agents.json", |a| {
            a.insert(id.to_string(), value);
        });
    }

    /// Close the record of every agent that sat in `seat`, with the time
    /// (`wsp-649`). The seat is gone — despawned, or its row let go of — and a
    /// record with no end on it is read as an agent still there. Returns the
    /// ids closed; an agent already ended keeps the end it has. The row is kept
    /// rather than removed: it is what a claim's `agent_id` and a mandate are
    /// keyed on, and [`Store::agent_in_seat`] skips it once it has an end.
    pub fn end_agents_in(&self, seat: &str) -> Vec<String> {
        let mut ended = Vec::new();
        self.update_json("agents.json", |a| {
            for (id, v) in a.iter_mut() {
                if v.get("seat").and_then(|s| s.as_str()) != Some(seat) || v.get("ended").is_some() {
                    continue;
                }
                if let Some(o) = v.as_object_mut() {
                    o.insert("ended".into(), json!(util::now_iso()));
                    ended.push(id.clone());
                }
            }
        });
        ended
    }

    /// The agent sitting in a seat, by the seat a backend named — the join
    /// that turns a census row into an identity (`compound` d9's "attribute,
    /// never the identity", read back the one direction that needs it).
    ///
    /// A seat is reused after an agent leaves it, so the newest row wins: an
    /// id is minted with `started` on it and the comparison is that, never the
    /// map order, which `BTreeMap` sorts by id and not by time.
    pub fn agent_in_seat(&self, seat: &str) -> Option<String> {
        Self::agent_in_seat_from_map(&self.agents_held(), seat)
    }

    /// The same answer, from a map somebody has already read — the panel's
    /// reason, and it is [`crate::cmd_mandate::from_map`]'s: a refresh joins
    /// twenty panes against `agents.json` and a store read per pane would be
    /// twenty reads of one small map.
    pub fn agent_in_seat_from_map(agents: &BTreeMap<String, Value>, seat: &str) -> Option<String> {
        agents
            .iter()
            .filter(|(_, v)| v.get("seat").and_then(|s| s.as_str()) == Some(seat) && v.get("ended").is_none())
            .max_by(|a, b| {
                let at = |v: &Value| v.get("started").and_then(|s| s.as_str()).unwrap_or("").to_string();
                at(&a.1).cmp(&at(&b.1))
            })
            .map(|(id, _)| id.clone())
    }

    /// The agent a new identity-keyed record on `seat` should attach to:
    /// whoever already holds it, or a freshly minted row if nobody does yet.
    ///
    /// The one mint site every writer moving off a workspace key shares —
    /// `claim` (`compound-092` stage A) and `cmd_mandate::mandate` both reach
    /// it, because a mandate or a pin can be set on a room before anybody has
    /// claimed onto it, the same ordering question a workspace-keyed record
    /// never had to answer. Kept here rather than duplicated per writer: two
    /// copies of "mint or reuse" is how they drift.
    pub fn agent_for_seat(&self, seat: &str) -> String {
        self.agent_in_seat(seat).unwrap_or_else(|| {
            let id = crate::util::new_agent_id();
            self.set_agent(&id, json!({ "seat": seat, "started": util::now_iso() }));
            id
        })
    }

    // ---- mandates ---------------------------------------------------------
    //
    // A claim says what an agent is doing now. A mandate says what it is *for*
    // — the question it has to answer for itself every time it finishes
    // something, and the one thing standing between "record what you were told"
    // and "pick up the next piece".
    //
    // Keyed on the agent (`compound-092` stage B), not the workspace it was
    // keyed on before. It was workspace-keyed for one reason — a mandate is
    // pinned to a room before anybody is in it, which a claim (per-task) or a
    // binding (per-pane, cleared the moment an agent lets go) cannot survive
    // being. An agent's row outlives both the same way a workspace did: it is
    // minted once per seat and kept for as long as that agent holds the seat
    // (`compound-092`'s "an id survives an agent's sessions"). `cmd_mandate`'s
    // own doc comment on `mandate()` says what "pinned before anybody is in
    // it" becomes under this key — an agent's row minted at the same moment
    // the direction is set, not only at a claim.
    //
    // A store on disk outlives a release, so a mandate written under the old
    // key does not stop reading the day this lands. `store::mandates()` stays
    // a dumb map — it does not know which shape a key is in — and
    // [`crate::cmd_mandate::from_map`] is where that is decided, the same
    // split `agent_in_seat` above draws between the raw map and its reading.
    // A **writer** never has that excuse: `set_mandate` takes the agent id
    // outright, because a record written new should never be written in the
    // shape this migration exists to leave behind.

    /// key (agent id, or — for one release — a legacy workspace id) -> mandate
    /// record
    pub fn mandates(&self) -> BTreeMap<String, Value> {
        match self.read_json("mandates.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    pub fn set_mandate(&self, agent: &str, value: Value) {
        self.update_json("mandates.json", |m| {
            m.insert(agent.to_string(), value);
        });
    }

    /// Clears whichever key holds the mandate — the agent's, the legacy
    /// workspace's, or both, if a store carries one of each for the same
    /// standing direction. A clear that only knew the new shape would leave a
    /// pre-migration mandate unclearable by the same command that set it.
    pub fn clear_mandate(&self, agent: Option<&str>, workspace: &str) -> bool {
        let mut removed = false;
        self.update_json("mandates.json", |m| {
            if let Some(a) = agent {
                removed |= m.remove(a).is_some();
            }
            removed |= m.remove(workspace).is_some();
        });
        removed
    }

    // ---- governors --------------------------------------------------------
    //
    // A mandate says an agent may take work in a project. A governor says a
    // workspace is the *coordination point* for one — where a raised hand goes,
    // and which agent is sequencing rather than working.
    //
    // Keyed on the project rather than on the workspace, which is the one place
    // this differs from every other record beside it. A pin, a mandate and a
    // claim are all facts about a workspace and there can be many per project;
    // there is at most one seat per project, and the question every reader asks
    // is "who governs this?" rather than "what does this workspace govern".
    // Keying it the other way would make the cardinality unenforceable and the
    // lookup a scan, in the one file the panel reads on every tick.
    //
    // State rather than store, for the same reason as a claim: the seat is a
    // live workspace on this host and means nothing tomorrow, while the project
    // it governs is durable and already in git. The hierarchy is committed; the
    // agent sitting in it is not.

    /// project id -> governor record: which workspace holds the seat.
    pub fn governors(&self) -> BTreeMap<String, Value> {
        match self.read_json("governors.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    pub fn set_governor(&self, project: &str, value: Value) {
        self.update_json("governors.json", |g| {
            g.insert(project.to_string(), value);
        });
    }

    pub fn clear_governor(&self, project: &str) -> bool {
        let mut removed = false;
        let mut pane = None;
        self.update_json("governors.json", |g| {
            pane = g.get(project).and_then(|r| r.get("pane")).and_then(|p| p.as_str()).map(String::from);
            removed = g.remove(project).is_some();
        });
        if removed {
            crate::lapse::governor_ended(self, project, pane.as_deref());
        }
        removed
    }

    /// Change one governor record in place, under the lock, and say whether it
    /// changed.
    ///
    /// **A compare-and-set and not a setter, and the reason is that two writers
    /// now read the same record.** `set_governor` replaces the whole value, so
    /// every writer that read the record first and wrote it back whole was
    /// already a lost-update race against `learn_seats`; `wsp-148` adds a second
    /// such writer — the reconciler counting an empty seat and claiming the
    /// reseat that follows — and a lost update between them is a duplicate seat,
    /// which is the one thing this row exists to make impossible. So the record
    /// is re-read *inside* the lock, `f` is what decides, and a scope with no
    /// record arrives as an empty object rather than as nothing: a post that has
    /// never been written is still a post.
    ///
    /// `f` returning `false` writes nothing at all — not even the record back —
    /// which is what lets a caller re-decide under the lock without a second
    /// round trip.
    pub fn edit_governor(&self, project: &str, f: impl FnOnce(&mut Value) -> bool) -> bool {
        let project = project.to_string();
        self.locked(|| {
            let mut g = match self.read_json("governors.json") {
                Value::Object(m) => m,
                _ => Default::default(),
            };
            let mut rec = g.remove(&project).unwrap_or_else(|| json!({}));
            if !f(&mut rec) {
                return false;
            }
            g.insert(project, rec);
            self.write_json("governors.json", &Value::Object(g));
            true
        })
    }

    // ---- handovers --------------------------------------------------------
    //
    // The one fact a rotation must carry through the store rather than through
    // the typed work order: the pane the successor is to end. `wsp govern
    // <scope> --rotate` seats a successor while the caller still holds the
    // slot, so the predecessor's ending cannot be an instruction typed into the
    // successor's composer — that channel is exactly the one that can be
    // dropped, which is the failure this record exists to make impossible. It
    // rides the brief instead, like every other fact a successor needs, and it
    // is cleared by `despawn` when the pane it names actually goes.
    //
    // State rather than store: a pane id is backend's and dies with the session,
    // the same argument the seat record itself makes.

    /// scope -> handover record: `{from, to, since}`, plus `{failed,
    /// failed_at}` once wsp has tried to end `from` and could not. `from` is
    /// the pane being ended and `to` is the successor whose brief reports it.
    /// One per scope; a new rotation overwrites its predecessor's.
    pub fn handovers(&self) -> BTreeMap<String, Value> {
        match self.read_json("handovers.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    pub fn set_handover(&self, scope: &str, value: Value) {
        self.update_json("handovers.json", |h| {
            h.insert(scope.to_string(), value);
        });
    }

    pub fn clear_handover(&self, scope: &str) -> bool {
        let mut removed = false;
        self.update_json("handovers.json", |h| removed = h.remove(scope).is_some());
        removed
    }

    /// Where a rotation's detached ending writes what it did, since the pane it
    /// ran from is gone by the time anybody would read it.
    pub fn handover_log(&self) -> PathBuf {
        self.state_file("handover.log")
    }

    // ---- raised hands, as they used to be kept --------------------------
    //
    // A flag is an agent asking to be looked at: this task, and here is why. It
    // lives in state rather than in the task file because it is addressed to a
    // person *now* — the same kind of fact as a claim or a pin, true while
    // somebody is at the machine and meaningless a week later. Writing it into
    // the store would put an interruption into git and leave it in the history
    // of the work for ever; `wsp note` is the verb for the half of it that is
    // worth keeping.
    //
    // **All of that is still true and none of it is here any more.** A raised
    // hand is a message — see the messages section below and
    // `cmd_agent::flag`, which carries the argument. What is left of
    // `flags.json` is a file to drain: it is read once by
    // `message::adopt_legacy_flags` and emptied, so a hand raised by an older
    // installed binary is carried into the record rather than dropped on the
    // day this landed.
    //
    // `worklist-017` is why the record moved. `set_flag` inserted by task id,
    // so a second hand on one task silently replaced the first — and there is
    // therefore no `set_flag` any more, deliberately: keeping one would be
    // keeping a second way to write a raised hand, keyed the way that lost one.

    /// task id -> flag record, from before a raised hand was a message. Read
    /// only by the migration, and by the tests that drive it.
    pub fn flags(&self) -> BTreeMap<String, Value> {
        match self.read_json("flags.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    /// Drop one legacy entry. What the migration calls once it has the hand
    /// safely in the record.
    pub fn clear_flag(&self, task: &str) -> bool {
        let mut removed = false;
        self.update_json("flags.json", |f| removed = f.remove(task).is_some());
        removed
    }

    /// Put one back, for the tests that drive the migration and for nothing
    /// else — there is no verb that writes this file any more.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_legacy_flag(&self, task: &str, value: Value) {
        self.update_json("flags.json", |f| {
            f.insert(task.to_string(), value);
        });
    }

    /// Has anybody raised, lowered, answered or said anything since this said
    /// otherwise?
    ///
    /// [`Store::fingerprint`] walks the store's records and cannot see this: a
    /// raised hand is state, deliberately, and the panel's refetch is gated on
    /// that fingerprint. Without a stamp of its own a raised hand
    /// would wait for whatever else happened to change the store — which on a
    /// quiet machine is nothing at all, and a hand nobody sees is worse than no
    /// hand.
    ///
    /// **It reads every file attention lives in, so a surface never has to
    /// remember a second one.** `worklist-009` is the store half of this
    /// mistake — `fingerprint` was written against the directories its author
    /// knew about and nobody went back to it when a record kind was added — and
    /// a message record is exactly the record kind that would have repeated it
    /// here: a message is drawn on the same panel, in the same section, on the
    /// same tick. So the next one is a line in [`Store::attention_files`]
    /// rather than a hunt for the gates that need telling.
    ///
    /// Published on the CLI beside the fingerprint by `wsp stamp`, for a
    /// surface that is a separate process — see [`crate::cmd_stamp`], which is
    /// also where the argument lives for why the agent census did not become a
    /// third file read in here.
    ///
    /// One `stat` per file, which is why it can sit in the same tick gate.
    /// Nanoseconds for the same reason the fingerprint uses them: raising and
    /// lowering inside one second is two pieces of news. A missing file is zero
    /// — the resting state, and equal to itself. They are `max`ed rather than
    /// summed because a sum of two mtimes can collide with a different pair,
    /// and a collision here is a panel that keeps drawing an answered question.
    pub fn attention_stamp(&self) -> u64 {
        Store::attention_files()
            .iter()
            .filter_map(|name| {
                fs::metadata(self.state_file(name))
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos() as u64)
            })
            .max()
            .unwrap_or(0)
    }

    /// The state files that hold something addressed to somebody *now* — the
    /// list [`Store::attention_stamp`] is written against, and the one place a
    /// new one is added.
    ///
    /// A test asserts *through* this list and never against its own copy of
    /// it: a test that keeps its own copy of a hand-kept list is the same
    /// mistake with a green tick over it.
    ///
    /// The hub's two boxes are named by their path under the state dir
    /// (`hub/inbox.json` received, `hub/sent.json` sent through the hub) and
    /// [`Store::state_file`] resolves them like the rest: a leg the hub reports
    /// is written onto one of them, and it has to re-read the attention half
    /// at once. A missing `hub/` dir is zero, as a missing file is, so a
    /// standalone wsp stamps exactly what it did before them.
    pub fn attention_files() -> &'static [&'static str] {
        &["flags.json", "messages.json", "hub/inbox.json", "hub/sent.json"]
    }

    // ---- messages ---------------------------------------------------------
    //
    // The record `wsp-095` found missing: every message in wsp is a keystroke
    // stream into a composer, and a message that is not a record cannot be
    // re-read, replied to, deduplicated or attributed. The envelope, the three
    // shapes and the question lifecycle are in [`crate::message`], which is
    // also where the reasoning lives; this is only where it is kept.
    //
    // State and not store, for the reason a flag is: a message is addressed to
    // somebody *now*, and putting an interruption into git would leave it in
    // the history of the work for ever. `wsp note` is still the verb for the
    // half of it worth keeping — and an *answered question* is the one thing
    // here that does land on a task, because a decision about the work is what
    // `## Log` is for.
    //
    // Keyed by message id and not by task id, which is the whole of
    // `worklist-017`: `flags.json` is keyed by task, so a second flag on one
    // task silently replaces the first.

    /// message id -> the record.
    #[allow(dead_code)]
    pub fn messages(&self) -> BTreeMap<String, Message> {
        (*self.messages_shared()).clone()
    }

    /// [`Store::messages`], shared and rebuilt only when the file's stamp moves,
    /// for the readers that filter it and keep a few (`wsp-741`).
    pub fn messages_shared(&self) -> std::rc::Rc<BTreeMap<String, Message>> {
        let stamp = fs::metadata(self.state_file("messages.json")).ok().as_ref().and_then(stamp_of);
        if let (Some(stamp), Some((was, built))) = (stamp, &*self.messages_memo.borrow()) {
            if *was == stamp {
                return built.clone();
            }
        }
        let built = std::rc::Rc::new(match &*self.read_json_shared("messages.json") {
            Value::Object(m) => m.iter().map(|(id, v)| (id.clone(), Message::from_json(id, v))).collect(),
            _ => BTreeMap::new(),
        });
        *self.messages_memo.borrow_mut() = stamp.map(|s| (s, built.clone()));
        built
    }

    #[allow(dead_code)]
    pub fn message(&self, id: &str) -> Option<Message> {
        match self.read_json("messages.json").get(id) {
            Some(v) => Some(Message::from_json(id, v)),
            None => None,
        }
    }

    /// Write one.
    ///
    /// **Refuses a level.** A [`crate::message::Shape::Signal`] is derived on
    /// the pass that needs it and re-derived on the next one; storing it is
    /// storing a fact that may have stopped being true, and a panel drawing
    /// those is `robustness-088`'s named failure — *worse than the silence it
    /// replaces*. The guard is at the door rather than only in the lifecycle
    /// functions so that a consumer reaching for the store directly meets it
    /// too.
    #[allow(dead_code)]
    pub fn save_message(&self, m: &Message) -> Result<(), Refused> {
        if m.shape() == Some(message::Shape::Signal) {
            return Err(Refused::IsALevel);
        }
        self.update_json("messages.json", |f| {
            f.insert(m.id.clone(), m.to_json());
        });
        Ok(())
    }

    /// Remove one, for a caller pruning what is closed.
    ///
    /// **Refuses an open question**, and that refusal is the point rather than
    /// a courtesy: forgetting a question somebody is sitting still on is
    /// exactly the `worklist-004` failure — the hand goes down, every surface
    /// reads the matter as closed, and the asker learns nothing. A question
    /// ends by being answered or abandoned, both of which take a sentence and
    /// both of which reach the asker.
    #[allow(dead_code)]
    pub fn forget_message(&self, id: &str) -> Result<bool, Refused> {
        if let Some(m) = self.message(id) {
            if m.shape() == Some(message::Shape::Question) && m.is_open() {
                return Err(Refused::StillOpen);
            }
        }
        let mut removed = false;
        self.update_json("messages.json", |f| removed = f.remove(id).is_some());
        Ok(removed)
    }

    // ---- watches ----------------------------------------------------------
    //
    // A watch is a process that has said it is reporting. That is a different
    // kind of fact from everything above it: a flag, a claim and a seat all
    // describe *work*, and this describes a *reporter* — which is why it is
    // written down at all. A watcher that has died emits nothing, and nothing
    // is also what a watcher over a quiet fleet emits. The register is what
    // separates the two, and it is read by `wsp watch --status` and by
    // `wsp doctor` rather than by the watcher itself.
    //
    // Keyed on the pane the watch was started in, because that is what a person
    // reading `--status` wants to be told and what they would go and look at.
    // A watch started outside a pane is keyed on its pid, which is the only
    // identifier it has.

    /// pane (or `pid:N`) -> watch record: scope, pid, and when it last ticked.
    /// One watch record, without copying the rest of `watches.json` out.
    pub fn watch(&self, key: &str) -> Option<Value> {
        self.read_json_shared("watches.json").get(key).cloned()
    }

    /// The keys of `watches.json` that start with `prefix`.
    pub fn watch_keys(&self, prefix: &str) -> Vec<String> {
        match &*self.read_json_shared("watches.json") {
            Value::Object(m) => m.keys().filter(|k| k.starts_with(prefix)).cloned().collect(),
            _ => Vec::new(),
        }
    }

    pub fn watches(&self) -> BTreeMap<String, Value> {
        match self.read_json("watches.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    /// Change one watch record **with the file to ourselves**, and hand back
    /// whatever the change decided.
    ///
    /// `set_watch` cannot promise this and never could: the caller computes the
    /// new value outside the lock and hands over a snapshot of a record it read
    /// some time ago, so the lock faithfully makes the wrong write indivisible.
    /// That is `core-022` — a `wsp watch --drain` landing in the working part of
    /// a tick was clobbered by the write-back at the end of it, and the entries
    /// a governor had already read were delivered a second time.
    ///
    /// The comment above [`Store::locked`] describes the same failure one level
    /// up and is the reason that lock exists. This is the same fix applied to a
    /// field *inside* a record rather than to the map of records: read, change
    /// and write without anybody else getting in between.
    pub fn update_watch<T>(&self, key: &str, f: impl FnOnce(&mut Value) -> T) -> T {
        self.locked(|| {
            let was = self.read_json_shared("watches.json").get(key).cloned();
            let mut rec = was.clone().unwrap_or(Value::Null);
            let out = f(&mut rec);
            // A change that changed nothing is not written (`wsp-320`). The
            // daemon visits every seat's record each pass, and rewriting a
            // megabyte with an `fsync` to say what it already said was most of
            // what an idle pass cost once the reading was cached. Decided on
            // the one record, before the rest of the file is copied out.
            if was.as_ref() == Some(&rec) {
                return out;
            }
            let mut m = match self.read_json("watches.json") {
                Value::Object(m) => m,
                _ => serde_json::Map::new(),
            };
            m.insert(key.to_string(), rec);
            self.write_json("watches.json", &Value::Object(m));
            out
        })
    }

    pub fn set_watch(&self, key: &str, value: Value) {
        self.update_json("watches.json", |w| {
            w.insert(key.to_string(), value);
        });
    }

    pub fn clear_watch(&self, key: &str) -> bool {
        let mut removed = false;
        self.update_json("watches.json", |w| removed = w.remove(key).is_some());
        removed
    }

    pub fn set_claim(&self, task: &str, value: Value) {
        self.update_json("claims.json", |c| {
            c.insert(task.to_string(), value);
        });
    }

    /// When the claim on `task` expires, in epoch seconds. `None` for a record
    /// with no `expires` — every record written before `wsp-409`, and any
    /// written under `WSP_CLAIM_TTL=off` — which never expires; and for a task
    /// nobody holds.
    pub fn claim_expires(&self, task: &str) -> Option<i64> {
        record_expires(self.claims().get(task)?)
    }

    /// Move the claim on `task`'s `expires` forward to `until` (epoch seconds)
    /// and say whether the file was written (`wsp-410`). Never back: an
    /// `until` that is not later than the record's own leaves the file alone,
    /// and so does a record with no `expires` — one from before `wsp-409`, or
    /// written under `WSP_CLAIM_TTL=off` — which never expires and is not given
    /// an expiry by being renewed. A task nobody holds is not a claim to renew.
    pub fn renew_claim(&self, task: &str, until: i64) -> bool {
        match self.claim_expires(task) {
            Some(at) if until > at => {}
            _ => return false,
        }
        let mut moved = false;
        self.update_json("claims.json", |c| {
            let Some(rec) = c.get_mut(task) else { return };
            // Read again under the lock: the file may have moved since the look above.
            if record_expires(rec).is_some_and(|at| until > at) {
                if let Some(o) = rec.as_object_mut() {
                    o.insert("expires".into(), json!(util::iso_at(until)));
                    moved = true;
                }
            }
        });
        moved
    }

    pub fn clear_claim(&self, task: &str) -> bool {
        let mut removed = false;
        self.update_json("claims.json", |c| removed = c.remove(task).is_some());
        // Whoever held the claim is off the row, by release, handoff or a
        // workspace that closed under it (`wsp-308`).
        if removed {
            crate::lapse::claim_ended(self, task);
        }
        removed
    }

    /// Drop claims whose task no longer exists. A claim on a removed task is
    /// the only way this file grows without bound.
    pub fn reap_claims(&self, live_tasks: &[String]) -> usize {
        let mut dropped = 0;
        self.update_json("claims.json", |c| {
            let before = c.len();
            c.retain(|task, _| live_tasks.iter().any(|t| t == task));
            dropped = before - c.len();
        });
        dropped
    }

    // ---- worked -----------------------------------------------------------
    //
    // What is left when a claim ends. An agent commonly works several tasks in
    // sequence, and the task it walked away from used to lose every trace of
    // it the moment the next claim overwrote the binding.
    //
    // Machine-local for the same reason claims are: it names a workspace, a
    // cwd and a host, none of which mean anything on another machine. The half
    // that belongs in git is the sentence in the task's own log, which `claim`,
    // `release` and `done` all write.

    /// task id -> the claim that ended, and how long it ran
    pub fn worked(&self) -> BTreeMap<String, Value> {
        match self.read_json("worked.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    pub fn set_worked(&self, task: &str, value: Value) {
        self.update_json("worked.json", |w| {
            w.insert(task.to_string(), value);
        });
    }

    /// One record per task, so this only grows with tasks — but a removed task
    /// would keep its ghost for ever without this.
    pub fn reap_worked(&self, live_tasks: &[String]) -> usize {
        let mut dropped = 0;
        self.update_json("worked.json", |w| {
            let before = w.len();
            w.retain(|task, _| live_tasks.iter().any(|t| t == task));
            dropped = before - w.len();
        });
        dropped
    }

    pub fn reap_bindings(&self, live_panes: &[String]) -> usize {
        let mut dropped = 0;
        self.update_json("bindings.json", |b| {
            let before = b.len();
            b.retain(|pane, _| live_panes.iter().any(|p| p == pane));
            dropped = before - b.len();
        });
        dropped
    }

    // ---- what a pane is called, at full length ----------------------------
    //
    // A label on the wire is cut to `cmd_agent::LABEL_MAX`, and the rule is
    // right: a backend sidebar is 26 columns, and a paragraph is not a name. What
    // was wrong is that the cut copy was the *only* copy — the pane label, the
    // workspace name and the `task` token all held 44 characters and the store
    // held nothing longer, so `panel --full`, which has a hundred columns to
    // draw in, had nothing longer to draw.
    //
    // Most names have another home already: a pane holding a task is named
    // after the task, and the task's title is in the store, whole. The one
    // string with nowhere else to live is a sentence from `wsp say`, and this
    // is where it lives — the agent module's ephemeral state, by the decision
    // recorded on robustness-026.
    //
    // Keyed on the pane, which is exactly as perishable as the label it is the
    // long form of, and holding both halves: `label` is what was put on the
    // wire and `full` is what it was cut from. A reader compares `label`
    // against what the pane is wearing *now* and uses `full` only if they
    // agree, so anything that renames a pane — a person, a claim, a release,
    // another tool — invalidates this by construction rather than by our
    // having remembered to clear it. The failure is then a truncated name,
    // which is what every surface had before, rather than a wrong one.
    //
    // **And the sentence itself, which is not a statement about a label.**
    // `said` is what the agent typed and `task` is the task its seat held when
    // it did (absent when it held none). It used to be kept only once backend
    // had taken the name, which read the record as a reading of what one
    // renderer drew — so on a seat no backend names, which since `compound-112`
    // is every seat on the ordinary machine, `wsp say` refused and the
    // sentence went nowhere (wsp-115, wsp-122). The two halves are two facts
    // with two invalidations, and neither writer touches the other's keys:
    // `label`/`full` go stale when the pane is renamed, `said` goes stale
    // when the seat's task changes, and a reader of each checks its own.

    /// pane id -> `{ label?, full?, said?, task? }`
    pub fn said(&self) -> BTreeMap<String, Value> {
        match self.read_json("said.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    /// Record what a pane's label was cut from. Nothing is stored when the
    /// label is already whole: an entry that says the same as the wire is one
    /// more thing to keep in step for no reading. Leaves the sentence alone —
    /// a rename is not the agent saying something else.
    pub fn set_said(&self, pane: &str, label: &str, full: &str) {
        self.update_json("said.json", |s| {
            let mut entry = match s.remove(pane) {
                Some(Value::Object(m)) => m,
                _ => serde_json::Map::new(),
            };
            match label == full {
                true => {
                    entry.remove("label");
                    entry.remove("full");
                }
                false => {
                    entry.insert("label".into(), json!(label));
                    entry.insert("full".into(), json!(full));
                }
            }
            if !entry.is_empty() {
                s.insert(pane.to_string(), Value::Object(entry));
            }
        });
    }

    /// Record the sentence a seat's agent said, and the task it held when it
    /// said it. Unconditional: no renderer has to have drawn it first, because
    /// on a surface that cannot draw it this is the only copy there is.
    pub fn set_sentence(&self, pane: &str, said: &str, task: Option<&str>) {
        self.update_json("said.json", |s| {
            let mut entry = match s.remove(pane) {
                Some(Value::Object(m)) => m,
                _ => serde_json::Map::new(),
            };
            entry.insert("said".into(), json!(said));
            match task {
                Some(t) => entry.insert("task".into(), json!(t)),
                None => entry.remove("task"),
            };
            s.insert(pane.to_string(), Value::Object(entry));
        });
    }

    pub fn clear_said(&self, pane: &str) -> bool {
        let mut removed = false;
        self.update_json("said.json", |s| removed = s.remove(pane).is_some());
        removed
    }

    /// Drop the long names of panes that are gone, on the same evidence and
    /// with the same reservation as [`Store::reap_bindings`].
    pub fn reap_said(&self, live_panes: &[String]) -> usize {
        let mut dropped = 0;
        self.update_json("said.json", |s| {
            let before = s.len();
            s.retain(|pane, _| live_panes.iter().any(|p| p == pane));
            dropped = before - s.len();
        });
        dropped
    }

    // ---- who spawned a seat --------------------------------------------
    //
    // `wsp-249`. A seat a governor spawned is a helper, and nothing else says
    // so: the claim is the task's, and a helper may hold none. So `spawn`
    // records the seat it was run from, and that seat's scope when it governs
    // one, here — keyed on the seat, like `said.json`, and reaped on the same
    // evidence as a binding, so it lasts exactly as long as the seat does.
    //
    // **Not on the binding, which is where `wsp-249` first put it.** A binding
    // is the claim's half in a seat: `release`, `done` and a hand-off clear it
    // while the agent goes on standing there, and a helper with no row has
    // none at all. Who spawned an agent is a fact about the seat, and a
    // binding with no task in it is a state every reader of bindings —
    // `doctor`'s quiet sweep, `reconcile`, a room's rename — would have to
    // learn to skip. Where a claim is made, `spawn` copies the record onto it,
    // which is what carries it to a new seat across a backend restart
    // (`cmd_agent::reconcile`) and a `wsp resume`.

    /// seat -> `{ seat, scope }`: the seat a `wsp spawn` was run from, and
    /// the scope it governed then (`null` when it governed none).
    pub fn spawned(&self) -> BTreeMap<String, Value> {
        match self.read_json("spawned.json") {
            Value::Object(m) => m.into_iter().collect(),
            _ => BTreeMap::new(),
        }
    }

    /// Record who spawned `seat`, or — `None`, a spawn nobody's seat ran —
    /// that nobody did. The second is written too, because a seat id can be
    /// reused and a person's spawn into it must not inherit a helper's record.
    pub fn set_spawned(&self, seat: &str, by: Option<&Value>) {
        self.update_json("spawned.json", |s| match by {
            Some(v) => {
                s.insert(seat.to_string(), v.clone());
            }
            None => {
                s.remove(seat);
            }
        });
    }

    /// Drop the records of seats that are gone, on the same evidence and with
    /// the same reservation as [`Store::reap_bindings`].
    pub fn reap_spawned(&self, live_panes: &[String]) -> usize {
        let mut dropped = 0;
        self.update_json("spawned.json", |s| {
            let before = s.len();
            s.retain(|pane, _| live_panes.iter().any(|p| p == pane));
            dropped = before - s.len();
        });
        dropped
    }

    /// Mark `seat`'s record ended at `at` (wsp-094): `wsp despawn` on a seat
    /// that is already gone, so the reading stops drawing it and the daemon's
    /// sweep forgets it. A seat with no record gets one holding only the end.
    /// The next `seat.started` of the same id clears it.
    pub fn end_spawned(&self, seat: &str, at: i64) {
        self.update_json("spawned.json", |s| {
            let rec = s.entry(seat.to_string()).or_insert_with(|| json!({}));
            if !rec.is_object() {
                *rec = json!({});
            }
            rec["ended"] = json!({ "at": at });
        });
    }

    /// Forget every trace of `seats` that keeps them in a reading
    /// (wsp-094): their `spawned.json` entries. For
    /// seats that are gone with nothing to say; `seat-memory.json` is a
    /// report's record over thirty days and is not touched.
    pub fn forget_seats(&self, seats: &[String]) -> usize {
        if seats.is_empty() {
            return 0;
        }
        let mut dropped = 0;
        for file in ["spawned.json"] {
            self.update_json(file, |m| {
                let before = m.len();
                m.retain(|k, _| !seats.contains(k));
                dropped += before - m.len();
            });
        }
        dropped
    }

    // ---- pins ---------------------------------------------------------
    //
    // A pin says *which project this room is working in*, read by `resolve`
    // to decide where a bare `wsp add` lands. That is a mandate with a
    // different word on it, and `compound-106` re-keys it exactly the way
    // `compound-092` stage B re-keyed mandates: onto the agent id, with the
    // reader accepting a legacy workspace-keyed row for one release and the
    // writer never producing one. See `cmd_mandate::from_map` — `resolve`'s
    // own pin lookup follows the same split between "the map" and "reading
    // it", for the same reason: two opinions on which shape a key is in is
    // how the two answers diverge.

    /// key (agent id, or — for one release — a legacy workspace id) ->
    /// project id
    pub fn pins(&self) -> BTreeMap<String, String> {
        match self.read_json("pins.json") {
            Value::Object(m) => m
                .into_iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                .collect(),
            _ => BTreeMap::new(),
        }
    }

    /// Always agent-keyed: a record written new should never be written in
    /// the shape this migration exists to leave behind.
    pub fn set_pin(&self, agent: &str, project: &str) {
        self.update_json("pins.json", |p| {
            p.insert(agent.to_string(), Value::String(project.to_string()));
        });
    }

    /// Clears whichever key holds the pin — the agent's, the legacy
    /// workspace's, or both — the same dual clear `clear_mandate` does and
    /// for the same reason: a clear that only knew the new shape would leave
    /// a pre-migration pin stuck.
    pub fn clear_pin(&self, agent: Option<&str>, workspace: &str) -> bool {
        let mut removed = false;
        self.update_json("pins.json", |p| {
            if let Some(a) = agent {
                removed |= p.remove(a).is_some();
            }
            removed |= p.remove(workspace).is_some();
        });
        removed
    }

    // ---- machine liveness -------------------------------------------------
    //
    // The other half of a machine, and state rather than store for two
    // reasons. Liveness has no business in git — a commit per reachability
    // flip would drown the history of the actual work — and it is *this
    // seat's* view: the same store is one directory, but whether `mb2` answers
    // is a fact about the connection between here and there, which the seat
    // owns and nobody else can write.
    //
    // Nothing here dials anything. The daemon's tunnel supervisor is the only
    // writer (wsp-045); everybody else — the panel, the machines view,
    // `backend::call` picking a socket — reads what it last wrote. A reader that
    // probed for itself would be a second opinion on reachability, and two
    // opinions is exactly the ambiguity that makes an offline machine look
    // like an empty one.

    /// Where the daemon forwards a machine's backend socket to.
    ///
    /// Named here rather than by whoever gets there first, because the process
    /// that creates it (the daemon) and the process that connects to it (any
    /// `backend::call` on an `@machine` id) are different processes that never
    /// speak — a convention each spelled out for itself would be a bug nobody
    /// could see. Under the state dir and not `/tmp`, so it goes when the
    /// state does.
    ///
    /// Kept short deliberately: a unix socket path is capped at 104 bytes on
    /// macOS, and `~/.local/state/wsp/sock/<name>.sock` leaves room for a long
    /// home directory and a long machine name without either being the thing
    /// that breaks.
    // Unused until the tunnel supervisor lands (wsp-045) and `backend::call`
    // learns to route on `@machine` (wsp-046). Here now because it is the
    // agreement between those two, and an agreement written down after the
    // fact is one that was guessed at twice.
    #[allow(dead_code)]
    pub fn machine_socket(&self, name: &str) -> PathBuf {
        self.state.join("sock").join(format!("{name}.sock"))
    }

    /// machine name -> what the daemon last saw of it.
    pub fn machines_live(&self) -> BTreeMap<String, MachineLive> {
        match self.read_json("machines.json") {
            Value::Object(m) => m.into_iter().map(|(k, v)| (k, MachineLive::from_value(&v))).collect(),
            _ => BTreeMap::new(),
        }
    }

    pub fn machine_live(&self, name: &str) -> Option<MachineLive> {
        self.machines_live().remove(name)
    }

    /// The daemon's tunnel supervisor is the only caller (wsp-045); see
    /// the section note above for why it is the only one.
    #[allow(dead_code)]
    pub fn set_machine_live(&self, name: &str, live: &MachineLive) {
        let v = live.to_value();
        self.update_json("machines.json", |m| {
            m.insert(name.to_string(), v);
        });
    }

    pub fn clear_machine_live(&self, name: &str) -> bool {
        let mut removed = false;
        self.update_json("machines.json", |m| removed = m.remove(name).is_some());
        removed
    }

    // ---- the roster ------------------------------------------------------
    //
    // What was running the last time anything looked: one row per agent pane,
    // with the session id that can bring it back. Written by `sync` on the tick
    // that feeds the agents section of the panel, so it is *the census a person
    // last saw* rather than a history — which is the whole of what makes it
    // safe to offer back after a restart.
    //
    // Ed, 2026-08-18, setting the boundary this file exists to enforce: "only
    // resume an agent if the user asks for it, or if it was ACTIVE at the
    // moment of the restart. Do not reload every agent the store has ever
    // seen." `events.jsonl` held 134 session records on the machine that was
    // said on, and a startup that walked those would open dozens of workspaces
    // nobody asked for. The log is still the reader of last resort for one id a
    // person names; it is never the source of a list.
    //
    // Overwritten whole, never appended to. A row that is not in the newest
    // census is not resumable — the agent ended, and an agent that ended is not
    // one a restart interrupted.

    /// The last census: what was running when anything last looked.
    pub fn roster(&self) -> Vec<Value> {
        match self.read_json("resumable.json").get("rows") {
            Some(Value::Array(rows)) => rows.clone(),
            _ => Vec::new(),
        }
    }

    /// Replace it. Silent when the rows have not changed, because this runs on
    /// every daemon tick and an unchanged file rewritten every twenty seconds
    /// is wear for no reader — which is also why the timestamp is beside the
    /// rows rather than on each one, where it would make every tick a change.
    pub fn set_roster(&self, rows: Vec<Value>) -> bool {
        if self.roster() == rows {
            return false;
        }
        self.write_json("resumable.json", &json!({ "at": util::now_iso(), "rows": rows }));
        true
    }

    /// The census a restart interrupted, held back from being overwritten.
    ///
    /// The roster is rewritten on every tick, and the tick after a restart
    /// writes an empty one — so the thing worth offering has a lifetime of
    /// about twenty seconds unless something takes a copy. This is that copy:
    /// written once, when the daemon comes up and finds a census none of whose
    /// agents are running, and cleared the moment a person has answered the
    /// question. It is not a second roster and nothing keeps it current.
    pub fn held(&self) -> Vec<Value> {
        match self.read_json("resume-held.json").get("rows") {
            Some(Value::Array(rows)) => rows.clone(),
            _ => Vec::new(),
        }
    }

    pub fn set_held(&self, rows: Vec<Value>) {
        self.write_json("resume-held.json", &json!({ "at": util::now_iso(), "rows": rows }));
    }

    /// When the held census was taken — the roster's own timestamp, carried
    /// over, because what a person is told is how long ago they were running.
    pub fn held_at(&self) -> String {
        self.read_json("resume-held.json")
            .get("at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    /// The question has been answered. Asked once per restart, and a list that
    /// is offered forever is a list nobody reads.
    pub fn clear_held(&self) {
        let _ = fs::remove_file(self.state_file("resume-held.json"));
    }

    /// One row taken off the offer, by the session it names.
    ///
    /// Exact where the liveness filter is inferential: an agent that has just
    /// been resumed is known to be back by the thing that brought it back, and
    /// waiting for it to reappear in a census under the same id is a guess
    /// about somebody else's runtime. Both are wanted — the filter catches the
    /// agent that never died — but this is the one that cannot be wrong.
    pub fn forget_held(&self, session: &str) {
        let rows: Vec<Value> = self
            .held()
            .into_iter()
            .filter(|r| r.get("session").and_then(Value::as_str) != Some(session))
            .collect();
        match rows.is_empty() {
            true => self.clear_held(),
            false => self.write_json(
                "resume-held.json",
                &json!({ "at": self.held_at(), "rows": rows }),
            ),
        }
    }

    /// Every event of one kind, oldest first, as the `data` each carried.
    ///
    /// The event log's first *reader*, and it exists because of what
    /// `render-061` had to decide: how far back a resume reaches. A binding and
    /// a seat each hold one session at a time and are dropped when the pane or
    /// the workspace goes; `events.jsonl` is append-only and holds every
    /// session that has ever been learned. So the record is the truth and this
    /// is the fallback — reached only when the record is gone, and never
    /// allowed to overrule one that is still there, because an id in the log
    /// may have been superseded by a `/clear` the log also recorded.
    ///
    /// Whole-file, and deliberately not indexed. It is 134 lines on the machine
    /// this was written on and it is read when a person types `wsp resume`,
    /// which is not a hot path; the substring test before the parse is what
    /// keeps it from being one if the file grows.
    pub fn events_of(&self, kind: &str) -> Vec<Value> {
        let Ok(text) = fs::read_to_string(self.state_file("events.jsonl")) else {
            return Vec::new();
        };
        let needle = format!("\"kind\":\"{kind}\"");
        text.lines()
            .filter(|l| l.contains(&needle))
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v.get("kind").and_then(Value::as_str) == Some(kind))
            .filter_map(|v| v.get("data").cloned())
            .collect()
    }

    pub fn log_event(&self, kind: &str, data: Value) {
        let _ = fs::create_dir_all(&self.state);
        let line = json!({ "ts": util::now_iso(), "kind": kind, "data": data });
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state_file("events.jsonl"))
        {
            let _ = writeln!(f, "{line}");
        }
        self.run_hook(kind, &line);
    }

    /// `~/wsp/hooks/on-<kind>` gets the event JSON on stdin. Failures are
    /// deliberately silent — a broken hook must never break a write.
    fn run_hook(&self, kind: &str, payload: &Value) {
        let hook = self.root.join("hooks").join(format!("on-{kind}"));
        if !hook.is_file() {
            return;
        }
        use std::process::Stdio;
use wsp_base::calls::Command;
        if let Ok(mut child) = Command::new(&hook)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(payload.to_string().as_bytes());
            }
            let _ = child.wait();
        }
    }

    // ---- git ------------------------------------------------------------
    //
    // A commit here says one command did one thing, and it is the only record
    // of who did what in a store several agents write to at once. `add -A`
    // could not keep that promise: it committed the whole store, so whoever
    // ran a command next took everything anybody else had written and landed
    // it under their own message. Nothing was ever lost that way — what went
    // was the attribution, and the ability to revert one change without the
    // other.
    //
    // So the store remembers what it wrote and commits exactly that. The
    // record is kept here rather than threaded through the callers because
    // the set is assembled by helpers several layers down — a claim hands
    // other tasks off, `project rm` rewrites every task it orphans, an
    // archive sweep moves as many files as it finds — and a caller that
    // forgot one would silently leave it uncommitted, which is the same
    // invisible failure in a new place.

    /// Note a file written to the store, for the commit at the end of the
    /// command. Callers that write a store file without going through the
    /// save/archive methods — `init`'s README, `project rm`'s deletion, an
    /// editor let loose on a task — have to say so themselves.
    pub fn wrote(&self, path: impl Into<PathBuf>) {
        noted_write();
        self.written.borrow_mut().insert(path.into());
    }

    /// Commit the files this command wrote, and nothing else.
    ///
    /// A no-op when it wrote nothing, so a command that only sometimes touches
    /// the store can call it unconditionally.
    pub fn git_commit(&self, msg: &str) {
        let paths: Vec<PathBuf> = std::mem::take(&mut *self.written.borrow_mut())
            .into_iter()
            // Relative to the root, because that is where git is being run and
            // a root reached through a symlink does not match its own absolute
            // paths as a pathspec.
            .map(|p| p.strip_prefix(&self.root).unwrap_or(&p).to_path_buf())
            .collect();
        if paths.is_empty() {
            return;
        }
        self.commit(msg, &paths);
    }

    /// `wsp init`, whose subject is the store itself rather than anything in
    /// it. The one command that legitimately wants everything.
    pub fn git_commit_all(&self, msg: &str) {
        self.written.borrow_mut().clear();
        self.commit(msg, &[PathBuf::from(".")]);
    }

    fn commit(&self, msg: &str, paths: &[PathBuf]) {
        if std::env::var_os("WSP_NO_COMMIT").is_some() || !self.root.join(".git").exists() {
            return;
        }
        let spec: Vec<&OsStr> = paths.iter().map(|p| p.as_os_str()).collect();

        // The `add` is not optional: a pathspec is matched against what git
        // already knows, so a task that has just been created matches nothing
        // until it is in the index.
        //
        // The `--` on the commit matters as much. A commit with paths takes
        // its content from the *working tree* and bypasses the index, so a
        // concurrent `add -A` in another agent's process cannot widen this
        // commit in the moment between the two calls — and whatever that agent
        // had staged is still staged afterwards, untouched.
        let mut add: Vec<&OsStr> = vec![OsStr::new("add"), OsStr::new("--")];
        add.extend(&spec);
        self.git(&add);

        // No HEAD is a store git has just been initialised in, where there is
        // nothing to diff against and the first commit takes what is staged.
        let born = self
            .git(&[OsStr::new("rev-parse"), OsStr::new("--verify"), OsStr::new("-q"), OsStr::new("HEAD")])
            .is_some();

        let mut cmd: Vec<&OsStr> = vec![OsStr::new("commit"), OsStr::new("-q"), OsStr::new("-m"), OsStr::new(msg)];
        if born {
            // Nothing to say. A `mutate` that changed no bytes, or a file
            // written back exactly as it was found — an empty commit is noise
            // and `git commit` would fail on it anyway.
            let mut diff: Vec<&OsStr> = vec![
                OsStr::new("diff"),
                OsStr::new("--cached"),
                OsStr::new("--quiet"),
                OsStr::new("HEAD"),
                OsStr::new("--"),
            ];
            diff.extend(&spec);
            if self.git(&diff).is_some() {
                return;
            }
            cmd.push(OsStr::new("--"));
            cmd.extend(&spec);
        }

        // `git commit` takes a lock, and with several agents writing a few
        // times a minute two of them land together often enough to matter.
        // Under `add -A` a commit lost that way was swept up by the next one;
        // now it would sit uncommitted until something else happened to touch
        // the same file, so it is worth waiting out — and worth saying so if
        // waiting does not help. Silence here is what let the original defect
        // run for a day.
        let mut said = String::new();
        for wait in [20, 80, 200] {
            match self.git_raw(&cmd) {
                Some(out) if out.status.success() => return,
                Some(out) => said = String::from_utf8_lossy(&out.stderr).into_owned(),
                None => {}
            }
            std::thread::sleep(Duration::from_millis(wait));
        }
        // And kept as written, so the next commit this process makes takes
        // them too: a path dropped here is uncommitted until a person
        // notices (`wsp-433`).
        self.written.borrow_mut().extend(paths.iter().map(|p| self.root.join(p)));
        eprintln!(
            "wsp: could not commit {} — the change is on disk; `git -C {} status`",
            paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(" "),
            util::contract(&self.root)
        );
        if said.to_ascii_lowercase().contains("gpg failed to sign") {
            eprintln!(
                "wsp: git could not sign the store's commit; `wsp doctor --fix-identity` sets commit.gpgsign=false repo-locally (nothing else changed)"
            );
        }
        if identity_refused(&said) {
            eprintln!(
                "wsp: git has no identity to commit as in this store; `wsp doctor --fix-identity` gives it its own ({GIT_NAME} <{GIT_EMAIL}>, repo-local only; and commit.gpgsign=false repo-locally only if signing is what fails), then `git -C {r} add -A && git -C {r} commit -m 'wsp: store changes'` commits what is on disk", r = util::contract(&self.root)
            );
        }
    }

    /// `Some` when git said yes. Output is captured rather than inherited so a
    /// commit never prints over whatever the command is saying.
    fn git(&self, args: &[&OsStr]) -> Option<std::process::Output> {
        self.git_raw(args).filter(|out| out.status.success())
    }

    /// Git's answer whether or not it was yes, for the caller that wants to say
    /// why it was no.
    fn git_raw(&self, args: &[&OsStr]) -> Option<std::process::Output> {
        self.git_raw_env(args, &[])
    }

    fn git_raw_env(&self, args: &[&OsStr], extra: &[(&str, &OsStr)]) -> Option<std::process::Output> {
        let mut cmd = wsp_base::calls::Command::new("git");
        cmd.arg("-C")
            .arg(&self.root)
            // A wsp run from a hook or a git alias inherits the repo it was
            // called from; the store is the one this means.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            // The commit procedure has agents working through a private index.
            // A wsp command run from inside one would otherwise stage into it
            // and be committed later, by hand, as part of somebody's patch.
            .env_remove("GIT_INDEX_FILE");
        for (key, value) in &self.git_env {
            match value {
                Some(v) => cmd.env(key, v),
                None => cmd.env_remove(key),
            };
        }
        for (key, value) in extra {
            cmd.env(key, value);
        }
        cmd.args(args).output().ok()
    }

    /// The identity keys the store needs to commit on a machine whose global
    /// git config gives it none, and which of them this repo does not set.
    /// Only the repo's own `.git/config` is asked: a global identity is the
    /// user's and is neither read nor written here.
    pub fn git_identity_missing(&self) -> Vec<&'static str> {
        if !self.root.join(".git").exists() {
            return Vec::new();
        }
        IDENTITY_SETTINGS
            .iter()
            .filter(|(key, _)| {
                let set = self
                    .git(&[OsStr::new("config"), OsStr::new("--local"), OsStr::new("--get"), OsStr::new(key)])
                    .is_some();
                !set
            })
            .map(|(key, _)| *key)
            .collect()
    }

    /// Whether git, run in the store, has an author and committer to commit as
    /// — its own, the user's global one, or the environment's.
    pub fn git_has_identity(&self) -> bool {
        ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"]
            .iter()
            .all(|var| self.git(&[OsStr::new("var"), OsStr::new(var)]).is_some())
    }

    /// Whether a commit made now in the store would succeed: a real probe, so
    /// a broken identity and a broken signer (`commit.gpgsign=true` with a
    /// program that does not work here) both read as "no". It runs
    /// `git commit-tree` on the empty tree, signed when `commit.gpgsign` is on, with its
    /// object directory pointed at a scratch directory that is removed again:
    /// no ref moves and no object is left in the store.
    pub fn git_can_commit(&self) -> bool {
        self.probe_commit(false)
    }

    fn probe_commit(&self, without_signing: bool) -> bool {
        const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
        if !self.root.join(".git").exists() {
            return self.git_has_identity();
        }
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "wsp-commit-probe-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        if std::fs::create_dir_all(&scratch).is_err() {
            return false;
        }
        // `commit-tree` does not read `commit.gpgsign` itself (`commit` does),
        // so the probe asks for it and signs exactly when `commit` would.
        let signs = !without_signing
            && matches!(
                self.git(&["config", "--type=bool", "--get", "commit.gpgsign"].map(OsStr::new)),
                Some(out) if String::from_utf8_lossy(&out.stdout).trim() == "true"
            );
        let mut args: Vec<&OsStr> = vec![OsStr::new("commit-tree")];
        if signs {
            args.push(OsStr::new("-S"));
        }
        args.extend([EMPTY_TREE, "-m", "probe"].map(OsStr::new));
        let ok = matches!(
            self.git_raw_env(&args, &[("GIT_OBJECT_DIRECTORY", scratch.as_os_str())]),
            Some(out) if out.status.success()
        );
        let _ = std::fs::remove_dir_all(&scratch);
        ok
    }

    /// What stops the store committing, in words, or `None` when it can.
    pub fn git_commit_fault(&self) -> Option<&'static str> {
        if self.git_can_commit() {
            None
        } else if !self.git_has_identity() {
            Some("git has no identity to commit as")
        } else if self.probe_commit(true) {
            Some("git cannot sign the commit (commit.gpgsign is on and the signer does not work here)")
        } else {
            Some("git cannot commit here")
        }
    }

    /// Repair a store git cannot commit in, repo-local, never the user's
    /// global config, and only what is at fault: the missing identity keys
    /// when git has no identity, and `commit.gpgsign=false` only when signing
    /// is what then still fails. A store whose commits work is left exactly as
    /// it is, signed or not.
    ///
    /// Returns what it set; `Err` names each `git config` that failed, so a
    /// repair that did not happen is not reported as one that did.
    pub fn git_ensure_identity(&self) -> Result<Vec<&'static str>, String> {
        if self.git_can_commit() {
            return Ok(Vec::new());
        }
        let mut filled = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        let set = |key: &'static str, value: &str| -> Result<&'static str, String> {
            match self.git_raw(&[OsStr::new("config"), OsStr::new("--local"), OsStr::new(key), OsStr::new(value)]) {
                Some(out) if out.status.success() => Ok(key),
                Some(out) => Err(format!("`git config {key}`: {}", String::from_utf8_lossy(&out.stderr).trim())),
                None => Err(format!("`git config {key}`: git did not run")),
            }
        };
        if !self.git_has_identity() {
            for key in self.git_identity_missing() {
                let value = IDENTITY_SETTINGS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v).unwrap_or_default();
                match set(key, value) {
                    Ok(k) => filled.push(k),
                    Err(e) => failed.push(e),
                }
            }
        }
        if failed.is_empty() && !self.git_can_commit() && self.probe_commit(true) {
            match set("commit.gpgsign", "false") {
                Ok(k) => filled.push(k),
                Err(e) => failed.push(e),
            }
        }
        match failed.is_empty() {
            true => Ok(filled),
            false => Err(failed.join("; ")),
        }
    }

    /// Make the store a git repo. A NEW repo gets repo-local
    /// `commit.gpgsign=false` (store commits are bookkeeping; signing every
    /// write would prompt for a key on each one) and, only if git then still
    /// cannot commit, the identity keys it lacks. An EXISTING repo is never
    /// changed here: `wsp doctor --fix-identity` is the way to repair one.
    pub fn git_init(&self) {
        if self.root.join(".git").exists() {
            return;
        }
        let made = self.git_raw(&[OsStr::new("init"), OsStr::new("-q")]);
        if !matches!(&made, Some(o) if o.status.success()) {
            eprintln!("wsp: `git init` failed in {}", util::contract(&self.root));
            return;
        }
        let off = self.git_raw(&[OsStr::new("config"), OsStr::new("--local"), OsStr::new("commit.gpgsign"), OsStr::new("false")]);
        if !matches!(&off, Some(o) if o.status.success()) {
            eprintln!("wsp: could not set commit.gpgsign=false in the new store");
        }
        if let Err(e) = self.git_ensure_identity() {
            eprintln!("wsp: could not give the store a git identity: {e}");
        }
    }
}

/// The name the store commits as, when the repo sets none of its own.
pub const GIT_NAME: &str = "wsp";
/// A placeholder that cannot route: `.invalid` is reserved (RFC 2606), so a
/// commit made as the store never looks like anybody's real address.
pub const GIT_EMAIL: &str = "wsp@wsp.invalid";
/// Repo-local identity keys filled when git has no identity to commit as.
const IDENTITY_SETTINGS: [(&str, &str); 2] = [("user.name", GIT_NAME), ("user.email", GIT_EMAIL)];

/// How long a claim lives, in seconds (`wsp-409`): `$WSP_CLAIM_TTL` as a
/// duration (`7d`, `36h`, `90m`, `5s`; a bare number is seconds), 7 days when
/// unset or unreadable, and `off` for no expiry at all — what every claim was
/// before this, and the rollback. `None` is "never expires".
pub fn claim_ttl() -> Option<i64> {
    claim_ttl_of(std::env::var("WSP_CLAIM_TTL").ok().as_deref())
}

const DEFAULT_CLAIM_TTL_S: i64 = 7 * 86_400;

fn claim_ttl_of(v: Option<&str>) -> Option<i64> {
    let v = v.map(str::trim).filter(|v| !v.is_empty());
    let Some(v) = v else { return Some(DEFAULT_CLAIM_TTL_S) };
    if v.eq_ignore_ascii_case("off") {
        return None;
    }
    let (num, unit) = match v.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((i, _)) => v.split_at(i),
        None => (v, "s"),
    };
    let mult = match unit.trim().to_ascii_lowercase().as_str() {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 7 * 86_400,
        _ => return Some(DEFAULT_CLAIM_TTL_S),
    };
    match num.parse::<i64>() {
        Ok(n) if n > 0 => Some(n.saturating_mul(mult)),
        _ => Some(DEFAULT_CLAIM_TTL_S),
    }
}

/// Put `expires` (claimed_at + ttl, RFC 3339) and `ttl_s` on a claim record
/// about to be written, from its own `claimed_at`. Under `WSP_CLAIM_TTL=off`
/// neither is written. Only a fresh claim goes through this: a record
/// rewritten to add a session keeps the `expires` it was given.
pub fn stamp_claim_expiry(claim: &mut Value) {
    let Some(ttl) = claim_ttl() else { return };
    let at = claim.get("claimed_at").and_then(|c| c.as_str()).map(util::epoch_of).filter(|s| *s > 0);
    let at = at.unwrap_or_else(util::epoch_secs);
    if let Some(o) = claim.as_object_mut() {
        o.insert("expires".into(), json!(util::iso_at(at + ttl)));
        o.insert("ttl_s".into(), json!(ttl));
    }
}

/// The expiry a claim record carries, in epoch seconds; `None` when it has
/// none (a record from before `wsp-409`) or it cannot be read.
pub fn record_expires(rec: &Value) -> Option<i64> {
    rec.get("expires").and_then(|e| e.as_str()).map(util::epoch_of).filter(|s| *s > 0)
}

/// Whether a failed `git commit` said it was for want of an identity.
fn identity_refused(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("tell me who you are")
        || s.contains("unable to auto-detect email")
        || s.contains("empty ident name")
        || s.contains("author identity unknown")
}

/// Replace whole identifier tokens using `map`, returning the text and how many
/// were replaced.
///
/// A token is a maximal run of `[A-Za-z0-9_-]`, which is what makes this safe
/// to run over prose, frontmatter and raw JSON alike. Three properties follow
/// from taking maximal runs, and all three are load-bearing:
///
/// - `wspt-260815-005` is one token, so an id is never matched inside a longer
///   word. `[robustness-002]` is not, because `[` cannot be in a token.
/// - A token is looked up once and emitted, never re-examined, so one entry in
///   the map can never rewrite what another entry just produced.
/// - An id holds no character that JSON quotes or escapes, so applying this to
///   the raw text of a state file needs no parse and can produce nothing that
///   fails to reparse.
pub fn substitute_tokens(text: &str, map: &BTreeMap<String, String>) -> (String, usize) {
    fn is_tok(c: char) -> bool {
        c.is_ascii_alphanumeric() || c == '-' || c == '_'
    }
    let mut out = String::with_capacity(text.len());
    let mut n = 0usize;
    let mut rest = text;
    while !rest.is_empty() {
        match rest.find(is_tok) {
            None => {
                out.push_str(rest);
                break;
            }
            Some(start) => {
                out.push_str(&rest[..start]);
                let tail = &rest[start..];
                let end = tail.find(|c: char| !is_tok(c)).unwrap_or(tail.len());
                let tok = &tail[..end];
                match map.get(tok) {
                    Some(to) => {
                        out.push_str(to);
                        n += 1;
                    }
                    None => out.push_str(tok),
                }
                rest = &tail[end..];
            }
        }
    }
    (out, n)
}

/// Write via temp file + rename so a reader never sees a half-written task.
thread_local! {
    /// Every write this thread has made through [`replace`] or announced with
    /// [`Store::wrote`]: what tells a [`Store::steady`] pass that its own write
    /// has moved the store under it, so the next reading looks again.
    ///
    /// Per thread because a `Store` is: it is not `Sync`, so the pass and the
    /// writes it must notice are on one thread, and another thread's write is
    /// another writer's, seen by the next pass like another process's.
    static WRITES: Cell<u64> = const { Cell::new(0) };
}

fn noted_write() {
    WRITES.with(|w| w.set(w.get() + 1));
}

fn writes() -> u64 {
    WRITES.with(Cell::get)
}

pub fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    replace(path, contents, true)
}

/// The same, without waiting for the disk.
///
/// The rename is what a *reader* depends on, and it is here either way: nobody
/// ever sees half a file. The `fsync` is about the machine losing power between
/// the write and the read, and it is the expensive half — on APFS it is
/// milliseconds, which is nothing once a day and a great deal several times a
/// second.
///
/// So: durable for anything a person would have to type again, and this for
/// state that is only true while a process is up and is rewritten by that
/// process within a tick, or is a cache the next reading rebuilds — the task
/// heads file is the case — see `Store::save_heads`.
pub fn write_atomic_unsynced(path: &Path, contents: &str) -> std::io::Result<()> {
    replace(path, contents, false)
}

fn replace(path: &Path, contents: &str, durable: bool) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|x| x.to_str()).unwrap_or("wsp"),
        std::process::id()
    ));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(contents.as_bytes())?;
        if durable {
            f.sync_all()?;
        }
    }
    fs::rename(&tmp, path)?;
    noted_write();
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// What `cycle.log` was told this thread, in order.
    pub static SAID: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// One dated line in `cycle.log`, **appended to the file**, and the one way a
/// run or a repair says anything.
///
/// **The file, whoever is running this.** A run step is taken by three kinds of
/// process, and stdout is a different place in each: a `wsp worklist advance`
/// this module [`launch`]es has `cycle.log` as its stdout, the daemon's tick
/// takes [`step`] inline and its stdout is launchd's `daemon.log`, and a verb a
/// person or an agent runs has their terminal. There used to be two writers:
/// `stamp`, stdout only, which every run step used, and this, file only, which
/// the reconciler used because the daemon's stdout is a file nobody reads for a
/// run. Then the daemon's tick started a verifier inline (`wsp-222`, on
/// `wsp-212`'s live proof): its `spawn wsp-217 --agent --verify` and `started
/// wsp-217` went to `daemon.log`, and a governor reading `cycle.log` saw the
/// barrier go from waiting to a verdict with nothing started in between. A
/// `wsp reopen`'s `tell` lines were the same, on the caller's terminal only.
///
/// **Echoed to stdout only when stdout is not a file** — see [`a_reader`]. A
/// launched child's stdout *is* `cycle.log`, and echoing there wrote every line
/// twice (`wsp-217`); the daemon's is `daemon.log`. A terminal or an agent's
/// pipe is somebody reading what the verb they ran did, which is what `stamp`
/// gave them and what they still get.
pub fn log_line(store: &Store, line: &str) {
    // The in-memory record is for the tests to read what was said; the file is
    // written whatever that says, because a test asserting on a record the same
    // function produced proves nothing about the file. The isolated store a
    // test uses is a throwaway directory, so writing it costs nothing and keeps
    // this assertion honest. Nothing is echoed under test: the harness's stdout
    // is whatever ran it, and the decision is [`a_reader`]'s, tested alone.
    #[cfg(any(test, feature = "test-support"))]
    SAID.with(|s| s.borrow_mut().push(line.to_string()));
    let at = util::now_iso();
    if let Ok(mut out) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(store.state_file("cycle.log"))
    {
        use std::io::Write;
        let _ = writeln!(out, "{at} {line}");
    }
    #[cfg(not(any(test, feature = "test-support")))]
    if a_reader(stdout_meta().as_ref()) {
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), "{at} {line}");
    }
}

/// Whether this process's stdout is somebody reading, from what it is.
///
/// **A regular file is a log, and not one of ours to write twice**: `cycle.log`
/// itself under [`launch`], `daemon.log` under launchd. Anything else — a
/// terminal, an agent's pipe, `/dev/null`, or a stdout nobody could look at — is
/// echoed to, which costs nothing where nobody reads it.
pub fn a_reader(stdout: Option<&std::fs::Metadata>) -> bool {
    !stdout.is_some_and(|m| m.is_file())
}

#[cfg(not(any(test, feature = "test-support")))]
fn stdout_meta() -> Option<std::fs::Metadata> {
    use std::os::fd::AsFd;
    let fd = std::io::stdout().as_fd().try_clone_to_owned().ok()?;
    std::fs::File::from(fd).metadata().ok()
}

#[cfg(test)]
thread_local! {
    /// A test's look at the store once [`Store::rename_tasks`] has moved the
    /// files and rewritten the ids in them: the window a reader once found
    /// neither id in.
    static AFTER_MOVE: std::cell::RefCell<Option<Box<dyn Fn(&Store)>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Group, WorklistStatus};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn lock_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wsp-lock-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A reader between a renaming's file moves and the end of its walk finds
    /// the task by its old id: the record of what became what is written
    /// before any file moves. (Written last, `wsp show <old>` in that window
    /// said "no such task": the hub sync renaming a provisional id at
    /// reconnect, `tests/hub_sync.rs`.)
    #[test]
    fn rename_a_reader_mid_rename_finds_the_task_by_its_old_id() {
        let store = scratch("rename-mid");
        let t = Task::new("renamed under a reader", "alpha-002");
        store.save_task(&t).unwrap();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
        let saw = seen.clone();
        AFTER_MOVE.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |s: &Store| {
                // Another process reads the files as they are: a fresh store on the same paths.
                let fresh = Store::at(s.root.clone(), s.state.clone());
                *saw.borrow_mut() = Some(matches!(fresh.resolve_task("alpha-002"), Found::One(t) if t.title == "renamed under a reader"));
            }))
        });
        store.rename_tasks(&BTreeMap::from([("alpha-002".to_string(), "alpha-003".to_string())])).unwrap();
        AFTER_MOVE.with(|h| *h.borrow_mut() = None);
        assert_eq!(*seen.borrow(), Some(true), "mid-rename, the old id finds the task");
        assert!(matches!(store.resolve_task("alpha-002"), Found::One(t) if t.id == "alpha-003"));
    }

    /// A move that fails (its destination is a real task) leaves `ids.json` as it was.
    #[test]
    fn rename_a_failed_move_puts_the_record_back() {
        let store = scratch("rename-fail");
        store.save_task(&Task::new("one", "alpha-001")).unwrap();
        store.save_task(&Task::new("two", "alpha-002")).unwrap();
        assert!(store.rename_tasks(&BTreeMap::from([("alpha-001".to_string(), "alpha-002".to_string())])).is_err());
        assert!(store.renamed_ids().is_empty(), "{:?}", store.renamed_ids());
        assert!(matches!(store.resolve_task("alpha-001"), Found::One(t) if t.title == "one"));
    }

    /// `wsp-185`: a renumbering into a workspace stamps a row and its sub-task
    /// and piece, parents first, and the old ids still resolve.
    #[test]
    fn renumber_into_files_the_renamed_rows_in_the_workspace() {
        let store = scratch("renumber-into");
        proj(&store, "wsp", "");
        let ws: WorkspaceId = "shared:core".parse().unwrap();
        let mut row = Task::new("the row", "wsp-001");
        row.project = Some("wsp".into());
        store.save_task(&row).unwrap();
        let mut sub = Task::new("the sub", "wsp-002");
        sub.project = Some("wsp".into());
        sub.parent = Some("wsp-001".into());
        store.save_task(&sub).unwrap();
        let mut piece = Task::new("the piece", "wsp-001-1");
        piece.project = Some("wsp".into());
        store.save_task(&piece).unwrap();

        let map = BTreeMap::from([
            ("wsp-001".to_string(), "wsp-101".to_string()),
            ("wsp-002".to_string(), "wsp-102".to_string()),
            ("wsp-001-1".to_string(), "wsp-101-1".to_string()),
        ]);
        store.renumber_into(&map, &ws, &[]).unwrap();

        for id in ["wsp-101", "wsp-102", "wsp-101-1"] {
            assert_eq!(store.task(id).unwrap().workspace, ws, "{id}");
        }
        assert!(store.task("wsp-001").is_none());
        assert_eq!(store.task("wsp-102").unwrap().parent.as_deref(), Some("wsp-101"));
        assert_eq!(store.find_task("wsp-001").unwrap().id, "wsp-101", "the old id still resolves");
    }

    /// `wsp-409`: a claim carries when it expires, `off` writes none, and a
    /// record from before this never expires.
    #[test]
    fn a_claim_records_when_it_expires() {
        assert_eq!(claim_ttl_of(None), Some(7 * 86_400));
        assert_eq!(claim_ttl_of(Some("36h")), Some(36 * 3600));
        assert_eq!(claim_ttl_of(Some("5s")), Some(5));
        assert_eq!(claim_ttl_of(Some("7d")), Some(7 * 86_400));
        assert_eq!(claim_ttl_of(Some("off")), None);
        assert_eq!(claim_ttl_of(Some("nonsense")), Some(7 * 86_400));

        let d = lock_dir("claim-ttl");
        let store = Store::at(d.join("root"), d.join("state"));
        let claim = || json!({ "workspace": "w", "claimed_at": "2026-11-23T10:00:00Z" });

        std::env::set_var("WSP_CLAIM_TTL", "36h");
        let mut c = claim();
        stamp_claim_expiry(&mut c);
        store.set_claim("t-1", c);
        let rec = store.claims()["t-1"].clone();
        assert_eq!(rec["expires"], "2026-11-24T22:00:00Z");
        assert_eq!(rec["ttl_s"], 36 * 3600);
        assert_eq!(
            store.claim_expires("t-1"),
            Some(util::epoch_of("2026-11-23T10:00:00Z") + 36 * 3600)
        );

        std::env::set_var("WSP_CLAIM_TTL", "off");
        let mut c = claim();
        stamp_claim_expiry(&mut c);
        store.set_claim("t-2", c);
        assert!(store.claims()["t-2"].get("expires").is_none());
        assert_eq!(store.claim_expires("t-2"), None);
        std::env::remove_var("WSP_CLAIM_TTL");

        store.set_claim("t-3", json!({ "workspace": "w" }));
        assert_eq!(store.claim_expires("t-3"), None, "an old record never expires");
        assert_eq!(store.claim_expires("nobody"), None);
    }

    /// `wsp-410`: renewing moves `expires` forward and never back, and leaves a
    /// record with no `expires`, and a task nobody holds, alone.
    #[test]
    fn renewing_a_claim_moves_its_expiry_forward_and_never_back() {
        let d = lock_dir("claim-renew");
        let store = Store::at(d.join("root"), d.join("state"));
        let at = util::epoch_of("2026-11-23T10:00:00Z");
        store.set_claim("t-1", json!({ "workspace": "w", "expires": util::iso_at(at) }));
        store.set_claim("t-2", json!({ "workspace": "w" }));

        assert!(store.renew_claim("t-1", at + 3600));
        assert_eq!(store.claim_expires("t-1"), Some(at + 3600));
        assert!(!store.renew_claim("t-1", at + 60), "never back");
        assert!(!store.renew_claim("t-1", at + 3600), "not to the same instant either");
        assert_eq!(store.claim_expires("t-1"), Some(at + 3600));

        assert!(!store.renew_claim("t-2", at + 3600));
        assert!(store.claims()["t-2"].get("expires").is_none(), "no expiry is not given one");
        assert!(!store.renew_claim("nobody", at + 3600));
        assert!(!store.claims().contains_key("nobody"));
    }

    /// `wsp-663`: outside a step a busy lock is carried on past; inside one
    /// it is waited for, and taken once its holder lets go.
    #[test]
    fn a_strict_lock_waits_for_the_holder_where_a_loose_one_carries_on() {
        let d = lock_dir("strict");
        let path = d.join(".lock");
        fs::write(&path, "1 held\n").unwrap();
        let patience = Duration::from_millis(60);
        let stale = Duration::from_secs(30);
        assert_eq!(take_lock(&path, patience, stale, false), Taken::Without);
        assert!(path.exists(), "carried on past, and left to its holder");

        let p = path.clone();
        let freed = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            fs::remove_file(&p).unwrap();
        });
        let t = Instant::now();
        assert_eq!(take_lock(&path, patience, stale, true), Taken::Took);
        assert!(t.elapsed() >= Duration::from_millis(200), "it waited for the holder");
        freed.join().unwrap();
        let _ = fs::remove_dir_all(&d);
    }

    /// A `locked` that carried on without the lock leaves the holder's file
    /// where it is: removing it handed the lock to the next process in while
    /// its holder was still inside.
    #[test]
    fn a_lock_carried_on_past_is_not_removed_from_under_its_holder() {
        let store = scratch("lock-holder");
        let _ = fs::create_dir_all(&store.state);
        fs::write(store.lock_path(), "1 held\n").unwrap();
        assert_eq!(store.locked(|| 7), 7);
        assert!(store.lock_path().exists(), "the holder's lock is still the holder's");
        fs::remove_file(store.lock_path()).unwrap();
        strictly(|| store.locked(|| ()));
        assert!(!store.lock_path().exists(), "a lock taken is given back");
    }

    /// The daemon marker is state and not work: a daemon starting must not look
    /// to every panel on the machine like something changed in the store, or
    /// every backend restart would repaint twenty-two of them for nothing. And it
    /// keys on the state directory, which is what makes a sandbox's daemon and
    /// the live one two daemons rather than a fight — the argument is in
    /// [`crate::daemon`].
    #[test]
    fn the_daemon_marker_says_which_process_holds_which_store() {
        let store = scratch("daemon-marker");
        assert_eq!(store.daemon_holder(), None, "an unclaimed store names nobody");
        let before = store.fingerprint();

        store.set_daemon_holder(22121);
        assert_eq!(store.fingerprint(), before, "a daemon starting is not a change to the work");
        let (pid, since) = store.daemon_holder().expect("the store was claimed");
        assert_eq!(pid, 22121);
        assert!(since.starts_with("20"), "no timestamp to say how long it has held it: {since:?}");

        // Taking it over is a write of the same shape — the previous holder is
        // replaced, not appended to, because there is only ever one.
        store.set_daemon_holder(88994);
        assert_eq!(store.daemon_holder().map(|(p, _)| p), Some(88994));

        // A second store on the same machine has its own, which is how `wsp
        // sandbox` gets a daemon of its own without either of them noticing.
        let sandbox = scratch("daemon-marker-sb");
        assert_eq!(sandbox.daemon_holder(), None, "two stores shared one marker");
    }

    /// A hand raised is state, and the panel's refetch is gated on a
    /// fingerprint over the store's records — so the stamp is what stands
    /// between a flag and a panel that shows it whenever something else happens
    /// to change. Nothing about the store moves when one is raised,
    /// which is the whole reason this exists.
    #[test]
    fn a_raised_hand_is_visible_without_the_store_moving() {
        let store = scratch("flags");
        assert_eq!(store.attention_stamp(), 0, "nothing written yet is the resting state");
        let before = store.fingerprint();

        store.set_legacy_flag("t-1", json!({ "said": "can I take this?", "pane": "w1:p6" }));
        assert_eq!(store.fingerprint(), before, "a flag is not a change to the work");
        let raised = store.attention_stamp();
        assert_ne!(raised, 0, "…and it is a change the panel can see");
        assert_eq!(
            store.flags().get("t-1").and_then(|f| f.get("said")).and_then(|s| s.as_str()),
            Some("can I take this?"),
        );

        // Lowering is news of exactly the same kind. A stamp that only moved
        // on the way up would leave a flag drawn in every panel on the machine
        // until something else changed.
        assert!(store.clear_flag("t-1"));
        assert!(store.flags().is_empty());
        assert!(store.attention_stamp() >= raised, "lowering it is a change too");
        assert!(!store.clear_flag("t-1"), "and there is nothing left to lower");
    }

    /// The refresh exposure, from the second record type's side.
    ///
    /// `worklist-009` is the store half of this: [`Store::fingerprint`] was
    /// written against the directories its author knew about and nobody went
    /// back to it, so a panel drawing a worklist never refreshes. A message is
    /// the same hazard one storey down — it is drawn on the same panel, in the
    /// same section, on the same tick, and it moves nothing the fingerprint can
    /// see. Asserted through [`Store::attention_files`] rather than by naming
    /// the two files again here: a test that keeps its own copy of a hand-kept
    /// list is the same mistake with a green tick over it.
    #[test]
    fn a_message_is_visible_to_the_gate_a_raised_hand_already_moves() {
        let store = scratch("msg-stamp");
        assert!(
            Store::attention_files().contains(&"messages.json"),
            "the message record is outside the stamp the panel gates on",
        );
        let before = store.fingerprint();
        let quiet = store.attention_stamp();

        let m = crate::message::Message::new(
            crate::message::Party::pane("w4J:p1", "ws"),
            crate::message::Kind::Note,
            "both in worklist.rs",
        );
        store.save_message(&m).unwrap();

        assert_eq!(store.fingerprint(), before, "a message is not a change to the work");
        assert!(store.attention_stamp() > quiet, "…and it is a change the panel can see");
    }

    /// `wsp-1018`: a leg the hub reports is written onto a record in one of
    /// the hub's boxes, and the attention stamp moves for either box. With no
    /// `hub/` dir at all the stamp is what the two top-level files give, so a
    /// standalone wsp is unchanged. Asserted through
    /// [`Store::attention_files`], not a copy of it.
    #[test]
    fn attention_stamp_moves_for_a_leg_on_either_hub_box() {
        let store = scratch("hub-attention-1018");
        for name in ["hub/inbox.json", "hub/sent.json"] {
            assert!(Store::attention_files().contains(&name), "{name} is outside the stamp");
        }

        // No hub dir: the stamp is the one the top-level files alone give.
        store.save_message(&crate::message::Message::new(
            crate::message::Party::pane("w4J:p1", "ws"),
            crate::message::Kind::Note,
            "before any hub",
        ))
        .unwrap();
        assert!(!store.state_file("hub").exists());
        let top_only = ["flags.json", "messages.json"]
            .iter()
            .filter_map(|n| fs::metadata(store.state_file(n)).and_then(|m| m.modified()).ok())
            .filter_map(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .max()
            .unwrap_or(0);
        assert_eq!(store.attention_stamp(), top_only, "a missing hub dir is zero");

        fs::create_dir_all(store.state_file("hub")).unwrap();
        for (name, id) in [("hub/inbox.json", "h-1"), ("hub/sent.json", "h-2")] {
            let path = store.state_file(name);
            let record = serde_json::json!({ id: { "body": "over the hub" } });
            fs::write(&path, serde_json::to_string(&record).unwrap()).unwrap();
            let before = store.attention_stamp();
            std::thread::sleep(std::time::Duration::from_millis(20));
            let leg = serde_json::json!({ id: { "body": "over the hub", "leg": "delivered" } });
            fs::write(&path, serde_json::to_string(&leg).unwrap()).unwrap();
            assert!(store.attention_stamp() > before, "a leg on {name} did not move the stamp");
        }
    }

    /// The renumbering exposure, from the second record type's side.
    ///
    /// `worklist-015` was a hand-kept list of record *directories* that nobody
    /// revisited when a record kind was added, so a renumbered member read as
    /// gone — which is *settled* — and a barrier opened on work still on a
    /// branch. The live trigger was `wsp mv`, an ordinary verb.
    ///
    /// A message names two tasks: the one it is about and the one somebody is
    /// waiting on. The second is the one that costs, because it is where an
    /// answer gets written, and that write is the only one in the whole design
    /// that is not best-effort. Asserted against
    /// [`Store::state_files_with_ids`] for the same reason the record-directory
    /// test is asserted against [`Store::record_dirs`].
    #[test]
    fn a_renumbering_reaches_the_tasks_a_message_names() {
        use crate::message::{About, Kind, Message, Party, Waiting};
        let store = scratch("msg-rename");
        proj(&store, "worklist", "");

        assert!(
            Store::state_files_with_ids().contains(&"messages.json"),
            "a renumbering would walk past the message record",
        );

        let mut t = Task::new("the member", "t-260815-014");
        t.project = Some("worklist".into());
        store.save_task(&t).unwrap();

        let m = Message::question(
            Party::pane("w4J:p1", "ws"),
            Kind::Note,
            "is t-260815-014 the one to move?",
            Waiting::new("w4J:p1", "t-260815-014"),
        )
        .about(About::Task("t-260815-014".into()));
        store.save_message(&m).unwrap();

        let mut map = BTreeMap::new();
        map.insert("t-260815-014".to_string(), "worklist-002".to_string());
        store.rename_tasks(&map).unwrap();

        let back = store.message(&m.id).expect("the message is still there under its own id");
        assert_eq!(
            back.waiting.as_ref().map(|w| w.task.as_str()),
            Some("worklist-002"),
            "the answer would have been written to a task that no longer answers to that id",
        );
        assert_eq!(back.about, About::Task("worklist-002".into()));
        assert!(back.text.contains("worklist-002"), "prose naming the task is rewritten too");
        assert_eq!(back.id, m.id, "a message id is not in the task id space and must not move");
    }

    /// The two halves of a machine, and the line between them.
    ///
    /// The durable half is a file in the store and moves the fingerprint,
    /// because adding a machine is a change to the setup. The live half is
    /// state and must not: a machine flapping in and out of reach would
    /// otherwise look to every panel on the seat like the work having changed.
    ///
    /// Both halves are asserted here now. Until `worklist-009` this said all of
    /// the above, took `after_add`, and then only ever checked the liveness
    /// half against it — so the sentence was true as an intention and false as
    /// a fact for as long as `machines/` had existed, and the test went green
    /// either way. An audit that reads one of two halves reports clean.
    #[test]
    fn a_machine_is_a_committed_file_and_its_liveness_is_not() {
        let store = scratch("machines");
        assert!(store.machines().is_empty(), "no machines dir yet is no machines");
        let before_add = store.fingerprint();

        let mut m = Machine::new("mb2", "mb2.tail");
        m.os = "darwin".into();
        store.save_machine(&m).unwrap();
        let after_add = store.fingerprint();
        assert_ne!(after_add, before_add, "adding a machine was invisible to every panel");

        let back = store.machine("mb2").expect("round-trips through the file");
        assert_eq!(back.ssh, "mb2.tail");
        assert_eq!(back.os, "darwin");
        assert!(back.is_active(), "a new machine is active");

        store.set_machine_live(
            "mb2",
            &MachineLive { reachable: true, tunnel: "up".into(), ..Default::default() },
        );
        assert_eq!(store.fingerprint(), after_add, "liveness is not a change to the setup");
        assert!(store.machine_live("mb2").unwrap().reachable);

        // Retiring keeps the row. This is the whole reason `rm` retires by
        // default: a machine that has gone away is still where those pane ids
        // came from.
        let mut retired = back;
        retired.status = "retired".into();
        store.save_machine(&retired).unwrap();
        assert_eq!(store.machines().len(), 1, "still listed");
        assert!(!store.machines()[0].is_active());
    }

    /// Absent is not offline. A machine the daemon has never reported on has no
    /// record at all, and reading that as `reachable: false` would be the same
    /// collapse — unreachable standing in for empty — one layer lower down.
    #[test]
    fn a_machine_nobody_has_reported_on_has_no_record_rather_than_a_false_one() {
        let store = scratch("machines-absent");
        store.save_machine(&Machine::new("mb2", "mb2")).unwrap();
        assert!(store.machine_live("mb2").is_none());

        store.set_machine_live("mb2", &MachineLive { reachable: false, error: "no route".into(), ..Default::default() });
        let l = store.machine_live("mb2").expect("now there is one, and it says why");
        assert!(!l.reachable);
        assert_eq!(l.error, "no route");

        assert!(store.clear_machine_live("mb2"));
        assert!(store.machine_live("mb2").is_none(), "back to no opinion, not a negative one");
    }

    // ---- worklists --------------------------------------------------------

    /// The fifth kind of record, on disk and back. A plan is durable and
    /// committed for the same reason a project is: what is worth having about
    /// it later is its history, and a list that lived only in state would lose
    /// the one thing that makes it worth writing down.
    #[test]
    fn a_worklist_is_a_record_of_its_own_and_the_queue_survives_the_store() {
        let store = scratch("worklists");
        assert!(store.worklists().is_empty(), "a store with no plans in it");

        let mut w = Worklist::new("batch", "Overnight batch");
        w.set_status(WorklistStatus::Running);
        w.set_groups(&[
            Group { members: vec!["robustness-069".into()], cap: None, stop: "if it does not land clean, stop".into(), ..Group::default() },
            Group { members: vec!["render-041".into(), "render-068".into()], cap: Some(2), ..Group::default() },
        ]);
        store.save_worklist(&w).unwrap();

        let got = store.worklist("batch").expect("it is where the path says");
        assert_eq!(got.title, "Overnight batch");
        assert_eq!(got.status(), WorklistStatus::Running);
        assert_eq!(got.groups().len(), 2);
        assert_eq!(got.groups()[0].stop, "if it does not land clean, stop");
        assert_eq!(got.groups()[1].members, ["render-041", "render-068"]);
        assert_eq!(store.worklists().len(), 1, "and it is in the list of them");
        assert!(store.worklist("fork").is_none(), "a name nobody has taken is not a list");
    }

    /// A worklist slug and a project id are **one key space**, because
    /// `governors.json` is keyed on the scope and a running worklist takes a
    /// seat of its own — so two things answering to one name would route a
    /// raised hand to whichever the map happened to hold.
    ///
    /// The case in the middle is the one the design got wrong and this test
    /// exists for: `code_taken` compares against a project's *code*, which
    /// falls back to the id only where no code is set. A project with an
    /// explicit code would therefore have let a slug collide with its id and
    /// pass, which is exactly the routing this check is here to protect.
    #[test]
    fn a_worklist_slug_and_a_project_id_cannot_be_the_same_name() {
        let store = scratch("worklist-scope");
        proj(&store, "render", "");
        proj(&store, "strata-prototype", "sp");
        store.save_worklist(&Worklist::new("batch", "Overnight batch")).unwrap();

        assert!(store.scope_taken("render", None).is_some(), "a project id is not free");
        assert!(
            store.scope_taken("strata-prototype", None).is_some(),
            "and its own code being something else does not make its id free — \
             this is what a `code_taken`-only check let through",
        );
        assert!(store.scope_taken("sp", None).is_some(), "a project's code names ids and is not free either");
        assert!(store.scope_taken("batch", None).is_some(), "and the other way: a worklist holds its slug");
        assert!(store.scope_taken("fork", None).is_none(), "a name nobody has is free");
        assert!(store.scope_taken("primary:ed", None).is_some(), "`primary:<user>` is reserved");
        assert!(store.scope_taken("primary", None).is_some(), "the primary interface's seat holds its name (wsp-279)");
        assert!(
            store.scope_taken("batch", Some("batch")).is_none(),
            "a scope keeping the name it already has is not colliding with itself",
        );
    }

    // ---- piece ids --------------------------------------------------------

    #[test]
    fn a_piece_id_is_a_row_id_and_a_number() {
        assert_eq!(split_piece_id("compounding-199-2"), Some(("compounding-199", 2)));
        assert_eq!(split_piece_id("jolt-app-77-2"), Some(("jolt-app-77", 2)));
        assert_eq!(split_piece_id("wsp-501"), None);
        assert_eq!(split_piece_id("wsp-501-x"), None);
        assert_eq!(split_piece_id("wsp-x-2"), None, "the row half has to be a row id");
        assert_eq!(split_piece_id("wsp-501-"), None);
    }

    #[test]
    fn a_name_ending_in_digits_reads_as_a_row() {
        assert!(piece_reading("foo-2").is_some());
        assert!(piece_reading("bar-12").is_some());
        assert!(piece_reading("foo-2a").is_none());
        assert!(piece_reading("foo").is_none());
    }

    #[test]
    fn doctor_names_a_project_whose_id_or_code_ends_in_digits() {
        let store = scratch("piece-ambiguous");
        proj(&store, "wsp", "");
        proj(&store, "fine", "ok");
        assert!(piece_ambiguous_projects(&store.projects()).is_empty());
        proj(&store, "foo-2", "");
        proj(&store, "other", "bar-12");
        let found = piece_ambiguous_projects(&store.projects());
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().any(|l| l.contains("foo-2")), "{found:?}");
        assert!(found.iter().any(|l| l.contains("other") && l.contains("bar-12")), "{found:?}");
    }

    // ---- per-project ids --------------------------------------------------

    fn proj(store: &Store, id: &str, code: &str) -> Project {
        let mut p = Project::new(id);
        p.code_raw = code.to_string();
        store.save_project(&p).unwrap();
        p
    }

    /// The point of the whole scheme, at the one line where it happens: the id
    /// says which project the task is in, and two projects numbering at the
    /// same time do not share a number.
    #[test]
    fn ids_number_in_their_own_project_and_the_prefix_says_which() {
        let store = scratch("ids-per-project");
        proj(&store, "wsp", "");
        proj(&store, "robustness", "");

        assert_eq!(store.alloc_task_id(Some("wsp")).unwrap(), "wsp-001");
        assert_eq!(store.alloc_task_id(Some("robustness")).unwrap(), "robustness-001");
        assert_eq!(store.alloc_task_id(Some("wsp")).unwrap(), "wsp-002");

        // The incident this exists to prevent: `add` answered 014, `013` was
        // typed, and 013 was a real task in another project. Now it is not.
        assert_eq!(store.alloc_task_id(Some("robustness")).unwrap(), "robustness-002");
        assert!(!store.task_path("robustness-013").exists(), "the slip lands on nothing");
        assert!(!store.task_path("wsp-013").exists());
    }

    /// The counter is a hint and the file is the truth. Every way of getting
    /// the hint wrong has to cost a scan and nothing else — because the hint
    /// lives in a file two machines may both be writing, and that is only
    /// affordable if being wrong is cheap rather than corrupting.
    #[test]
    fn a_wrong_counter_costs_a_scan_and_never_a_duplicate_id() {
        let store = scratch("ids-hint");
        proj(&store, "wsp", "");
        for _ in 0..4 {
            store.alloc_task_id(Some("wsp")).unwrap();
        }
        assert_eq!(store.project("wsp").unwrap().seq, 4, "the hint tracks what was handed out");

        // Behind — a fresh clone, or a counter that never got written back.
        let mut p = store.project("wsp").unwrap();
        p.seq = 0;
        store.save_project(&p).unwrap();
        assert_eq!(store.alloc_task_id(Some("wsp")).unwrap(), "wsp-005");

        // Ahead — a hand-edit, or a write from a machine that got further.
        let mut p = store.project("wsp").unwrap();
        p.seq = 40;
        store.save_project(&p).unwrap();
        assert_eq!(store.alloc_task_id(Some("wsp")).unwrap(), "wsp-041", "trusted, and it is free");

        // Gone entirely. The scan reaches past everything ever used rather
        // than into the first gap, because a gap is a task that was retired
        // and reusing its number is how one name comes to mean two things.
        std::fs::remove_file(store.task_path("wsp-041")).unwrap();
        let mut p = store.project("wsp").unwrap();
        p.seq = 0;
        store.save_project(&p).unwrap();
        assert_eq!(store.alloc_task_id(Some("wsp")).unwrap(), "wsp-006", "the first free one above the scan");
    }

    /// A code is what keeps a descriptive slug from making a long id. Changing
    /// one starts a new space; it never renumbers what is already out.
    #[test]
    fn a_code_gives_the_project_a_shorter_space_without_moving_what_is_out() {
        let store = scratch("ids-code");
        proj(&store, "strata-prototype", "sp");
        let id = store.alloc_task_id(Some("strata-prototype")).unwrap();
        assert_eq!(id, "sp-001");
        let mut t = Task::new("the first one", &id);
        t.project = Some("strata-prototype".into());
        store.save_task(&t).unwrap();

        assert!(store.code_taken("sp", None).is_some(), "another project cannot take it");
        assert!(store.code_taken("sp", Some("strata-prototype")).is_none(), "its owner may keep it");
        assert!(store.code_taken(INBOX_CODE, None).is_some(), "the inbox numbers under it");

        // Freed by its owner, and still not free: the tasks it numbered exist.
        let mut p = store.project("strata-prototype").unwrap();
        p.code_raw = "proto".into();
        p.seq = 0;
        store.save_project(&p).unwrap();
        assert!(
            store.code_taken("sp", None).is_some(),
            "sp-001 still answers to it, so a second project must not have it"
        );
        assert_eq!(store.alloc_task_id(Some("strata-prototype")).unwrap(), "proto-001");
    }

    /// Substitution is by whole token. Three properties hang off that, and all
    /// three have already been got wrong somewhere in this codebase.
    #[test]
    fn references_are_rewritten_by_token_and_never_inside_a_word() {
        let mut map = BTreeMap::new();
        map.insert("t-260815-022".to_string(), "robustness-022".to_string());
        map.insert("robustness-022".to_string(), "nope-999".to_string());

        let (out, n) = substitute_tokens(
            "see t-260815-022 and [t-260815-022], but not wspt-260815-022 or t-260815-0221",
            &map,
        );
        assert_eq!(n, 2, "twice, and not inside the two longer words");
        assert!(out.contains("see robustness-022 and [robustness-022]"));
        assert!(out.contains("wspt-260815-022"), "a longer token is a different token");
        assert!(out.contains("t-260815-0221"));
        assert!(
            !out.contains("nope-999"),
            "what one entry produced must not be rewritten again by another"
        );

        // Raw JSON, which is sound precisely because an id holds nothing that
        // JSON quotes or escapes.
        let (json, _) = substitute_tokens(r#"{"task_id":"t-260815-022"}"#, &map);
        assert_eq!(json, r#"{"task_id":"robustness-022"}"#);
    }

    /// A rename has to take every reference with it, and leave a bridge from
    /// the old id — otherwise three days of git history and every note an
    /// agent wrote stop resolving on the day of the migration.
    #[test]
    fn renaming_carries_the_references_and_leaves_the_old_id_resolving() {
        let store = scratch("ids-rename");
        proj(&store, "data", "");

        let mut parent = Task::new("the parent", "t-260815-024");
        parent.project = Some("data".into());
        parent.body = "## Overview\nleans on t-260815-014\n".into();
        store.save_task(&parent).unwrap();

        let mut kid = Task::new("the child", "t-260815-014");
        kid.project = Some("data".into());
        kid.parent = Some("t-260815-024".into());
        store.save_task(&kid).unwrap();
        store.set_claim("t-260815-024", json!({ "host": "here" }));

        let mut map = BTreeMap::new();
        map.insert("t-260815-024".to_string(), "data-001".to_string());
        map.insert("t-260815-014".to_string(), "data-002".to_string());
        let (_, refs) = store.rename_tasks(&map).unwrap();
        assert!(refs >= 3, "the id field, the parent field and the prose: {refs}");

        assert!(store.task("t-260815-024").is_none(), "the old file is gone");
        let moved = store.task("data-001").expect("under its new name");
        assert_eq!(moved.id, "data-001", "including the id inside the file");
        assert!(moved.body.contains("data-002"), "prose came too: {}", moved.body);
        assert_eq!(
            store.task("data-002").and_then(|t| t.parent),
            Some("data-001".into()),
            "and the parent field, which is what the tree is drawn from"
        );
        assert!(store.claims().contains_key("data-001"), "and the claim, which is ephemeral");

        // The bridge. This is what makes leaving git history unrewritten a
        // decision rather than a dead end.
        assert_eq!(store.renamed_ids().get("t-260815-024"), Some(&"data-001".to_string()));
        assert_eq!(
            store.find_task("t-260815-024").map(|t| t.id),
            Some("data-001".into()),
            "an id from before the migration still resolves"
        );

        // Chains collapse, so a second rename never leaves a lookup pointing
        // at a link that no longer exists.
        let mut again = BTreeMap::new();
        again.insert("data-001".to_string(), "data-009".to_string());
        store.rename_tasks(&again).unwrap();
        assert_eq!(store.renamed_ids().get("t-260815-024"), Some(&"data-009".to_string()));
        assert_eq!(store.find_task("t-260815-024").map(|t| t.id), Some("data-009".into()));
    }

    /// The renumbering has to reach `worklists/` too, and the reason it is
    /// asserted separately from the rest is what it costs when it does not.
    ///
    /// A worklist's membership is a list of task ids in its body, and a running
    /// list reads each one to decide whether its barrier may open. Left
    /// unrewritten, the list goes on naming a member by an id nothing answers
    /// to, `worklist::member` reads that as `Gone`, and `Gone` is *settled* —
    /// so the member stops holding the barrier and the run walks on past work
    /// still sitting on a branch. Reproduced 2026-08-19 on `worklist-015`,
    /// against a store and a repository of its own.
    ///
    /// Asserted against [`Store::record_dirs`] rather than against a list of
    /// directories written out again here: the failure was a hand-kept list
    /// that nobody revisited when a record kind was added, and a test that
    /// keeps its own copy of that list is the same mistake with a green tick
    /// over it.
    #[test]
    fn a_renumbering_reaches_every_kind_of_record_the_store_holds() {
        let store = scratch("ids-rename-all");
        proj(&store, "data", "");

        let mut t = Task::new("the member", "t-260815-014");
        t.project = Some("data".into());
        store.save_task(&t).unwrap();

        let mut w = Worklist::new("batch", "Overnight batch");
        w.body = "## Groups\n- 1  t-260815-014\n".into();
        store.save_worklist(&w).unwrap();

        let mut m = Machine::new("mb2", "mb2.tail");
        m.body = "## Notes\ncut from t-260815-014\n".into();
        store.save_machine(&m).unwrap();

        // Every record directory is a target, and the archive months inside it
        // are expanded — so the count is the floor a caller can rely on and not
        // an exact shape of one store.
        let dirs = store.record_dirs();
        for kind in ["projects", "tasks", "worklists", "machines", "archive/projects"] {
            assert!(
                dirs.iter().any(|d| d.ends_with(kind)),
                "{kind} is not among the record directories: {dirs:?}"
            );
        }

        let mut map = BTreeMap::new();
        map.insert("t-260815-014".to_string(), "data-002".to_string());
        store.rename_tasks(&map).unwrap();

        let back = store.worklist("batch").expect("the list is still there");
        assert_eq!(
            back.groups()[0].members,
            ["data-002"],
            "a member that was renumbered is named by the id it now answers to"
        );
        assert!(
            store.machine("mb2").is_some_and(|m| m.body.contains("data-002")),
            "and a citation in any other record kind came too"
        );
    }

    /// "No such task" was a lie about a suffix that named two, and it is the
    /// lie that cost Ed his afternoon reading the wrong `022`.
    #[test]
    fn a_suffix_that_names_two_tasks_says_so_rather_than_saying_no() {
        let store = scratch("ids-ambiguous");
        for (id, title) in [("wsp-022", "one tree per agent"), ("render-022", "the other one")] {
            let mut t = Task::new(title, id);
            t.project = Some(id.split('-').next().unwrap().into());
            store.save_task(&t).unwrap();
        }
        let mut only = Task::new("alone", "data-005");
        only.project = Some("data".into());
        store.save_task(&only).unwrap();

        let why = store.task_or_why("022").expect_err("two tasks answer to it");
        assert!(why.contains("names 2 tasks"), "{why}");
        assert!(why.contains("wsp-022") && why.contains("render-022"), "and it names them: {why}");
        assert!(!why.contains("no such task"), "which is what it used to say: {why}");

        assert_eq!(store.task_or_why("005").map(|t| t.id), Ok("data-005".into()), "one match still works");
        assert_eq!(store.task_or_why("wsp-022").map(|t| t.id), Ok("wsp-022".into()), "and the whole id always does");

        // A suffix has to land on a `-`, or a project code would match every
        // id in a project whose code merely ended in those letters.
        assert!(store.task_or_why("22").is_err(), "not a boundary");
    }

    /// `wsp-188`: a citation of an archived id resolves to that row, before
    /// any open title that happens to mention it — `wsp show wsp-174` printed
    /// wsp-176, whose title is about "ending wsp-174".
    #[test]
    fn an_archived_id_cited_in_an_open_rows_title_still_resolves_to_the_archive() {
        let store = scratch("archived-cited");
        let mut gone = Task::new("Verify wsp-148: the seat", "wsp-174");
        gone.updated = "2026-10-05T00:00:00Z".into();
        store.save_task(&gone).unwrap();
        store.archive_task(&gone).unwrap();
        store.save_task(&Task::new("the cycle retried ending wsp-174 every minute", "wsp-176")).unwrap();
        match store.resolve_task("wsp-174") {
            Found::Archived(t, _) => assert_eq!(t.id, "wsp-174"),
            other => panic!("a citation of wsp-174 resolved to {:?}", other.why("wsp-174")),
        }
        assert!(store.find_task("wsp-174").is_none(), "and archived is not live");
        assert_eq!(store.find_task("ending wsp").map(|t| t.id), Some("wsp-176".into()), "a phrase is still a title search");
    }

    /// The reason this row exists. This project reads by citation — source
    /// comments and task prose name ids by the dozen — and `no such task` is a
    /// true statement about the live set and a false one about the world,
    /// delivered with total confidence. A reader who follows a reference has to
    /// be able to tell "this never existed" from "this was swept last Tuesday",
    /// so the path is asserted and not just the word: it is the half that turns
    /// the answer into somewhere to go.
    #[test]
    fn an_archived_task_says_where_it_went_instead_of_saying_it_never_existed() {
        let store = scratch("archived-resolve");
        let mut t = Task::new("the precedent three agents cited", "wsp-020");
        t.updated = "2026-08-14T00:00:00Z".into();
        store.save_task(&t).unwrap();
        store.archive_task(&t).unwrap();

        let why = store.task_or_why("wsp-020").expect_err("it is not live");
        assert!(why.contains("archived"), "{why}");
        assert!(why.contains("archive/tasks/2026-08/wsp-020.md"), "and where to go and read it: {why}");
        assert!(!why.contains("no such task"), "which is what it used to say: {why}");

        assert!(
            store.task_or_why("inbox-404").expect_err("nothing").contains("no such task"),
            "and an id nothing ever answered to still gets the plain answer"
        );
    }

    /// Resolving is not resurrecting. Seventeen of the twenty places that
    /// resolve an id are mutators and each ends at `save_task`, which would
    /// write `tasks/wsp-020.md` beside the archived file and leave one name
    /// answering to two records — the failure `file_away`'s `~2` and
    /// `highest_seq`'s live-or-archived scan exist to prevent. So the archive
    /// answers the *question* and never the caller: `find_task`, which is what
    /// a mutator reaches for, still says no.
    #[test]
    fn an_archived_task_is_answered_about_and_never_handed_over() {
        let store = scratch("archived-not-handed-over");
        let mut t = Task::new("swept", "wsp-021");
        t.updated = "2026-08-14T00:00:00Z".into();
        store.save_task(&t).unwrap();
        store.archive_task(&t).unwrap();

        assert!(store.find_task("wsp-021").is_none(), "a mutator cannot get hold of it");
        assert!(matches!(store.resolve_task("wsp-021"), Found::Archived(..)), "but it is found");
        assert!(store.archived_task("wsp-021").is_some(), "and a reader can ask for it by name");
    }

    /// A live task always wins. The archive step is last so that nothing which
    /// resolves today starts resolving to something else — an id reused after
    /// its first bearer was swept has to keep meaning the work in front of you.
    #[test]
    fn a_live_task_beats_an_archived_one_answering_to_the_same_name() {
        let store = scratch("archived-live-wins");
        let mut old = Task::new("the swept one", "wsp-033");
        old.updated = "2026-08-14T00:00:00Z".into();
        store.save_task(&old).unwrap();
        store.archive_task(&old).unwrap();

        let live = Task::new("the one in front of you", "wsp-033");
        store.save_task(&live).unwrap();

        assert_eq!(
            store.task_or_why("wsp-033").map(|t| t.title),
            Ok("the one in front of you".into())
        );
    }

    /// The retired-id step and the archive step have to compose. An id that was
    /// renumbered and *then* swept is cited in git history and in agents' notes
    /// by the name it had first, and that name is the only one the reader has.
    #[test]
    fn an_id_that_was_renumbered_before_it_was_archived_still_finds_it() {
        let store = scratch("archived-renamed");
        let mut t = Task::new("renumbered, then swept", "t-260815-024");
        t.updated = "2026-08-14T00:00:00Z".into();
        store.save_task(&t).unwrap();
        store.rename_tasks(&BTreeMap::from([("t-260815-024".to_string(), "data-009".to_string())]))
            .unwrap();
        let now = store.task("data-009").expect("renumbered");
        store.archive_task(&now).unwrap();

        let why = store.task_or_why("t-260815-024").expect_err("not live under either name");
        assert!(why.contains("data-009") && why.contains("archived"), "{why}");
    }

    /// **A seat is reused and an agent is not**, so the join from one to the
    /// other has to answer with the newest row (`compound-092`).
    ///
    /// The ordering is explicitly NOT the map's. `BTreeMap` sorts by key, and
    /// an agent id begins with a base-36 nanosecond stamp — which sorts by time
    /// only until the digit count changes, and then sorts a newer id before an
    /// older one. So the comparison is on `started`, and this test is what says
    /// so: the id that sorts FIRST is the one that started second.
    #[test]
    fn the_agent_in_a_seat_is_the_one_that_started_last_and_not_the_one_that_sorts_first() {
        let store = scratch("agent-in-seat");
        store.set_agent("a-zzzz-p1", json!({ "seat": "w1:p1", "started": "2026-09-18T09:00:00Z" }));
        store.set_agent("a-aaaa-p2", json!({ "seat": "w1:p1", "started": "2026-09-18T11:00:00Z" }));
        store.set_agent("a-mmmm-p3", json!({ "seat": "w1:p2", "started": "2026-09-18T12:00:00Z" }));

        assert_eq!(
            store.agent_in_seat("w1:p1").as_deref(),
            Some("a-aaaa-p2"),
            "the seat's current occupant, which is not the one a key sort puts first"
        );
        assert_eq!(store.agent_in_seat("w1:p2").as_deref(), Some("a-mmmm-p3"));
        assert_eq!(
            store.agent_in_seat("w9:p9"),
            None,
            "a seat nothing has sat in holds nobody, which is what `unassigned` will read"
        );
    }

    /// `agent_for_seat` reuses a seat's existing row rather than minting a
    /// second one — the one mint site `claim` and `cmd_mandate::mandate`
    /// both reach through it, so two calls for the same seat must answer
    /// with the same agent.
    #[test]
    fn agent_for_seat_mints_once_and_reuses_it() {
        let store = scratch("agent-for-seat");
        let first = store.agent_for_seat("w1:p1");
        assert!(crate::util::is_agent_id(&first), "{first}");
        assert_eq!(store.agent_for_seat("w1:p1"), first, "the same seat, the same agent");
        assert_eq!(store.agents_held().len(), 1, "one row, not two");
    }

    /// **The barrier itself for pins**: a pin set new is keyed on the agent,
    /// never on the workspace it was named with — `compound-106`'s half of
    /// the rule `compound-093` already proved for mandates.
    #[test]
    fn a_new_pin_is_keyed_on_the_agent_never_on_the_workspace() {
        let store = scratch("pin-new-shape");
        store.set_pin("a-abc-p1", "wsp");
        let p = store.pins();
        assert!(p.contains_key("a-abc-p1"));
        assert!(!p.contains_key("w1"), "the workspace name never becomes a key");
    }

    /// A pre-migration pin, keyed on the workspace the way every pin was
    /// before this row, is still readable and still clearable through the
    /// dual-key clear `clear_mandate` already does this for.
    #[test]
    fn a_legacy_workspace_keyed_pin_still_reads_and_clears() {
        let store = scratch("pin-legacy");
        store.set_pin("w1", "wsp");
        assert_eq!(store.pins().get("w1").map(String::as_str), Some("wsp"));
        assert!(store.clear_pin(Some("a-nobody-p9"), "w1"), "the legacy key is still found and removed");
        assert!(store.pins().is_empty());
    }

    /// **The check this row exists to leave behind**: walking every
    /// collection `Store::files()` names, the two whose whole reason for
    /// being re-keyed was to stop naming a workspace — `mandates.json` and
    /// `pins.json` — write no workspace-shaped key once the real writer is
    /// the one doing the writing. A count taken by grepping "workspace" in a
    /// design doc is how `compound-092` missed `pins.json` in the first
    /// place; this is a check instead of a sentence, so the next store this
    /// migration forgets fails a test rather than a review.
    ///
    /// `governors.json` is deliberately excluded — its workspace KEY is the
    /// one `compound-096`'s verdict said must stay, because a room is
    /// addressed by that name and not by who is sitting in it.
    #[test]
    fn no_agent_keyed_collection_accepts_a_fresh_write_shaped_like_a_workspace() {
        assert!(
            Store::files().contains(&"mandates.json") && Store::files().contains(&"pins.json"),
            "the two collections this test is about have to be on the authoritative list"
        );
        let store = scratch("no-fresh-workspace-keys");
        store.set_agent("a-1-p1", json!({ "seat": "w1:p1", "started": util::now_iso() }));

        let agent = store.agent_for_seat("w1:p1");
        store.set_mandate(&agent, json!({ "project": "wsp", "host": util::hostname() }));
        store.set_pin(&agent, "wsp");

        for (file, keys) in [("mandates.json", store.mandates().into_keys().collect::<Vec<_>>()),
            ("pins.json", store.pins().into_keys().collect())]
        {
            for key in keys {
                assert!(
                    crate::util::is_agent_id(&key),
                    "{file} took a fresh write keyed on `{key}`, which is not an agent id"
                );
            }
        }
    }

    fn scratch(tag: &str) -> Store {
        crate::testkit::store(tag)
    }

    /// `wsp-768`: the read-once map answers what `allocated_to` answers — a
    /// row's own `for:` wins, else a not-done list's `for:`, and a done list's
    /// `for:` is no allocation.
    #[test]
    fn allocations_route_as_allocated_to_does() {
        use crate::model::{Group, WorklistStatus};
        let store = scratch("allocations-768");
        for (id, own) in [("t-1", Some("ed")), ("t-2", None), ("t-3", None), ("t-4", None)] {
            let mut t = Task::new("work", id);
            t.for_user = own.map(str::to_string);
            store.save_task(&t).unwrap();
        }
        let list = |id: &str, members: &[&str], user: &str, status: WorklistStatus| {
            let mut w = Worklist::new(id, "run");
            let groups: Vec<Group> =
                members.iter().map(|m| Group { members: vec![m.to_string()], ..Group::default() }).collect();
            w.set_groups(&groups);
            w.for_user = Some(user.into());
            w.set_status(status);
            store.save_worklist(&w).unwrap();
        };
        list("a-done", &["t-3"], "gone", WorklistStatus::Done);
        list("b-running", &["t-1", "t-2", "t-3"], "jesper", WorklistStatus::Running);
        list("c-later", &["t-2"], "later", WorklistStatus::Running);
        let alloc = store.allocations();
        let expect = [("t-1", Some("ed")), ("t-2", Some("jesper")), ("t-3", Some("jesper")), ("t-4", None)];
        for (id, want) in expect {
            let t = store.task(id).unwrap();
            assert_eq!(alloc.of(&t).as_deref(), want, "{id} through the map");
            assert_eq!(store.allocated_to(id).as_deref(), want, "{id} through allocated_to");
        }
    }

    /// A store whose git children run git itself, not whatever wraps it on
    /// PATH. The fleet's shim (`~/.local/state/wsp/shims/git`) runs
    /// `git -c commit.gpgsign=false`, and a `-c` beats every config file and
    /// `GIT_CONFIG_*` a test sets, so a test about signing never sees its own
    /// signing config. Git's exec-path holds the real binary (`git-core/git`):
    /// put first on the children's PATH, it is what `git` resolves to there,
    /// whatever sits in front of it in the process's own PATH. Asked once,
    /// through whatever `git` is; without a `git` there, PATH is left alone.
    fn real_git(store: Store) -> Store {
        static PATH: std::sync::OnceLock<Option<std::ffi::OsString>> = std::sync::OnceLock::new();
        let path = PATH.get_or_init(|| {
            let out = std::process::Command::new("git").arg("--exec-path").output().ok()?;
            let dir = std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            if !out.status.success() || !dir.join("git").is_file() {
                return None;
            }
            let rest = std::env::var_os("PATH").unwrap_or_default();
            std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&rest))).ok()
        });
        match path {
            Some(p) => store.with_git_env("PATH", Some(p.as_os_str())),
            None => store,
        }
    }

    /// A store whose git children see a machine with no git identity at all:
    /// an empty global config, no system config, no identity in the
    /// environment, and no identity guessed from the machine. Set on the
    /// store's own children, so the process environment other tests read is
    /// never touched.
    ///
    /// Without `user.useConfigOnly` git makes an identity up from the login
    /// name and the host name (`jesper@Jespers-MacBook-Pro.local`), so on any
    /// host whose name has a dot "no identity" would still commit. It goes in
    /// through `GIT_CONFIG_*` rather than the global file, which the tests
    /// assert is never written; a test that sets `GIT_CONFIG_KEY_0` itself
    /// replaces it.
    fn without_identity(store: Store, home: &std::path::Path, global: &std::path::Path) -> Store {
        let mut store = real_git(store)
            .with_git_env("HOME", Some(home.as_os_str()))
            .with_git_env("GIT_CONFIG_GLOBAL", Some(global.as_os_str()))
            .with_git_env("GIT_CONFIG_NOSYSTEM", Some(std::ffi::OsStr::new("1")))
            .with_git_env("GIT_CONFIG_COUNT", Some(std::ffi::OsStr::new("1")))
            .with_git_env("GIT_CONFIG_KEY_0", Some(std::ffi::OsStr::new("user.useConfigOnly")))
            .with_git_env("GIT_CONFIG_VALUE_0", Some(std::ffi::OsStr::new("true")));
        for k in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "EMAIL"] {
            store = store.with_git_env(k, None);
        }
        store
    }

    fn git_out(store: &Store, args: &[&str]) -> String {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        let out = store.git_raw(&args).expect("git runs");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// **A store commits on a machine whose git has no identity.** `git_init`
    /// gives a new repo its own (only the keys it sets none of), and never
    /// writes the global config.
    #[test]
    fn a_fresh_store_commits_with_no_global_git_identity() {
        let env = crate::util::isolated("git-identity");
        // No identity, and none inferred: git on macOS otherwise builds one
        // from the login name and hostname, and `git var` succeeds.
        let global = env.home().join("empty-gitconfig");
        let no_identity = "[user]\n\tuseConfigOnly = true\n";
        std::fs::write(&global, no_identity).unwrap();

        std::fs::create_dir_all(env.home().join("store")).unwrap();
        let store = without_identity(Store::at(env.home().join("store"), env.state()), &env.state(), &global);
        store.ensure_dirs().unwrap();
        store.git_init();
        assert!(store.git_identity_missing().is_empty(), "init fills what is missing");
        std::fs::write(store.root.join("a.md"), "one").unwrap();
        assert!(store.git_raw(&[OsStr::new("add"), OsStr::new("-A")]).unwrap().status.success());
        let made = store.git_raw(&[OsStr::new("commit"), OsStr::new("-qm"), OsStr::new("first")]).unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let log = git_out(&store, &["log", "--format=%an <%ae>"]);

        // An existing store that cannot commit and has a key of its own keeps
        // it; only the rest is filled.
        std::fs::create_dir_all(env.home().join("old")).unwrap();
        let old = without_identity(Store::at(env.home().join("old"), env.state()), &env.state(), &global);
        old.git_raw(&[OsStr::new("init"), OsStr::new("-q")]).unwrap();
        old.git_raw(&[OsStr::new("config"), OsStr::new("user.name"), OsStr::new("someone")]).unwrap();
        assert_eq!(old.git_identity_missing(), vec!["user.email"]);
        assert_eq!(old.git_ensure_identity(), Ok(vec!["user.email"]));
        let name = git_out(&old, &["config", "user.name"]);

        assert_eq!(log, format!("{GIT_NAME} <{GIT_EMAIL}>"), "the store's commit has its own identity");
        assert_eq!(name, "someone", "a key already set is kept");
        assert_eq!(std::fs::read_to_string(&global).unwrap(), no_identity, "the global config is never written");
    }

    /// **`init` on a store whose commits already work changes nothing.** A
    /// signed store with the user's identity must not be switched to unsigned
    /// "wsp" commits just because the repo sets no identity of its own.
    #[test]
    fn an_existing_store_that_commits_keeps_its_signing_and_identity() {
        let env = crate::util::isolated("git-identity-works");
        let global = env.home().join("gitconfig");
        // A signer that works: says it signed, writes a signature. The status
        // line follows a newline, as in gpg's output: git 2.35 looks for
        // "\n[GNUPG:] SIG_CREATED " and misses it on stderr's first line.
        let signer = env.home().join("signer");
        wsp_testkit::script(&signer, "#!/bin/sh\ncat >/dev/null\nprintf '\\n[GNUPG:] SIG_CREATED \\n' >&2\necho sig\n");
        std::fs::write(
            &global,
            format!(
                "[user]\n\tname = them\n\temail = them@example.invalid\n[commit]\n\tgpgsign = true\n[gpg]\n\tprogram = {}\n",
                signer.display()
            ),
        )
        .unwrap();
        std::fs::create_dir_all(env.home().join("store")).unwrap();
        let store = real_git(Store::at(env.home().join("store"), env.state()))
            .with_git_env("HOME", Some(env.state().as_os_str()))
            .with_git_env("GIT_CONFIG_GLOBAL", Some(global.as_os_str()))
            .with_git_env("GIT_CONFIG_NOSYSTEM", Some(std::ffi::OsStr::new("1")));
        store.git_raw(&[OsStr::new("init"), OsStr::new("-q")]).unwrap();
        assert!(store.git_can_commit());
        assert_eq!(store.git_ensure_identity(), Ok(vec![]));
        store.git_init();
        let local = git_out(&store, &["config", "--local", "--list"]);
        assert!(!local.contains("user.") && !local.contains("gpgsign"), "nothing was written: {local}");
        assert_eq!(git_out(&store, &["config", "commit.gpgsign"]), "true");
    }

    /// A global config that signs every commit with a program that does not
    /// exist, and gives an identity: signing is the only thing that fails.
    fn broken_signer(env: &crate::util::Isolated, tag: &str) -> Store {
        let global = env.home().join(format!("gitconfig-{tag}"));
        std::fs::write(
            &global,
            "[user]\n\tname = them\n\temail = them@example.invalid\n[commit]\n\tgpgsign = true\n[gpg]\n\tprogram = wsp-no-such-signer\n",
        )
        .unwrap();
        std::fs::create_dir_all(env.home().join(tag)).unwrap();
        without_identity(Store::at(env.home().join(tag), env.state()), &env.state(), &global)
    }

    /// **The probe is a real commit, and leaves no trace.** A signer that does
    /// not work reads as "cannot commit"; a working store creates no ref and
    /// no object.
    #[test]
    fn a_store_whose_signing_is_broken_cannot_commit_and_the_probe_leaves_nothing() {
        let env = crate::util::isolated("git-signing-probe");
        let store = broken_signer(&env, "broken");
        store.git_raw(&[OsStr::new("init"), OsStr::new("-q")]).unwrap();
        assert!(store.git_has_identity());
        assert!(!store.git_can_commit(), "a signer that does not work is not a store that commits");
        assert!(store.git_commit_fault().unwrap().contains("sign"));

        let objects = |s: &Store| git_out(s, &["count-objects", "-v"]);
        let before = objects(&store);
        store.git_can_commit();
        assert_eq!(before, objects(&store), "no object left behind");
        assert_eq!(git_out(&store, &["for-each-ref"]), "", "no ref made");

        // A working store: also nothing left.
        let ok = Store::at(env.home().join("ok"), env.state());
        std::fs::create_dir_all(&ok.root).unwrap();
        let ok = without_identity(ok, &env.state(), &env.home().join("gitconfig-broken"))
            .with_git_env("GIT_CONFIG_COUNT", Some(OsStr::new("1")))
            .with_git_env("GIT_CONFIG_KEY_0", Some(OsStr::new("commit.gpgsign")))
            .with_git_env("GIT_CONFIG_VALUE_0", Some(OsStr::new("false")));
        ok.git_raw(&[OsStr::new("init"), OsStr::new("-q")]).unwrap();
        let before = objects(&ok);
        assert!(ok.git_can_commit());
        assert_eq!(before, objects(&ok));
        assert_eq!(git_out(&ok, &["for-each-ref"]), "");
    }

    /// **A new store never signs; an existing one is never changed by init;
    /// the repair sets gpgsign only when signing is what fails.**
    #[test]
    fn a_new_store_never_signs_and_the_repair_touches_only_what_fails() {
        let env = crate::util::isolated("git-signing-new");
        let fresh = broken_signer(&env, "fresh");
        fresh.git_init();
        assert_eq!(git_out(&fresh, &["config", "--local", "commit.gpgsign"]), "false");
        assert!(git_out(&fresh, &["config", "--local", "--list"]).find("user.").is_none(), "identity was not needed");
        assert!(fresh.git_can_commit());

        // Existing, broken: init leaves it alone; the repair sets only gpgsign.
        let old = broken_signer(&env, "old");
        old.git_raw(&[OsStr::new("init"), OsStr::new("-q")]).unwrap();
        old.git_init();
        assert!(!old.git_can_commit(), "init does not change an existing store");
        assert!(git_out(&old, &["config", "--local", "--list"]).find("gpgsign").is_none());
        assert_eq!(old.git_ensure_identity(), Ok(vec!["commit.gpgsign"]));
        assert!(old.git_can_commit());
        assert!(git_out(&old, &["config", "--local", "--list"]).find("user.").is_none());
    }

    /// A `git config` that fails is reported, not swallowed.
    #[test]
    fn a_git_config_that_fails_is_reported() {
        let env = crate::util::isolated("git-identity-fails");
        let global = env.home().join("empty-gitconfig");
        std::fs::write(&global, "").unwrap();
        std::fs::create_dir_all(env.home().join("store")).unwrap();
        let store = without_identity(Store::at(env.home().join("store"), env.state()), &env.state(), &global);
        store.git_raw(&[OsStr::new("init"), OsStr::new("-q")]).unwrap();
        // A directory where the repo's config file goes: git cannot write it.
        let config = store.root.join(".git/config");
        std::fs::remove_file(&config).unwrap();
        std::fs::create_dir(&config).unwrap();
        let err = store.git_ensure_identity().expect_err("the writes failed");
        assert!(err.contains("git config user.name"), "{err}");
    }

    /// A commit refused for want of an identity is recognised as that.
    #[test]
    fn an_identity_refusal_is_recognised() {
        assert!(identity_refused("Author identity unknown\n\n*** Please tell me who you are."));
        assert!(identity_refused("fatal: unable to auto-detect email address (got 'x@y.(none)')"));
        assert!(!identity_refused("fatal: Unable to create '.git/index.lock': File exists."));
    }

    /// A scratch store that is a git repo with one commit behind it, so the
    /// commits under test have a HEAD to be measured against.
    fn git_scratch(tag: &str) -> Store {
        assert!(
            std::env::var_os("WSP_NO_COMMIT").is_none(),
            "these tests are about the commit — unset WSP_NO_COMMIT to run them"
        );
        let store = scratch(tag);
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "wsp@test"],
            &["config", "user.name", "wsp test"],
            &["config", "commit.gpgsign", "false"],
        ] {
            git(&store, args);
        }
        // The store's own doc, which is nobody's command's output and is the
        // file the original defect kept sweeping into other people's commits.
        fs::write(store.root.join("agents.md"), "the rules\n").unwrap();
        git(&store, &["add", "-A"]);
        git(&store, &["commit", "-q", "-m", "store"]);
        store
    }

    fn git(store: &Store, args: &[&str]) -> String {
        let out = wsp_base::calls::Command::new("git")
            .arg("-C")
            .arg(&store.root)
            .args(args)
            .env_remove("GIT_INDEX_FILE")
            .output()
            .expect("git");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// `--no-renames` because archiving a task is exactly the move git reads
    /// as a rename, and a rename is listed by its destination alone — which
    /// would hide the half of the commit these tests exist to check.
    fn head_files(store: &Store) -> Vec<String> {
        git(store, &["show", "--name-only", "--no-renames", "--format=", "HEAD"])
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.to_string())
            .collect()
    }

    fn head_message(store: &Store) -> String {
        git(store, &["log", "-1", "--format=%s"]).trim().to_string()
    }

    /// The defect this replaced `add -A` for: with several agents live, the
    /// commit a command makes must hold the files that command wrote and no
    /// others. Anything else and the record of who did what is whoever ran a
    /// command next — which is how a hand-written rule in `agents.md` came to
    /// be committed by another agent's `wsp done`, under a message about a
    /// task, as a change its author never made.
    #[test]
    fn a_commit_carries_only_the_files_the_command_wrote() {
        let store = git_scratch("commit-scope");

        // Somebody else, mid-edit, in the store this command is about to
        // write to.
        fs::write(store.root.join("agents.md"), "the rules, amended\n").unwrap();

        let t = Task::new("something", "t-260815-001");
        store.save_task(&t).unwrap();
        store.git_commit("wsp: add t-260815-001 — something");

        assert_eq!(head_files(&store), vec!["tasks/t-260815-001.md".to_string()]);
        assert_eq!(head_message(&store), "wsp: add t-260815-001 — something");
        assert!(
            git(&store, &["status", "--porcelain"]).contains("agents.md"),
            "their edit was taken into this commit rather than left for them"
        );

        let _ = fs::remove_dir_all(&store.root);
    }

    /// A task leaving is two files — the one that arrives in the archive and
    /// the one that goes from `tasks/` — and a commit holding one without the
    /// other is a store with the task in both places or neither.
    #[test]
    fn archiving_commits_the_departure_with_the_arrival() {
        let store = git_scratch("commit-archive");

        let t = Task::new("finished", "t-260815-002");
        store.save_task(&t).unwrap();
        store.git_commit("wsp: add t-260815-002 — finished");

        store.archive_task(&t).unwrap();
        store.git_commit("wsp: rm t-260815-002 — finished");

        let files = head_files(&store);
        assert!(
            files.contains(&"tasks/t-260815-002.md".to_string()),
            "the task file left the store without leaving the commit: {files:?}"
        );
        assert!(
            files.iter().any(|f| f.starts_with("archive/tasks/")),
            "the archived copy is not in the commit that retired it: {files:?}"
        );

        let _ = fs::remove_dir_all(&store.root);
    }

    /// `release` and `reconcile` commit whether or not they wrote anything,
    /// because whether they did depends on what was bound at the time. An
    /// empty commit for every one of those would bury the log the store keeps
    /// exists to be read.
    #[test]
    fn a_command_that_wrote_nothing_commits_nothing() {
        let store = git_scratch("commit-empty");
        store.git_commit("wsp: release nothing at all");
        assert_eq!(head_message(&store), "store");

        // And neither does one that wrote a file back exactly as it found it.
        let t = Task::new("unchanged", "t-260815-003");
        store.save_task(&t).unwrap();
        store.git_commit("wsp: add t-260815-003 — unchanged");
        store.save_task(&t).unwrap();
        store.git_commit("wsp: note t-260815-003 — unchanged");
        assert_eq!(head_message(&store), "wsp: add t-260815-003 — unchanged");

        let _ = fs::remove_dir_all(&store.root);
    }

    /// Say when a file was last written, rather than waiting for a clock to
    /// say it. Every fingerprint test below is about *which* changes the stamp
    /// carries, and a test that slept to make an mtime differ would be
    /// asserting the filesystem's timestamp resolution instead.
    fn set_mtime(path: &Path, at: SystemTime) {
        let f = fs::File::options().write(true).open(path).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(at)).unwrap();
    }

    fn task_file(store: &Store, name: &str, at: SystemTime) {
        let path = store.tasks_dir().join(name);
        fs::write(&path, "x").unwrap();
        set_mtime(&path, at);
    }

    /// The two halves of the fingerprint have to survive into the answer
    /// separately, and this is the pair that proves it: two task files a
    /// moment old, then one of them archived and the other written a second
    /// later. The store is completely different and the old accumulator —
    /// `max` with each mtime, `+1` per file, into the same u64 — called both
    /// states `T+2`. The daemon and the panel only ever compare fingerprints
    /// for equality, so a collision is not a near miss: the panel goes on
    /// painting the task that is no longer there, and nothing moves it until
    /// some unrelated write does.
    #[test]
    fn a_task_leaving_never_looks_like_a_task_being_touched() {
        let store = scratch("fp-collision");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        task_file(&store, "a.md", t);
        task_file(&store, "b.md", t);
        let two_files = store.fingerprint();

        fs::remove_file(store.tasks_dir().join("b.md")).unwrap();
        task_file(&store, "a.md", t + Duration::from_secs(1));
        let one_file_a_second_later = store.fingerprint();

        assert_ne!(
            two_files, one_file_a_second_later,
            "archiving one task and writing another read as no change at all"
        );
        let _ = fs::remove_dir_all(&store.root);
    }

    /// A file arriving is a change even when it is older than everything
    /// already there — `wsp unarchive` puts back a task whose mtime is
    /// whatever git wrote, and a store that has grown by one file may not
    /// answer the same as the store that had not.
    #[test]
    fn a_file_arriving_moves_the_fingerprint_even_when_it_is_the_oldest() {
        let store = scratch("fp-count");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        task_file(&store, "a.md", t);
        let alone = store.fingerprint();

        task_file(&store, "b.md", t - Duration::from_secs(3600));
        assert_ne!(alone, store.fingerprint(), "an older file arriving was invisible");

        let _ = fs::remove_dir_all(&store.root);
    }

    /// The exposure `worklist-009` is: a queue advancing has to be a change
    /// every panel can see.
    ///
    /// [`Store::fingerprint`] walked `projects/` and `tasks/` for as long as
    /// those were the only two record kinds, and nobody came back to it when
    /// `machines/` and then `worklists/` arrived. So a group finishing, a
    /// barrier opening, a `status` going to `held` — none of it moved the stamp
    /// the daemon, the panel and `wsp view` all gate their refetch on, and a
    /// worklist row would have sat stale until an unrelated task happened to be
    /// written. Stale in the pinned foot, beside `(agents)` and `(flagged)`,
    /// which are the sections that exist for news about *now*: a row there that
    /// reports the wrong state confidently is worse than no row.
    ///
    /// **The second write is the one that matters** and the reason this does
    /// not stop at the file arriving. Advancing a queue does not add a file, it
    /// rewrites one — so the count half of the stamp cannot carry it and only
    /// the mtime half can, and a walk that reached `worklists/` but summed the
    /// two halves together would still be blind to exactly this.
    ///
    /// Asserted through [`Store::live_record_dirs`] rather than against a list
    /// of directories written out again here, for the reason that list exists:
    /// the failure was a hand-kept list nobody revisited when a record kind was
    /// added, and a test that keeps its own copy of one is the same mistake
    /// with a green tick over it.
    #[test]
    fn a_worklist_advancing_is_a_change_the_refresh_can_see() {
        let store = scratch("fp-worklist");
        for kind in ["projects", "tasks", "worklists", "machines"] {
            assert!(
                store.live_record_dirs().iter().any(|d| d.ends_with(kind)),
                "{kind} is a record kind outside the stamp every refetch gates on",
            );
        }
        // The archive is the one exclusion, and it is a decision rather than an
        // oversight — see the doc on [`Store::fingerprint`]. Written down here
        // because the next reader to find the stamp expensive will reach for
        // this line, and the answer is that the growing directory is already
        // out.
        let archive = store.root.join("archive");
        assert!(
            !store.live_record_dirs().iter().any(|d| d.starts_with(&archive)),
            "the one directory that grows without bound is on the panel's tick",
        );

        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let quiet = store.fingerprint();

        let mut w = Worklist::new("batch", "Overnight batch");
        w.body = "## Groups\n- 1  data-002 data-003\n- 2  data-004\n".into();
        store.save_worklist(&w).unwrap();
        set_mtime(&store.worklist_path("batch"), t);
        let composed = store.fingerprint();
        assert_ne!(composed, quiet, "a worklist arriving was invisible to every panel");

        // And now the queue moves without the store gaining or losing a file,
        // which is what a barrier opening looks like on disk.
        w.set_status(WorklistStatus::Held);
        store.save_worklist(&w).unwrap();
        set_mtime(&store.worklist_path("batch"), t + Duration::from_secs(1));
        assert_ne!(
            store.fingerprint(),
            composed,
            "the queue advancing moved nothing the panel refetches on",
        );

        let _ = fs::remove_dir_all(&store.root);
    }

    // ---- not re-reading what has not changed -------------------------------

    /// Put a task file down with a title we can read back and an mtime we
    /// choose, so a test can say "this file changed" or "this file did not"
    /// without waiting on a clock.
    fn titled(store: &Store, id: &str, title: &str, at: SystemTime) {
        let path = store.tasks_dir().join(format!("{id}.md"));
        fs::write(&path, format!("---\nid: {id}\ntitle: {title}\n---\n\n")).unwrap();
        let f = fs::File::options().write(true).open(&path).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(at)).unwrap();
    }

    fn title_of(store: &Store, id: &str) -> String {
        store.tasks().into_iter().find(|t| t.id == id).map(|t| t.title).unwrap_or_default()
    }

    /// The store is a git repository, and a checkout, a reset or a migration
    /// can rewrite every file in it underneath a panel that is running. So the
    /// cache cannot be keyed on "did *we* write it" — it has to be keyed on the
    /// file, and a file somebody else rewrote has to read as changed.
    ///
    /// git is what makes that safe rather than lucky: it does not restore
    /// mtimes, so a file it rewrites carries the moment it rewrote it. This is
    /// that case, with the mtime moved by hand because a test cannot wait a
    /// second for one.
    #[test]
    fn a_task_rewritten_behind_our_back_is_read_again_rather_than_remembered() {
        let store = scratch("cache-rewrite");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        titled(&store, "wsp-001", "as filed", t);
        assert_eq!(title_of(&store, "wsp-001"), "as filed");

        titled(&store, "wsp-001", "as rewritten", t + Duration::from_secs(1));
        assert_eq!(
            title_of(&store, "wsp-001"),
            "as rewritten",
            "a panel would go on painting the old title until something else in the store moved",
        );

        let _ = fs::remove_dir_all(&store.root);
    }

    /// The saving, stated as the only thing a test can see from outside: with
    /// the stamp unchanged, the answer comes from the last parse and the file
    /// is never opened.
    ///
    /// It is asserted by making that visible — the bytes are replaced with a
    /// different title of the same length and the mtime put back — so a store
    /// that had re-read would answer `rewritten` and this would fail. That is
    /// also an honest statement of the window the stamp leaves: a rewrite of
    /// identical length inside one timestamp tick. On the store's own writes it
    /// is not reachable — `write_atomic` renames a fresh temp file into place
    /// and mtimes here are nanoseconds — which is why the pair is enough.
    #[test]
    fn a_task_whose_bytes_have_not_moved_is_not_opened_again() {
        let store = scratch("cache-hit");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        titled(&store, "wsp-001", "aaaaaaaaa", t);
        assert_eq!(title_of(&store, "wsp-001"), "aaaaaaaaa");

        titled(&store, "wsp-001", "bbbbbbbbb", t);
        assert_eq!(
            title_of(&store, "wsp-001"),
            "aaaaaaaaa",
            "the file was opened and parsed again even though nothing about it had changed",
        );

        let _ = fs::remove_dir_all(&store.root);
    }

    /// What is kept is what is there. A task archived or a project removed is a
    /// file nothing will ask for again, and a cache that only ever grew would
    /// be a leak in the one process that never exits — the panel.
    #[test]
    fn a_task_that_has_left_the_store_is_not_kept_alive_by_the_cache() {
        let store = scratch("cache-prune");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        titled(&store, "wsp-001", "stays", t);
        titled(&store, "wsp-002", "goes", t);
        assert_eq!(store.tasks().len(), 2);

        fs::remove_file(store.tasks_dir().join("wsp-002.md")).unwrap();
        assert_eq!(store.tasks().len(), 1, "an archived task went on being drawn");
        assert_eq!(
            store.tasks_cache.borrow().len(),
            1,
            "the cache still holds the file, and would hold every task the store has ever had",
        );

        let _ = fs::remove_dir_all(&store.root);
    }

    /// **`wsp-320`: the state files are read through a cache now, and a write
    /// from another process is the case it must not miss.** `wsp watch --drain`
    /// from a governor's pane rewrites `watches.json` under a daemon that has it
    /// cached; the daemon's next reading has to be the drained one.
    #[test]
    fn a_state_file_another_process_rewrote_is_read_again() {
        let store = scratch("json-cache");
        store.set_watch("wake:x", json!({ "n": 1 }));
        assert_eq!(store.watch("wake:x"), Some(json!({ "n": 1 })));
        assert_eq!(store.watch_keys("wake:"), vec!["wake:x".to_string()]);

        // Somebody else's write: not through this `Store`, and a different size.
        fs::write(store.state_file("watches.json"), r#"{"wake:x":{"n":22},"wake:y":{}}"#).unwrap();
        assert_eq!(store.watch("wake:x"), Some(json!({ "n": 22 })), "the cached parse outlived the file");
        assert_eq!(store.watch_keys("wake:").len(), 2);

        // And gone is `{}`, as it always was, rather than the last thing seen.
        fs::remove_file(store.state_file("watches.json")).unwrap();
        assert_eq!(store.watch("wake:x"), None);

        let _ = fs::remove_dir_all(&store.root);
    }

    /// An `update_watch` that changes nothing does not rewrite the file: the
    /// daemon visits every seat's record each pass, and each one was a megabyte
    /// and an `fsync` to say what it already said (`wsp-320`).
    #[test]
    fn a_watch_update_that_changes_nothing_is_not_written() {
        let store = scratch("watch-unchanged");
        store.set_watch("wake:x", json!({ "n": 1 }));
        let path = store.state_file("watches.json");
        let long_ago = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options().write(true).open(&path).unwrap().set_times(fs::FileTimes::new().set_modified(long_ago)).unwrap();
        let mtime = || fs::metadata(&path).unwrap().modified().unwrap();

        store.update_watch("wake:x", |rec| rec["n"] = json!(1));
        assert_eq!(mtime(), long_ago, "a record rewritten to itself was written");

        store.update_watch("wake:x", |rec| rec["n"] = json!(2));
        assert_ne!(mtime(), long_ago, "a real change was not written");
        assert_eq!(store.watch("wake:x"), Some(json!({ "n": 2 })));

        let _ = fs::remove_dir_all(&store.root);
    }

    /// [`Generations`] moves for every kind of change a derived reading could
    /// have read — this process's own write, a hand edit, another process's
    /// state write, a file gone — and stands still while nothing moved.
    #[test]
    fn generations_move_with_every_kind_of_change_and_only_then() {
        let store = scratch("generations");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        titled(&store, "wsp-001", "one", t);
        let g0 = store.generations();
        assert_eq!(g0, store.generations(), "nothing moved and the generations did");

        titled(&store, "wsp-001", "one, retitled by hand", t);
        let g1 = store.generations();
        assert_ne!(g0.tasks, g1.tasks, "a hand edit to a task was not seen");

        store.set_watch("wake:x", json!({}));
        let g2 = store.generations();
        assert_ne!(g1.state, g2.state, "a state write was not seen");
        assert_eq!(g1.tasks, g2.tasks);

        store.save_worklist(&Worklist::new("l", "a list")).unwrap();
        assert_ne!(g2.worklists, store.generations().worklists);

        fs::remove_file(store.tasks_dir().join("wsp-001.md")).unwrap();
        assert_ne!(store.generations().tasks, g2.tasks, "a task gone was not seen");

        let _ = fs::remove_dir_all(&store.root);
    }

    /// [`Store::remembered`] derives once while nothing moves, and again the
    /// moment anything does.
    #[test]
    fn a_remembered_reading_is_derived_again_only_when_the_store_moves() {
        let store = scratch("remembered");
        let derived = Cell::new(0);
        let read = || {
            store.remembered("test.count", || {
                derived.set(derived.get() + 1);
                store.tasks().len()
            })
        };
        assert_eq!(*read(), 0);
        assert_eq!(*read(), 0);
        assert_eq!(derived.get(), 1, "derived twice with nothing moved");

        titled(&store, "wsp-001", "one", UNIX_EPOCH + Duration::from_secs(1_800_000_000));
        assert_eq!(*read(), 1, "a new task was answered from the memo");
        assert_eq!(derived.get(), 2);

        let _ = fs::remove_dir_all(&store.root);
    }

    /// [`Store::tasks_shared`] is the same list as [`Store::tasks`], shared
    /// until a task moves.
    #[test]
    fn shared_tasks_are_shared_until_a_task_moves() {
        let store = scratch("tasks-shared");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        titled(&store, "wsp-002", "two", t);
        titled(&store, "wsp-001", "one", t);
        let a = store.tasks_shared();
        assert_eq!(a.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["wsp-001", "wsp-002"]);
        assert!(std::rc::Rc::ptr_eq(&a, &store.tasks_shared()));

        titled(&store, "wsp-002", "two, edited", t);
        let b = store.tasks_shared();
        assert!(!std::rc::Rc::ptr_eq(&a, &b), "an edited task was handed out stale");
        assert_eq!(b[1].title, "two, edited");

        let _ = fs::remove_dir_all(&store.root);
    }

    /// Inside [`Store::steady`] the store is walked once: another process's
    /// write waits for the next pass, while this process's own is seen at once
    /// — and outside it, every reading looks again.
    #[test]
    fn a_steady_pass_sees_its_own_writes_and_leaves_others_for_the_next() {
        let store = scratch("steady");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        titled(&store, "wsp-001", "one", t);
        store.steady(|| {
            assert_eq!(store.tasks_shared().len(), 1);
            // Somebody else's: not through this process's writers.
            titled(&store, "wsp-002", "two", t);
            assert_eq!(store.tasks_shared().len(), 1, "the pass walked the store again");
            // Our own write, of anything, is the signal to look again.
            store.set_watch("wake:x", json!({}));
            assert_eq!(store.tasks_shared().len(), 2, "a pass did not see the store after its own write");
        });
        titled(&store, "wsp-003", "three", t);
        assert_eq!(store.tasks_shared().len(), 3, "outside a pass, a reading must look again");

        let _ = fs::remove_dir_all(&store.root);
    }

    fn written(store: &Store, id: &str, body: &str) {
        let mut t = Task::new(&format!("{id} title"), id);
        t.project = Some("p".into());
        t.body = body.into();
        fs::write(store.task_path(id), t.render()).unwrap();
    }

    /// **The persisted index is a cache of the files, never a second truth**
    /// (`wsp-320` leg 3): heads read through it are what the files say, a
    /// fresh `Store` answers from it, and a hand edit, a removal, a foreign
    /// index and a corrupt one all come out as the files say.
    #[test]
    fn the_task_index_answers_what_the_files_say() {
        let store = scratch("heads");
        written(&store, "wsp-001", "## Overview\nfirst\n\n## Verification\n- pass\n");
        written(&store, "wsp-002", "## Overview\nsecond\n");
        let full: Vec<TaskHead> = store.tasks().iter().map(TaskHead::of).collect();
        assert_eq!(store.task_heads(), full, "the heads are not the tasks' front matter");
        assert!(store.heads_path().exists(), "no index was written");
        assert_eq!(full[0].sections, ["Overview", "Verification"]);

        // A new process: answered from the index.
        let again = Store::at(store.root.clone(), store.state.clone());
        assert_eq!(again.task_heads(), full);
        assert!(again.tasks_cache.borrow().is_empty(), "a task file was opened that had not moved");

        // By hand, in place, behind the index's back.
        let mut t = again.task("wsp-002").unwrap();
        t.title = "renamed by hand, at some length".into();
        fs::write(again.task_path("wsp-002"), t.render()).unwrap();
        fs::remove_file(again.task_path("wsp-001")).unwrap();
        let heads = Store::at(store.root.clone(), store.state.clone()).task_heads();
        assert_eq!(heads.len(), 1, "a removed task outlived its file");
        assert_eq!(heads[0].title, "renamed by hand, at some length");

        // An index some other build wrote, and one that is not JSON at all.
        let raw = fs::read_to_string(store.heads_path()).unwrap();
        fs::write(store.heads_path(), raw.replace(&Store::heads_key(), "0:another-build")).unwrap();
        assert_eq!(Store::at(store.root.clone(), store.state.clone()).task_heads().len(), 1);
        fs::write(store.heads_path(), "{ not json").unwrap();
        assert_eq!(Store::at(store.root.clone(), store.state.clone()).task_heads()[0].title, "renamed by hand, at some length");

        let _ = fs::remove_dir_all(&store.root);
    }

    /// [`Store::tasks_read_where`] reads in full exactly what it is asked to,
    /// and hands back the rest with their front matter and no body.
    #[test]
    fn tasks_read_where_reads_the_bodies_it_was_asked_for() {
        let store = scratch("read-where");
        written(&store, "wsp-001", "## Verification\n- pass\n");
        written(&store, "wsp-002", "## Overview\nplain\n");
        let tasks = Store::at(store.root.clone(), store.state.clone())
            .tasks_with_sections(&["Verification"]);
        assert_eq!(tasks.len(), 2);
        assert!(tasks[0].body.contains("## Verification"), "the body asked for was not read");
        assert!(tasks[1].body.is_empty(), "a body not asked for was read");
        assert_eq!(tasks[1].project.as_deref(), Some("p"), "and its front matter is all there");

        let _ = fs::remove_dir_all(&store.root);
    }

    fn shared(name: &str) -> WorkspaceId {
        format!("shared:{name}").parse().unwrap()
    }

    /// wsp-169: `workspace: shared:<name>` is written on a shared record and
    /// read back; a private one is written without the key, byte for byte as
    /// before, and reads private.
    #[test]
    fn a_shared_task_round_trips_and_a_private_one_is_unchanged() {
        let store = crate::testkit::store("ws-roundtrip");
        let mut t = Task::new("shared work", "core-001");
        t.workspace = shared("core");
        store.save_task(&t).unwrap();
        let text = fs::read_to_string(store.task_path("core-001")).unwrap();
        assert!(text.contains("workspace: shared:core\n"), "{text}");
        assert_eq!(store.task("core-001").unwrap().workspace, shared("core"));
        assert_eq!(store.workspace_of("core-001"), Some(shared("core")));

        let mut p = Task::new("mine", "core-002");
        p.created = t.created.clone();
        p.updated = t.updated.clone();
        store.save_task(&p).unwrap();
        let text = fs::read_to_string(store.task_path("core-002")).unwrap();
        assert!(!text.contains("workspace"), "{text}");
        // The bytes are what the task rendered to before the field existed.
        let mut d = p.to_doc();
        assert_eq!(text, fm::emit(&d));
        d.set_str("workspace", "private");
        assert_ne!(text, fm::emit(&d));
        assert_eq!(store.task("core-002").unwrap().workspace, WorkspaceId::Private);
        assert_eq!(store.workspace_of("core-002"), Some(WorkspaceId::Private));
        assert_eq!(store.workspace_of("nothing-009"), None);

        let _ = fs::remove_dir_all(&store.root);
    }

    /// wsp-169: a sub-task, a piece and a sub-project live in their parent's
    /// workspace; a save that says otherwise is refused naming both.
    #[test]
    fn a_child_in_another_workspace_than_its_parent_is_refused() {
        let store = crate::testkit::store("ws-parent");
        let mut parent = Task::new("parent", "core-001");
        parent.workspace = shared("core");
        store.save_task(&parent).unwrap();

        let mut child = Task::new("child", "core-002");
        child.parent = Some("core-001".into());
        let err = store.save_task(&child).unwrap_err().to_string();
        assert!(err.contains("core-002") && err.contains("core-001"), "{err}");
        assert!(err.contains("private") && err.contains("shared:core"), "{err}");
        assert!(!store.task_path("core-002").exists());

        child.workspace = shared("other");
        assert!(store.save_task(&child).is_err());
        child.workspace = shared("core");
        store.save_task(&child).unwrap();

        // A piece of the row is in the row's workspace, and its id says so.
        assert_eq!(store.workspace_of("core-001-3"), Some(shared("core")));
        let piece = Task::new("piece", "core-001-1");
        let err = store.save_task(&piece).unwrap_err().to_string();
        assert!(err.contains("core-001-1") && err.contains("core-001"), "{err}");

        let mut proj = Project::new("acme");
        proj.workspace = shared("core");
        store.save_project(&proj).unwrap();
        let mut sub = Project::new("acme-web");
        sub.parent = Some("acme".into());
        assert!(store.save_project(&sub).is_err());
        sub.workspace = shared("core");
        store.save_project(&sub).unwrap();

        let mut w = Worklist::new("l1", "a list");
        w.workspace = shared("core");
        store.save_worklist(&w).unwrap();
        assert_eq!(store.worklist("l1").unwrap().workspace, shared("core"));
        assert_eq!(store.workspace_of("l1"), Some(shared("core")));

        let _ = fs::remove_dir_all(&store.root);
    }
}


thread_local! {
    static DIR_WALKS: Cell<u64> = const { Cell::new(0) };
}

/// How many record directories this thread has listed and `stat`ed file by
/// file, ever: one per `tasks()`, `worklists()` or `projects()` read outside a
/// held pass. A test reads it before and after a pass to hold how many walks
/// one mirror pass costs (`wsp-767`).
pub fn dir_walks() -> u64 {
    DIR_WALKS.with(|n| n.get())
}
