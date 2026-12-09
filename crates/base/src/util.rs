//! Small helpers: time without chrono, path expansion, terminal colour.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The instance we are talking to, as environment for anything we spawn.
///
/// A pane, tab or workspace backend creates starts a fresh shell, which inherits
/// nothing from us — so a panel pointed at a non-default store would open
/// editors pointed at the default one. They would then fail to find the task
/// and take the tab down with them, which looks exactly like the key not
/// working. An agent spawned onto a task has the same problem and a longer
/// fuse: it would sit in a tree reading the wrong backlog.
///
/// `WSP_BIN` joins them on the same argument: it is what the launcher
/// checks before `~/.local/bin/wsp`, so a pane opened by a wsp under test
/// should run the binary under test rather than whatever is installed. Nothing
/// but `wsp sandbox` sets it.
///
/// The socket is the exception, and carrying it unconditionally was a bug.
/// `WSP_BACKEND_SOCKET_PATH` is set in *every* live backend pane — backend puts it there
/// itself, which is also why propagating it is pointless for an ordinary spawn:
/// whichever backend creates the workspace tells its panes where it is. What it
/// is not is portable. This map goes into a seat's environment on whichever
/// machine that seat is being made on, so an ordinary `wsp spawn --on <machine>`
/// would bake *this* machine's socket path into a workspace on the executor — working by accident for as long as the two home layouts
/// match, failing silently the moment a username differs, and contradicting the
/// qualify-and-route design the whole executor stack rests on.
///
/// So it goes only where it means something: a sandbox, where the socket is the
/// entire point and a workspace whose panes talked to the live server would be
/// half of each instance. `WSP_BIN` is the marker, being the one variable
/// nothing but a sandbox sets.
pub fn store_env() -> serde_json::Map<String, serde_json::Value> {
    store_env_from(|k| std::env::var(k).ok())
}

/// The same, against any environment. Taking the lookup as an argument is what
/// makes the rule above testable: the claim that was wrong is a claim about
/// which variables are set, and a test that had to set them process-wide to
/// check it would be a test that cannot be trusted to run beside another.
fn store_env_from(
    get: impl Fn(&str) -> Option<String>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut env = serde_json::Map::new();
    let mut carry = |key: &str| {
        if let Some(v) = get(key) {
            if !v.is_empty() {
                env.insert(key.to_string(), serde_json::Value::String(v));
                return true;
            }
        }
        false
    };
    for key in ["WSP_HOME", "WSP_STATE", "WSP_NO_COMMIT"] {
        carry(key);
    }
    if carry("WSP_BIN") {
        carry("WSP_BACKEND_SOCKET_PATH");
    }
    env
}

/// The lock every test that points wsp at a backend takes.
///
/// `WSP_BACKEND_SOCKET_PATH`, `WSP_HOME` and `WSP_STATE` are process-wide and cargo
/// runs tests in threads, so two tests halfway through pointing the process at
/// two different sockets is a flake that appears once a fortnight and is read as
/// a real failure. `backend.rs` and `fake.rs` each kept a mutex of their own for
/// this, which protects a module from itself and not from the module next door —
/// and there are three of them now. One process-wide resource, one lock.
///
/// Taken bare only for the variables nothing else knows how to set up — a seat
/// id, a session marker, a credential the shed is being asked about. A test that
/// can reach a store or a backend wants [`isolated`], which takes this lock and
/// points all three of the pointing-variables at something of its own.
#[cfg(any(test, feature = "test-support"))]
pub static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How long a test may hold [`ENV`] before the process is ended and the test is
/// named: `WSP_TEST_LIMIT_SECS`, else five minutes. Every test that touches a
/// store or a backend holds the lock, the rest of the suite queues behind it, and
/// `cargo test` has no per-test timeout, so one test waiting on something that
/// never comes (a child, a socket, stdin) was a whole run, and a member's seat,
/// blocked at 0 % CPU until a person killed it (wsp-434: `packet::` for 78
/// minutes, `check::tests::a_verifiers_order` for 21). The longest test in the
/// suite holds it for seconds.
#[cfg(any(test, feature = "test-support"))]
pub fn test_limit() -> Duration {
    let secs = std::env::var("WSP_TEST_LIMIT_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    Duration::from_secs(secs)
}

/// [`ENV`] taken, and a watchdog on the test that holds it: if the guard is not
/// dropped within [`test_limit`] the watchdog says which test it was and ends
/// the process with status 1, so a hang is a red run with a name. (A thread
/// cannot be killed, and a hung test holds the lock everyone else queues on, so
/// ending the process is the only timeout that works under `cargo test`;
/// `.config/nextest.toml` gives each test its own process and its own timeout.)
#[cfg(any(test, feature = "test-support"))]
pub struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for EnvGuard {
    fn drop(&mut self) {
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        LAST_CHANGE.store(since_start(), std::sync::atomic::Ordering::SeqCst);
    }
}

/// When [`ENV`] last changed hands (milliseconds since the first take), and who
/// took it last: what a waiter reports when the lock is held by nobody it can
/// find. A live holder is the watchdog's; this is for the lock that is never
/// let go (the `ending::` run that stood 27 minutes with eight tests queued, no
/// thread holding it, and nothing to say which test had).
#[cfg(any(test, feature = "test-support"))]
static LAST_CHANGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(any(test, feature = "test-support"))]
static LAST_TAKER: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

#[cfg(any(test, feature = "test-support"))]
fn since_start() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Say `said` on the process's own stderr (libtest captures `eprintln!` per
/// test) and end the run.
#[cfg(any(test, feature = "test-support"))]
fn end_run(said: String) -> ! {
    let _ = std::io::Write::write_all(&mut std::io::stderr(), said.as_bytes());
    std::process::exit(1)
}

