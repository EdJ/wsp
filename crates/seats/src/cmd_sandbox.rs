//! `wsp sandbox` — a whole isolated wsp: its own backend, its own store, its own
//! state, in one command.
//!
//! `wsp verify` isolates the *build*. This isolates the *run*. A worktree gets
//! you a compile that means something; it does nothing for the verbs that write
//! — `sync`, `reconcile --reap`, `adopt`, `spawn`, the panel's keys — because
//! those talk to the one backend everybody is standing in and the one store
//! everybody's claims are in. Testing them in the live instance is how an agent
//! ends another agent's claim while checking that reaping works.
//!
//! It needs no new mechanism. Three environment variables wsp has always read,
//! and one backend feature we had not noticed:
//!
//! ```text
//! backend --session <name> server
//! ```
//!
//! brings up a second headless server under `~/.config/backend/sessions/<name>/`
//! with its own socket and log, beside the running one and without disturbing
//! it. With `WSP_HOME` and `WSP_STATE` that is a complete instance. Proved on
//! 2026-08-16 with four agents working in this checkout: a probe session came
//! up in under a second, `wsp reconcile --reap` — the most destructive verb
//! there is — ran against it, and `claims.json` and `bindings.json` in
//! `~/.local/state/wsp` were byte-identical before and after.
//!
//! So this command is a wrapper, and its whole value is that nobody has to
//! remember the incantation *or the teardown*.
//!
//! # `wsp` inside a sandbox means the binary under test
//!
//! The rule this exists to enforce by construction: **run the built binary by
//! path, never `~/.local/bin/wsp`**. The install is one file that every panel,
//! every detail pane and the daemon re-execs into; making it a step in testing
//! something puts every agent's live session downstream of your experiment.
//!
//! Remembering to type `target/debug/wsp` is exactly the sort of rule that gets
//! followed for a day. So the sandbox holds a `bin/wsp` symlink at whichever
//! binary invoked it, and puts that directory first on `PATH`. Inside the
//! sandbox, `wsp` *is* the binary under test — including for anything the child
//! shells out to, and for the launcher, which checks `WSP_BIN` before
//! `~/.local/bin/wsp`.
//!
//! # …or no backend at all
//!
//! `--fake` swaps the one part of the instance that has to be real for one that
//! does not: [`crate::fake`] answers the same socket out of a state written
//! down in a file. Everything else is unchanged — same store, same state, same
//! `wsp` shim — because the value of it is precisely that nothing downstream
//! can tell.
//!
//! It is for the states a live backend cannot be put in, which is most of the
//! ones that have cost this store anything: a machine that stops answering
//! mid-tick, an agent stuck in its launch window, twenty-two workspaces, a
//! pane list that goes empty. A backend you can start in 0.1s is not the problem
//! and never was.
//!
//! The division stays explicit: **the fake is for wsp's reaction to a state,
//! and the backend sandbox stays the contract check against real behaviour**. A
//! fake that is wrong about backend makes tests green on a lie, so anything
//! asserting what backend *does* is recorded from a live one — see the module
//! docs there, including the two things it found the port had wrong.
//!
//! # What a sandbox is not
//!
//! Its backend starts empty, and manufacturing twenty-two workspaces is not a
//! thing this can do. (`--fake` can, which is the point of it.) `--seed` copies the store — projects and tasks, so `ls`,
//! `tree`, `show` and the panel have something to draw — and deliberately not
//! the machine state, because a claim names a workspace id that exists in
//! nobody's backend but the live one. When what you need is this machine's actual
//! workspaces and agents, no sandbox reproduces it; that residue is
//! robustness-014.
//!
//! # It is not empty of *processes*
//!
//! `plugins.json` is one file for the whole machine and a headless session
//! server loads it — which was got wrong first, on two probes that had pointed
//! `WSP_HOME` at an empty directory to be safe, so the plugin's `wsp daemon`
//! found no store, exited, and left nothing to find. The redirect that made the
//! probe safe is what suppressed the evidence.
//!
//! So a sandbox is a set of processes as well as a socket and two directories,
//! and all three of the places it can leak are handled here: the server is
//! started *inside* the sandbox so its children get the sandbox's store
//! ([`Sandbox::store_env`]), teardown reaps what it started ([`stop_session`]),
//! and `ls` counts processes so a stray with no session and no directory is
//! still on the list. The daemon's own refusal is the fourth, in
//! [`crate::daemon`]. See robustness-021.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use wsp_base::calls::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::base::procs::ancestors;
use crate::host::{Host, LOCAL};
use crate::store::Store;
use crate::util;
use crate::base::args::Args;

/// How long to wait for a session's socket to answer. Measured at well under a
/// second on this machine; the deadline is for the case where backend is not
/// coming up at all, and it has to be long enough that a loaded machine is not
/// mistaken for a broken one.
const READY: Duration = Duration::from_secs(20);

/// Every sandbox session is named `wsp-…`, so `backend session list` says whose
/// it is and `wsp sandbox ls` can find one whose directory has been removed
/// from underneath it.
const PREFIX: &str = "wsp-";

/// A whole instance, in the five variables that address it.
struct Sandbox {
    /// The backend session name, which is also the directory name and the handle
    /// `wsp sandbox rm` takes.
    name: String,
    /// `<state>/sandbox/<name>` — everything below is inside it.
    dir: PathBuf,
    /// The store: `WSP_HOME`.
    home: PathBuf,
    /// The machine state: `WSP_STATE`.
    state: PathBuf,
    /// Where worklist outputs and artefacts are written: `WSP_ARTEFACTS`.
    /// Without it `artefact::root()` falls back to the real
    /// `~/.compound/artefacts`, and a sandbox list writes over a real one.
    artefacts: PathBuf,
    /// What the shared-work add-on sets to keep its own state in the sandbox
    /// (`addon::SharedWork::isolate`): the spoke's hub login, so two sandboxes
    /// hold two logins and none of them touches the developer's own (wsp-490).
    /// `HOME` itself is left alone: the commit identity, `git` config and an
    /// agent's own credentials are under it. Empty standalone.
    isolated: Vec<(String, String)>,
    /// The binary under test — whichever one is running right now.
    bin: PathBuf,
    /// The directory holding the `wsp` symlink, which goes first on `PATH`.
    shim: PathBuf,
    /// backend's socket, once the session answers. Empty until then.
    socket: PathBuf,
}

impl Sandbox {
    fn new(store: &Store, name: &str, bin: PathBuf) -> Sandbox {
        let dir = store.state.join("sandbox").join(name);
        Sandbox {
            name: name.to_string(),
            home: dir.join("wsp"),
            state: dir.join("state"),
            artefacts: dir.join("artefacts"),
            isolated: crate::addon::get().isolate(&dir),
            shim: dir.join("bin"),
            socket: PathBuf::new(),
            bin,
            dir,
        }
    }

    /// Which instance this is, without saying where its backend is.
    ///
    /// Split out because the backend *server* has to be started with these and
    /// cannot be told the socket: it has not chosen one yet. That is not a
    /// detail. A session server hands its own environment to every plugin it
    /// starts, and the `[[startup]]` entry in the global `plugins.json` is `wsp
    /// daemon` — so a server started without these gives its daemon the socket
    /// of the sandbox and the store of the *live* instance, which is precisely
    /// the pair that makes `sync` reap every binding in the real store. See
    /// robustness-021, and robustness-015 for the reaping half.
    fn store_env(&self) -> Vec<(String, String)> {
        vec![
            ("WSP_HOME".into(), self.home.display().to_string()),
            ("WSP_STATE".into(), self.state.display().to_string()),
            ("WSP_ARTEFACTS".into(), self.artefacts.display().to_string()),
            ("WSP_BIN".into(), self.bin.display().to_string()),
            // A manager directory of its own (wsp-1198). Unset, a seat in here
            // reads the live manager's token and posts its hooks to it, where
            // its `cpd-1` is folded as the live `cpd-1`. Nothing lays a token
            // here: a manager started in here writes its own, which the live
            // one refuses.
            ("WSP_MANAGER_DIR".into(), self.dir.join("mgr").display().to_string()),
            ("PATH".into(), path_with(&self.shim, std::env::var("PATH").ok().as_deref())),
        ]
        .into_iter()
        .chain(self.isolated.iter().cloned())
        .collect()
    }

    /// The environment a command runs in here: the instance, and where to
    /// reach it.
    fn env(&self) -> Vec<(String, String)> {
        let mut env = self.store_env();
        env.insert(0, ("WSP_BACKEND_SOCKET_PATH".into(), self.socket.display().to_string()));
        env
    }
}

/// The two `WSP_BACKEND_` variables that are about *where backend is* rather than about
/// which pane the caller is standing in. Everything else with that prefix is a
/// fact about the caller's session, and false in here.
const KEEP: &[&str] = &["WSP_BACKEND_SOCKET_PATH", "WSP_BACKEND_BIN"];

/// The live manager's locators (wsp-754), which a seat's environment carries and
/// which are false in a sandbox. `COMPOUND_RUN_DIR` is where a `wsp-manager`
/// started in here looks for seats "started in-process" when it is given no
/// `--inproc-run`, so a sandbox that kept it adopted every live seat, and its
/// seat ids, counted from `cpd-1`, collided with live ones. The other three say
/// where the manager's hooks post, and under which epoch. A sandbox then names
/// a `WSP_MANAGER_DIR` of its own ([`Sandbox::store_env`]).
const MANAGER_LOCATORS: &[&str] = &["COMPOUND_RUN_DIR", "WSP_MANAGER_ADDR", "WSP_MANAGER_DIR", "WSP_SEAT_EPOCH"];

/// The variables a process of a sandbox carries that name a directory the
/// sandbox owns: the store and state, and, for a seat a manager in the sandbox
/// forked, the manager's exec dir and its run dir.
const DIR_KEYS: [&str; 4] = ["WSP_HOME=", "WSP_STATE=", "WSP_MANAGER_DIR=", "COMPOUND_RUN_DIR="];

