//! wsp-878: the person's agent seat, end to end.
//!
//! One real `wsp-hub` over TLS (`wsp_spoke::testhub`: `WSP_HUB_BIN` or
//! `WSP_HUB_IMAGE`; with neither the test is skipped) and one spoke: a `wsp
//! sandbox --fake` logged in as `ed`, with a fake manager and a `wsp daemon`
//! whose own tick owes, starts and reseats the seat.
//!
//! The rig is `tests/hub_lease_legs.rs`'s, cut to one user and no remote.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use wsp_spoke::testhub::{Setup, TestHub};

const WSP: &str = env!("CARGO_BIN_EXE_wsp");
const MACHINE: &str = r#"{"cores": 8, "load": [1.5, 1.25, 1.0], "mem_free": 60, "swap": [512, 4096], "thermal": 100}"#;
/// The sync worker's turn.
const TURN_MS: &str = "300";
/// The bound on a wait for something that is not the thing under test.
const WAIT: Duration = Duration::from_secs(90);

/// The context-pack builder a spawn asks for: a stub that answers `meta` with
/// no likely files and anything else with one line.
const PACK: &str = r#"#!/bin/sh
case " $* " in
  *" --depth meta "*) echo '{"likely": []}' ;;
  *) echo "CONTEXT PACK (the test's stub)" ;;
esac
"#;

/// compound-sup as far as a seat's spawn and `vitals` use it: a spawn is a
/// process that lives as long as this test, `vitals` says whether it does.
const FAKE_SUP: &str = r#"#!/bin/sh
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
  printf '%s' "${WSP_SEAT_EPOCH:-0}" > "$run/$name.epoch"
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
*) echo "fake compound-sup: no verb $verb" >&2; exit 2 ;;
esac
"#;

// ─────────────────────────────── the hub ───────────────────────────────

/// The hub over TLS and `ed`'s token.
struct HubRig {
    dir: PathBuf,
    hub: TestHub,
    token: String,
}