/// Take [`ENV`], surviving a test that panicked while holding it.
#[cfg(any(test, feature = "test-support"))]
pub fn env_lock() -> EnvGuard {
    use std::sync::atomic::Ordering::SeqCst;
    let limit = test_limit();
    let name = std::thread::current().name().unwrap_or("<unnamed test>").to_string();
    since_start();
    let lock = loop {
        match ENV.try_lock() {
            Ok(g) => break g,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                let idle = since_start().saturating_sub(LAST_CHANGE.load(SeqCst));
                if idle > limit.as_millis() as u64 {
                    let last = LAST_TAKER.lock().map(|l| l.clone()).unwrap_or_default();
                    end_run(format!("\nTEST HUNG: `{name}` waited for the test environment, which has not changed hands for {}s; it was last taken by `{last}`; ending the run (WSP_TEST_LIMIT_SECS sets the limit)\n", idle / 1000));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    LAST_CHANGE.store(since_start(), SeqCst);
    *LAST_TAKER.lock().unwrap_or_else(|e| e.into_inner()) = name.clone();
    // wsp-372: the first take in a process clears the seat the suite was run
    // in, before the test that took it sets anything of its own.
    if !OUTER_SEAT_CLEARED.swap(true, SeqCst) {
        clear_seat_vars();
    }
    // wsp-502: the tally of children is the process's, and every test beside
    // this one adds to it, so a tick a test opens counts only its own thread's.
    crate::calls::ticks_count_their_own_thread();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = done.clone();
    std::thread::spawn(move || {
        let until = Instant::now() + limit;
        while Instant::now() < until {
            if flag.load(SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        end_run(format!("\nTEST HUNG: `{name}` held the test environment for {}s and has not finished; ending the run (WSP_TEST_LIMIT_SECS sets the limit)\n", limit.as_secs()));
    });
    EnvGuard { _lock: lock, done }
}

/// A store nobody else is using, a backend that does not exist, and this
/// process pointed at both for as long as the guard lives. What a test takes
/// instead of [`env_lock`] when anything under it can reach a
/// [`crate::store::Store`] or a backend.
///
/// **Written by two tests that failed because a machine was added to the real
/// store**, and neither of them was about machines (robustness-068).
/// `Store::open()` falls back to `~/wsp` when `WSP_HOME` is unset, so a test
/// that reaches a store reaches the developer's own — and `backend::panes()` fans
/// out over `store.machines()`, so a test that stood up a fake backend and
/// asserted the one pane in it began asserting that pane *plus whatever was
/// running on eds-macbook-i5*, over a tunnel, from a test named after a fake.
/// Nothing in the code had changed. `wsp install` is gated on
/// `wsp verify --release`, which is how a laptop being switched on came to block
/// an install.
///
/// The fix belongs here rather than in `fanout()`, which is correct as written:
/// fanning out is what it is for, and a production path taught to notice tests
/// is a production path that behaves differently in the one place nobody is
/// watching. `Store::open` and [`crate::backend::socket_path`] each carry a
/// `#[cfg(test)]` assertion that this guard has been taken — a line that
/// compiles out of the binary, so no shipped path can tell, and that turns
/// "somebody remembered" into "it will not run".
///
/// **All three variables, or none of it works.** `WSP_HOME` alone leaves state
/// at `~/.local/state/wsp`, which is where the machine liveness the fan-out
/// filters on is read from, so half an isolation still reads the real machine
/// list (robustness-011 is open on that asymmetry). And the socket is not a
/// third nicety: `WSP_BACKEND_SOCKET_PATH` unset means the **live backend**, which is a
/// server that gets written to. The three `cmd_govern` tests were renaming this
/// machine's `w1` on every `cargo test` — the failure that file's module doc
/// records as measured the hard way, still running. So the default here is a
/// path inside the temp directory that nothing ever binds: a test that wants a
/// backend stands one up and points the variable at it, and a test that does not
/// gets a refused connection instead of somebody's window.
///
/// It holds [`ENV`] because these are process-wide, so an isolated test is no
/// isolation at all from the test next door halfway through setting its own —
/// which also means **one guard per test**: taking a second on the same thread
/// waits for the first to be dropped, forever. And it puts everything back on
/// drop rather than at the end of the test body, because a test that fails while
/// holding them leaves the process pointed at a store and a socket that no
/// longer exist, and the test that runs next is the one that looks broken.
#[cfg(any(test, feature = "test-support"))]
pub struct Isolated {
    _lock: EnvGuard,
    dir: PathBuf,
}

/// The directories of the [`Isolated`] guards taken in this process, and
/// whether any ever was. Only a test build takes one.
static ISOLATION_DIRS: std::sync::Mutex<Option<Vec<PathBuf>>> = std::sync::Mutex::new(None);

/// Whether `path` may start something that only an isolation's end stops
/// (wsp-1217): true when no isolation was ever taken in this process (a real
/// run, or a test that owns its whole process), else only for a path under a
/// live one. A test holding no isolation of its own reads `WSP_HOST=inproc` set
/// by a test beside it; what it started would have nothing to stop it.
pub fn isolation_allows(path: &std::path::Path) -> bool {
    match &*ISOLATION_DIRS.lock().unwrap_or_else(|e| e.into_inner()) {
        None => true,
        Some(live) => live.iter().any(|d| path.starts_with(d)),
    }
}

/// What [`when_isolation_ends`] was handed.
static ISOLATION_ENDS: std::sync::Mutex<Vec<fn(&std::path::Path)>> = std::sync::Mutex::new(Vec::new());

/// Have `stop` called with a test's directory when its [`Isolated`] drops, so
/// what a crate above this one started for a state under it ends with the test
/// (wsp-812). Register once. Compiled into every build, so the caller needs no
/// feature of its own; only a test build has an `Isolated` to call it.
pub fn when_isolation_ends(stop: fn(&std::path::Path)) {
    ISOLATION_ENDS.lock().unwrap_or_else(|e| e.into_inner()).push(stop);
}

/// What a spawn puts in a seat's environment, which [`isolated`] clears: a
/// `cargo test` run inside a check seat otherwise hands every test the seat's
/// own values. `WSP_SEAT_KIND=check` sends every `worklist hold` a test runs
/// through the check's validator, `WSP_EXIT`/`WSP_VERDICT` name a file in the
/// real state rather than the test's store, and `WSP_SEAT_ID`/`WSP_SEAT_EPOCH`
/// answer "who am I" with the outer seat (wsp-390, wsp-372: 19 closing,
/// cmd_worklist and cycle tests). A test that is a seat of some kind sets them
/// itself.
#[cfg(any(test, feature = "test-support"))]
pub const SEAT_VARS: [&str; 5] = [crate::base::seat::SEAT_ENV, "WSP_SEAT_KIND", "WSP_EXIT", "WSP_VERDICT", "WSP_SEAT_EPOCH"];

/// What an agent harness marks every process it runs with, which [`isolated`]
/// clears beside [`SEAT_VARS`]: a suite run from a Claude seat starts with
/// `CLAUDECODE=1`, and `wsp answer` reads it as *an agent is asking*
/// (`cmd_message::an_agent_process`), so every test that closes the person's
/// question as the person was refused as an agent's pane (wsp-502:
/// `repair::tests::a_member_whose_shell_ended_is_told_then_ended_after_the_window_unless_its_tree_is_uncommitted`,
/// run as the test binary inside a seat). `CLAUDE_CODE_ENTRYPOINT` comes with
/// it, and `OPENCODE` is opencode's marker. A test that is an agent sets its own.
#[cfg(any(test, feature = "test-support"))]
pub const AGENT_VARS: [&str; 3] = ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "OPENCODE"];

/// Remove [`SEAT_VARS`] and [`AGENT_VARS`] from this process. Under [`ENV`].
#[cfg(any(test, feature = "test-support"))]
fn clear_seat_vars() {
    for key in SEAT_VARS.iter().chain(AGENT_VARS.iter()) {
        std::env::remove_var(key);
    }
}

/// Whether this process has cleared the seat it was started in ([`SEAT_VARS`],
/// [`AGENT_VARS`]):
/// the first [`env_lock`] does, holding the lock.
#[cfg(any(test, feature = "test-support"))]
static OUTER_SEAT_CLEARED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Clear the seat a test process was started in, for a fixture that touches no
/// other environment (the scratch store, `testkit::store`). [`isolated`] clears
/// [`SEAT_VARS`] and [`AGENT_VARS`] on every take; a test that never takes it saw the seat's values
/// whenever it ran ahead of every test that did, which is always under nextest's
/// one process per test (wsp-372: `cmd_worklist::tests::a_hold_leaves_its_check…`
/// refused as a check's hold). Once per process, under [`ENV`]: a test that
/// already holds the lock has had it done by its own take, so this never waits
/// on itself, and after the first take it is one load.
#[cfg(any(test, feature = "test-support"))]
pub fn clear_outer_seat() {
    if !OUTER_SEAT_CLEARED.load(std::sync::atomic::Ordering::SeqCst) {
        drop(env_lock());
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn isolated(name: &str) -> Isolated {
    let lock = env_lock();
    let dir = std::env::temp_dir().join(format!("wsp-t-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("wsp")).unwrap();
    // `sock` because a store's socket paths are read straight off state, so a
    // test that binds one is otherwise creating this directory itself.
    std::fs::create_dir_all(dir.join("state/sock")).unwrap();
    std::env::set_var("WSP_HOME", dir.join("wsp"));
    std::env::set_var("WSP_STATE", dir.join("state"));
    // wsp-375: a list's reports go under here and never into the real folder.
    std::env::set_var("WSP_ARTEFACTS", dir.join("artefacts"));
    std::env::set_var("WSP_BACKEND_SOCKET_PATH", dir.join("no-backend.sock"));
    // `my_pane()` reads the seat variable ahead of backend's, so a `cargo test`
    // run from inside an agent's seat (as `wsp verify` is) would answer every
    // "who am I" with the outer seat. A test that wants a seat sets its own.
    // wsp-390, wsp-372: the rest of what a spawn gives its seat goes the same
    // way ([`SEAT_VARS`]), and so does the agent that ran the suite
    // ([`AGENT_VARS`]).
    clear_seat_vars();
    // wsp-307: `WSP_JOBS` is the default (`manager`) in a test unless the test
    // sets it. A tree outside the manager's root runs the suite only with
    // `WSP_JOBS=inproc` set, and a test that asks for the default was reading
    // that instead (`check::tests::a_host_with_no_manager_stays_in_process…`).
    std::env::remove_var("WSP_JOBS");
    // wsp-029: `WSP_HOST` unset is the manager, which a test reaches only
    // when it says so (and stands one up); otherwise the host runs here.
    std::env::set_var("WSP_HOST", "inproc");
    ISOLATION_DIRS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Vec::new).push(dir.clone());
    Isolated { _lock: lock, dir }
}

#[cfg(any(test, feature = "test-support"))]
impl Isolated {
    /// The store — `WSP_HOME`. Empty, and a test that wants a task in it writes
    /// one.
    pub fn home(&self) -> PathBuf {
        self.dir.join("wsp")
    }

    /// The machine state beside it — `WSP_STATE`.
    pub fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    /// Somewhere to put what a test needs and the store does not: a socket to
    /// bind, a git repository to stand a checkout in. Under the same directory,
    /// so it goes away with everything else.
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for Isolated {
    fn drop(&mut self) {
        // First, while the directory and the environment are still the test's.
        let ends = ISOLATION_ENDS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for stop in ends {
            stop(&self.dir);
        }
        if let Some(live) = ISOLATION_DIRS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            live.retain(|d| *d != self.dir);
        }
        for key in ["WSP_HOME", "WSP_STATE", "WSP_BACKEND_SOCKET_PATH", "WSP_HOST"] {
            std::env::remove_var(key);
        }
        // What a test set to be a seat of some kind goes with it (wsp-770).
        clear_seat_vars();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The clock a wait is measured on, handed to whatever waits rather than read
/// by it.
///
/// **Written by flaky tests rather than by taste, twice.** A loop that polls
/// something until it is ready reads two things from the world: what time it is,
/// and how to do nothing until the next look. A test of such a loop that lets it
/// read both from the machine is not testing the rule, it is testing the
/// machine's load — and this repository has four agents building in it at once
/// by design, so the machine's load is never the quiet number the test was
/// written against. `wsp install` is gated on `wsp verify --release`, which
/// means a timing test fails exactly when several agents are working, which is
/// exactly when somebody needs to install (robustness-054).
///
/// Both halves have to be handed over, and that is the correction to the first
/// attempt (robustness-041, which handed over `now` alone). A test that drives
/// the clock but leaves a real `sleep` in the loop still spends real seconds, so
/// it gets shortened until it is fast, and a shortened window under load is the
/// same flake wearing a smaller number. Here `rest` *is* what advances the
/// clock: waiting is the only thing in a poll loop that takes time, so a fake
/// clock that moves on `rest` and nowhere else makes elapsed time exactly the
/// waiting the loop chose to do, and every assertion about it arithmetic.
///
/// The honest thing this loses is that a real ask takes real time too, so a
/// deadline reached on the wall clock arrives a little sooner than one reached
/// by counting polls. That is a fact about a slow backend and not about the
/// rule, and no test here asserts it. Production is [`Wall`] and reads the
/// machine, as it must.
pub trait Clock {
    /// What time it is.
    fn now(&self) -> Instant;
    /// Do nothing until the next look.
    fn rest(&self, d: Duration);
}

/// The machine's own clock, and a thread that really sleeps. What every caller
/// outside a test uses.
pub struct Wall;

impl Clock for Wall {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn rest(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// A clock the test winds, and the world's other timed events with it.
///
/// Nothing sleeps: `rest` moves the hands and returns, so a loop that polls for
/// five seconds costs nothing and can be checked at its real durations rather
/// than at a hundredth of them. What used to be a `sleep` on a second thread —
/// *the shell turns up eighty milliseconds in* — is [`Dial::at`], a thing that
/// happens when the clock reaches it, which is the same sentence with the race
/// taken out.
///
/// Single-threaded by construction ([`std::cell`] rather than a mutex), because
/// the point is that the waiting loop and the events it is waiting for are no
/// longer racing. The socket under a fake backend is still real; only the clock
/// is not.
#[cfg(any(test, feature = "test-support"))]
pub struct Dial<'a> {
    at: std::cell::Cell<Instant>,
    began: Instant,
    due: std::cell::RefCell<Vec<(Duration, Box<dyn Fn() + 'a>)>>,
}

#[cfg(any(test, feature = "test-support"))]
impl<'a> Dial<'a> {
    pub fn new() -> Dial<'a> {
        let began = Instant::now();
        Dial { at: std::cell::Cell::new(began), began, due: std::cell::RefCell::new(Vec::new()) }
    }

    /// Something happens this far in. Used for the half of a race a test is not
    /// driving: a backend that relents, a shell that arrives.
    pub fn at(self, when: Duration, then: impl Fn() + 'a) -> Dial<'a> {
        self.due.borrow_mut().push((when, Box::new(then)));
        self
    }

    /// How far the clock has been wound, which is how long the wait took.
    pub fn elapsed(&self) -> Duration {
        self.at.get().saturating_duration_since(self.began)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Clock for Dial<'_> {
    fn now(&self) -> Instant {
        self.at.get()
    }

    fn rest(&self, d: Duration) {
        self.at.set(self.at.get() + d);
        let reached = self.elapsed();
        // Taken out of the list before any of them runs, so a callback is free
        // to touch the dial and none of them fires twice.
        let ripe: Vec<_> = {
            let mut due = self.due.borrow_mut();
            let (ripe, rest) =
                std::mem::take(&mut *due).into_iter().partition(|(w, _)| *w <= reached);
            *due = rest;
            ripe
        };
        for (_, then) in ripe {
            then();
        }
    }
}

/// The sentence for a name that starts with a dash and was not found, or
/// `None` for any other name.
///
/// Nobody names a project `-p`, so a dash-led needle that matched nothing is
/// nearly always a value a flag ate: `wsp add "-p" -p demo` hands the first `-p`
/// the second as its value, and the lookup then fails on the one word that was
/// the title. Saying "no such project" there blames the argument that was right
/// and sends the caller to their projects — a confident error about the wrong
/// thing — so the sentence leads with the flag reading instead and does not
/// say the name is missing. One line, because the panel shows only the first
/// line of a refusal. A bare `-` is the stream spelling, not a flag.
pub fn flag_read_as_value(needle: &str) -> Option<String> {
    (needle.starts_with('-') && needle.len() > 1).then(|| {
        format!("`{needle}` looks like a flag that was taken as a value — put a value that starts with a dash after `--`")
    })
}

/// The refusal for a name nothing matches: `what` is "project" or "project or
/// worklist". The one place the wording lives, so a dash-led needle gets
/// [`flag_read_as_value`] at every site that looks a name up.
pub fn no_such(what: &str, needle: &str) -> String {
    match flag_read_as_value(needle) {
        Some(why) => format!("wsp: {why}"),
        None => format!("wsp: no such {what} `{needle}`"),
    }
}

/// The wall clock in seconds. Under a test build, `WSP_TEST_NOW` (epoch
/// seconds) pins it: the golden test of the `--json` projections
/// (tests/view_golden.rs, wsp-305) seeds and reads a store at one instant.
pub fn epoch_secs() -> i64 {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(n) = std::env::var("WSP_TEST_NOW").ok().and_then(|s| s.parse().ok()) {
        return n;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn epoch_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Howard Hinnant's civil_from_days: days since epoch -> (year, month, day).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn parts(secs: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// `2026-08-14T16:22:51Z`
pub fn now_iso() -> String {
    iso_at(epoch_secs())
}

/// The same stamp for an instant somebody chose.
///
/// Split out for the same reason [`ymd_at`] is: everything above that reads the
/// clock is untestable by construction, and every test that wants a record
/// written an hour ago otherwise has to build the string by hand — which is how
/// a test comes to assert a shape the writer never produces.
pub fn iso_at(secs: i64) -> String {
    let (y, m, d, hh, mm, ss) = parts(secs);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

/// `260814` — the stamp task ids carried before they carried a project.
///
/// Nothing allocates with it any more; ids number in their project's space.
/// Kept because `cmd_migrate::is_dated` and every id written before
/// 2026-08-17 still have its shape in them, and because the date an id used to
/// encode is a thing a reader may still want to compute.
///
/// **UTC on purpose, and not to be "fixed" alongside the display dates.** An id
/// is durable and the store is shared across machines: with executors and
/// `--on <machine>` in play, two seats in different zones allocating at the same
/// instant would mint different prefixes for it, and every seat's ids would jump
/// at its own local midnight rather than all at once. A rendered date answers
/// "when did this happen, to me"; an id answers "which task", and the second
/// question has no reader whose clock it should follow.
#[allow(dead_code)]
pub fn today_stamp() -> String {
    let (y, m, d, ..) = parts(epoch_secs());
    format!("{:02}{:02}{:02}", y % 100, m, d)
}

/// Seconds east of UTC at a given instant, from the platform's own zone data.
///
/// This is the whole cost of "store in UTC, render local", and it is the one
/// thing `std::time` will not tell you. The three answers on offer were: parse
/// `/etc/localtime` ourselves (TZif v2, transition tables, a POSIX `TZ` rule
/// parser for dates past the last transition — a few hundred lines to maintain
/// for a two-digit answer), shell out to `date +%z` (a fork and an exec in a
/// binary a session hook runs and every panel re-execs, and it can only give
/// *today's* offset), or take a second dependency and stop claiming one.
///
/// `localtime_r` is the fourth, and it beats all three: no spawn, no dependency,
/// no table parser, and — unlike a cached `date +%z` — it answers *per instant*,
/// so a stamp from the far side of a DST change renders in the offset that was
/// actually in force when it was written. Declared here rather than taken from
/// `libc`, on the same argument `die_on_broken_pipe` makes in `main.rs`: this is
/// a struct and two symbols, against a dependency the README promises not to add.
///
/// The `struct tm` layout is the one thing that could go wrong — `tm_gmtoff` is
/// a BSD extension that macOS, glibc and musl all carry, but it sits behind nine
/// `int`s whose padding we are asserting. So we do not assert it: `localtime_r`
/// fills in the broken-down local time as well as the offset, and we check that
/// the two agree by running the offset back through our own civil arithmetic. If
/// the layout is wrong the fields are garbage, the check fails, and we render
/// UTC — which is exactly what this codebase did before, rather than an hour
/// invented from a misread byte.
fn local_offset(secs: i64) -> i64 {
    #[repr(C)]
    #[derive(Default)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        mday: i32,
        mon: i32,
        year: i32,
        wday: i32,
        yday: i32,
        isdst: i32,
        gmtoff: i64,
        zone: usize,
    }
    extern "C" {
        fn tzset();
        fn localtime_r(clock: *const i64, result: *mut Tm) -> *mut Tm;
    }

    // glibc's `localtime_r` is documented not to call `tzset` — it is the whole
    // difference between it and `localtime` — so `TZ` would go unread on Linux
    // without this. Once, because glibc's `tzset` re-stats the zone file on
    // every call and this is on the path of every line the panel draws.
    static TZ: std::sync::Once = std::sync::Once::new();
    TZ.call_once(|| unsafe { tzset() });

    let mut tm = Tm::default();
    let clock = secs;
    if unsafe { localtime_r(&clock, &mut tm) }.is_null() {
        return 0;
    }
    let got = (
        tm.year as i64 + 1900,
        tm.mon as i64 + 1,
        tm.mday as i64,
        tm.hour as i64,
        tm.min as i64,
        tm.sec as i64,
    );
    if got == parts(secs + tm.gmtoff) {
        tm.gmtoff
    } else {
        0
    }
}

/// True for the two shapes a stored dated line can carry: `2026-08-14` and
/// `2026-08-14T16:22:51Z`.
///
/// Both, for ever. Every line written before 2026-08-17 stored a bare UTC *date*
/// and the hour is simply gone — there is nothing to convert it from — so a
/// reader that accepted only the new shape would stop seeing the entire history
/// it exists to show.
pub fn is_stamp(s: &str) -> bool {
    let ymd = |s: &str| s.len() == 10 && s.bytes().all(|c| c.is_ascii_digit() || c == b'-');
    ymd(s) || (s.len() == 20 && s.ends_with('Z') && s.as_bytes()[10] == b'T' && ymd(&s[..10]))
}

/// A stored stamp as the reader's own calendar has it: `2026-08-17T01:15:23Z`
/// in Berlin is `2026-08-17`, not the `2026-08-16` its UTC half reads.
///
/// A bare date comes back untouched — see [`is_stamp`] — and so does anything
/// that is not a stamp at all, because a renderer's job here is to convert what
/// it recognises and pass on what it does not.
pub fn local_ymd(stamp: &str) -> String {
    if stamp.len() != 20 || !is_stamp(stamp) {
        return stamp.to_string();
    }
    let at = epoch_of(stamp);
    ymd_at(at, local_offset(at))
}

/// The date an instant falls on, `offset` seconds east of UTC. Split out from
/// [`local_ymd`] so the arithmetic that actually moves the date across midnight
/// can be tested against a zone we choose, rather than against wherever the
/// machine running the tests happens to be.
fn ymd_at(secs: i64, offset: i64) -> String {
    let (y, m, d, ..) = parts(secs + offset);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The clock an instant reads at, in the reader's own zone: `14:32`.
///
/// Beside [`local_ymd`] because it is the same conversion and the zone handling
/// is fiddly enough that a second copy of it is a second thing to get wrong.
/// Hours and minutes only — its reader is a line of watch output, where the
/// seconds are noise and the date is the one the reader is standing in.
pub fn local_hm(at: i64) -> String {
    let secs = at + local_offset(at);
    let day = secs.rem_euclid(86_400);
    format!("{:02}:{:02}", day / 3600, (day % 3600) / 60)
}

/// The midnight, epoch seconds, that began the reader's own day at `at`.
pub fn local_midnight(at: i64) -> i64 {
    let offset = local_offset(at);
    (at + offset).div_euclid(86_400) * 86_400 - offset
}

/// The inverse of `civil_from_days`: (year, month, day) -> days since epoch.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let yy = if m <= 2 { y - 1 } else { y };
    let era = if yy >= 0 { yy } else { yy - 399 } / 400;
    let yoe = yy - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Days between an ISO date (or timestamp) and today. Returns 0 on parse failure.
pub fn age_days(iso: &str) -> i64 {
    if iso.len() < 10 {
        return 0;
    }
    let y: i64 = iso[0..4].parse().unwrap_or(0);
    let m: i64 = iso[5..7].parse().unwrap_or(1);
    let d: i64 = iso[8..10].parse().unwrap_or(1);
    epoch_secs().div_euclid(86_400) - days_from_civil(y, m, d)
}

/// Seconds since the epoch for `2026-08-14T16:22:51Z`; a bare date is midnight.
/// 0 when the stamp cannot be read, which every caller treats as "no time
/// recorded" rather than 1970 — a record written before this existed has no
/// start, and inventing one would date it to the epoch.
pub fn epoch_of(iso: &str) -> i64 {
    if iso.len() < 10 {
        return 0;
    }
    let n = |a: usize, b: usize| -> i64 { iso.get(a..b).and_then(|s| s.parse().ok()).unwrap_or(0) };
    let days = days_from_civil(n(0, 4), n(5, 7).max(1), n(8, 10).max(1));
    let (hh, mm, ss) = if iso.len() >= 19 { (n(11, 13), n(14, 16), n(17, 19)) } else { (0, 0, 0) };
    days * 86_400 + hh * 3600 + mm * 60 + ss
}

/// How long ago a stamp was, in seconds. Never negative: a stamp from the
/// future is two clocks disagreeing, not a duration to display as one.
pub fn since(iso: &str) -> i64 {
    match epoch_of(iso) {
        0 => 0,
        then => (epoch_secs() - then).max(0),
    }
}

/// Two units at most. This goes in a log line and a one-line field, and nobody
/// reads `3h 12m 07s` off either.
pub fn duration_human(secs: i64) -> String {
    let s = secs.max(0);
    let (d, h, m) = (s / 86_400, (s % 86_400) / 3600, (s % 3600) / 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h{m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d{h}h"),
    }
}

/// A token count, short enough to sit in a log line: `412`, `9.8k`, `673M`.
///
/// **Three significant figures and no more, deliberately.** The number this
/// renders goes into a task's log, which is read by people and injected into
/// every spawn — see `cmd_brief`'s four-line budget — and `672929759` costs
/// nine characters to say what `673M` says in four. The runtimes keep the exact
/// figures; what the record needs is the order of magnitude and the first two
/// digits, because the questions asked of it are *how much did this attempt
/// read* and *is one tier ten times another*, and 0.5% of either is noise.
///
/// The inverse is [`count_of`], and the pair round-trips to the precision this
/// prints rather than to the byte.
pub fn count_human(n: u64) -> String {
    let (scaled, unit) = match n {
        0..=999 => return n.to_string(),
        1_000..=999_999 => (n as f64 / 1e3, "k"),
        1_000_000..=999_999_999 => (n as f64 / 1e6, "M"),
        _ => (n as f64 / 1e9, "G"),
    };
    match scaled < 10.0 {
        true => format!("{scaled:.1}{unit}"),
        false => format!("{}{unit}", scaled.round() as u64),
    }
}

/// `673M` back to a number, and `None` for anything that is not one.
///
/// Reading the record back is not an afterthought here: what [`count_human`]
/// writes into a log line is the *only* durable copy of what an attempt cost —
/// a transcript is one machine's disk and is cleaned up on its own schedule —
/// so a formatter with no inverse would be a number that could be printed and
/// never summed.
pub fn count_of(s: &str) -> Option<u64> {
    let s = s.trim();
    let (digits, scale) = match s.chars().last()? {
        'k' => (&s[..s.len() - 1], 1e3),
        'M' => (&s[..s.len() - 1], 1e6),
        'G' => (&s[..s.len() - 1], 1e9),
        _ => (s, 1.0),
    };
    let n: f64 = digits.parse().ok()?;
    (n >= 0.0).then(|| (n * scale).round() as u64)
}

/// Money, as the millionths of a dollar the record keeps it in.
///
/// Integer micro-dollars rather than a float, because this is added up across
/// attempts and compared between tiers, and a fraction that cannot be written
/// down exactly is a total that disagrees with itself depending on the order
/// the rows came in. Two decimal places above a cent and four below it: a
/// cheap model's whole session can cost less than a cent, and `$0.00` would be
/// the record saying it was free when it was not.
pub fn money_human(micros: u64) -> String {
    match micros {
        // A free model really did cost nothing, and `$0.0000` reads as a
        // rounding rather than as the fact it is.
        0 => "$0".to_string(),
        1..=9_999 => format!("${:.4}", micros as f64 / 1e6),
        _ => format!("${:.2}", micros as f64 / 1e6),
    }
}

/// `$1.23` back to micro-dollars, the inverse of [`money_human`] and there for
/// the same reason [`count_of`] is.
pub fn money_of(s: &str) -> Option<u64> {
    let n: f64 = s.trim().strip_prefix('$')?.parse().ok()?;
    (n >= 0.0).then(|| (n * 1e6).round() as u64)
}

/// This machine's name. Claims are machine-local — a workspace on the laptop
/// means nothing on another host — and the store is shared, so anything
/// crossing that line has to say where it came from.
pub fn hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME") {
        if !h.is_empty() {
            return h;
        }
    }
    // Asked once per process (`wsp-320`): the wake walk stamps every record it
    // writes with this, and a `hostname` child per stamp was a fork and an exec
    // per seat per minute in the daemon, for an answer that does not change
    // under a running process — the daemon `exec`s itself on every install.
    // And read with gethostname(3), what the `hostname` program prints, not
    // by running it (wsp-076): `wip` through the API runs no child, and its
    // render compares each claim's host with this one.
    static ASKED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ASKED.get_or_init(|| gethostname().filter(|s| !s.is_empty()).unwrap_or_else(|| "localhost".into())).clone()
}

fn gethostname() -> Option<String> {
    extern "C" {
        fn gethostname(name: *mut std::ffi::c_char, len: usize) -> std::ffi::c_int;
    }
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is ours and its length is passed; one byte is kept
    // back so the name is NUL-terminated even when it was cut.
    if unsafe { gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) } != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).trim().to_string())
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Expand a leading `~` and `$HOME`. Leaves everything else alone.
pub fn expand(p: &str) -> PathBuf {
    let p = p.trim();
    if p == "~" {
        return home();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return home().join(rest);
    }
    if let Some(rest) = p.strip_prefix("$HOME/") {
        return home().join(rest);
    }
    PathBuf::from(p)
}

/// Contract `$HOME/x` back to `~/x` for display and storage.
pub fn contract(p: &Path) -> String {
    let h = home();
    match p.strip_prefix(&h) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Best-effort canonicalisation: resolves symlinks when the path exists,
/// otherwise just expands it. Used for root matching, so it must not fail.
pub fn real(p: &str) -> PathBuf {
    let e = expand(p);
    std::fs::canonicalize(&e).unwrap_or(e)
}

pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub fn truncate(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        return s.to_string();
    }
    if n <= 1 {
        return chars.iter().take(n).collect();
    }
    let mut out: String = chars.iter().take(n - 1).collect();
    out.push('…');
    out
}

/// Break `text` to `w` columns on word boundaries, falling back to a hard cut
/// for a single word longer than the pane is wide.
///
/// Here rather than in the detail pane it was written for: the panel's focus
/// dock breaks the same titles to the same rule, and two copies of a wrap would
/// agree until one of them learned about a hyphen.
pub fn wrap(text: &str, w: usize) -> Vec<String> {
    let w = w.max(8);
    let mut out: Vec<String> = Vec::new();
    for para in text.split('\n') {
        if para.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if word.chars().count() > w {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                let mut rest: Vec<char> = word.chars().collect();
                while rest.len() > w {
                    out.push(rest[..w].iter().collect());
                    rest = rest[w..].to_vec();
                }
                cur = rest.into_iter().collect();
                continue;
            }
            let need = if cur.is_empty() { word.chars().count() } else { cur.chars().count() + 1 + word.chars().count() };
            if need > w {
                out.push(std::mem::take(&mut cur));
                cur = word.to_string();
            } else {
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(word);
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

/// The leading sentence, for prose that is read as an index rather than in
/// full.
///
/// A decision is written the way a commit message is: the rule first, the
/// argument after it. Measured across the eighteen on `wsp`, the first sentence
/// averages 106 characters against 764 for the whole entry, and in every one of
/// them it is the part that says what was settled — "Stage through a private
/// index, not the shared one." is fifty characters of nine hundred and seventy.
/// So a reader deciding whether *this* is the entry they wanted needs the first
/// sentence and nothing else.
///
/// A sentence ends at `.`, `?` or `!` followed by a space. Not at end-of-string,
/// because a body with no internal break is already one sentence and there is
/// nothing to cut. Abbreviations and the like will occasionally end one early;
/// the cost of that is a short line in an index, which is what this is for.
pub fn first_sentence(s: &str) -> &str {
    let b = s.as_bytes();
    for i in 0..b.len() {
        if !matches!(b[i], b'.' | b'?' | b'!') {
            continue;
        }
        // The terminator has to be followed by a break, or `1.5s` and `e.g.`
        // cut the line in half.
        match b.get(i + 1) {
            Some(c) if c.is_ascii_whitespace() => return s[..=i].trim_end(),
            _ => {}
        }
    }
    s.trim_end()
}

pub fn pad(s: &str, n: usize) -> String {
    let len = s.chars().count();
    if len >= n {
        s.to_string()
    } else {
        format!("{}{}", s, " ".repeat(n - len))
    }
}

// ---- colour -------------------------------------------------------------

pub fn colour_enabled() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    stdout_is_tty()
}

/// Whether anything we print is going to a terminal at all.
///
/// Separate from [`colour_enabled`], which is the same question plus `NO_COLOR`
/// — a pane whose owner has turned colour off is still a pane, and a full-screen
/// view has to know the difference between "print this plainly" and "do not
/// take over the screen".
pub fn stdout_is_tty() -> bool {
    // Not a perfect isatty, but avoids pulling libc in for one call.
    unsafe { is_tty(1) }
}

/// Whether a command told to read stdin has anything to read.
///
/// A terminal answers `read` by waiting, so a `-` typed with nothing piped in
/// is not an empty note — it is a command that has stopped, with no output, in
/// a pane whose keystrokes are now going somewhere nobody can see. Refusing it
/// is the only answer that says what happened.
pub fn stdin_is_tty() -> bool {
    unsafe { is_tty(0) }
}

unsafe fn is_tty(fd: i32) -> bool {
    extern "C" {
        fn isatty(fd: i32) -> i32;
    }
    isatty(fd) == 1
}

pub struct Paint {
    on: bool,
}

impl Paint {
    pub fn new() -> Self {
        Paint { on: colour_enabled() }
    }
    /// No colour, whatever the terminal says — for text that is going to be
    /// compared or stored rather than looked at. A test that asserts on a line
    /// of output should not be asserting on escape codes, and it should not be
    /// quietly passing or failing on whether the harness happened to keep a
    /// tty. The other caller is `cmd_watch`'s spool, which writes a rendering
    /// of every line it holds into the watch record — read back by a person
    /// looking at `watches.json`, and by a build that may no longer have the
    /// vocabulary to re-render it.
    pub fn plain() -> Self {
        Paint { on: false }
    }
    /// A paint that definitely writes escapes, whatever the harness's stdout
    /// is.
    ///
    /// The counterpart to [`Paint::plain`] and it exists for one assertion: on
    /// a machine with no tty `Paint::new()` and `Paint::plain()` are the same
    /// object, so a test that a sink chose the right one would pass without
    /// being able to fail. Compiled out of the binary.
    #[cfg(any(test, feature = "test-support"))]
    pub fn painted() -> Self {
        Paint { on: true }
    }

    /// Whether this one actually writes escapes.
    ///
    /// For a test that has to assert *which* paint something chose rather than
    /// what it produced. Comparing the output cannot do it: with no tty both
    /// paints render identically, so the assertion passes on a machine that
    /// could never have shown the fault — which is the quiet pass
    /// [`Paint::plain`]'s own docs warn about.
    #[cfg(any(test, feature = "test-support"))]
    pub fn on(&self) -> bool {
        self.on
    }
    fn wrap(&self, code: &str, s: &str) -> String {
        if self.on {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    pub fn dim(&self, s: &str) -> String {
        self.wrap("2", s)
    }
    pub fn bold(&self, s: &str) -> String {
        self.wrap("1", s)
    }
    pub fn green(&self, s: &str) -> String {
        self.wrap("32", s)
    }
    pub fn yellow(&self, s: &str) -> String {
        self.wrap("33", s)
    }
    pub fn red(&self, s: &str) -> String {
        self.wrap("31", s)
    }
    pub fn cyan(&self, s: &str) -> String {
        self.wrap("36", s)
    }
    /// Struck through, for a line that is in the record and no longer true —
    /// a superseded decision. Never the only mark: SGR 9 is well supported but
    /// not universal, and `NO_COLOR` turns it off entirely, so every caller
    /// also says in words what the strike means.
    pub fn strike(&self, s: &str) -> String {
        self.wrap("9", s)
    }
}

/// Size and mtime of the binary we are running. Cheap enough to check on every
/// tick, and enough to notice an `install` underneath us.
///
/// Lives here rather than beside the panel for the same reason `shell_quote`
/// does: three unrelated long-lived processes now ask whether they have been
/// replaced — the panel, the detail view and the daemon — and the daemon has
/// no business importing the panel to find out.
///
/// Both halves are needed. A rebuild that changes nothing but a constant can
/// come out the same length, and mtime is then the only thing that moved; two
/// installs inside one second on a filesystem keeping whole seconds share an
/// mtime, and size is then the only thing that moved. `None` means we could
/// not read our own path, which is a reason not to reload rather than a
/// reason to.
pub fn exe_stamp() -> Option<(u64, u64)> {
    stamp(&self_exe().ok()?)
}

/// The path of the binary we are running **as it is on disk now**, for running
/// wsp again or asking whether it was replaced. Use this, never
/// `std::env::current_exe()`, wherever a long-lived process does either.
///
/// `wsp-152`: on Linux `current_exe` reads `/proc/self/exe`, and once an install
/// has replaced the binary under a running process that link reads
/// `<path> (deleted)`. The daemon's `wsp despawn` was spawned at that name, so
/// on the Linux host 2026-11-19 every verifier seat it went to end failed with "No
/// such file or directory (os error 2)", tried again each tick. Its
/// [`exe_stamp`] read nothing at that name either, so it never reloaded onto
/// the new binary, which would have cleared it. macOS reports the path, so it
/// never had this.
pub fn self_exe() -> std::io::Result<PathBuf> {
    std::env::current_exe().map(|p| on_disk(&p))
}

/// [`self_exe`]'s reading of a path, the half that can be tested: a path that
/// is gone and ends in Linux's ` (deleted)` names what stands at the path
/// without it. Any other path is returned as it is.
pub fn on_disk(path: &Path) -> PathBuf {
    if path.exists() {
        return path.to_path_buf();
    }
    match path.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(was) => PathBuf::from(was),
        None => path.to_path_buf(),
    }
}

/// [`exe_stamp`] against a path you name, which is the half that can be tested.
pub fn stamp(path: &Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(path).ok()?;
    let secs = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some((m.len(), secs))
}

/// Wrap a string so a shell takes it as one literal argument.
///
/// Single quotes, with an embedded quote spelled the only way `sh` allows:
/// close, escape, reopen. Lives here rather than beside the panel because two
/// unrelated places now build shell for a pane to run — the panel when it
/// opens an edit tab, and the detail pane when the menu adds a column — and a
/// quoting rule with two copies is a quoting rule with one bug.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Whether text a person is supposed to have written is in fact a terminal's
/// output. `Some` is the thing found, phrased to go after "cannot read X: ".
///
/// The fault this exists for is command substitution, and it is worth naming
/// precisely because the answer looks like an over-reaction otherwise. Every
/// verb here takes prose *about this CLI* — file names, verb names, code
/// identifiers — which is exactly the text that wants backticks, and inside
/// the double quotes a shell needs for a paragraph every backtick runs a
/// command. On 2026-08-19 `wsp decide <id> "…"` carrying `` `wsp verify
/// --alone` `` ran a 745-test suite and substituted its progress bar into the
/// decision. The decision is gone; the progress bar is in the store.
///
/// Control bytes are the one part of that which a program can be certain
/// about. Prose has newlines and tabs in it and nothing else below space —
/// a carriage return or an escape sequence in a task file did not come from
/// anybody's keyboard, it came from a terminal, and it would go on to be drawn
/// into a brief, a panel row and a pane title that all assume otherwise.
///
/// It is a floor and not a solution, and the honest limit is worth stating
/// where the next reader is: substitution can produce text with no control
/// byte in it at all, and this will pass it. What stops *that* is the `-`
/// form existing on every verb that takes a paragraph, so the shell never sees
/// the prose. This catches the case where it has already happened.
pub fn terminal_output(text: &str) -> Option<String> {
    let bad = text.chars().find(|c| c.is_control() && *c != '\n' && *c != '\t')?;
    let named = match bad {
        '\x1b' => "an escape sequence".to_string(),
        '\r' => "a carriage return".to_string(),
        '\x07' => "a bell".to_string(),
        c => format!("a control byte (U+{:04X})", c as u32),
    };
    Some(format!("{TERMINAL_OUTPUT} — {named} in it"))
}

/// What [`terminal_output`] says of what it refuses: how a caller reading
/// another wsp's refusal knows it was this one.
pub const TERMINAL_OUTPUT: &str = "it is terminal output rather than prose";

/// How many characters of a command's output wsp says to somebody.
pub const SAID_CAP: usize = 4000;

/// A command's output made fit to say as prose, so wsp's own sentence passes
/// [`terminal_output`] (`wsp-846`: a rebase's progress line in a send-back, and
/// the seat was never told). Of each run of `\r`-overwritten text the last
/// segment is kept, as a terminal would show it; escape sequences, other control
/// bytes and git's progress lines are dropped. Over `cap` characters the middle
/// goes: what failed is at the head, and what to do about it at the tail.
pub fn from_terminal(text: &str, cap: usize) -> String {
    let kept: Vec<String> = text
        .lines()
        .filter_map(|line| {
            let last = line.rsplit('\r').find(|s| !s.trim().is_empty()).unwrap_or_default();
            let shown = without_control(last);
            (!git_progress(&shown)).then_some(shown)
        })
        .collect();
    let out = kept.join("\n");
    let n = out.chars().count();
    if n <= cap {
        return out;
    }
    let tail = cap.saturating_sub(1) / 3;
    let head = cap.saturating_sub(1) - tail;
    out.chars().take(head).chain(['…']).chain(out.chars().skip(n - tail)).collect()
}

/// [`from_terminal`] for a sentence that may be a command's output or somebody's
/// prose: prose is returned as it is, whatever its length.
pub fn said_plainly(text: &str) -> std::borrow::Cow<'_, str> {
    match terminal_output(text) {
        Some(_) => from_terminal(text, SAID_CAP).into(),
        None => text.into(),
    }
}

/// `line` less its escape sequences and every control byte but tab.
fn without_control(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            if !c.is_control() || c == '\t' {
                out.push(c);
            }
            continue;
        }
        match chars.next() {
            // CSI: parameters, then one final byte.
            Some('[') => {
                chars.find(|c| ('@'..='~').contains(c));
            }
            // OSC: up to a bell, or the `ESC \` that ends it.
            Some(']') => {
                if chars.find(|c| matches!(c, '\x07' | '\x1b')) == Some('\x1b') {
                    chars.next();
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether a line is git counting its way through something.
fn git_progress(line: &str) -> bool {
    let line = line.trim();
    let line = line.strip_prefix("remote: ").unwrap_or(line);
    let counting = [
        "Enumerating objects:",
        "Counting objects:",
        "Compressing objects:",
        "Writing objects:",
        "Receiving objects:",
        "Resolving deltas:",
        "Unpacking objects:",
        "Updating files:",
    ];
    let rebasing = line.strip_prefix("Rebasing (").and_then(|r| r.strip_suffix(')'));
    counting.iter().any(|p| line.starts_with(p)) || rebasing.is_some_and(|r| r.split('/').all(|n| n.parse::<u32>().is_ok()))
}

/// The row a name belongs to: a leg's name is `<row>.<leg>`, a row's is its
/// own. A task id carries no `.` (`legs::name_ok` keeps leg names clear of
/// one too), so a name with a dot is a leg's and a name without one is
/// returned as it is. Lives here so `scratch` can ask without reaching up to
/// `leg_tree`, which re-exports it.
pub fn row_of(name: &str) -> &str {
    name.split_once('.').map_or(name, |(row, _)| row)
}

/// What each `*` of `glob` stood for in `path`, or `None` when it does not name
/// it. `*` and `?` stay inside a path segment, `**` is any number of whole
/// segments, and a glob ending in `/` is everything under that directory. A
/// rule's command names the captures `{1}`, `{2}`: `crates/*/**` with `cargo
/// test -p {1}` is one crate's tests.
pub fn captures(glob: &str, path: &str) -> Option<Vec<String>> {
    fn seg(p: &[char], s: &[char], caps: &mut Vec<String>) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some('*'), _) => {
                for n in 0..=s.len() {
                    caps.push(s[..n].iter().collect());
                    if seg(&p[1..], &s[n..], caps) {
                        return true;
                    }
                    caps.pop();
                }
                false
            }
            (Some('?'), Some(_)) => seg(&p[1..], &s[1..], caps),
            (Some(a), Some(b)) if a == b => seg(&p[1..], &s[1..], caps),
            _ => false,
        }
    }
    fn segs(p: &[&str], s: &[&str], caps: &mut Vec<String>) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(&"**") => {
                for k in 0..=s.len() {
                    let kept = caps.len();
                    if segs(&p[1..], &s[k..], caps) {
                        return true;
                    }
                    caps.truncate(kept);
                }
                false
            }
            Some(g) => {
                let kept = caps.len();
                let ok = !s.is_empty()
                    && seg(&g.chars().collect::<Vec<_>>(), &s[0].chars().collect::<Vec<_>>(), caps)
                    && segs(&p[1..], &s[1..], caps);
                if !ok {
                    caps.truncate(kept);
                }
                ok
            }
        }
    }
    let glob = glob.trim_start_matches("./");
    let glob = if glob.ends_with('/') { format!("{glob}**") } else { glob.to_string() };
    let p: Vec<&str> = glob.split('/').collect();
    let s: Vec<&str> = path.split('/').collect();
    let mut caps = Vec::new();
    segs(&p, &s, &mut caps).then_some(caps)
}

/// The one `WSP_*` variable a step's environment keeps: `WSP_JOBS`, the choice
/// of where jobs run. It is not the store's (`WSP_HOME`, `WSP_STATE`), which is
/// why the rest are taken off; and a step whose cargo goes through the shim
/// (`wsp throttle run`) must read the choice the caller made, or
/// `WSP_JOBS=inproc` (M3's rollback) reads as unset there, which is `manager`
/// (wsp-774).
pub const KEPT_WSP_VAR: &str = "WSP_JOBS";

/// Whether `k` is wsp's own variable, one a step's commands must not see.
pub fn is_wsp_own_var(k: &str) -> bool {
    (k.starts_with("WSP_") && k != KEPT_WSP_VAR) || k == "GIT_INDEX_FILE"
}

/// The environment a check's commands get: the caller's, less wsp's own
/// (save [`KEPT_WSP_VAR`]).
pub fn clean_env(cmd: &mut crate::calls::Command) {
    for (k, _) in std::env::vars() {
        if is_wsp_own_var(&k) {
            cmd.env_remove(k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    /// wsp-372: a suite run inside a check seat starts with the seat's five
    /// variables set, and every test under [`isolated`] must see none of them.
    /// wsp-502: nor the marks of the Claude seat the check was started from.
    /// wsp-770: and what a test sets under the guard does not outlive it.
    #[test]
    fn isolation_clears_a_check_seats_environment() {
        assert!(SEAT_VARS.contains(&"WSP_SEAT_ID") && SEAT_VARS.contains(&"WSP_SEAT_EPOCH"));
        assert!(AGENT_VARS.contains(&"CLAUDECODE") && AGENT_VARS.contains(&"CLAUDE_CODE_ENTRYPOINT") && AGENT_VARS.contains(&"OPENCODE"));
        {
            let _env = env_lock();
            for (key, value) in CHECK_SEAT {
                std::env::set_var(key, value);
            }
        }
        let iso = isolated("seat-env");
        for key in SEAT_VARS.iter().chain(AGENT_VARS.iter()) {
            assert_eq!(std::env::var(key).ok(), None, "{key} survives the isolation");
        }
        for (key, value) in CHECK_SEAT {
            std::env::set_var(key, value);
        }
        drop(iso);
        let _env = env_lock();
        for key in SEAT_VARS.iter().chain(AGENT_VARS.iter()) {
            assert_eq!(std::env::var(key).ok(), None, "{key} outlives the guard");
        }
    }

    /// The five variables as a check seat sets them, and the marks the Claude
    /// seat that ran it leaves on every process under it.
    const CHECK_SEAT: [(&str, &str); 8] = [
        ("WSP_SEAT_KIND", "check"),
        ("WSP_EXIT", "/x/exit.md"),
        ("WSP_VERDICT", "/x/verdict"),
        ("WSP_SEAT_ID", "w9:p9"),
        ("WSP_SEAT_EPOCH", "7"),
        ("CLAUDECODE", "1"),
        ("CLAUDE_CODE_ENTRYPOINT", "cli"),
        ("OPENCODE", "1"),
    ];

    /// What a fixture that never takes [`isolated`] does first (the scratch
    /// store): after it, no seat variable is left. Run alone in a process
    /// started inside a seat by the test below; beside the rest it holds too.
    #[test]
    fn a_fixture_that_skips_the_isolation_still_sees_no_seat() {
        clear_outer_seat();
        let _env = env_lock();
        for key in SEAT_VARS.iter().chain(AGENT_VARS.iter()) {
            assert_eq!(std::env::var(key).ok(), None, "{key} survives clear_outer_seat");
        }
    }

    /// wsp-372: nextest runs every test in its own process, so a test that takes
    /// no [`isolated`] runs ahead of every one that does. This runs the test
    /// above that way, in a process started with a check seat's environment.
    #[test]
    fn a_process_started_in_a_check_seat_clears_it_for_a_test_without_the_isolation() {
        let exe = std::env::current_exe().unwrap();
        let mut cmd = std::process::Command::new(exe);
        cmd.args(["--exact", "util::tests::a_fixture_that_skips_the_isolation_still_sees_no_seat", "--test-threads=1"]);
        for (key, value) in CHECK_SEAT {
            cmd.env(key, value);
        }
        let out = cmd.output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the probe ran: {said}");
    }

    /// `wsp add "-p" -p demo` reported "no such project `-p`", which sent the
    /// caller to their projects when the project was the one right word.
    #[test]
    fn a_dash_led_needle_is_a_flag_read_as_a_value_not_a_missing_name() {
        let said = no_such("project", "-p");
        assert!(said.contains("`--`"), "{said}");
        assert!(!said.contains("no such"), "it must not blame the name: {said}");
        assert!(!said.contains('\n'), "the panel shows only the first line");
        assert_eq!(no_such("project", "demo"), "wsp: no such project `demo`");
        assert_eq!(no_such("project or worklist", "demo"), "wsp: no such project or worklist `demo`");
        assert!(flag_read_as_value("-").is_none(), "a bare dash is the stream spelling");
    }

    /// What a paragraph is made of, against what a terminal emits.
    ///
    /// The line this has to hold is exact: newline and tab are prose, and
    /// everything else below space is not. Drawn too tight it refuses the
    /// paragraph breaks a brief is written in; drawn too loose it is the check
    /// that let a 745-test progress bar into a decision.
    #[test]
    fn a_paragraph_passes_and_a_captured_terminal_does_not() {
        let prose = "Two shapes.\n\n\t`wsp verify --alone`, or the tree.\n\nThe second — for now.";
        assert_eq!(terminal_output(prose), None, "newlines and tabs are what prose is");

        for (bytes, named) in [
            ("\x1b[2malone\x1b[0m", "an escape sequence"),
            ("alone 87/745  \ralone 88/745", "a carriage return"),
            ("done\x07", "a bell"),
            ("running\x00745", "a control byte (U+0000)"),
        ] {
            let why = terminal_output(bytes).unwrap_or_default();
            assert!(why.contains(named), "{bytes:?} should name {named}, said {why:?}");
        }
    }

    #[test]
    fn from_terminal_keeps_the_last_segment_of_each_return_run_and_drops_git_progress() {
        let said = "Rebasing (1/41)\rRebasing (2/41)\rerror: could not apply 17079a4\r\n\
                    remote: Counting objects: 3% (1/30)\rremote: Counting objects: 100% (30/30), done.\n\
                    Rebasing (41/41)\r\n\
                    downloading 10%\rdownloading 100%\r\n\
                    \x1b[31mhint:\x1b[0m Resolve all conflicts\x07\x1b]0;title\x07";
        let plain = from_terminal(said, SAID_CAP);
        assert_eq!(plain, "error: could not apply 17079a4\ndownloading 100%\nhint: Resolve all conflicts");
        assert_eq!(terminal_output(&plain), None);
    }

    #[test]
    fn from_terminal_caps_long_input_keeping_both_ends() {
        let said = format!("error: first\n{}\nthen `wsp review` again", "é".repeat(10_000));
        let plain = from_terminal(&said, 300);
        assert_eq!(plain.chars().count(), 300);
        assert!(plain.starts_with("error: first") && plain.ends_with("then `wsp review` again") && plain.contains('…'), "{plain}");
    }

    #[test]
    fn plain_prose_is_unchanged() {
        let prose = "Two shapes.\n\n\t`wsp verify --alone`, or the tree.\n\nRebasing (1/2) is what git says.";
        assert_eq!(from_terminal(prose, SAID_CAP), prose);
        let long = "word ".repeat(SAID_CAP);
        assert_eq!(said_plainly(&long), long, "prose is not cut by length");
    }

    /// The premise this was first written on was false: `WSP_BACKEND_SOCKET_PATH` is
    /// not "unset outside a sandbox", it is set in *every* live backend pane. So
    /// carrying it unconditionally put this machine's socket path into the env
    /// of a workspace created on another machine by `wsp spawn --on <machine>`
    /// — which works by accident while two home layouts match and fails
    /// silently when a username differs. The rule is that the socket travels
    /// only with `WSP_BIN`, which nothing but `wsp sandbox` sets, and this is
    /// the claim worth pinning rather than the code that implements it.
    #[test]
    fn the_socket_travels_only_inside_a_sandbox() {
        let live = |k: &str| match k {
            "WSP_HOME" => Some("/Users/edjames/wsp".to_string()),
            "WSP_STATE" => Some("/Users/edjames/.local/state/wsp".to_string()),
            // Set in every pane backend makes, which is the whole point.
            "WSP_BACKEND_SOCKET_PATH" => Some("/Users/edjames/.config/backend/backend.sock".to_string()),
            _ => None,
        };
        let env = store_env_from(live);
        assert!(
            !env.contains_key("WSP_BACKEND_SOCKET_PATH"),
            "a spawn from a live pane would carry this machine's socket to another machine: {env:?}"
        );
        assert_eq!(env.get("WSP_HOME").and_then(|v| v.as_str()), Some("/Users/edjames/wsp"));

        // …and inside a sandbox it is the one thing that must travel, or the
        // workspace comes up with its panes on the live server.
        let sandboxed = |k: &str| match k {
            "WSP_BIN" => Some("/Users/edjames/claude/wsp/target/debug/wsp".to_string()),
            other => live(other),
        };
        let env = store_env_from(sandboxed);
        assert_eq!(
            env.get("WSP_BACKEND_SOCKET_PATH").and_then(|v| v.as_str()),
            Some("/Users/edjames/.config/backend/backend.sock"),
            "a sandbox spawned a workspace that could not find its own backend"
        );
    }

    fn write_at(path: &Path, body: &str, at: SystemTime) {
        fs::write(path, body).unwrap();
        let f = fs::File::options().write(true).open(path).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(at)).unwrap();
    }

    /// Both halves of the stamp earn their place, and each covers a case the
    /// other misses. A rebuild that changes a constant can come out exactly as
    /// long as the last one, and only the mtime moves; two installs inside one
    /// second share an mtime on a filesystem keeping whole seconds, and only
    /// the length moves. A stamp reduced to either half alone would let a
    /// long-lived process go on executing a binary that is no longer on disk.
    #[test]
    fn a_replaced_binary_is_never_the_same_stamp() {
        let dir = std::env::temp_dir().join(format!("wsp-stamp-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wsp");
        let t = UNIX_EPOCH + Duration::from_secs(1_800_000_000);

        write_at(&path, "aaaa", t);
        let first = stamp(&path).unwrap();

        // Same length, one second later: size alone would call this unchanged.
        write_at(&path, "bbbb", t + Duration::from_secs(1));
        let same_size = stamp(&path).unwrap();
        assert_ne!(first, same_size, "a same-length rebuild read as the same binary");

        // Same second, longer: mtime alone would call this unchanged.
        write_at(&path, "bbbbb", t + Duration::from_secs(1));
        let same_second = stamp(&path).unwrap();
        assert_ne!(same_size, same_second, "a second install in the same second was invisible");

        let _ = fs::remove_dir_all(&dir);
    }

    /// A path we cannot read is not a change. The callers reload on `!=`, so a
    /// `None` treated as a value would make every unreadable moment — an
    /// install mid-copy — look like a new binary worth exec'ing into.
    #[test]
    fn a_path_that_is_not_there_has_no_stamp() {
        assert_eq!(stamp(Path::new("/nonexistent/wsp")), None);
    }

    /// The index line has to be the rule, not the first clause of the argument
    /// for it. These are real entries out of `~/wsp/projects/wsp.md`.
    #[test]
    fn a_decision_cut_to_its_first_sentence_is_still_the_decision() {
        assert_eq!(
            first_sentence("Empty is not quiet. The panel's quiet-branch filter hides a project with no open tasks."),
            "Empty is not quiet."
        );
        assert_eq!(
            first_sentence("Stage through a private index, not the shared one. export GIT_INDEX_FILE=/tmp/x"),
            "Stage through a private index, not the shared one."
        );
    }

    /// A full stop is only a sentence end when something breaks after it.
    /// Versions, abbreviations and file names are full of the character and
    /// none of them end a sentence, so cutting at the first one seen would
    /// leave `Build with cargo 1.` in an index.
    #[test]
    fn a_full_stop_inside_a_word_does_not_end_a_sentence() {
        assert_eq!(
            first_sentence("Pin cargo 1.84.0 in CI. Newer toolchains warn."),
            "Pin cargo 1.84.0 in CI."
        );
        assert_eq!(first_sentence("Read src/util.rs first"), "Read src/util.rs first");
    }

    /// Prose with no internal break is already one sentence. Returning nothing,
    /// or an ellipsis, would lose the whole entry rather than shorten it.
    #[test]
    fn prose_that_never_breaks_comes_back_whole() {
        assert_eq!(first_sentence("one working tree per agent is not yet"), "one working tree per agent is not yet");
        assert_eq!(first_sentence("A decision.  "), "A decision.");
        assert_eq!(first_sentence(""), "");
    }

    /// The reported night, as arithmetic. Four decisions taken at 01:15 CEST
    /// came back stamped with the previous day, because 01:15 CEST is 23:15 UTC
    /// and the UTC date is what was written down. The offset is passed in
    /// rather than read from the machine so that this asserts the crossing
    /// itself, on every machine, rather than agreeing with wherever it runs.
    #[test]
    fn an_instant_before_utc_midnight_is_already_tomorrow_further_east() {
        let at = epoch_of("2026-08-16T23:15:00Z");
        assert_eq!(ymd_at(at, 0), "2026-08-16", "the instant as it is stored");
        assert_eq!(ymd_at(at, 2 * 3600), "2026-08-17", "01:15 in Berlin, the night this was reported");
        assert_eq!(ymd_at(at, -7 * 3600), "2026-08-16", "16:15 the previous afternoon in California");

        // And the other edge: early UTC is still yesterday to the west.
        let dawn = epoch_of("2026-08-17T04:00:00Z");
        assert_eq!(ymd_at(dawn, -7 * 3600), "2026-08-16", "21:00 the evening before");
        assert_eq!(ymd_at(dawn, 2 * 3600), "2026-08-17");
    }

    /// Both shapes, for ever. Every line written before 2026-08-17 stored a
    /// bare UTC date with the hour already discarded, so a reader that took
    /// only the new shape would stop seeing the history it exists to show —
    /// and one that tried to convert it would invent an hour it never had.
    #[test]
    fn a_date_stored_before_the_hour_was_kept_is_shown_exactly_as_it_stands() {
        assert!(is_stamp("2026-08-16"));
        assert!(is_stamp("2026-08-16T23:15:00Z"));
        assert!(!is_stamp("2026-08-16T23:15:00"), "an instant with no zone is not one of ours");
        assert!(!is_stamp("blocked:"));
        assert!(!is_stamp(""));

        assert_eq!(local_ymd("2026-08-16"), "2026-08-16", "no hour to convert from");
        assert_eq!(local_ymd("blocked:"), "blocked:", "not a stamp, not our business");
        assert_eq!(local_ymd("2026-08-16T23:15:00Z").len(), 10, "an instant renders as a date");
    }

    /// The one thing here we do not compute is the offset, and `local_offset`
    /// gets it out of a `struct tm` whose layout it is asserting — nine `int`s
    /// and the padding after them. It checks its own reading and falls back to
    /// UTC when the check fails, which means a wrong layout costs nothing but
    /// also *says* nothing: zero is a plausible offset.
    ///
    /// So this asks the platform the same question by a route that shares no
    /// code with ours. Shelling out is what the running binary must not do —
    /// it is a fork on the path of every line the panel draws — and it is
    /// exactly right in a test, which runs once and can afford the truth.
    #[test]
    fn the_offset_we_read_out_of_libc_is_the_one_the_system_reports() {
        let out = match crate::calls::Command::new("date").arg("+%z").output() {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
            // No `date` on the box is not a claim about this code.
            _ => return,
        };
        let (sign, hhmm) = out.split_at(1);
        let hh: i64 = hhmm[..2].parse().expect("+HHMM");
        let mm: i64 = hhmm[2..4].parse().expect("+HHMM");
        let want = (hh * 3600 + mm * 60) * if sign == "-" { -1 } else { 1 };
        assert_eq!(
            local_offset(epoch_secs()),
            want,
            "libc says one thing and `date {out}` says another — the tm layout is being misread"
        );
    }

    /// A token count, as it goes into a line somebody reads: three significant
    /// figures, whichever end of the scale it is at, and no unit at all for a
    /// number small enough to read as itself.
    #[test]
    fn a_token_count_is_short_enough_to_sit_in_a_line_somebody_reads() {
        assert_eq!(count_human(0), "0");
        assert_eq!(count_human(412), "412");
        assert_eq!(count_human(4_072), "4.1k");
        assert_eq!(count_human(143_000), "143k");
        assert_eq!(count_human(3_466_134), "3.5M");
        assert_eq!(count_human(242_000_000), "242M");
        assert_eq!(count_human(1_500_000_000), "1.5G");
    }

    /// The record on disk is what this printed, so a formatter without an
    /// inverse would be a number that could never be added up again.
    #[test]
    fn a_token_count_reads_back_to_the_precision_it_was_printed_at() {
        for n in [0_u64, 412, 4_100, 143_000, 3_500_000, 242_000_000] {
            assert_eq!(count_of(&count_human(n)), Some(n), "{n} did not survive the round trip");
        }
        assert_eq!(count_of("nine"), None);
        assert_eq!(count_of("12x"), None);
        assert_eq!(count_of(""), None);
    }

    /// Below a cent and above it are both real answers, and `$0` is a third:
    /// a free model cost nothing, which is not the same as `$0.00` rounding.
    #[test]
    fn money_says_which_side_of_a_cent_it_is_on() {
        assert_eq!(money_human(0), "$0");
        assert_eq!(money_human(3_400), "$0.0034");
        assert_eq!(money_human(1_234_567), "$1.23");
        assert_eq!(money_of("$1.23"), Some(1_230_000));
        assert_eq!(money_of("$0"), Some(0));
        assert_eq!(money_of("1.23"), None, "a price says so");
        assert_eq!(money_of("$hat"), None);
    }

    /// The test the timeout is tried on: it takes the environment and never lets
    /// go. Ignored, so only [`a_test_that_hangs_fails_within_its_limit`] runs it.
    #[test]
    #[ignore = "hangs on purpose: run by a_test_that_hangs_fails_within_its_limit"]
    fn hangs_on_purpose() {
        let _env = env_lock();
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }

    /// wsp-434: a test waiting on something that never comes held a member's seat
    /// at 0 % CPU for over an hour. It now ends the run, naming the test, within
    /// `WSP_TEST_LIMIT_SECS`.
    #[test]
    fn a_test_that_hangs_fails_within_its_limit() {
        let started = Instant::now();
        let out = crate::calls::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "util::tests::hangs_on_purpose", "--ignored", "--test-threads=1"])
            .env("WSP_TEST_LIMIT_SECS", "2")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(started.elapsed() < Duration::from_secs(60), "took {:?}", started.elapsed());
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(said.contains("TEST HUNG") && said.contains("hangs_on_purpose"), "names the test: {said}");
    }
}

/// Base 36, lowercase — the compact spelling every minted id in this store
/// shares (`message::new_id`, `place::new_agent_id`).
///
/// Here rather than beside either caller because two of them now exist, and a
/// second copy of a number-to-text function is the kind of divergence nobody
/// notices until two ids sort differently.
pub fn base36(mut n: u64) -> String {
    const D: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(D[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// One seat, as the backend currently sees it.
///
/// An id for an agent that outlives the agent's sessions.
///
/// **The identity `compound-092` exists to create**, and the decision behind it
/// is Ed's: *"we can keep the IDs between agent sessions, since it's technically
/// the same agent."* So it cannot be a session id, a pane id or a seat id —
/// all three end and come back, and the thing this names does not. `wsp resume`
/// carries it across a restart and across a change of BACKEND, which is what
/// makes `compound-065`'s cutover — close down in backend, come back in compound,
/// on the same claim — a move rather than a replacement. `wsp govern --rotate`
/// does not carry it: a successor is a different agent and mints its own.
///
/// Minted by wsp and never by a backend (`compound` d9: *"wsp mints and holds
/// the id, and the backend's own name for a thing becomes an attribute of it
/// rather than its identity"*).
///
/// # Why it is shaped like a message id and not like a uuid
///
/// Ed asked for a uuid and this is the same guarantee by a cheaper route. wsp
/// takes one dependency — `serde_json` — so a uuid crate would be the second,
/// for a value that never leaves this machine's own store. What actually
/// matters is the property `message::new_id` documents and a uuid would give
/// only by accident: **an agent id must live outside the task id space.**
/// `Store::rename_tasks` rewrites a renumbering through the raw text of every
/// state file, matching whole `[A-Za-z0-9_-]` tokens against a map of old task
/// ids — so an id that could collide with one would be silently rewritten by a
/// `wsp mv`, and the claim naming it would lose its agent. Task ids end in
/// digits after their last `-`; this ends in `p` plus base 36, which no task id
/// has ever had.
pub fn new_agent_id() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("a-{}-p{:x}{:x}", crate::util::base36(crate::util::epoch_nanos()), std::process::id(), n)
}

/// Is this one of ours? The complement of a task id, asserted in both
/// directions by the test, exactly as `message::is_message_id` is.
pub fn is_agent_id(s: &str) -> bool {
    s.starts_with("a-") && s.rsplit('-').next().is_some_and(|tail| tail.starts_with('p'))
}

/// One entry is one line, so text that arrives on several becomes one.
///
/// Not tidying: the `## Log` section is read line-by-line by everything that
/// reads it — `brief` shows the last few *lines* as the last few entries,
/// `blocked_question` scans for one, `localise_dates` rewrites the stamp at the
/// head of each. A forty-line survey pasted in whole is forty entries to all of
/// them, and it would push every other entry out of the brief that every
/// session on the task pays for. Folding keeps every word and costs the
/// paragraph breaks; the alternative costs the reader.
///
/// `cmd_install` folds its `--why` through here for the neighbouring reason: a
/// lock line is one sentence long — "held by w1:p6 for 3s — installing fdefcab"
/// — and a paragraph pasted into one is a line nobody can read either side of.
/// `cmd_worklist` folds stop prose and barrier verdicts through it for the
/// first reason exactly: `## Groups` is read line by line too, so a blank line
/// inside a `stop:` block ends the block, and prose stored with one comes back
/// next read truncated at the gap.
pub fn fold(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn read_source(src: &str) -> std::io::Result<String> {
    let raw = if src == "-" {
        use std::io::Read;
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s
    } else {
        std::fs::read_to_string(self::expand(src))?
    };
    // A stream is the safe path and still not a trusted one: `wsp note <id> -`
    // with a build's log on the other end of the pipe is the same damage as
    // the substitution in [`crate::self::terminal_output`], arrived by hand.
    // Checked here rather than at each caller because this is the one door
    // every stream comes through, and every caller already prints what it
    // could not read.
    if let Some(why) = self::terminal_output(&raw) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, why));
    }
    Ok(raw)
}

/// The list and group a barrier check's name (`<list>-check-<n>`) names, if it is one.
pub fn parse_subject(name: &str) -> Option<(&str, usize)> {
    let (list, at) = name.rsplit_once("-check-")?;
    Some((list, at.parse().ok()?))
}
