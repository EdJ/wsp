//! wsp-896, wsp-911: a shared row run as legs or as pieces holds its hub lease
//! while a leg or a piece runs.
//!
//! Neither seat claims a row, so without this a row worked in parts held no
//! hub lease: another user's spoke could take it, and `ls --json` drew it as
//! unheld. Each leg's or piece's spawn takes the row's lease into the spoke's
//! book; it goes back once the row reaches review or is blocked.
//!
//! One real `wsp-hub` over TLS (`wsp_spoke::testhub`: `WSP_HUB_BIN` or
//! `WSP_HUB_IMAGE`; with neither the test is skipped, as the other hub tests
//! are), `ed` and `jesper` members of `shared:core`, and two spokes, each a
//! `wsp sandbox --fake` logged in as its user with a fake manager and a `wsp
//! daemon` syncing. A bare repository is the shared git remote and each
//! spoke's project `alpha` a clone of it.
//!
//! The rig is copied from `tests/multiplayer_v1.rs` (wsp-587's, which this
//! file does not share) and cut to what this case needs: no proxy, no list.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use wsp_objects::WorkspaceId;
use wsp_spoke::testhub::{protocol, Setup, TestHub};
use wsp_store_contract::{RowId, Subject};

const WSP: &str = env!("CARGO_BIN_EXE_wsp");
const MACHINE: &str = r#"{"cores": 8, "load": [1.5, 1.25, 1.0], "mem_free": 60, "swap": [512, 4096], "thermal": 100}"#;
/// The sync worker's turn on both spokes.
const TURN_MS: &str = "300";
const SHARED: &str = "shared:core";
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

/// How a process ended, for an assert: its exit code, or the signal that killed it.
fn how_ended(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exited with status {code}"),
        (None, Some(sig)) => format!("killed by signal {sig}{}", if status.core_dumped() { " (core dumped)" } else { "" }),
        _ => format!("ended with {status:?}"),
    }
}

// ─────────────────────────────── the hub ───────────────────────────────

/// The hub over TLS, its users' tokens, the shared remote.
struct HubRig {
    tag: &'static str,
    dir: PathBuf,
    hub: TestHub,
    tokens: BTreeMap<String, String>,
    remote: PathBuf,
}