/// What a sandbox has to forget.
///
/// The caller's environment is full of things its backend told it — pane id,
/// workspace id, tab id, the plugin event it was invoked from — and in a
/// sandbox every one of them names something that backend has never heard of.
/// Left in place, `wsp claim` inside a sandbox binds a task to a pane that does
/// not exist there: a phantom binding, which is the class of bug this codebase
/// has spent the most time on. So the rule is the prefix rather than a list of
/// the ones we happen to know about — a variable backend adds next month is a
/// fact about the caller's session too — and the two locators are kept.
///
/// `GIT_INDEX_FILE` goes for the same reason it goes in `verify`: an agent
/// halfway through `wsp commit-help` has one exported, and a `git` command in
/// here would stage into their commit.
///
/// [`crate::base::seat::SEAT_ENV`] is named because it is the same fact under a
/// prefix this rule does not cover: it is what a backend that is not backend calls
/// the caller's pane id, and a phantom binding made through it would be the
/// identical bug. Nothing sets it today — backend's name for the seat is
/// `WSP_BACKEND_PANE_ID` — so this is inert, and it is here because the moment to
/// write it down is before the first backend that does.
fn forgettable(key: &str) -> bool {
    key == "GIT_INDEX_FILE"
        || key == crate::base::seat::SEAT_ENV
        || MANAGER_LOCATORS.contains(&key)
        || (key.starts_with("WSP_BACKEND_") && !KEEP.contains(&key))
}

/// What a caller has to `unset` by hand beside the exports: [`forget_keys`]
/// less what the sandbox sets itself, which an `unset` would take away again.
fn unset_keys(sb: &Sandbox) -> Vec<String> {
    let set = sb.env();
    forget_keys().into_iter().filter(|k| !set.iter().any(|(s, _)| s == k)).collect()
}

/// The same rule, against this process's actual environment.
fn forget_keys() -> Vec<String> {
    let mut keys: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| forgettable(k))
        .collect();
    keys.sort();
    keys
}

/// Everything a process wsp starts in here must not inherit, taken off it.
///
/// Two lists and they are not the same list, which is why this is a function
/// rather than one more clause in [`forgettable`]. What that one names is
/// wrong *in a sandbox* and is printed for the caller to `unset` in their own
/// shell. [`crate::place::shed_keys`] names the caller's Claude Code session,
/// which is wrong in **any** new session and is nobody's business to unset in
/// the shell they are sitting in — an agent that unset `CLAUDECODE` for its own
/// pane would have changed how every command it runs behaves.
///
/// It belongs here because **this is the one server wsp starts itself**, and a
/// server is what starts every process under it. Recorded 2026-08-17 off the
/// sandbox server of an agent's own `wsp sandbox`: `CLAUDECODE`,
/// `CLAUDE_CODE_CHILD_SESSION`, `CLAUDE_CODE_SESSION_ID`, and the caller's
/// `CLAUDE_CODE_MESSAGING_SOCKET` with the token for it — inherited whole, and
/// handed on to every pane the sandbox would ever open. `cmd_spawn::order`
/// sheds them again for the seats *wsp* opens; this is what a pane somebody
/// opens by hand in here gets, and it is where the measurement that opened
/// robustness-037 lost its transcript.
fn forget(c: &mut Command) {
    for k in forget_keys() {
        c.env_remove(k);
    }
    // Named whether or not this process holds them: a command that is handed
    // one by something else still must not carry the live manager's (wsp-754).
    for k in MANAGER_LOCATORS {
        c.env_remove(k);
    }
    for k in crate::place::shed_keys() {
        c.env_remove(k);
    }
}

/// `PATH` is prefixed rather than replaced: a sandbox is still a shell, and a
/// command that cannot find `git` or `cargo` is not isolated, it is broken.
fn path_with(shim: &Path, current: Option<&str>) -> String {
    match current {
        Some(p) if !p.is_empty() => format!("{}:{p}", shim.display()),
        _ => shim.display().to_string(),
    }
}

fn backend(args: &[&str]) -> Result<String, String> {
    let out = Command::new("backend")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("backend {}: {e}", args.join(" ")))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if msg.is_empty() { format!("backend {} failed", args.join(" ")) } else { msg })
}