impl HubRig {
    /// `None` when no hub is named: the test is skipped.
    fn up() -> Option<HubRig> {
        let hub = TestHub::start(Setup::default().tls())?;
        let core: &[&str] = &["core"];
        let token = hub.seed(&["core"], &[("ed", core)])["ed"].clone();
        // Under /tmp: a fake's socket path must fit a sockaddr.
        let dir = PathBuf::from("/tmp").join(format!("has-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Some(HubRig { dir, hub, token })
    }
}

impl Drop for HubRig {
    fn drop(&mut self) {
        if std::env::var_os("HAS_KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// `git` in `dir`, with no global configuration and a fixed author; its stdout.
fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(["-c", "user.name=hll", "-c", "user.email=hll@example.invalid", "-c", "init.defaultBranch=master"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(o.status.success(), "git {} in {}: {}", args.join(" "), dir.display(), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

// ─────────────────────────────── a spoke ───────────────────────────────

/// `wsp` under a spoke's environment, with nothing of the caller's `WSP_*`.
fn bare(env: &BTreeMap<String, String>, home: &Path) -> Command {
    let mut c = Command::new(WSP);
    for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("WSP_") || k.starts_with("COMPOUND_") || k.starts_with("CLAUDE")) {
        c.env_remove(k);
    }
    c.envs(env)
        .env("HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "hll")
        .env("GIT_AUTHOR_EMAIL", "hll@example.invalid")
        .env("GIT_COMMITTER_NAME", "hll")
        .env("GIT_COMMITTER_EMAIL", "hll@example.invalid")
        .env("WSP_TEST_MACHINE", MACHINE)
        .env("TZ", "UTC")
        .env("NO_COLOR", "1")
        .env("WSP_HOST", "manager");
    c
}

/// One person's wsp: a fake sandbox logged in to the hub, with project
/// `alpha` a clone of the shared remote, a fake manager and a daemon.
struct Spoke {
    user: String,
    dir: PathBuf,
    name: String,
    outer: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    home: PathBuf,
    manager: Option<Arc<wsp_manager::Manager>>,
    agents: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
    daemon: Option<Child>,
}

impl Spoke {
    fn up(rig: &HubRig) -> Spoke {
        let who = "ed";
        let dir = rig.dir.join(who);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let pack = dir.join("ixv2");
        std::fs::write(&pack, PACK).unwrap();
        std::fs::set_permissions(&pack, std::fs::Permissions::from_mode(0o755)).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("has{}", std::process::id());
        let out = bare(&outer, &home).args(["sandbox", "--fake", "--json", "--name", &name]).env("WSP_SANDBOX_TETHER", std::process::id().to_string()).output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let mut env: BTreeMap<String, String> = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        env.insert("WSP_PACK_BIN".into(), pack.display().to_string());
        // The login, as `wsp login` writes it, under the sandbox's hub home.
        let hubs = PathBuf::from(&env["WSP_HUB_HOME"]).join(".config/wsp/hubs.json");
        std::fs::create_dir_all(hubs.parent().unwrap()).unwrap();
        let login = serde_json::json!({
            "url": format!("tls://localhost:{}", rig.hub.addr().port()), "token": rig.token, "user": who,
            "at": "2026-11-23T00:00:00Z", "ca": rig.hub.ca().expect("a TLS hub").display().to_string(),
        });
        std::fs::write(&hubs, login.to_string()).unwrap();
        std::fs::set_permissions(&hubs, std::fs::Permissions::from_mode(0o600)).unwrap();
        // The spoke's fake manager, and the record that names it.
        let sup = dir.join("sup");
        wsp_testkit::script(&sup, &FAKE_SUP.replace("__OWNER__", &std::process::id().to_string()));
        let mut cfg = wsp_manager::Config::new(&dir.join("exec"), &format!("{who}-host"));
        cfg.port = 0;
        cfg.sup = Some(sup.clone());
        let manager = Arc::new(wsp_manager::Manager::start(cfg).expect("the spoke's manager starts on loopback"));
        let mut local = wsp_wire::manager::Local::new(&dir.join("exec"), manager.addrs()[0].port());
        local.host = format!("{who}-host");
        wsp_wire::manager::install_record(Path::new(&env["WSP_STATE"]), &local, Duration::from_secs(5)).expect("the manager record");
        env.insert("COMPOUND_SUP".into(), sup.display().to_string());
        let agents = play_first_turns(manager.clone(), PathBuf::from(&env["WSP_STATE"]));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "master"]);
        std::fs::write(repo.join("lib.rs"), "// wsp\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "trunk"]);
        let s = Spoke { user: who.into(), dir, name, outer, env, home, manager: Some(manager), agents: Some(agents), daemon: None };
        s.ok(&["init"]);
        // The seat stands in the root of the project `wsp`, as the primary does.
        s.ok(&["project", "add", "wsp", "--name", "wsp"]);
        s.ok(&["project", "set", "wsp", &format!("roots={}", repo.display())]);
        s
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = bare(&self.env, &self.home);
        c.args(args).current_dir(&self.dir);
        c
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let o = self.cmd(args).output().unwrap();
        (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    fn ok(&self, args: &[&str]) -> String {
        let (ok, out) = self.run(args);
        assert!(ok, "{}: wsp {}: {out}", self.user, args.join(" "));
        out
    }

    /// `wsp …` from a seat's shell (`WSP_SEAT_ID`), `input` on stdin.
    fn as_seat(&self, seat: &str, args: &[&str], input: &str) -> (bool, String) {
        let mut c = self.cmd(args);
        c.env("WSP_SEAT_ID", seat).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = child.wait_with_output().unwrap();
        (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    fn state(&self) -> PathBuf {
        PathBuf::from(&self.env["WSP_STATE"])
    }

    fn start_daemon(&mut self) {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let out = std::fs::File::create(self.dir.join("daemon.out")).unwrap();
        let err = out.try_clone().unwrap();
        let mut c = self.cmd(&["daemon"]);
        c.env("WSP_API_PORT", port.to_string()).env("WSP_HUB_SYNC_MS", TURN_MS).stdout(out).stderr(err);
        self.daemon = Some(c.spawn().unwrap());
    }

    fn cycle_log(&self) -> String {
        std::fs::read_to_string(self.state().join("cycle.log")).unwrap_or_default()
    }

    fn wait(&self, step: &str, what: &str, mut done: impl FnMut(&Spoke) -> bool) {
        let end = Instant::now() + WAIT;
        while !done(self) {
            assert!(
                Instant::now() < end,
                "{step}: {}: {what}, not within {WAIT:?}\ncycle.log (tail):\n{}\ndaemon: {}",
                self.user,
                tail(&self.cycle_log(), 30),
                tail(&std::fs::read_to_string(self.dir.join("daemon.out")).unwrap_or_default(), 30),
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The pane the agent seat's record names, once its start is over.
    fn seat(&self) -> Option<String> {
        let v: Value = serde_json::from_str(&self.ok(&["agent", "status", "--json"])).unwrap();
        let started = std::fs::read_to_string(self.state().join("agent_seat.json")).is_ok_and(|t| !t.contains("claim"));
        v["seat"]["pane"].as_str().filter(|_| started).map(str::to_string)
    }

    /// The panes the spoke's manager still has a seat in.
    fn live(&self) -> Vec<String> {
        let m = self.manager.as_ref().unwrap();
        m.seats().into_iter().map(|s| s.seat.0).collect()
    }

    /// Wait for a seat that is not `not`, and that it is the only one.
    fn seated(&self, step: &str, not: Option<&str>) -> String {
        self.wait(step, "an agent seat, and no other seat", |s| {
            s.seat().is_some_and(|p| Some(p.as_str()) != not && s.live() == [p])
        });
        self.seat().unwrap()
    }

    /// Wait for no record and no seat: the agent's is ended.
    fn unseated(&self, step: &str) {
        self.wait(step, "the agent seat ended and its record cleared", |s| {
            !s.state().join("agent_seat.json").exists() && s.live().is_empty()
        });
    }
}

impl Drop for Spoke {
    fn drop(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
        if let Some((stop, t)) = self.agents.take() {
            stop.store(true, Ordering::SeqCst);
            let _ = t.join();
        }
        if let Some(m) = self.manager.take().and_then(|m| Arc::try_unwrap(m).ok()) {
            m.stop();
        }
        if std::env::var_os("HAS_KEEP").is_none() {
            let _ = bare(&self.outer, &self.home).args(["sandbox", "rm", &self.name]).output();
        }
    }
}

/// The fake agents' first turn: every seat the spoke's manager starts begins a
/// turn (what a spawn waits for to read the agent ready) and, a moment later,
/// ends it with the hook's word that it is idle.
fn play_first_turns(manager: Arc<wsp_manager::Manager>, state: PathBuf) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    use wsp_host_api::{At, Message, Turn, TurnEdge};
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let t = std::thread::spawn(move || {
        let now = || At(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64);
        let mut began: BTreeMap<(String, u64), Instant> = BTreeMap::new();
        let mut ended: BTreeSet<(String, u64)> = BTreeSet::new();
        while !flag.load(Ordering::SeqCst) {
            for s in manager.seats() {
                let key = (s.seat.0.clone(), s.epoch.0 as u64);
                if !began.contains_key(&key) {
                    let _ = manager.emit(Message::Turn(Turn { seat: s.seat.clone(), epoch: s.epoch, edge: TurnEdge::Began, at: now(), order: None }));
                    began.insert(key.clone(), Instant::now());
                } else if !ended.contains(&key) && began[&key].elapsed() > Duration::from_secs(1) {
                    let said = state.join(wsp_wire::place_compound::SEATS).join(&s.seat.0).join("said.json");
                    if let Some(dir) = said.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::fs::write(&said, serde_json::json!({ "state": "idle", "at": wsp_base::util::now_iso() }).to_string());
                    let _ = manager.emit(Message::Turn(Turn { seat: s.seat.clone(), epoch: s.epoch, edge: TurnEdge::Ended, at: now(), order: None }));
                    ended.insert(key);
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    (stop, t)
}

// ──────────────────────────────── the case ────────────────────────────────

/// Enabling seats one seat whose `whoami` is `agent:ed`; a replayed start is
/// no second seat; an ended seat is reseated; `disable`, `wsp hub disable` and
/// `wsp logout` each end it. A wsp with no agent enabled draws none.
#[test]
fn the_agent_seat_is_kept_alive_while_enabled_logged_in_and_connected() {
    let Some(rig) = HubRig::up() else { return };
    let mut ed = Spoke::up(&rig);
    let before = ed.ok(&["wip", "--json"]);
    assert!(!before.contains("agent_seat"), "no agent enabled: {before}");
    ed.start_daemon();

    ed.ok(&["agent", "enable"]);
    let first = ed.seated("enable", None);
    let (ok, who) = ed.as_seat(&first, &["whoami"], "");
    assert!(ok && who.starts_with("agent:ed "), "the seat's whoami: {who}");
    let wip = ed.ok(&["wip", "--json"]);
    assert!(wip.contains("agent_seat"), "wip draws the agent's seat: {wip}");

    // The daemon's own start, run again under the key it was claimed with.
    let log = ed.cycle_log();
    let key = log.split("starting one (").nth(1).and_then(|s| s.split(')').next()).expect("the start's key in cycle.log").to_string();
    let said = ed.ok(&["agent", "seat", "--key", &key]);
    assert!(said.contains("nothing seated twice"), "{said}");
    assert_eq!(ed.live(), [first.clone()], "a replayed start makes no second seat");

    ed.ok(&["despawn", "--pane", &first]);
    let second = ed.seated("reseat", Some(&first));
    assert_eq!(ed.cycle_log().matches("starting one (").count(), 2, "{}", ed.cycle_log());

    ed.ok(&["agent", "disable"]);
    ed.unseated("agent disable");

    ed.ok(&["agent", "enable"]);
    let third = ed.seated("enable again", Some(&second));
    ed.ok(&["hub", "disable"]);
    ed.unseated("hub disable");

    ed.ok(&["hub", "enable"]);
    ed.seated("hub enable", Some(&third));
    ed.ok(&["logout"]);
    ed.unseated("logout");

    // Longer than a tick: nothing is owed with no login, so nothing starts.
    let starts = ed.cycle_log().matches("starting one (").count();
    std::thread::sleep(Duration::from_secs(25));
    assert_eq!((ed.live().len(), ed.cycle_log().matches("starting one (").count()), (0, starts), "{}", ed.cycle_log());
}