impl HubRig {
    /// `None` when no hub is named: the test is skipped. `tag` keeps one case's
    /// files and sandboxes apart from another's in the same process.
    fn up(tag: &'static str) -> Option<HubRig> {
        let hub = TestHub::start(Setup::default().tls())?;
        let core: &[&str] = &["core"];
        let tokens = hub.seed(&["core"], &[("ed", core), ("jesper", core)]);
        // Under /tmp: a fake's socket path must fit a sockaddr.
        let dir = PathBuf::from("/tmp").join(format!("hl{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let remote = dir.join("remote.git");
        git(&dir, &["init", "-q", "--bare", "-b", "master", remote.to_str().unwrap()]);
        let seed = dir.join("seed");
        git(&dir, &["clone", "-q", remote.to_str().unwrap(), seed.to_str().unwrap()]);
        std::fs::create_dir_all(seed.join("src")).unwrap();
        std::fs::write(seed.join("src/lib.rs"), "// alpha\n").unwrap();
        git(&seed, &["add", "."]);
        git(&seed, &["commit", "-q", "-m", "trunk"]);
        git(&seed, &["push", "-q", "origin", "master"]);
        Some(HubRig { tag, dir, hub, tokens, remote })
    }

    fn ca(&self) -> &Path {
        self.hub.ca().expect("a TLS hub")
    }

    fn row_head(&self, row: &str) -> bool {
        let heads = self.hub.client(&self.tokens["ed"]).sync_heads(&WorkspaceId(SHARED.into())).unwrap().heads;
        heads.contains_key(&Subject::Row(RowId(row.into())))
    }

    /// The user whose spoke holds `row`'s lease, as `wsp hub lease ls` reads
    /// the hub's state. A hub names a row's lease with the row quoted in it,
    /// or (one built before that) as `row:<id>`: both are read.
    fn holder(&self, row: &str) -> Option<String> {
        let (quoted, plain) = (format!("\"{row}\""), format!("row:{row}"));
        let lease = self.hub.state().leases.into_values().find(|l| l.name.0.contains(&quoted) || l.name.0 == plain)?;
        Some(match lease.holder {
            protocol::Principal::Person(u) => u.to_string(),
            other => format!("{other:?}"),
        })
    }

    fn leases(&self) -> String {
        format!("{:?}", self.hub.state().leases)
    }
}

impl Drop for HubRig {
    fn drop(&mut self) {
        if std::env::var_os("HLL_KEEP").is_none() {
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
    let mut c = wsp_testkit::command(WSP, home);
    c.envs(env)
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
    repo: PathBuf,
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
        let name = format!("hl{}{}{}", rig.tag, &who[..1], std::process::id());
        let out = bare(&outer, &home).args(["sandbox", "--fake", "--json", "--name", &name]).env("WSP_SANDBOX_TETHER", std::process::id().to_string()).output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let mut env: BTreeMap<String, String> = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        env.insert("WSP_PACK_BIN".into(), pack.display().to_string());
        // The login, as `wsp login` writes it, under the sandbox's hub home.
        let hubs = PathBuf::from(&env["WSP_HUB_HOME"]).join(".config/wsp/hubs.json");
        std::fs::create_dir_all(hubs.parent().unwrap()).unwrap();
        let login = serde_json::json!({
            "url": format!("tls://localhost:{}", rig.hub.addr().port()), "token": rig.tokens[who], "user": who,
            "at": "2026-11-23T00:00:00Z", "ca": rig.ca().display().to_string(),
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
        git(&dir, &["clone", "-q", rig.remote.to_str().unwrap(), repo.to_str().unwrap()]);
        let s = Spoke { user: who.into(), dir, name, outer, env, home, repo, manager: Some(manager), agents: Some(agents), daemon: None };
        s.ok(&["init"]);
        s.ok(&["project", "add", "alpha", "--name", "Alpha"]);
        s.ok(&["project", "set", "alpha", &format!("roots={}", s.repo.display())]);
        s
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = bare(&self.env, &self.home);
        c.args(args).current_dir(&self.dir);
        c
    }

    fn exec(&self, args: &[&str]) -> (std::process::ExitStatus, String) {
        let o = self.cmd(args).output().unwrap();
        (o.status, format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let (status, out) = self.exec(args);
        (status.success(), out)
    }

    /// Runs `wsp args`, and fails with its exit status or signal: a wsp that
    /// dies without a word (wsp-1159) must still say how it ended.
    fn ok(&self, args: &[&str]) -> String {
        let (status, out) = self.exec(args);
        assert!(status.success(), "{}: wsp {}: {}: {out}", self.user, args.join(" "), how_ended(status));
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
        let out = std::fs::File::create(self.dir.join("daemon.out")).unwrap();
        let err = out.try_clone().unwrap();
        let mut c = self.cmd(&["daemon"]);
        c.env("WSP_API_PORT", "0").env("WSP_HUB_SYNC_MS", TURN_MS).stdout(out).stderr(err);
        self.daemon = Some(c.spawn().unwrap());
    }

    fn turns(&self) -> u64 {
        std::fs::read_to_string(self.state().join("hub/sync.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["turns"].as_u64())
            .unwrap_or(0)
    }

    fn cycle_log(&self) -> String {
        std::fs::read_to_string(self.state().join("cycle.log")).unwrap_or_default()
    }

    fn book(&self) -> String {
        std::fs::read_to_string(self.state().join("hub/drive.json")).unwrap_or_default()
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

    /// `ls --json` on stdout alone. Not `--all`: on this case's spoke `ls
    /// --json --all` answered `[]` where `ls --json` listed the row.
    fn rows(&self) -> Vec<Value> {
        let o = self.cmd(&["ls", "--json"]).output().unwrap();
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(o.status.success(), "{}: ls --json: {out}{}", self.user, String::from_utf8_lossy(&o.stderr));
        let v: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("ls --json: {e}: {out}"));
        v.as_array().cloned().or_else(|| v["rows"].as_array().cloned()).unwrap_or_default()
    }

    fn row(&self, id: &str) -> Value {
        self.rows().into_iter().find(|r| r["id"].as_str() == Some(id)).unwrap_or(Value::Null)
    }

    fn ids(&self) -> BTreeSet<String> {
        self.rows().iter().filter_map(|r| r["id"].as_str().map(str::to_string)).collect()
    }

    fn show(&self, row: &str) -> String {
        self.run(&["show", row, "--log"]).1
    }

    fn claimed(&self, row: &str) -> bool {
        self.show(row).lines().any(|l| l.starts_with("claimed "))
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
        if std::env::var_os("HLL_KEEP").is_none() {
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

const LEGS: &str = "wsp-896 (a shared row run as legs on Ed's spoke holds his hub lease while a leg runs)";

/// Both spokes up and syncing.
fn two_spokes(rig: &HubRig, case: &str) -> (Spoke, Spoke) {
    let mut ed = Spoke::up(rig, "ed");
    let mut jesper = Spoke::up(rig, "jesper");
    ed.start_daemon();
    jesper.start_daemon();
    for s in [&ed, &jesper] {
        s.wait(case, "a first sync turn", |s| s.turns() >= 1);
    }
    (ed, jesper)
}

/// Ed's row titled `title`, published to `shared:core` and on the hub; its id.
fn shared_row(rig: &HubRig, ed: &Spoke, case: &str, title: &str) -> String {
    let out = ed.ok(&["add", title, "-p", "alpha"]);
    let private = out.split_whitespace().find(|w| w.starts_with("alpha-")).unwrap_or_else(|| panic!("{case}: add printed no id: {out}")).to_string();
    ed.ok(&["caption", &private, title]);
    let out = ed.ok(&["publish", &private, "--to", SHARED]);
    let row = out
        .lines()
        .find_map(|l| l.split_once(" -> ").filter(|(a, _)| a.trim() == private).map(|(_, b)| b.trim().to_string()))
        .unwrap_or_else(|| panic!("{case}: {private} not renumbered: {out}"));
    ed.wait(case, "the row on the hub", |_| rig.row_head(&row));
    row
}

/// While a seat of `row` runs on Ed's spoke: the hub records his lease, his
/// `ls --json` reads it held by him and his, and Jesper's spawn is refused.
fn held_by_ed(rig: &HubRig, ed: &Spoke, jesper: &Spoke, case: &str, row: &str, spawned: &str) {
    assert_eq!(
        rig.holder(row).as_deref(),
        Some("ed"),
        "{case}: the hub records Ed's lease on {row}\nspawn: {spawned}\nbook: {}\nhub leases: {}",
        ed.book(),
        rig.leases()
    );
    // `ls --json` writes the add-on's row facts as strings (`"mine": "true"`).
    let shown = ed.row(row);
    assert_eq!((shown["held_by"].as_str(), shown["mine"].as_str()), (Some("ed"), Some("true")), "{case}: Ed's ls --json reads {row} held by him: {shown}\nids: {:?}\nls: {:?}", ed.ids(), ed.run(&["ls"]));

    // Jesper's spoke sees the row, and its spawn is refused.
    jesper.wait(case, &format!("{row} on Jesper's spoke"), |s| s.ids().contains(row));
    let (ok, said) = jesper.run(&["spawn", row, "-p", "alpha", "--agent"]);
    assert!(!ok && said.contains("leased by ed"), "{case}: Jesper's spawn of {row} is refused naming Ed: {said}");
    assert!(!jesper.claimed(row), "{case}: Jesper holds no claim on {row}: {}", jesper.show(row));
    assert_eq!(rig.holder(row).as_deref(), Some("ed"), "{case}: {row} is still Ed's on the hub");
}

/// A commit of `name` in `dir`, if it is a tree.
fn commit_in(dir: &Path, name: &str) {
    if dir.is_dir() {
        std::fs::write(dir.join(name), format!("{name}\n")).unwrap();
        git(dir, &["add", name]);
        git(dir, &["commit", "-q", "-m", name]);
    }
}

/// Once `row` is at review, the lease is gone from the hub and `ls --json`.
fn given_back(rig: &HubRig, ed: &Spoke, case: &str, row: &str) {
    ed.wait(case, &format!("{row}'s lease gone from the hub"), |_| rig.holder(row).is_none());
    let shown = ed.row(row);
    assert!(shown["held_by"].as_str().is_none(), "{case}: Ed's ls --json reads {row} unheld once its parts ended: {shown}");
}

/// A shared row run as legs on Ed's spoke is leased to him on the hub while
/// its leg runs, though a leg's seat claims nothing; his `ls --json` reads it
/// held by him and his; Jesper's spoke sees the row and is refused it, naming
/// Ed; once the last leg ends by review the lease is gone from the hub and
/// from Ed's `ls --json`.
#[test]
fn a_row_run_as_legs_on_one_spoke_is_refused_to_the_other_while_a_leg_runs() {
    let Some(rig) = HubRig::up("l") else { return };
    let (ed, jesper) = two_spokes(&rig, LEGS);

    // Ed's row, with one leg staged on it.
    let row = shared_row(&rig, &ed, LEGS, "Legged row");
    let order = ed.dir.join("build.order");
    std::fs::write(&order, "Write legs.txt in the row's tree and review it.\n").unwrap();
    ed.ok(&["leg", "add", &row, "build", "--order", order.to_str().unwrap()]);
    assert_eq!(rig.holder(&row), None, "{LEGS}: nobody holds {row} before its leg starts");

    // The leg starts: its seat claims nothing, and the row is Ed's on the hub.
    let out = ed.ok(&["spawn", &row, "-p", "alpha", "--agent", "--leg", "build"]);
    assert!(!ed.claimed(&row), "{LEGS}: a leg's seat claims no row: {}", ed.show(&row));
    let legs: Value = serde_json::from_str(&ed.ok(&["leg", "show", &row, "--json"])).unwrap_or_else(|e| panic!("{LEGS}: leg show --json: {e}: {out}"));
    let seat = legs[0]["pane"]
        .as_str()
        .filter(|_| legs[0]["state"] == "running")
        .unwrap_or_else(|| panic!("{LEGS}: leg build is not running on a seat: {legs}\n{out}"))
        .to_string();
    held_by_ed(&rig, &ed, &jesper, LEGS, &row, &out);

    // The last leg ends by review: the lease goes back to the hub.
    commit_in(&ed.repo.join(".worktrees").join(&row), "legs.txt");
    let (ok, said) = ed.as_seat(&seat, &["review", &row, "Wrote legs.txt; nothing left."], "");
    assert!(ok, "{LEGS}: the leg's seat reviews {row}: {said}");
    given_back(&rig, &ed, LEGS, &row);
}

const PIECES: &str = "wsp-911 (a shared row run as pieces on Ed's spoke holds his hub lease while a piece runs)";

/// The same for pieces: a piece's seat claims nothing, the row is Ed's on the
/// hub while the piece runs and refused to Jesper, and still his after the
/// piece is done until the row reaches review, when the lease goes back.
#[test]
fn a_row_run_as_pieces_on_one_spoke_is_refused_to_the_other_while_a_piece_runs() {
    let Some(rig) = HubRig::up("p") else { return };
    let (ed, jesper) = two_spokes(&rig, PIECES);

    let row = shared_row(&rig, &ed, PIECES, "Pieced row");
    let overview = ed.dir.join("part.overview");
    std::fs::write(&overview, "Write pieces.txt in the row's tree.\n").unwrap();
    ed.ok(&["piece", "add", &row, "part", "--batch", "1", "--overview", overview.to_str().unwrap(), "--done-when", "pieces.txt is committed"]);
    assert_eq!(rig.holder(&row), None, "{PIECES}: nobody holds {row} before its piece starts");

    let out = ed.ok(&["spawn", &row, "-p", "alpha", "--agent", "--piece", "1"]);
    assert!(!ed.claimed(&row), "{PIECES}: a piece's seat claims no row: {}", ed.show(&row));
    let pieces: Value = serde_json::from_str(&ed.ok(&["show", &row, "--json"])).unwrap_or_else(|e| panic!("{PIECES}: show --json: {e}: {out}"));
    let seat = pieces["pieces"][0]["seat"]
        .as_str()
        .filter(|_| pieces["pieces"][0]["state"] == "running")
        .unwrap_or_else(|| panic!("{PIECES}: piece 1 is not running on a seat: {pieces}\n{out}"))
        .to_string();
    held_by_ed(&rig, &ed, &jesper, PIECES, &row, &out);

    // The piece ends; the run closes the batch and reviews the row, which is
    // what gives the lease back.
    commit_in(&ed.repo.join(".worktrees").join(&row), "pieces.txt");
    let (ok, said) = ed.as_seat(&seat, &["review", &row, "Wrote pieces.txt; nothing left."], "");
    assert!(ok, "{PIECES}: the piece's seat ends it: {said}");
    ed.wait(PIECES, &format!("{row} at review"), |s| s.row(&row)["status"] == "review");
    given_back(&rig, &ed, PIECES, &row);
}

const FAILED: &str = "wsp-1126 (a leg or piece seat that fails to open gives its row's hub lease back)";

/// Ed's spoke's seats directory, unwritable while `f` runs: compound cannot
/// mint a seat in it, so a spawn's `open` fails after the lease is taken.
fn seats_unwritable<T>(ed: &Spoke, f: impl FnOnce() -> T) -> T {
    let seats = ed.state().join(wsp_wire::place_compound::SEATS);
    std::fs::create_dir_all(&seats).unwrap();
    std::fs::set_permissions(&seats, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = f();
    std::fs::set_permissions(&seats, std::fs::Permissions::from_mode(0o755)).unwrap();
    out
}

/// After a part of `row` failed to open: the row is where a failed start
/// leaves it (`todo`, nothing running), and its lease is gone from the hub and
/// from Ed's book.
fn put_back(rig: &HubRig, ed: &Spoke, row: &str, part: &str, said: &str) {
    let shown = ed.row(row);
    assert_eq!(shown["status"].as_str(), Some("todo"), "{FAILED}: {row} is back at todo after its {part}'s seat failed to open: {shown}\nspawn: {said}\n{}", ed.show(row));
    ed.wait(FAILED, &format!("{row}'s lease gone from the hub after its {part} failed to open"), |_| rig.holder(row).is_none());
    assert!(!ed.book().contains(row), "{FAILED}: Ed's book holds no lease on {row}: {}", ed.book());
}

/// A leg's or a piece's spawn takes the row's hub lease before its seat
/// opens. When the open then fails, the leg or piece goes back to pending,
/// the row back to `todo` and the lease back to the hub, so the run can seat
/// it again: the next spawn opens and takes the lease anew.
#[test]
fn a_leg_or_piece_whose_seat_fails_to_open_gives_its_rows_lease_back() {
    let Some(rig) = HubRig::up("f") else { return };
    let mut ed = Spoke::up(&rig, "ed");
    ed.start_daemon();
    ed.wait(FAILED, "a first sync turn", |s| s.turns() >= 1);

    // A leg.
    let row = shared_row(&rig, &ed, FAILED, "Legged row whose seat fails");
    let order = ed.dir.join("build.order");
    std::fs::write(&order, "Write legs.txt in the row's tree and review it.\n").unwrap();
    ed.ok(&["leg", "add", &row, "build", "--order", order.to_str().unwrap()]);
    let (ok, said) = seats_unwritable(&ed, || ed.run(&["spawn", &row, "-p", "alpha", "--agent", "--leg", "build"]));
    assert!(!ok, "{FAILED}: the leg's spawn fails with no seat to open: {said}");
    let legs: Value = serde_json::from_str(&ed.ok(&["leg", "show", &row, "--json"])).unwrap();
    assert_eq!(legs[0]["state"], "pending", "{FAILED}: leg build is pending again: {legs}");
    put_back(&rig, &ed, &row, "leg", &said);
    let out = ed.ok(&["spawn", &row, "-p", "alpha", "--agent", "--leg", "build"]);
    assert_eq!(rig.holder(&row).as_deref(), Some("ed"), "{FAILED}: the leg seated again takes {row}'s lease: {out}\n{}", rig.leases());

    // A piece.
    let row = shared_row(&rig, &ed, FAILED, "Pieced row whose seat fails");
    let overview = ed.dir.join("part.overview");
    std::fs::write(&overview, "Write pieces.txt in the row's tree.\n").unwrap();
    ed.ok(&["piece", "add", &row, "part", "--batch", "1", "--overview", overview.to_str().unwrap(), "--done-when", "pieces.txt is committed"]);
    let (ok, said) = seats_unwritable(&ed, || ed.run(&["spawn", &row, "-p", "alpha", "--agent", "--piece", "1"]));
    assert!(!ok, "{FAILED}: the piece's spawn fails with no seat to open: {said}");
    let shown: Value = serde_json::from_str(&ed.ok(&["show", &row, "--json"])).unwrap();
    assert_eq!(shown["pieces"][0]["state"], "pending", "{FAILED}: piece 1 is pending again: {}", shown["pieces"]);
    put_back(&rig, &ed, &row, "piece", &said);
    let out = ed.ok(&["spawn", &row, "-p", "alpha", "--agent", "--piece", "1"]);
    assert_eq!(rig.holder(&row).as_deref(), Some("ed"), "{FAILED}: the piece seated again takes {row}'s lease: {out}\n{}", rig.leases());
}