/// What backend says its sessions are: name, running, socket. Asked rather than
/// computed — the layout under `~/.config/backend` is backend's business, and a
/// path we built ourselves would go stale silently.
fn sessions() -> Vec<(String, bool, PathBuf)> {
    let Ok(text) = backend(&["session", "list", "--json"]) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    v.get("sessions")
        .and_then(|s| s.as_array())
        .map(|arr| {
            arr.iter()
                .map(|s| {
                    let name = s.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let running = s.get("running").and_then(|x| x.as_bool()).unwrap_or(false);
                    let sock = s.get("socket_path").and_then(|x| x.as_str()).unwrap_or("");
                    (name, running, PathBuf::from(sock))
                })
                .filter(|(n, _, _)| !n.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn session(name: &str) -> Option<(bool, PathBuf)> {
    sessions().into_iter().find(|(n, _, _)| n == name).map(|(_, r, s)| (r, s))
}

/// Bring the session up and wait until its socket actually answers.
///
/// The socket file appearing is not the same as backend being ready to speak, and
/// the difference is a race that only shows up on a busy machine — so this
/// connects, which is the only question worth asking.
///
/// The server is started **inside the sandbox**, not beside it. It was not, and
/// the first live run left a `wsp daemon` on the real store: a headless session
/// server does load plugins, it starts them with its own environment, and the
/// environment it had was the caller's. Everything a sandbox knows about itself
/// has to be in place before the server exists, because the server is what
/// starts the processes.
fn start_session(sb: &Sandbox) -> Result<PathBuf, String> {
    let name = &sb.name;
    let mut c = Command::new("backend");
    c.args(["--session", name, "server"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    forget(&mut c);
    // Not in `forget_keys` — it is how a *child* is told where the sandbox is,
    // and we do not know that yet. What we do know is that the caller's is
    // wrong, and the server sets its own for everything it starts.
    c.env_remove("WSP_BACKEND_SOCKET_PATH");
    for (k, v) in sb.store_env() {
        c.env(k, v);
    }
    c.spawn().map_err(|e| format!("cannot start backend: {e}"))?;

    let deadline = Instant::now() + READY;
    loop {
        if let Some((running, sock)) = session(name) {
            if running && std::os::unix::net::UnixStream::connect(&sock).is_ok() {
                return Ok(sock);
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "backend session `{name}` did not come up in {}s — its log is {}",
                READY.as_secs(),
                util::contract(&util::home().join(format!(
                    ".config/backend/sessions/{name}/backend-server.log"
                )))
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What the sandbox started and still has running.
///
/// A backend session server hands `WSP_BACKEND_SESSION` to the plugins it starts, but a
/// seat placed through the compound backend (`compound-sup`, `compound-render`,
/// and the agent they start) carries no such variable and outlives the session.
/// What every process of a sandbox does carry is `WSP_HOME` and `WSP_STATE`
/// under `<root>/<name>/`, so that is the main handle; `WSP_BACKEND_SESSION=<name>`
/// stays as the second. Both match with a boundary, so `wsp-w1` does not reap
/// `wsp-w12`.
///
/// This process and its ancestors are never in the answer. The shell that typed
/// `wsp sandbox rm` can have the session name on its own command line, and `ps
/// -E` puts the command and the environment in one field.
fn session_children(root: &Path, name: &str) -> Vec<u32> {
    let all = LOCAL.processes();
    children_of(&all, root, name)
}

/// `WSP_BACKEND_SESSION=<name>` in a process's environment, with a boundary after it
/// so `wsp-w1` does not match `wsp-w12`.
fn holds_session(rest: &str, name: &str) -> bool {
    let needle = format!("WSP_BACKEND_SESSION={name}");
    rest.match_indices(&needle)
        .any(|(i, _)| matches!(rest.as_bytes().get(i + needle.len()), None | Some(b' ') | Some(b'\t')))
}

/// `WSP_HOME` or `WSP_STATE` at or below `<root>/<name>`, with a path boundary
/// after the name so `wsp-tla` does not match `wsp-tla2`.
fn holds_dir(rest: &str, root: &Path, name: &str) -> bool {
    let base = root.join(name).display().to_string();
    DIR_KEYS.iter().any(|key| {
        let needle = format!("{key}{base}");
        rest.match_indices(&needle).any(|(i, _)| {
            let before = if i == 0 { None } else { rest.as_bytes().get(i - 1) };
            matches!(before, None | Some(b' ') | Some(b'\t'))
                && matches!(
                    rest.as_bytes().get(i + needle.len()),
                    None | Some(b' ') | Some(b'\t') | Some(b'/')
                )
        })
    })
}

/// Whether a process's command-and-environment says it belongs to the sandbox.
fn belongs(rest: &str, root: &Path, name: &str) -> bool {
    holds_session(rest, name) || holds_dir(rest, root, name)
}

fn children_of(all: &[(u32, u32, String)], root: &Path, name: &str) -> Vec<u32> {
    let mine = ancestors(all);
    all.iter()
        .filter(|(pid, _, _)| !mine.contains(pid))
        .filter(|(_, _, rest)| belongs(rest, root, name))
        .map(|(pid, _, _)| *pid)
        .collect()
}

/// The names of the sandboxes a process says it belongs to, by either handle.
fn sandboxes_named_in(rest: &str, root: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if name.starts_with(PREFIX) && !out.contains(&name) {
            out.push(name);
        }
    };
    for (i, _) in rest.match_indices("WSP_BACKEND_SESSION=") {
        add(rest[i + "WSP_BACKEND_SESSION=".len()..].chars().take_while(|c| !c.is_whitespace()).collect());
    }
    let base = format!("{}/", root.display());
    for key in DIR_KEYS {
        let needle = format!("{key}{base}");
        for (i, _) in rest.match_indices(&needle) {
            if i > 0 && !matches!(rest.as_bytes()[i - 1], b' ' | b'\t') {
                continue;
            }
            add(rest[i + needle.len()..].chars().take_while(|c| !c.is_whitespace() && *c != '/').collect());
        }
    }
    out
}

/// Every sandbox some process still says it belongs to.
///
/// The third place a sandbox can be, after the session list and the state
/// directory — and the one `ls` was blind to. It said "no sandboxes" with a
/// stray daemon up, because it asked backend what sessions existed and a session
/// is not the only thing a sandbox creates.
fn sessions_with_processes(root: &Path) -> Vec<(String, usize)> {
    let all = LOCAL.processes();
    let mine = ancestors(&all);
    let mut out: Vec<(String, usize)> = Vec::new();
    for (pid, _, rest) in &all {
        if mine.contains(pid) {
            continue;
        }
        for name in sandboxes_named_in(rest, root) {
            match out.iter_mut().find(|(n, _)| *n == name) {
                Some((_, n)) => *n += 1,
                None => out.push((name, 1)),
            }
        }
    }
    out
}

/// Said out loud rather than counted silently: a teardown that killed something
/// is a fact about what the sandbox was running, and the whole reason this
/// exists is that "torn down" was printed once while a daemon carried on.
fn reaped_note(n: usize, dry: bool) -> String {
    let reaped = if dry { "would be reaped" } else { "reaped" };
    match n {
        0 => String::new(),
        1 => format!(" — 1 process it started {reaped}"),
        n => format!(" — {n} processes it started {reaped}"),
    }
}

fn kill(pids: &[u32], signal: &str) {
    if pids.is_empty() {
        return;
    }
    LOCAL.signal(pids, signal);
}

/// Stop it, reap what it started, and delete it. Best-effort throughout: what
/// this is usually clearing up is a half-torn-down sandbox, where some of it
/// has already happened.
///
/// The reaping is the part `backend session stop` does not do and cannot be
/// expected to: it ends the server, and the server's children are reparented to
/// `launchd` and carry on. One did — a `wsp daemon` holding the socket of a
/// session that no longer existed and, because it had not been told otherwise,
/// the live store. So the sandbox reaps what it started, on the only handle
/// there is, and does it *after* the stop so that nothing is restarted behind
/// us.
///
/// Returns whether there was a session, and how many processes it left.
fn stop_session(root: &Path, name: &str) -> (bool, usize) {
    let existed = session(name).is_some();
    let _ = backend(&["session", "stop", name]);

    // Freeze the whole set before ending any of it: the daemon places seats, and
    // a daemon that is still running while its seats are killed places new ones.
    // A stopped process cannot, and what it started between two looks is caught
    // by looking again until the set stops growing.
    let mut children: Vec<u32> = Vec::new();
    for _ in 0..10 {
        let now = session_children(root, name);
        let fresh: Vec<u32> = now.iter().copied().filter(|p| !children.contains(p)).collect();
        if fresh.is_empty() {
            break;
        }
        kill(&fresh, "STOP");
        children.extend(fresh);
    }
    if !children.is_empty() {
        kill(&children, "TERM");
        // TERM stays pending on a stopped process until it runs again.
        kill(&children, "CONT");
        // A daemon in the middle of a sync has a store lock and a socket read
        // to finish. Long enough to let it, short enough that a teardown is
        // still something you wait for.
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(50));
            if session_children(root, name).is_empty() {
                break;
            }
        }
        let left = session_children(root, name);
        kill(&left, "STOP");
        kill(&left, "KILL");
    }

    let _ = backend(&["session", "delete", name]);
    (existed, children.len())
}

/// Copy a tree, leaving `.git` out of it.
///
/// Seeding wants the store's *content*, not its history: the history is a
/// hundred megabytes of somebody else's commits, and a sandbox that shared it
/// would be one `git commit` away from writing into the real store's object
/// database.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() == ".git" {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let ft = entry.file_type()?;
        if ft.is_dir() {
            copy_tree(&src, &dst)?;
        } else if ft.is_file() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Everything about a sandbox that is not the backend session: the directories,
/// the `wsp` shim, and a store that exists.
///
/// Separate from bringing the session up so it can be tested, and so the
/// expensive half is the one that can fail last.
fn lay_out(sb: &Sandbox, seed: Option<&Store>) -> Result<(), String> {
    std::fs::create_dir_all(&sb.shim).map_err(|e| format!("cannot make {}: {e}", util::contract(&sb.shim)))?;
    let link = sb.shim.join("wsp");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&sb.bin, &link)
        .map_err(|e| format!("cannot link {} at {}: {e}", util::contract(&sb.bin), util::contract(&link)))?;

    std::fs::create_dir_all(&sb.artefacts)
        .map_err(|e| format!("cannot make {}: {e}", util::contract(&sb.artefacts)))?;
    let store = Store::at(sb.home.clone(), sb.state.clone());
    if let Some(live) = seed {
        std::fs::create_dir_all(&sb.home).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&sb.state).map_err(|e| e.to_string())?;
        copy_tree(&live.root, &sb.home)
            .map_err(|e| format!("cannot copy {}: {e}", util::contract(&live.root)))?;
    }
    crate::cmd_project::init_store(&store).map_err(|e| format!("cannot make the store: {e}"))?;
    // A seeded store is a copy of an existing repo, which `git_init` leaves as it
    // is, and its commits may have worked only through the developer's global git
    // config. Where `HOME` is not that one (a sandbox run with its own), the
    // sandbox's store gets the repo-local identity itself, which is all
    // `wsp doctor --fix-identity` does (wsp-490).
    store.git_ensure_identity().map_err(|e| format!("cannot give the store a git identity: {e}"))?;
    Ok(())
}

/// The name of this agent's sandbox.
///
/// Keyed on the agent, exactly as `wsp verify` keys its build tree, and for the
/// same reason: one per agent to leak rather than one per run. Two agents get
/// two sandboxes and never collide; one agent running `wsp sandbox` twice gets
/// its own back, freshly made.
fn name_for(args: &Args) -> String {
    session_name(args.get("name").as_deref(), &crate::cmd_verify::agent_key())
}

fn session_name(given: Option<&str>, key: &str) -> String {
    let given = given.unwrap_or("").trim();
    let base = util::slugify(if given.is_empty() { key } else { given });
    let base = if base.is_empty() { "solo".to_string() } else { base };
    if base.starts_with(PREFIX) {
        base
    } else {
        format!("{PREFIX}{base}")
    }
}

pub fn sandbox(store: &Store, args: &Args) -> i32 {
    match args.rest.first().map(|s| s.as_str()) {
        Some("rm" | "remove" | "stop") => rm(store, args),
        Some("ls" | "list") => ls(store, args),
        Some("serve") => serve(args),
        Some(other) => {
            eprintln!("wsp sandbox: unknown subcommand `{other}` — try `ls` or `rm`");
            2
        }
        None => up(store, args),
    }
}

/// `wsp sandbox serve` — be the fake, on a socket, until something kills us.
///
/// Not a second command surface, which is why it is a subcommand of the one
/// that already means *an isolated instance*: `--fake` spawns this, and nobody
/// is expected to type it. It exists as a verb at all because the fake has to
/// outlive the process that asked for it, exactly as the backend session does.
fn serve(args: &Args) -> i32 {
    let Some(socket) = args.get("socket") else {
        eprintln!("wsp sandbox serve: --socket <path> is what it binds");
        return 2;
    };
    let stage = args.get("stage").map(PathBuf::from);
    let tether = args.get("tether").and_then(|t| t.trim().parse::<u32>().ok()).filter(|&p| p > 1);
    match crate::fake::serve_forever(Path::new(&socket), stage.as_deref(), tether) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("wsp: cannot serve a fake on {socket}: {e}");
            1
        }
    }
}

/// The socket a fake sandbox binds, and the marker that it is one.
///
/// Inside the sandbox directory rather than under `~/.config/backend`, because
/// there is no backend here to own it — which is also what makes it a reliable
/// answer to "is this sandbox a fake" for `ls`.
fn fake_socket(dir: &Path) -> PathBuf {
    dir.join("backend.sock")
}

/// The stage a fake starts from, and goes on watching.
fn stage_file(dir: &Path) -> PathBuf {
    dir.join("stage.json")
}

/// The process that will be the fake, and the environment it gets.
///
/// Split out for the same reason [`child`] is: what a spawned process is handed
/// is the thing that has gone wrong before, and the only honest check is the
/// command itself rather than what we meant by it.
fn fake_command(sb: &Sandbox, stage: &Path) -> Command {
    let socket = fake_socket(&sb.dir);
    let mut c = Command::new(&sb.bin);
    c.args(["sandbox", "serve"])
        .arg("--socket")
        .arg(&socket)
        .arg("--stage")
        .arg(stage);
    // A run that asks for it ties the fake to itself (wsp-778): a test binary
    // that is killed, or panics past its teardown, cannot tear a fake down, and
    // the fake's parent is this process, which has always exited by then.
    if let Some(pid) = tether() {
        c.arg("--tether").arg(pid.to_string());
    }
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    forget(&mut c);
    // Its own process group (wsp-873). Left in the caller's, it is a member of a
    // test run's group, and `stop_session` STOPs it before ending it: a stopped
    // member of a group the kernel counts as orphaned gets the whole group a
    // SIGHUP, which ended `cargo test` at tests/knowledge_brief.rs.
    c.process_group(0);
    for (k, v) in sb.store_env() {
        c.env(k, v);
    }
    c.env("WSP_BACKEND_SESSION", &sb.name);
    c.env("WSP_BACKEND_SOCKET_PATH", &socket);
    c
}

/// The pid `WSP_SANDBOX_TETHER` names, the process whose death ends a fake.
fn tether() -> Option<u32> {
    std::env::var(TETHER_ENV).ok()?.trim().parse::<u32>().ok().filter(|&p| p > 1)
}

/// What a test harness sets to its own pid so the fakes it starts die with it.
pub const TETHER_ENV: &str = "WSP_SANDBOX_TETHER";

/// Start the fake and wait until its socket answers.
///
/// The wait is the same question `start_session` asks and for the same reason —
/// a socket file appearing is not the same as something answering on it — but
/// the deadline is short, because there is no process to boot here and nothing
/// to be patient about. A fake that has not answered in two seconds is not
/// coming.
///
/// `WSP_BACKEND_SESSION` is put back into the child's environment on purpose, having
/// just been stripped with the rest of the caller's. It is not a claim that
/// there is a backend session: it is the one handle `stop_session` and
/// `sandbox ls` have for "which sandbox does this process belong to", and a
/// second mechanism for the same question is how a stray ends up invisible to
/// both — which is the defect robustness-021 was opened for.
fn start_fake(sb: &Sandbox, stage: &Path) -> Result<PathBuf, String> {
    let socket = fake_socket(&sb.dir);
    fake_command(sb, stage).spawn().map_err(|e| format!("cannot start the fake: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
            return Ok(socket);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the fake did not answer on {} — is `{}` the binary you meant?",
                util::contract(&socket),
                util::contract(&sb.bin)
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn up(store: &Store, args: &Args) -> i32 {
    let p = util::Paint::new();
    let json_out = args.json();

    let Ok(bin) = wsp_base::util::self_exe() else {
        eprintln!("wsp: cannot tell which binary is running, so cannot put it in a sandbox");
        return 2;
    };
    let bin = std::fs::canonicalize(&bin).unwrap_or(bin);

    let name = name_for(args);
    let mut sb = Sandbox::new(store, &name, bin);

    // A sandbox is scratch by definition, so the only thing anybody means by
    // asking for one is a clean one. Whatever is there under this name — a
    // session left running, a directory left behind by a torn-down session —
    // goes first, and says so rather than being quietly reused.
    let (had_session, reaped) = stop_session(&store.state.join("sandbox"), &name);
    let replaced = had_session || reaped > 0 || sb.dir.exists();
    let _ = std::fs::remove_dir_all(&sb.dir);

    let seed = args.has("seed").then_some(store);
    if let Err(e) = lay_out(&sb, seed) {
        eprintln!("wsp: {e}");
        return 1;
    }

    // A fake instead of a backend: everything above this line is the same
    // instance — the store, the state, the `wsp` shim — and the only thing that
    // changes is what is answering the socket. That is the whole claim of
    // robustness-023, and it is why this is a flag rather than a command.
    let fake = args.has("fake");
    let stage = stage_file(&sb.dir);
    if fake {
        if let Some(given) = args.get("stage") {
            let from = util::expand(&given);
            if let Err(e) = std::fs::copy(&from, &stage) {
                eprintln!("wsp: cannot read the stage at {}: {e}", util::contract(&from));
                return 1;
            }
        } else if let Err(e) = std::fs::write(&stage, "{\n  \"seats\": []\n}\n") {
            eprintln!("wsp: cannot write {}: {e}", util::contract(&stage));
            return 1;
        }
    }

    let started = Instant::now();
    let brought_up = match fake {
        true => start_fake(&sb, &stage),
        false => start_session(&sb),
    };
    match brought_up {
        Ok(sock) => sb.socket = sock,
        Err(e) => {
            eprintln!("wsp: {e}");
            // A session that did not answer in twenty seconds may still be
            // coming up, and a half-started one nobody knows about is the leak
            // this command exists not to leave — including whatever its plugins
            // got as far as starting.
            stop_session(&store.state.join("sandbox"), &name);
            let _ = std::fs::remove_dir_all(&sb.dir);
            return 1;
        }
    }
    let up_secs = started.elapsed().as_secs_f64();

    // The command form: run one thing in it and take it down again.
    if let Some(cmd) = args.get("run") {
        let code = run_in(&sb, &cmd, args, up_secs);
        if !args.has("keep") {
            let (_, reaped) = stop_session(&store.state.join("sandbox"), &sb.name);
            let _ = std::fs::remove_dir_all(&sb.dir);
            if !json_out {
                println!("{}", p.dim(&format!("sandbox {} torn down{}", sb.name, reaped_note(reaped, false))));
            }
        } else if !json_out {
            println!("{}", p.dim(&format!("sandbox {} kept — wsp sandbox rm {}", sb.name, sb.name)));
        }
        return code;
    }

    if json_out {
        println!(
            "{}",
            json!({
                "name": sb.name,
                "replaced": replaced,
                "socket": sb.socket.display().to_string(),
                "home": sb.home.display().to_string(),
                "state": sb.state.display().to_string(),
                "bin": sb.bin.display().to_string(),
                "seeded": seed.is_some(),
                "fake": fake,
                "stage": fake.then(|| stage.display().to_string()).unwrap_or_default(),
                "env": sb.env().into_iter().collect::<std::collections::BTreeMap<_, _>>(),
                "unset": unset_keys(&sb),
                "seconds": (up_secs * 10.0).round() / 10.0,
            })
        );
        return 0;
    }

    println!("{} {}", p.dim("sandbox"), p.bold(&sb.name));
    println!(
        "{} {} {}",
        p.dim(if fake { "fake   " } else { "backend  " }),
        util::contract(&sb.socket),
        p.dim(&format!("(up in {up_secs:.1}s, empty)"))
    );
    if fake {
        println!("{} {} {}", p.dim("stage  "), util::contract(&stage), p.dim("(edit it; the fake pushes what changed)"));
    }
    println!(
        "{} {} {}",
        p.dim("store  "),
        util::contract(&sb.home),
        p.dim(if seed.is_some() { "(seeded from the live store)" } else { "(empty)" })
    );
    println!("{} {}", p.dim("binary "), util::contract(&sb.bin));
    if replaced {
        println!("{}", p.dim("(replaced the one that was there)"));
    }
    installed_warning(&p, &sb.bin);

    println!();
    println!("export WSP_BACKEND_SOCKET_PATH={}", sb.socket.display());
    println!("export WSP_HOME={}", sb.home.display());
    println!("export WSP_STATE={}", sb.state.display());
    println!("export WSP_ARTEFACTS={}", sb.artefacts.display());
    for (k, v) in &sb.isolated {
        println!("export {k}={v}");
    }
    println!("export WSP_BIN={}", sb.bin.display());
    println!("export WSP_MANAGER_DIR={}", sb.dir.join("mgr").display());
    println!("export PATH={}:$PATH", sb.shim.display());
    let forget = unset_keys(&sb);
    if !forget.is_empty() {
        println!("unset {}", forget.join(" "));
    }
    println!();
    println!("{} wsp <anything> — `wsp` here is the binary above", p.dim("then   "));
    // A fake has nothing to attach to, and saying so is better than printing a
    // backend command that would open the caller's own session.
    match fake {
        true => println!("{} nothing to attach to — it is a state, not a terminal", p.dim("attach ")),
        false => println!("{} backend --session {}", p.dim("attach "), sb.name),
    }
    println!("{} wsp sandbox rm {}", p.dim("finish "), sb.name);
    0
}

/// The mistake this command is built to make impossible, said out loud in the
/// one case construction cannot fix: if you invoked the *installed* binary,
/// that is the binary the sandbox is testing, and installing is the one act
/// every other agent's panel is downstream of.
fn installed_warning(p: &util::Paint, bin: &Path) {
    let installed = util::home().join(".local/bin/wsp");
    if std::fs::canonicalize(&installed).as_deref().unwrap_or(&installed) == bin {
        println!(
            "{} {}",
            p.yellow("note"),
            p.dim("this is the installed binary — run target/debug/wsp sandbox to test a build instead"),
        );
    }
}

/// The command `--run` runs: `sh -c` in the sandbox's environment, with what a
/// sandbox has to forget taken back out of it.
fn child(sb: &Sandbox, cmd: &str) -> Command {
    let mut c = Command::new("sh");
    c.arg("-c").arg(cmd);
    // Forgotten first, set second: `WSP_BACKEND_SOCKET_PATH` is both a variable the
    // caller may hold and the one thing the sandbox most needs to say.
    forget(&mut c);
    for (k, v) in sb.env() {
        c.env(k, v);
    }
    c
}

/// `--run`: one command, in the sandbox's environment, in the caller's
/// directory.
///
/// Through `sh -c` because what people want to run is a line of shell — `wsp
/// add "x" && wsp ls` — and in the caller's cwd because a relative path in that
/// line means what it says where it was typed.
fn run_in(sb: &Sandbox, cmd: &str, args: &Args, up_secs: f64) -> i32 {
    let p = util::Paint::new();
    let json_out = args.json();
    if !json_out {
        println!("{} {} {}", p.dim("sandbox"), p.bold(&sb.name), p.dim(&format!("up in {up_secs:.1}s")));
        installed_warning(&p, &sb.bin);
        println!("{} {cmd}", p.dim("→"));
    }

    let mut c = child(sb, cmd);
    let started = Instant::now();
    let (code, output) = if json_out {
        match c.output() {
            Ok(out) => {
                let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&out.stderr));
                (out.status.code().unwrap_or(1), text)
            }
            Err(e) => (127, format!("sh: {e}")),
        }
    } else {
        match c.status() {
            Ok(st) => (st.code().unwrap_or(1), String::new()),
            Err(e) => {
                eprintln!("wsp: sh: {e}");
                (127, String::new())
            }
        }
    };
    let secs = started.elapsed().as_secs_f64();

    if json_out {
        let tail: Vec<&str> = output.lines().rev().take(200).collect::<Vec<_>>().into_iter().rev().collect();
        println!(
            "{}",
            json!({
                "ok": code == 0,
                "code": code,
                "name": sb.name,
                "socket": sb.socket.display().to_string(),
                "home": sb.home.display().to_string(),
                "kept": args.has("keep"),
                "seconds": (secs * 10.0).round() / 10.0,
                "output": tail.join("\n"),
            })
        );
        return code;
    }

    if code == 0 {
        println!("{} {} in {:.0}s", p.green("✓"), p.bold("ran in the sandbox"), secs);
    } else {
        println!("{} exit {code} in {:.0}s", p.red("✗"), secs);
    }
    code
}

fn ls(store: &Store, args: &Args) -> i32 {
    if let Some(code) = outside_only(store, "ls") {
        return code;
    }
    let p = util::Paint::new();
    let root = store.state.join("sandbox");

    // All three halves, because any of them can outlive the others: a directory
    // whose session was stopped, a session whose directory was removed, and a
    // process whose session and directory are both gone. That last one is why
    // this list exists to be read at all — it said "no sandboxes" with a stray
    // daemon on the live store.
    let mut names: Vec<String> = std::fs::read_dir(&root)
        .map(|d| {
            d.flatten()
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    let live = sessions();
    let running = sessions_with_processes(&root);
    for name in live
        .iter()
        .map(|(n, _, _)| n)
        .chain(running.iter().map(|(n, _)| n))
        .filter(|n| n.starts_with(PREFIX))
    {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names.sort();

    let rows: Vec<Value> = names
        .iter()
        .map(|n| {
            let s = live.iter().find(|(m, _, _)| m == n);
            // A fake has no backend session to be found in, so its socket is the
            // only thing that says it exists — and without this the row would
            // read "N process(es), no session" in red, which is what a *stray*
            // looks like. The one state this list exists to make loud must not
            // be the one a working fake sandbox reports.
            let fake = fake_socket(&root.join(n)).exists();
            json!({
                "name": n,
                "running": s.map(|(_, r, _)| *r).unwrap_or(false),
                "fake": fake,
                "socket": match fake {
                    true => util::contract(&fake_socket(&root.join(n))),
                    false => s.map(|(_, _, sock)| sock.display().to_string()).unwrap_or_default(),
                },
                "dir": util::contract(&root.join(n)),
                "orphan": !root.join(n).is_dir(),
                "processes": running.iter().find(|(m, _)| m == n).map(|(_, c)| *c).unwrap_or(0),
            })
        })
        .collect();

    if args.json() {
        println!("{}", json!({ "sandboxes": rows }));
        return 0;
    }
    if rows.is_empty() {
        println!("no sandboxes");
        return 0;
    }
    for r in &rows {
        let name = r["name"].as_str().unwrap_or("");
        let fake = r["fake"].as_bool() == Some(true);
        let state = if r["orphan"].as_bool() == Some(true) {
            p.yellow("no directory")
        } else if r["running"].as_bool() == Some(true) {
            p.green("up")
        } else if fake {
            p.green("up (fake)")
        } else {
            let n = r["processes"].as_u64().unwrap_or(0);
            match n {
                0 => p.dim("backend stopped"),
                1 => p.red("backend stopped · 1 process"),
                n => p.red(&format!("backend stopped · {n} processes")),
            }
        };
        // The process count is loud when the session is gone, because that is
        // the state nothing else on this line would tell you about — and a fake
        // is exactly that shape and is not that thing.
        let procs = match (r["processes"].as_u64().unwrap_or(0), r["running"].as_bool(), fake) {
            (0, _, _) => String::new(),
            (n, Some(true), _) | (n, _, true) => p.dim(&format!("{n} process(es)")),
            // Said in the state column already, as "backend stopped · N processes".
            (_, _, _) if r["orphan"].as_bool() != Some(true) => String::new(),
            (n, _, _) => p.red(&format!("{n} process(es), no session")),
        };
        println!("{:<24} {:<16} {:<22} {}", name, state, procs, p.dim(r["dir"].as_str().unwrap_or("")));
    }
    println!("{}", p.dim("wsp sandbox rm <name> — or --all"));
    0
}

/// The sandbox a store is the inside of, when `state` is `<root>/sandbox/<name>/state`.
///
/// `rm` and `ls` find sandboxes under the store's own state, so in a shell that
/// exported a sandbox's variables (which `wsp sandbox` prints, beside "finish
/// wsp sandbox rm") they looked under the sandbox's own state, found nothing,
/// and `rm` still said "removed" with its directory and seats left (`wsp-424`).
pub fn inside_of(state: &Path) -> Option<String> {
    let name = state.parent()?.file_name()?.to_str()?;
    let root = state.parent()?.parent()?;
    (state.file_name()? == "state" && root.file_name()? == "sandbox" && name.starts_with(PREFIX)).then(|| name.to_string())
}

/// The sandbox directory this store lives in, when it is one's.
pub fn dir_of(store: &Store) -> Option<PathBuf> {
    inside_of(&store.state)?;
    store.state.parent().map(Path::to_path_buf)
}

/// The refusal for a verb that has to run on the real store, or `None`.
fn outside_only(store: &Store, verb: &str) -> Option<i32> {
    let name = inside_of(&store.state)?;
    eprintln!(
        "wsp: this shell has sandbox {name}'s variables exported, so `sandbox {verb}` would look in its state and not in the real one — run it outside: `env -u WSP_HOME -u WSP_STATE -u WSP_BACKEND_SOCKET_PATH wsp sandbox {verb} …`, or in a shell that did not export them"
    );
    Some(2)
}

/// Drop a sandbox: its session, the processes it started, and its directory.
///
/// **`-n` is read here, and `--all` is why.** Every other flag on this verb
/// names what it acts on; `--all` is the one that does not, and what it matches
/// is a directory listing crossed with backend's session list crossed with a
/// process table — three sources, none of which the caller can see from where
/// they are typing. A wildcard whose extent is only knowable by running it is
/// the exact case a dry run is for, and until `worklist-050` this verb parsed
/// `-n`, ignored it, and dropped every sandbox that was up.
///
/// What the dry run reads is what the real run reads, one call short of acting:
/// [`session`] rather than `backend session stop`, [`session_children`] rather
/// than the signal to them. So the counts printed are the counts that would be
/// reaped, taken from the same place at the same moment.
fn rm(store: &Store, args: &Args) -> i32 {
    if let Some(code) = outside_only(store, "rm") {
        return code;
    }
    let p = util::Paint::new();
    let dry = args.has("dry-run");
    let root = store.state.join("sandbox");

    // Through the same naming as `up`, so `rm selftest` drops what `--name
    // selftest` made — and so a name typed at a shell can never be a path that
    // `remove_dir_all` walks out of the sandbox directory with.
    let mut names: Vec<String> =
        args.rest.iter().skip(1).map(|n| session_name(Some(n), "")).collect();
    if args.has("all") {
        names = std::fs::read_dir(&root)
            .map(|d| d.flatten().filter_map(|e| e.file_name().into_string().ok()).collect())
            .unwrap_or_default();
        // Sessions and processes as well as directories — `--all` has to reach
        // a stray whose session and directory are both already gone, since that
        // is the only state in which it is still doing damage.
        for n in sessions()
            .into_iter()
            .map(|(n, _, _)| n)
            .chain(sessions_with_processes(&root).into_iter().map(|(n, _)| n))
            .filter(|n| n.starts_with(PREFIX))
        {
            if !names.contains(&n) {
                names.push(n);
            }
        }
    } else if names.is_empty() {
        names.push(name_for(args));
    }
    names.sort();
    names.dedup();

    let mut removed: Vec<Value> = Vec::new();
    for name in &names {
        let dir = root.join(name);
        // The directory before anything else under `-n` too, and for the same
        // reason it is read before the removal below: it is the fact the answer
        // turns on, and the real run destroys it.
        let had_dir = dir.exists();
        // Read before the directory goes: the sandbox's store says which trees
        // in the real repositories are its own.
        let trees = crate::disk::strays_of(store, &dir);
        let (had_session, reaped) = match dry {
            true => (session(name).is_some(), session_children(&root, name).len()),
            false => stop_session(&root, name),
        };
        // The trust it added to `~/.claude.json` for its seats' trees (`wsp-466`),
        // before the directory that records it goes: an entry that cannot be
        // removed keeps the directory, so a second `rm` can try again.
        let (trust, trust_kept) = if had_dir { crate::local_trust::clear(&dir, dry) } else { (Vec::new(), false) };
        if !dry {
            for (repo, tree) in &trees {
                crate::cmd_checkout::remove(repo, tree);
            }
            if !trust_kept {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
        if had_session || had_dir || reaped > 0 || !trees.is_empty() {
            let shown: Vec<String> = trees.iter().map(|(_, t)| util::contract(t)).collect();
            removed.push(json!({ "name": name, "processes": reaped, "trees": shown, "trust": trust }));
        }
    }

    if args.json() {
        println!("{}", json!({ "removed": removed, "asked": names, "dry_run": dry }));
        return 0;
    }
    if removed.is_empty() {
        // `--all` with nothing up asked about no name at all, and "no sandbox
        // called " was the sentence that came out — a blank where the answer
        // goes, on the invocation most likely to be typed by somebody checking
        // whether anything is running.
        match names.is_empty() {
            true => println!("{}", p.dim("no sandboxes")),
            false => println!("{}", p.dim(&format!("no sandbox called {}", names.join(", ")))),
        }
    } else {
        for r in &removed {
            let n = r["processes"].as_u64().unwrap_or(0) as usize;
            let verb = if dry { "would remove" } else { "removed" };
            println!("{verb} {}{}", r["name"].as_str().unwrap_or(""), reaped_note(n, dry));
            for t in r["trees"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                println!("  {verb} its worktree {t}");
            }
            for t in r["trust"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                println!("  {t}");
            }
        }
    }
    0
}

/// The verbs this module answers to, each with the help it carries. `main` and
/// the help text are assembled from these; nothing in `main.rs` names them.
pub const VERBS: &[crate::verbs::Verb] = &[
    crate::verbs::Verb {
        names: &["sandbox"],
        run: sandbox,
        help: &[
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 210,
                text: r##"  wsp sandbox [--seed] [--name N]   a whole isolated wsp — its own backend session,
                                    store and state — and the exports to use it;
                                    inside it `wsp` is the binary you ran"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 220,
                text: r##"  wsp sandbox --run "cmd" [--keep]  …or run one thing in it and take it down"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 230,
                text: r##"  wsp sandbox --fake [--stage F]    …or with no backend at all: a backend that
                                    answers the socket out of a state you write
                                    down, so wsp can be driven through the ones
                                    a real backend cannot be put in"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Agents,
                order: 250,
                text: r##"  wsp sandbox ls|rm [<name>] [--all] [-n]  what is up, and how to drop it —
                                    --all drops every one, so -n names them
                                    first"##,
            },
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wsp-sandbox-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    extern "C" {
        fn getpgrp() -> i32;
    }

    /// wsp-873: the fake server is not left in its caller's process group. A stand-in
    /// for the binary writes the group it was started in; it must not be ours.
    #[test]
    fn the_fake_is_started_in_a_group_of_its_own() {
        let dir = scratch("fake-group");
        let out = dir.join("pgid");
        let bin = dir.join("standin");
        std::fs::write(&bin, format!("#!/bin/sh\nps -o pgid= -p $$ > {}\n", out.display())).unwrap();
        std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let store = Store::at(dir.join("wsp"), dir.join("state"));
        let sb = Sandbox::new(&store, "wsp-w1", bin);
        let mut child = fake_command(&sb, &stage_file(&sb.dir)).spawn().unwrap();
        let _ = child.wait();
        let theirs: i32 = std::fs::read_to_string(&out).unwrap().trim().parse().unwrap();
        // SAFETY: getpgrp(2) cannot fail.
        let ours = unsafe { getpgrp() };
        assert_ne!(theirs, ours, "the fake shares this process's group, so STOPping it can HUP the run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sandbox_at(dir: &Path, name: &str) -> Sandbox {
        let store = Store::at(dir.join("wsp"), dir.join("state"));
        Sandbox::new(&store, name, dir.join("target/debug/wsp"))
    }

    /// The whole instance has to be inside the sandbox, or it is not one. The
    /// failure this guards is the quiet one: a `WSP_STATE` that still points at
    /// `~/.local/state/wsp` gives you an isolated *store* and a `reconcile
    /// --reap` that ends everybody's real claims.
    #[test]
    fn nothing_in_it_points_at_the_live_instance() {
        // An add-on that keeps a login, as the spoke does.
        struct Login;
        impl crate::addon::SharedWork for Login {
            fn isolate(&self, dir: &Path) -> Vec<(String, String)> {
                vec![("WSP_HUB_HOME".into(), dir.join("hub").display().to_string())]
            }
        }
        let _addon = crate::addon::scoped(std::sync::Arc::new(Login));
        let dir = scratch("env");
        let mut sb = sandbox_at(&dir, "wsp-w1");
        sb.socket = sb.dir.join("backend.sock");
        let env: std::collections::HashMap<String, String> = sb.env().into_iter().collect();

        for key in ["WSP_BACKEND_SOCKET_PATH", "WSP_HOME", "WSP_STATE", "WSP_ARTEFACTS", "WSP_HUB_HOME", "WSP_BIN"] {
            assert!(env.contains_key(key), "{key} is not in the sandbox environment");
        }
        for key in ["WSP_BACKEND_SOCKET_PATH", "WSP_HOME", "WSP_STATE", "WSP_ARTEFACTS", "WSP_HUB_HOME"] {
            let v = &env[key];
            assert!(
                v.starts_with(&sb.dir.display().to_string()),
                "{key}={v} escapes the sandbox at {}",
                sb.dir.display()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `PATH` is prefixed, never replaced. A sandbox is still a shell: a `--run`
    /// that could not find `git` or `cargo` would look like isolation and be a
    /// broken environment.
    #[test]
    fn the_shim_goes_first_and_the_rest_of_path_survives() {
        let shim = Path::new("/s/bin");
        assert_eq!(path_with(shim, Some("/usr/bin:/bin")), "/s/bin:/usr/bin:/bin");
        assert_eq!(path_with(shim, None), "/s/bin");
        assert_eq!(path_with(shim, Some("")), "/s/bin");
    }

    /// `wsp` inside a sandbox must be the binary that made it — not whatever
    /// `~/.local/bin/wsp` happens to be this minute, which is the one file
    /// every other agent's panel re-execs into.
    #[test]
    fn wsp_in_the_sandbox_is_the_binary_under_test() {
        let dir = scratch("shim");
        let bin = dir.join("target/debug/wsp");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();

        let store = Store::at(dir.join("wsp"), dir.join("state"));
        let sb = Sandbox::new(&store, "wsp-w1", bin.clone());
        lay_out(&sb, None).unwrap();

        let link = sb.shim.join("wsp");
        assert_eq!(std::fs::read_link(&link).unwrap(), bin);
        // A symlink rather than a copy, so a rebuild is picked up without
        // anybody remaking the sandbox.
        assert!(link.exists(), "the shim does not resolve to a binary");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pane id and a workspace id name things in the *caller's* backend, and
    /// the sandbox's has never heard of either. Inherited, `wsp claim` in a
    /// sandbox binds a task to a pane that does not exist there. `--run` has to
    /// take them back out, and the check is what the child is actually handed
    /// rather than what we meant to hand it.
    #[test]
    fn a_command_in_a_sandbox_does_not_inherit_the_callers_pane() {
        let dir = scratch("forget");
        let mut sb = sandbox_at(&dir, "wsp-w1");
        sb.socket = sb.dir.join("backend.sock");

        // The rule is the prefix, so a variable backend adds next month is
        // forgotten too — and the two locators survive it.
        for key in ["WSP_BACKEND_PANE_ID", "WSP_BACKEND_WORKSPACE_ID", "WSP_BACKEND_TAB_ID", "WSP_BACKEND_SOMETHING_NEW", "GIT_INDEX_FILE"] {
            assert!(forgettable(key), "{key} would have been inherited");
        }
        for key in KEEP {
            assert!(!forgettable(key), "{key} is how the sandbox is reached and cannot be forgotten");
        }

        let c = child(&sb, "wsp wip");
        let envs: Vec<(String, Option<String>)> = c
            .get_envs()
            .map(|(k, v)| {
                (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))
            })
            .collect();
        let own: std::collections::HashMap<String, String> = sb.env().into_iter().collect();
        for (k, v) in &envs {
            assert!(
                !(forgettable(k) && v.is_some() && v.as_ref() != own.get(k)),
                "{k} was handed to the child as {v:?} rather than taken out"
            );
        }
        // …and the socket, which is forgettable-looking and set by us, is the
        // sandbox's. Order matters here and this is what checks it.
        let socket = envs.iter().find(|(k, _)| k == "WSP_BACKEND_SOCKET_PATH").and_then(|(_, v)| v.clone());
        assert_eq!(socket, Some(sb.socket.display().to_string()), "the child was pointed at the wrong backend");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The defect in robustness-021, at the line it turned on.
    ///
    /// The backend *server* is what starts plugins, and it starts them with its
    /// own environment. Started without the store, its `wsp daemon` came up on
    /// the sandbox's socket and the *live* store — the one pair of facts that
    /// makes `sync` reap every binding in the real store. So the store has to be
    /// in the server's environment, before the server exists, and the caller's
    /// socket must not be: it is the live one, and we have no sandbox socket to
    /// give yet.
    #[test]
    fn the_backend_a_sandbox_starts_is_told_which_store_it_is_for() {
        let dir = scratch("server-env");
        let sb = sandbox_at(&dir, "wsp-w1");
        let env: std::collections::HashMap<String, String> = sb.store_env().into_iter().collect();

        for key in ["WSP_HOME", "WSP_STATE"] {
            let v = env.get(key).unwrap_or_else(|| panic!("{key} is not in the server's environment"));
            assert!(
                v.starts_with(&sb.dir.display().to_string()),
                "{key}={v} points outside the sandbox — this is the live-store daemon"
            );
        }
        assert!(
            !env.contains_key("WSP_BACKEND_SOCKET_PATH"),
            "the server was handed a socket, and the only one we have here is the live one"
        );
        // …and a command run *in* the sandbox does get one, or it would talk to
        // whatever backend the caller was standing in.
        let mut sb = sb;
        sb.socket = sb.dir.join("backend.sock");
        let full: std::collections::HashMap<String, String> = sb.env().into_iter().collect();
        assert_eq!(full.get("WSP_BACKEND_SOCKET_PATH"), Some(&sb.socket.display().to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The server is what starts every process in here, so what it inherits is
    /// what every pane in the sandbox inherits.
    ///
    /// Recorded 2026-08-17 off a real one: an agent's `wsp sandbox` handed its
    /// server the whole of its own Claude Code session, and the agent started in
    /// there believed it was that session's child and saved no transcript. This
    /// is the same list `cmd_spawn::order` sheds, and it is here as well because
    /// a pane opened by hand in a sandbox never passes through an `Order`.
    ///
    /// Checked against a `Command`, which is what is actually handed over,
    /// rather than against the map we meant to build — the same reason
    /// `fake_command` exists as a function at all.
    #[test]
    fn the_backend_a_sandbox_starts_is_not_handed_the_callers_session() {
        let _env = util::env_lock();
        std::env::set_var("CLAUDE_CODE_MESSAGING_TOKEN", "the-callers-credential");
        let dir = scratch("server-session");
        let sb = sandbox_at(&dir, "wsp-w1");

        let c = fake_command(&sb, &stage_file(&sb.dir));
        let envs: Vec<(String, Option<String>)> = c
            .get_envs()
            .map(|(k, v)| {
                (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))
            })
            .collect();
        for (k, v) in &envs {
            assert!(
                !(crate::place::shed(k) && v.is_some()),
                "{k} was handed to the server as {v:?} — every pane under it gets this"
            );
        }
        let named: Vec<&str> = envs.iter().map(|(k, _)| k.as_str()).collect();
        assert!(
            named.contains(&crate::place::CHILD_MARKER),
            "the marker is not taken off, and it is the one that costs the transcript"
        );
        std::env::remove_var("CLAUDE_CODE_MESSAGING_TOKEN");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn teardown_reaps_by_session_and_never_reaps_itself() {
        assert!(holds_session("wsp daemon WSP_BACKEND_SESSION=wsp-w1", "wsp-w1"));
        assert!(holds_session("WSP_BACKEND_SESSION=wsp-w1 WSP_HOME=/x", "wsp-w1"));
        assert!(!holds_session("WSP_BACKEND_SESSION=wsp-w12 WSP_HOME=/x", "wsp-w1"), "reaped a neighbour");
        assert!(!holds_session("WSP_BACKEND_SESSION=wsp-w1x", "wsp-w1"), "reaped a neighbour");
        assert!(!holds_session("wsp daemon", "wsp-w1"));

        // A shell with the session name on its own command line is the caller,
        // and killing the process that asked for the teardown would be its own
        // kind of leak. Ancestors are excluded by pid, not by guesswork.
        let me = std::process::id();
        let all = vec![
            (1u32, 0u32, "launchd".to_string()),
            (me, 900, format!("wsp sandbox rm WSP_BACKEND_SESSION=wsp-w1")),
            (900, 1, "zsh -c WSP_BACKEND_SESSION=wsp-w1 wsp sandbox rm".to_string()),
            (901, 1, "wsp daemon WSP_BACKEND_SESSION=wsp-w1".to_string()),
        ];
        let root = Path::new("/state/sandbox");
        assert_eq!(
            children_of(&all, root, "wsp-w1"),
            vec![901],
            "the teardown was about to kill itself or the shell that asked for it"
        );
    }

    /// The leak behind wsp-368: a seat placed through the compound backend has
    /// `WSP_HOME`/`WSP_STATE` under the sandbox and no `WSP_BACKEND_SESSION`, and it
    /// outlived `rm`.
    #[test]
    fn a_compound_placed_seat_is_reaped_by_its_store_and_a_sibling_prefix_is_not() {
        let root = Path::new("/state/sandbox");
        let me = std::process::id();
        let all = vec![
            (1u32, 0u32, "launchd".to_string()),
            (me, 900, "wsp sandbox rm wsp-tla".to_string()),
            (900, 1, "zsh".to_string()),
            (
                910,
                1,
                "compound-sup spawn PATH=/usr/bin WSP_HOME=/state/sandbox/wsp-tla/wsp WSP_STATE=/state/sandbox/wsp-tla/state"
                    .to_string(),
            ),
            (911, 910, "claude -p WSP_STATE=/state/sandbox/wsp-tla/state WSP_BACKEND_SOCKET_PATH=/state/sandbox/wsp-tla/backend.sock".to_string()),
            (912, 1, "wsp daemon WSP_HOME=/state/sandbox/wsp-tla".to_string()),
            (920, 1, "compound-sup spawn WSP_HOME=/state/sandbox/wsp-tla2/wsp WSP_STATE=/state/sandbox/wsp-tla2/state".to_string()),
            (921, 1, "claude XWSP_HOME=/state/sandbox/wsp-tla/wsp".to_string()),
            (930, 1, "claude WSP_HOME=/elsewhere/state/sandbox/wsp-tla/wsp".to_string()),
        ];
        assert_eq!(children_of(&all, root, "wsp-tla"), vec![910, 911, 912]);
        assert_eq!(children_of(&all, root, "wsp-tla2"), vec![920]);

        let mut found = Vec::new();
        for (_, _, rest) in &all {
            found.extend(sandboxes_named_in(rest, root));
        }
        found.sort();
        found.dedup();
        assert_eq!(found, vec!["wsp-tla".to_string(), "wsp-tla2".to_string()]);
    }

    /// wsp-754: a seat's environment carries the live manager's locators, and a
    /// `wsp-manager` started in a sandbox from one adopted every live seat. None
    /// of the four reaches a process the sandbox starts, whichever way it starts:
    /// three are taken out, and the manager directory is the sandbox's own.
    #[test]
    fn nothing_a_sandbox_starts_carries_the_live_managers_locators() {
        let dir = scratch("locators");
        let mut sb = sandbox_at(&dir, "wsp-w1");
        sb.socket = sb.dir.join("backend.sock");
        for key in ["COMPOUND_RUN_DIR", "WSP_MANAGER_ADDR", "WSP_MANAGER_DIR", "WSP_SEAT_EPOCH"] {
            assert!(forgettable(key), "{key} would have been inherited");
        }
        let stage = stage_file(&sb.dir);
        for (what, c) in [
            ("--run", child(&sb, "wsp wip")),
            ("the fake", fake_command(&sb, &stage)),
        ] {
            let envs: std::collections::HashMap<String, Option<String>> = c
                .get_envs()
                .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned())))
                .collect();
            for key in ["COMPOUND_RUN_DIR", "WSP_MANAGER_ADDR", "WSP_SEAT_EPOCH"] {
                assert_eq!(envs.get(key), Some(&None), "{what}: {key} was not taken out of the environment");
            }
            let own = Some(Some(sb.dir.join("mgr").display().to_string()));
            assert_eq!(envs.get("WSP_MANAGER_DIR").cloned(), own, "{what}: the manager directory is not the sandbox's");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// wsp-1198: a seat in a sandbox with no manager of its own dials the
    /// default address, where the live manager listens, and counts its seats
    /// from `cpd-1` as the live one did. Its hook, posted from the environment a
    /// sandbox gives, is not folded into the live `cpd-1`: not while the sandbox
    /// has no token, and not under the token of a manager of its own.
    #[test]
    fn a_hook_from_a_seat_in_a_sandbox_is_not_folded_into_a_live_seat() {
        use crate::repair::tests::FAKE_SUP;
        use wsp_host::hooks::{report, Dial, Sent};
        use wsp_host_api::{
            AgentSpec, Connection, Epoch, Frame, Gate, Hello, Key, Message, ReqId, Role, RowId, SeatId, SeatSpawn, Token,
            Workdir, WspHello, PROTOCOL,
        };

        /// Puts back what the test moves, however it ends.
        struct Put([(&'static str, Option<std::ffi::OsString>); 2]);
        impl Drop for Put {
            fn drop(&mut self) {
                for (key, was) in &self.0 {
                    match was {
                        Some(v) => std::env::set_var(key, v),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }
        let env = util::isolated("sandbox-hook");
        let _put = Put(["HOME", "WSP_MANAGER_DIR"].map(|k| (k, std::env::var_os(k))));
        std::env::set_var("HOME", env.path("h"));
        std::env::remove_var("WSP_MANAGER_DIR");

        // The live manager, keeping its token where the default says.
        let exec = wsp_host::hooks::manager_dir();
        std::fs::create_dir_all(&exec).unwrap();
        let sup = env.path("sup");
        wsp_testkit::script(&sup, &FAKE_SUP.replace("__OWNER__", &std::process::id().to_string()));
        let mut cfg = wsp_manager::Config::new(&exec, "test-host");
        cfg.port = 0;
        cfg.sup = Some(sup);
        let wait = std::time::Duration::from_secs(120);
        cfg.handshake = wait;
        let m = wsp_manager::Manager::start(cfg).expect("the manager starts on loopback");
        let token = Token(std::fs::read_to_string(exec.join(wsp_manager::TOKEN_FILE)).unwrap().trim().to_string());

        // It runs `cpd-1`, whose own session has not posted yet.
        let mut conn = wsp_host::Tcp::dial(m.addrs()[0], wait).unwrap();
        let hello = Hello::Wsp(WspHello { role: Role::Cli, protocol: PROTOCOL, version: "test".into(), last_event: None, token });
        conn.send(&Frame { id: None, req: Some(ReqId(1)), msg: Message::Hello(hello) }).unwrap();
        let spawn = SeatSpawn {
            key: Key { row: RowId("wsp-1198".into()), attempt: 1 },
            seat: SeatId("cpd-1".into()),
            agent: AgentSpec { argv: vec!["true".into()], env: vec!["HOME".into()], kind: "claude".into(), model: None },
            workdir: Workdir::Cwd(env.path("h").display().to_string()),
            gate: Gate::None,
            first_order: None,
        };
        conn.send(&Frame { id: None, req: Some(ReqId(2)), msg: Message::SeatSpawn(spawn) }).unwrap();
        let deadline = Instant::now() + wait;
        let epoch = loop {
            assert!(Instant::now() < deadline, "no answer to the spawn");
            match conn.recv(std::time::Duration::from_millis(200)).unwrap() {
                Some(Frame { req: Some(ReqId(2)), msg: Message::SeatStarted(s), .. }) => break s.epoch,
                Some(Frame { req: Some(ReqId(2)), msg, .. }) => panic!("the spawn was answered {msg:?}"),
                _ => {}
            }
        };

        // The environment a command in the sandbox is handed.
        let dir = env.path("s");
        std::fs::create_dir_all(&dir).unwrap();
        let sb = sandbox_at(&dir, "wsp-w1");
        let c = child(&sb, "claude");
        let handed = |key: &str| c.get_envs().find(|(k, _)| *k == key).and_then(|(_, v)| v.map(|v| v.to_os_string()));
        assert_eq!(handed("WSP_MANAGER_ADDR"), None, "it dials the default address, which is the live manager's");
        match handed("WSP_MANAGER_DIR") {
            Some(d) => std::env::set_var("WSP_MANAGER_DIR", d),
            None => std::env::remove_var("WSP_MANAGER_DIR"),
        }
        std::env::set_var("WSP_HOST", "manager");
        let theirs = wsp_host::hooks::manager_dir();
        // The test's manager stands on a port of its own where the default is.
        let Dial::Manager { token_file, .. } = Dial::from_env() else { panic!("a sandbox's seat posts to a manager") };
        let dial = Dial::Manager { addr: m.addrs()[0], token_file };

        let head = m.head();
        let payload = serde_json::json!({ "session_id": "sess-sandbox" });
        let refused = |why_said: &str| {
            for hook in ["UserPromptSubmit", "Stop", "SessionEnd"] {
                let sent = report(&dial, "cpd-1", Epoch(0), hook, &payload);
                assert!(matches!(&sent, Sent::Unanswered(why) if why.contains(why_said)), "{hook}: {sent:?}");
            }
        };
        refused("no token at");
        // A manager started in the sandbox writes its token there.
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join(wsp_manager::TOKEN_FILE), "the-sandbox-managers\n").unwrap();
        refused("wrong token");
        assert_eq!(m.head(), head, "nothing journalled");
        // A shell that holds the variable is not told to unset what it exports.
        assert!(!unset_keys(&sb).iter().any(|k| k == "WSP_MANAGER_DIR"), "{:?}", unset_keys(&sb));

        // The live seat's own hook is still taken.
        std::env::remove_var("WSP_MANAGER_DIR");
        let Dial::Manager { token_file, .. } = Dial::from_env() else { panic!("the live seat posts to a manager") };
        let live = Dial::Manager { addr: m.addrs()[0], token_file };
        let own = serde_json::json!({ "session_id": "sess-live" });
        assert_eq!(report(&live, "cpd-1", epoch, "UserPromptSubmit", &own), Sent::Taken(1));

        m.stop();
    }

    /// wsp-754: a seat a manager in the sandbox forked has no `WSP_STATE` in its
    /// arguments or environment of its own — the manager gives it `WSP_MANAGER_DIR`
    /// (its exec dir) and `COMPOUND_RUN_DIR` (its run dir) — and it outlived `rm`.
    #[test]
    fn a_seat_a_manager_in_the_sandbox_forked_is_reaped_by_its_exec_dir_or_run_dir() {
        let root = Path::new("/state/sandbox");
        let me = std::process::id();
        let all = vec![
            (1u32, 0u32, "launchd".to_string()),
            (me, 900, "wsp sandbox rm wsp-tla".to_string()),
            (900, 1, "zsh".to_string()),
            (940, 1, "compound-sup spawn WSP_MANAGER_DIR=/state/sandbox/wsp-tla/mgr WSP_SEAT_EPOCH=1".to_string()),
            (941, 1, "compound-sup spawn COMPOUND_RUN_DIR=/state/sandbox/wsp-tla/mgr/run PATH=/usr/bin".to_string()),
            (942, 1, "claude PATH=/usr/bin COMPOUND_RUN_DIR=/state/sandbox/wsp-tla".to_string()),
            // a neighbour's, a prefix of the name, and the live manager's own
            (950, 1, "compound-sup spawn COMPOUND_RUN_DIR=/state/sandbox/wsp-tla2/mgr/run".to_string()),
            (951, 1, "compound-sup spawn WSP_MANAGER_DIR=/state/sandbox/wsp-tlax".to_string()),
            (952, 1, "compound-sup spawn COMPOUND_RUN_DIR=/home/u/.local/state/wsp-manager/run".to_string()),
            (953, 1, "compound-sup XCOMPOUND_RUN_DIR=/state/sandbox/wsp-tla/run".to_string()),
        ];
        assert_eq!(children_of(&all, root, "wsp-tla"), vec![940, 941, 942]);
        assert_eq!(children_of(&all, root, "wsp-tla2"), vec![950]);
        let mut found = Vec::new();
        for (_, _, rest) in &all {
            found.extend(sandboxes_named_in(rest, root));
        }
        found.sort();
        found.dedup();
        assert_eq!(found, vec!["wsp-tla".to_string(), "wsp-tla2".to_string(), "wsp-tlax".to_string()]);
    }

    /// A fake is a *process this sandbox started*, and everything that has ever
    /// leaked out of a sandbox leaked because a spawned process was handed the
    /// wrong environment. So it is checked the same way the `--run` child is:
    /// against the command itself.
    ///
    /// Two things have to be true and one of them looks wrong at first glance.
    /// The store and socket must point inside the sandbox — a fake serving the
    /// sandbox's socket with the live store is the pair from robustness-021. And
    /// `WSP_BACKEND_SESSION` must be *put back* after the caller's `WSP_BACKEND_` variables
    /// are stripped, because it is the only handle `stop_session` has: without
    /// it the fake outlives the teardown and `sandbox ls` cannot see it either.
    #[test]
    fn the_fake_a_sandbox_starts_is_reapable_and_points_at_nothing_live() {
        let dir = scratch("fake-env");
        let sb = sandbox_at(&dir, "wsp-w1");
        let c = fake_command(&sb, &stage_file(&sb.dir));
        let env: std::collections::HashMap<String, Option<String>> = c
            .get_envs()
            .map(|(k, v)| {
                (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))
            })
            .collect();

        assert_eq!(
            env.get("WSP_BACKEND_SESSION").cloned().flatten().as_deref(),
            Some("wsp-w1"),
            "the fake cannot be reaped: nothing on it says which sandbox it belongs to"
        );
        for key in ["WSP_BACKEND_SOCKET_PATH", "WSP_HOME", "WSP_STATE"] {
            let v = env.get(key).cloned().flatten().unwrap_or_default();
            assert!(
                v.starts_with(&sb.dir.display().to_string()),
                "{key}={v} escapes the sandbox — a fake on the live store is the 076 pair"
            );
        }
        assert_eq!(
            env.get("WSP_BACKEND_PANE_ID").cloned().flatten(),
            None,
            "the fake inherited the caller's pane"
        );
        // …and it serves inside its own directory, so `sandbox ls` can tell a
        // fake from a stray by looking rather than by remembering.
        assert!(fake_socket(&sb.dir).starts_with(&sb.dir));
        assert!(stage_file(&sb.dir).starts_with(&sb.dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `wsp-424`: `sandbox rm` typed in the shell that exported a sandbox's
    /// variables looked under that sandbox's state, reaped nothing of the seats
    /// and left the directory while printing "removed". It refuses there.
    #[test]
    fn rm_and_ls_refuse_where_a_sandbox_is_the_store() {
        let inside = Path::new("/h/.local/state/wsp/sandbox/wsp-p424/state");
        assert_eq!(inside_of(inside).as_deref(), Some("wsp-p424"));
        assert_eq!(inside_of(Path::new("/h/.local/state/wsp")), None);
        assert_eq!(inside_of(Path::new("/h/.local/state/wsp/sandbox/wsp-p424")), None);
        assert_eq!(inside_of(Path::new("/h/other/wsp-p424/state")), None);
        let dir = scratch("outside-only");
        let real = Store::at(dir.join("wsp"), dir.join("state"));
        assert_eq!(outside_only(&real, "rm"), None);
        let sb = Store::at(dir.join("state/sandbox/wsp-p1/wsp"), dir.join("state/sandbox/wsp-p1/state"));
        assert_eq!(outside_only(&sb, "rm"), Some(2));
        assert_eq!(outside_only(&sb, "ls"), Some(2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `WSP_ARTEFACTS` unset sends `artefact::root()` to the real
    /// `~/.compound/artefacts`, where a sandbox list called `pieces` writes
    /// over the real `pieces`. The sandbox names a root of its own, laid out
    /// with the rest, and `sandbox rm` takes it away with the rest.
    #[test]
    fn the_sandbox_has_an_artefacts_root_of_its_own_and_rm_removes_it() {
        let dir = scratch("artefacts");
        let sb = sandbox_at(&dir, "wsp-w1");
        for env in [sb.store_env(), sb.env()] {
            let env: std::collections::HashMap<String, String> = env.into_iter().collect();
            let v = env.get("WSP_ARTEFACTS").expect("WSP_ARTEFACTS is not in the sandbox environment");
            assert!(
                Path::new(v).starts_with(&sb.dir) && Path::new(v) != sb.dir,
                "WSP_ARTEFACTS={v} is not under the sandbox at {}",
                sb.dir.display()
            );
        }
        lay_out(&sb, None).unwrap();
        assert!(sb.artefacts.is_dir(), "the artefacts root was not laid out");
        std::fs::write(sb.artefacts.join("proof.html"), "x").unwrap();

        // `rm` removes `<state>/sandbox/<name>` whole (its dry half is below, the
        // real half shells out to backend), so what is inside that directory goes
        // with it.
        assert_eq!(sb.dir, dir.join("state").join("sandbox").join("wsp-w1"));
        std::fs::remove_dir_all(&sb.dir).unwrap();
        assert!(!sb.artefacts.exists(), "removing the sandbox directory left the artefacts root behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A sandbox with no store is a `wsp` that exits 2 on every command, so
    /// laying one out has to leave one behind.
    #[test]
    fn the_store_exists_before_anything_is_run_against_it() {
        let dir = scratch("store");
        let sb = sandbox_at(&dir, "wsp-w1");
        lay_out(&sb, None).unwrap();
        assert!(Store::at(sb.home.clone(), sb.state.clone()).exists(), "the sandbox has no store");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `--seed` copies the store's content and never its history. Sharing the
    /// history would put a sandbox one `git commit` away from writing into the
    /// real store — the exact failure this command exists to make impossible.
    #[test]
    fn seeding_takes_the_content_and_leaves_the_history() {
        let dir = scratch("seed");
        let live = Store::at(dir.join("live"), dir.join("live-state"));
        std::fs::create_dir_all(live.tasks_dir()).unwrap();
        std::fs::create_dir_all(live.root.join(".git/objects")).unwrap();
        std::fs::write(live.tasks_dir().join("t-1.md"), "# a task\n").unwrap();
        std::fs::write(live.root.join(".git/objects/theirs"), "a commit of somebody's\n").unwrap();

        let sb = sandbox_at(&dir, "wsp-w1");
        lay_out(&sb, Some(&live)).unwrap();

        assert!(sb.home.join("tasks/t-1.md").is_file(), "the seeded store has no tasks");
        // The sandbox has a `.git` of its own — `init` makes one, and a store
        // that did not commit would be a sandbox that answers commit questions
        // wrongly. What it must not have is a byte of the live one's.
        assert!(
            !sb.home.join(".git/objects/theirs").exists(),
            "the live store's history was copied in"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One sandbox per agent, keyed exactly as `wsp verify` keys its build tree
    /// — one to leak rather than one per run — and two agents never collide.
    #[test]
    fn a_sandbox_belongs_to_an_agent_and_is_always_named_as_one() {
        assert_eq!(session_name(None, "w24"), "wsp-w24");
        assert_ne!(session_name(None, "w25"), session_name(None, "w24"), "two agents shared one sandbox");
        assert_eq!(session_name(None, ""), "wsp-solo");

        // A name given by hand is still recognisably ours, however it is typed,
        // because `ls` and `rm --all` find sandboxes by that prefix — and it is
        // still a backend session name, which is a directory name.
        for given in ["probe", "wsp-probe", "Probe!", "  ../etc  "] {
            let name = session_name(Some(given), "w24");
            assert!(name.starts_with(PREFIX), "--name {given} produced a session nobody can find again");
            assert!(!name.contains('/'), "--name {given} escaped its own directory as {name}");
        }
    }

    /// `worklist-050`: `--all` is a wildcard over directories, backend sessions
    /// and a process table, and `wsp sandbox rm --all -n` — the invocation you
    /// type *because* you cannot see what it matched — parsed the word, ignored
    /// it, and dropped every sandbox that was up.
    ///
    /// Asserted on the directory rather than on the printed line: a sandbox is
    /// a directory, a session and a set of processes, and the directory is the
    /// one of the three a test can own outright. Only the dry half runs here —
    /// the other half shells out to backend, and a unit test that stopped a
    /// session would be reaching for the live one.
    #[test]
    fn a_dry_run_of_rm_all_leaves_every_sandbox_where_it_is() {
        let root = std::env::temp_dir().join(format!("wsp-sandbox-dry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::at(root.clone(), root.join("state"));
        let dir = store.state.join("sandbox").join("wsp-probe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("marker"), "here\n").unwrap();

        let dry = &[("all", "true"), ("dry-run", "true")];
        assert_eq!(rm(&store, &Args::synth("sandbox", &["rm"], dry)), 0);

        assert!(dir.join("marker").exists(), "-n on `sandbox rm --all` removed the sandbox");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `rm` takes a name typed at a shell and hands it to `remove_dir_all`.
    /// Everything it removes has to be inside the sandbox directory, whatever
    /// was typed — the same normalisation that made the name is what guarantees
    /// it, which is why `rm` calls it rather than trusting the argument.
    #[test]
    fn rm_cannot_be_pointed_out_of_the_sandbox_directory() {
        for given in ["../../wsp", "/etc", "..", "wsp-selftest"] {
            let name = session_name(Some(given), "");
            let dir = Path::new("/state/sandbox").join(&name);
            assert!(
                dir.starts_with("/state/sandbox") && dir.components().count() == 4,
                "`wsp sandbox rm {given}` would have removed {}",
                dir.display()
            );
        }
    }

    /// A sandbox's store seeded with a real project: a tree for a task only the
    /// sandbox has is its stray, and a tree for a task the real store has is not.
    #[test]
    fn a_tree_a_sandbox_made_in_a_real_repo_is_its_stray_and_a_real_ones_is_not() {
        let env = util::isolated("sandbox-strays");
        let repo = env.path("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        for t in ["demo-001", "real-001", "other"] {
            std::fs::create_dir_all(repo.join(".worktrees").join(t)).unwrap();
            std::fs::write(repo.join(".worktrees").join(t).join(".git"), "gitdir: x\n").unwrap();
        }
        let real = Store::open();
        let mut p = crate::model::Project::new("p");
        p.roots = vec![repo.display().to_string()];
        real.save_project(&p).unwrap();
        real.save_task(&crate::model::Task::new("real", "real-001")).unwrap();

        let dir = real.state.join("sandbox").join("wsp-tl");
        let sb = Store::at(dir.join("wsp"), dir.join("state"));
        sb.save_project(&p).unwrap();
        sb.save_task(&crate::model::Task::new("demo", "demo-001")).unwrap();
        sb.save_task(&crate::model::Task::new("real", "real-001")).unwrap();

        let found: Vec<String> = crate::disk::strays_of(&real, &dir).iter().map(|(_, t)| t.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(found, vec!["demo-001".to_string()]);
        assert_eq!(crate::disk::strays(&real).len(), 1);
        assert!(crate::disk::strays_of(&real, &real.state.join("sandbox").join("wsp-none")).is_empty());
    }
}
