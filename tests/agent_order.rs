//! wsp-652: the agent knows its mandate, end to end.
//!
//! One real `wsp-hub` over TLS (`wsp_spoke::testhub`: `WSP_HUB_BIN` or
//! `WSP_HUB_IMAGE`; with neither the test is skipped) and two spokes, `ed` and
//! `jesper`: each a `wsp sandbox --fake` logged in to it, with a fake manager
//! whose supervisor keeps what is typed into a seat, a `wsp daemon`, and its
//! person's agent enabled. Ed's agent seat is the scripted agent
//! (`wsp_engine::testkit::fake_agent`), run as that seat from its shell.
//!
//! The rig is `tests/agent_seat.rs`'s for two users, with the supervisor's
//! `deliver` of `tests/multiplayer_v1.rs`.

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
/// The bound on a wait for two of the keep-alive's passes: it runs in the
/// repair pass, which is due every 60 s (`wsp_engine::repair`'s `EVERY`), so
/// two take up to 120 s.
const TWO_PASSES: Duration = Duration::from_secs(150);
/// How often a fake agent says again that it is idle ([`play_first_turns`]).
const VOUCH_AGAIN: Duration = Duration::from_secs(30);

/// The context-pack builder a spawn asks for: a stub that answers `meta` with
/// no likely files and anything else with one line.
const PACK: &str = r#"#!/bin/sh
case " $* " in
  *" --depth meta "*) echo '{"likely": []}' ;;
  *) echo "CONTEXT PACK (the test's stub)" ;;
esac
"#;

/// compound-sup as far as a seat's spawn, `vitals` and `deliver` use it: a
/// spawn is a process that lives as long as this test, `vitals` says whether
/// it does, and `deliver <sock> <id>` writes `<id> <text>` to
/// `<sock>.orders/typed`, answering an id once and keeping it.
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
deliver)
  sock=$1; id=$2; d=$sock.orders
  mkdir -p "$d"
  pid=$(cat "$sock" 2>/dev/null)
  if [ -f "$d/$id" ]; then cat "$d/$id"; exit 0; fi
  if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then echo "no session at $sock" >&2; exit 1; fi
  text=$(cat)
  echo "$id $text" >> "$d/typed"
  echo "delivered $id" > "$d/$id"
  cat "$d/$id"
  ;;
*) echo "fake compound-sup: no verb $verb" >&2; exit 2 ;;
esac
"#;

// ─────────────────────────────── the hub ───────────────────────────────

/// The hub over TLS and its users' tokens.
struct HubRig {
    dir: PathBuf,
    hub: TestHub,
    tokens: BTreeMap<String, String>,
}

impl HubRig {
    /// `None` when no hub is named: the test is skipped.
    fn up() -> Option<HubRig> {
        let hub = TestHub::start(Setup::default().tls())?;
        let core: &[&str] = &["core"];
        let tokens = hub.seed(&["core"], &[("ed", core), ("jesper", core)]);
        // Under /tmp: a fake's socket path must fit a sockaddr.
        let dir = PathBuf::from("/tmp").join(format!("hao-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Some(HubRig { dir, hub, tokens })
    }
}

impl Drop for HubRig {
    fn drop(&mut self) {
        if std::env::var_os("HAO_KEEP").is_none() {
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

/// One person's wsp: a fake sandbox logged in to the hub, with project `wsp`,
/// a fake manager and a daemon.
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
    fn up(rig: &HubRig, who: &str) -> Spoke {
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
        let name = format!("hao{}{}", &who[..1], std::process::id());
        let out = bare(&outer, &home).args(["sandbox", "--fake", "--json", "--name", &name]).env("WSP_SANDBOX_TETHER", std::process::id().to_string()).output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let mut env: BTreeMap<String, String> = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        env.insert("WSP_PACK_BIN".into(), pack.display().to_string());
        // The login, as `wsp login` writes it, under the sandbox's hub home.
        let hubs = PathBuf::from(&env["WSP_HUB_HOME"]).join(".config/wsp/hubs.json");
        std::fs::create_dir_all(hubs.parent().unwrap()).unwrap();
        let login = serde_json::json!({
            "url": format!("tls://localhost:{}", rig.hub.addr().port()), "token": rig.tokens[who], "user": who,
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

    fn wait(&self, step: &str, what: &str, done: impl FnMut(&Spoke) -> bool) {
        self.wait_within(step, what, WAIT, done)
    }

    fn wait_within(&self, step: &str, what: &str, within: Duration, mut done: impl FnMut(&Spoke) -> bool) {
        let end = Instant::now() + within;
        while !done(self) {
            assert!(
                Instant::now() < end,
                "{step}: {}: {what}, not within {within:?}\ncycle.log (tail):\n{}\ndaemon: {}",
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

    /// The daemon's passes so far that ran the agent seat's keep-alive: its
    /// tick lines in `calls.jsonl` (wsp_base::calls) with an `agent-seat` phase.
    fn keep_alive_passes(&self) -> usize {
        ["calls.1.jsonl", "calls.jsonl"]
            .iter()
            .map(|f| std::fs::read_to_string(self.state().join(f)).unwrap_or_default())
            .map(|t| t.lines().filter(|l| l.contains(r#""k":"tick""#) && l.contains(r#""agent-seat""#)).count())
            .sum()
    }

    /// The hub sync worker's turns so far.
    fn turns(&self) -> u64 {
        let v: Value = std::fs::read_to_string(self.state().join("hub/sync.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        v["turns"].as_u64().unwrap_or(0)
    }

    /// Every order the spoke's fake supervisor typed into a seat, whole: its
    /// id and its text, in the order typed. An order of several lines is one.
    fn typed(&self) -> Vec<(String, String)> {
        let run = self.dir.join("exec").join(wsp_manager::seats::RUN_DIR);
        let mut out = Vec::new();
        for e in std::fs::read_dir(&run).into_iter().flatten().flatten() {
            if e.path().extension().is_some_and(|x| x == "orders") {
                // Each order's id is the name of the receipt kept beside it.
                let ids: BTreeSet<String> = std::fs::read_dir(e.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|f| f.file_name().into_string().ok())
                    .filter(|n| n != "typed")
                    .collect();
                let text = std::fs::read_to_string(e.path().join("typed")).unwrap_or_default();
                for line in text.lines() {
                    match line.split_once(' ').filter(|(id, _)| ids.contains(*id)) {
                        Some((id, rest)) => out.push((id.to_string(), rest.to_string())),
                        None => match out.last_mut() {
                            Some((_, t)) => {
                                t.push('\n');
                                t.push_str(line);
                            }
                            None => out.push((String::new(), line.to_string())),
                        },
                    }
                }
            }
        }
        out
    }

    /// The orders typed into any seat here whose text holds `what`.
    fn typed_holding(&self, what: &str) -> Vec<String> {
        self.typed().into_iter().map(|(_, t)| t).filter(|t| t.contains(what)).collect()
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
        if std::env::var_os("HAO_KEEP").is_none() {
            let _ = bare(&self.outer, &self.home).args(["sandbox", "rm", &self.name]).output();
        }
    }
}

/// The fake agents' first turn: every seat the spoke's manager starts begins a
/// turn (what a spawn waits for to read the agent ready) and, a moment later,
/// ends it with the hook's word that it is idle.
///
/// That word is then said again every [`VOUCH_AGAIN`]. A hook's word vouches
/// for a seat for two minutes (`place_compound`'s `VOUCH_SECS`), after which a
/// real seat is read off its screen, and this fake draws none: unrefreshed, an
/// idle fake seat reads `Unknown` past two minutes, its `agent:<user>` resolves
/// to nobody, and a message the hub delivers for it stays queued there.
fn play_first_turns(manager: Arc<wsp_manager::Manager>, state: PathBuf) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    use wsp_host_api::{At, Message, Turn, TurnEdge};
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let t = std::thread::spawn(move || {
        let now = || At(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64);
        let mut began: BTreeMap<(String, u64), Instant> = BTreeMap::new();
        let mut ended: BTreeMap<(String, u64), Instant> = BTreeMap::new();
        let idle = |seat: &str| {
            let said = state.join(wsp_wire::place_compound::SEATS).join(seat).join("said.json");
            if let Some(dir) = said.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&said, serde_json::json!({ "state": "idle", "at": wsp_base::util::now_iso() }).to_string());
        };
        while !flag.load(Ordering::SeqCst) {
            for s in manager.seats() {
                let key = (s.seat.0.clone(), s.epoch.0 as u64);
                if !began.contains_key(&key) {
                    let _ = manager.emit(Message::Turn(Turn { seat: s.seat.clone(), epoch: s.epoch, edge: TurnEdge::Began, at: now(), order: None }));
                    began.insert(key.clone(), Instant::now());
                } else if !ended.contains_key(&key) && began[&key].elapsed() > Duration::from_secs(1) {
                    idle(&s.seat.0);
                    let _ = manager.emit(Message::Turn(Turn { seat: s.seat.clone(), epoch: s.epoch, edge: TurnEdge::Ended, at: now(), order: None }));
                    ended.insert(key, Instant::now());
                } else if let Some(at) = ended.get_mut(&key).filter(|at| at.elapsed() > VOUCH_AGAIN) {
                    idle(&s.seat.0);
                    *at = Instant::now();
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    (stop, t)
}


// ──────────────────────────────── the case ────────────────────────────────

/// Ed's agent and Jesper's, seated. A change of Ed's mandate types exactly one
/// order into his agent's seat, holding the new mandate. Jesper's agent asks
/// Ed's about a private row of Ed's; the scripted agent tries to read it, is
/// refused, and does what the refusal says: Jesper's agent is told an answer
/// holding wsp's why, and Ed has exactly one ask queued for him.
#[test]
fn a_mandate_change_is_one_order_and_a_refusal_is_an_answer_and_a_queued_ask() {
    use wsp_engine::testkit::fake_agent::{asked_about_a_record, Asked, Did};
    let Some(rig) = HubRig::up() else { return };
    let mut ed = Spoke::up(&rig, "ed");
    let mut jesper = Spoke::up(&rig, "jesper");
    // A private row of Ed's, never marked shareable.
    let out = ed.ok(&["add", "Ed's salary review", "-p", "wsp"]);
    let row = out.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-')).find(|w| w.starts_with("wsp-")).unwrap_or_else(|| panic!("add printed no id: {out}")).to_string();
    for s in [&mut ed, &mut jesper] {
        s.start_daemon();
    }
    for s in [&ed, &jesper] {
        s.wait("setup", "a first hub sync turn", |s| s.turns() >= 1);
        s.ok(&["agent", "enable"]);
    }
    let eds = ed.seated("Ed's agent", None);
    let jespers = jesper.seated("Jesper's agent", None);

    // ── A mandate change: exactly one order ─────────────────────────────────
    const CHANGED: &str = "Your mandate changed (";
    assert!(ed.typed_holding(CHANGED).is_empty(), "no change yet, no re-order: {:?}", ed.typed());
    ed.ok(&["agent", "mandate", "set", "topic", "+availability"]);
    ed.wait("mandate change", "the new order typed into Ed's agent seat", |s| !s.typed_holding(CHANGED).is_empty());
    // Two more keep-alive passes, each finding the grounds it was sent: no
    // second. The keep-alive runs once a minute, so this is the slow wait.
    let from = ed.keep_alive_passes();
    ed.wait_within("mandate change", "two more keep-alive passes", TWO_PASSES, |s| s.keep_alive_passes() >= from + 2);
    let orders = ed.typed_holding(CHANGED);
    assert_eq!(orders.len(), 1, "one change, one order: {orders:#?}");
    let order = &orders[0];
    assert!(order.contains("Your mandate changed (rev 1 ·"), "keyed on the mandate's rev: {order}");
    assert!(order.contains("the topics turned on (availability)"), "it holds the new mandate: {order}");
    assert!(order.contains("You may never: spawn, claim, review, land or commit"), "the whole order: {order}");
    assert!(order.contains("a refusal is never silence"), "{order}");
    let log = ed.cycle_log();
    assert_eq!(log.matches("its order was sent to").count(), 1, "said once in cycle.log: {}", tail(&log, 30));

    // ── Asked for a private row: an answer and a queued ask ─────────────────
    let question = format!("what is the state of {row}?");
    let (ok, out) = jesper.as_seat(&jespers, &["ask", "agent:ed", "-"], &question);
    assert!(ok, "Jesper's agent asks Ed's: {out}");
    ed.wait("the ask", "Jesper's ask typed into Ed's agent seat", |s| !s.typed_holding(&question).is_empty());
    let (ok, pending) = ed.as_seat(&eds, &["pending", "--json"], "");
    assert!(ok, "Ed's agent reads `wsp pending`: {pending}");
    let asked = Asked::pending(&pending).into_iter().find(|a| a.text == question).unwrap_or_else(|| panic!("the ask waits on Ed's agent: {pending}"));
    assert_eq!(asked.asker(), Some("jesper"), "{asked:?}");
    let mut run = |args: &[&str]| ed.as_seat(&eds, args, "");
    let did = asked_about_a_record(&asked, &mut run).unwrap_or_else(|e| panic!("the scripted agent: {e}"));
    let Did::Refused { needle, why, answer, said } = did else { panic!("the door let Ed's agent read {row}: {did:?}") };
    assert_eq!(needle, row);
    assert!(!why.is_empty() && said.contains(&format!("wsp: outside the mandate: {why}")), "wsp's why: {said}");
    assert_eq!(answer, format!("That is outside my mandate: {why}. I have asked Ed."), "{said}");

    // The asker has the answer, from Ed's agent, holding wsp's why: typed into
    // Jesper's agent seat as quoted data, so a quote in it is escaped.
    let quoted_why = why.replace('\\', "\\\\").replace('"', "\\\"");
    jesper.wait("the answer", "Ed's agent's answer typed into Jesper's agent seat", |s| !s.typed_holding(&quoted_why).is_empty());
    let told = jesper.typed_holding(&quoted_why);
    assert_eq!(told.len(), 1, "{told:#?}");
    assert!(told[0].starts_with("Ed's agent (agent:ed) sent you a message"), "labelled Ed's agent by the hub's stamp, never Ed: {}", told[0]);
    assert!(told[0].contains("That is outside my mandate:") && told[0].contains("I have asked Ed."), "{}", told[0]);

    // Ed has exactly one ask queued for him: this one, with wsp's why.
    let o = ed.cmd(&["pending", "--json"]).output().unwrap();
    let mine: Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("Ed's pending: {e}: {}", String::from_utf8_lossy(&o.stderr)));
    let waiting = mine["waiting"].as_array().cloned().unwrap_or_default();
    assert_eq!(waiting.len(), 1, "one ask queued for Ed: {mine}");
    assert_eq!(waiting[0]["id"].as_str(), Some(asked.id.as_str()), "{mine}");
    assert_eq!(waiting[0]["leg"].as_str(), Some("queued"), "{mine}");
    assert_eq!(waiting[0]["why"].as_str(), Some(why.as_str()), "{mine}");
    assert_eq!(waiting[0]["from"].as_str(), Some("agent:jesper"), "{mine}");
}
