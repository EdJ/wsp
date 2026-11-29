//! Spoke mode's sync worker as processes (wsp-464): a `wsp daemon` in a `--fake`
//! sandbox whose home holds a login, and a real hub run as an external program
//! (`wsp_spoke::testhub`: `WSP_HUB_BIN` or `WSP_HUB_IMAGE`; `wsp check` runs a
//! step with every `WSP_*` variable unset, so the row's check line names the
//! hub itself, `WSP_HUB_BIN=<a wsp-hub with msg.leg> WSP_HUB_REQUIRED=1 cargo
//! test --test hub_sync`, and case 3 needs a hub at wsp-hub 9da870b or later,
//! which takes `agent:` addresses). Between them a tap
//! that records every line both ways in the clear, so a frame is read as the
//! wire carried it, and that lets the hub be stopped and started again behind
//! one address.
//!
//! 1. A row added to a shared workspace reaches the hub as one object within
//!    two of the worker's turns; a private row never does: no object in the
//!    hub's store names it, and no frame carries its id.
//! 2. With the hub stopped, the worker says so in one line, keeps running, and
//!    syncs when the hub is back.
//! 3. Two spokes, jesper's and ed's, on one hub (wsp-985): a tell to
//!    `agent:ed` raised while ed's spoke is down is in ed's record once it is
//!    up, stamped `person:jesper` at leg `delivered`; a send with `as_agent`
//!    is stamped `agent:jesper`; a leg moved on ed's side is in jesper's
//!    record of what he sent within one turn, and, where jesper's spoke was
//!    down meanwhile, after its next turn.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde_json::Value;
use wsp_objects::{ObjectId, WorkspaceId};
use wsp_spoke::testhub::{Setup, Tap, TestHub};
use wsp_store_contract::{RowId, Subject};

const WSP: &str = env!("CARGO_BIN_EXE_wsp");
const MACHINE: &str = r#"{"cores": 8, "load": [1.5, 1.25, 1.0], "mem_free": 60, "swap": [512, 4096], "thermal": 100}"#;
/// The worker's turn here: half a second, not ten.
const TURN_MS: &str = "500";
const WORKSPACE: &str = "shared:mp";

// ──────────────────────────────── the rig ────────────────────────────────

/// `wsp` with none of this seat's own `WSP_*`, `COMPOUND_*` or `CLAUDE*`.
fn bare(env: &BTreeMap<String, String>, home: &Path) -> Command {
    let mut c = Command::new(WSP);
    for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("WSP_") || k.starts_with("COMPOUND_") || k.starts_with("CLAUDE")) {
        c.env_remove(k);
    }
    c.envs(env)
        .env("HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env("WSP_TEST_MACHINE", MACHINE)
        .env("TZ", "UTC")
        .env("WSP_HOST", "manager");
    c
}

/// A real hub (`wsp_spoke::testhub`), the tap in front of it (which records
/// every line both ways, and stays one address across a stop and a start),
/// and a fake sandbox whose home is logged in to it as `ann`, a member of `mp`.
struct Rig {
    dir: PathBuf,
    hub: TestHub,
    token: String,
    proxy: Tap,
    name: String,
    outer: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    home: PathBuf,
    daemon: Option<Child>,
}

impl Rig {
    /// `None` when no hub is named: the test is skipped.
    fn up(tag: &str) -> Option<Rig> {
        // The hub: root, the workspace, and ann in it with a token.
        let hub = TestHub::start(Setup::default())?;
        let token = hub.seed_members(&["mp"], &["ann"])["ann"].clone();
        let proxy = Tap::start(&hub);
        // Short: the fake backend's unix socket lives under it.
        let dir = std::env::temp_dir().join(format!("hs{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();

        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("hubsync{tag}");
        let out = bare(&outer, &home).args(["sandbox", "--fake", "--json", "--name", &name]).env("WSP_SANDBOX_TETHER", std::process::id().to_string()).output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let env: BTreeMap<String, String> = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        // The login, as `wsp login` writes it, under the sandbox's hub home (wsp-490).
        let hubs = std::path::PathBuf::from(&env["WSP_HUB_HOME"]).join(".config/wsp/hubs.json");
        std::fs::create_dir_all(hubs.parent().unwrap()).unwrap();
        let mut login = serde_json::json!({ "url": proxy.url(), "token": token, "user": "ann", "at": "2026-11-23T00:00:00Z" });
        if let Some(ca) = proxy.ca() {
            login["ca"] = serde_json::json!(ca.display().to_string());
        }
        std::fs::write(&hubs, login.to_string()).unwrap();
        std::fs::set_permissions(&hubs, std::fs::Permissions::from_mode(0o600)).unwrap();
        let rig = Rig { dir, hub, token, proxy, name, outer, env, home, daemon: None };
        rig.ok(&["init"]);
        rig.ok(&["project", "add", "alpha", "--name", "Alpha"]);
        Some(rig)
    }

    fn start_hub(&mut self) {
        self.hub.restart();
        self.proxy.point_at(Some(&self.hub));
    }

    fn stop_hub(&mut self) {
        self.proxy.point_at(None);
        self.hub.stop();
    }

    /// The hub's head for `row` in the workspace, if it has one, as ann reads it.
    fn hub_head(&self, row: &str) -> Option<ObjectId> {
        let refs = self.hub.client(&self.token).sync_heads(&WorkspaceId(WORKSPACE.into())).unwrap();
        refs.get(&Subject::Row(RowId(row.into()))).copied()
    }

    /// Every object file in the hub's store, as text.
    fn hub_objects(&self) -> Vec<String> {
        self.hub.data_files().into_iter().filter(|(p, _)| p.starts_with("objects")).map(|(_, b)| String::from_utf8_lossy(&b).into_owned()).collect()
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = bare(&self.env, &self.home);
        c.args(args);
        c
    }

    fn ok(&self, args: &[&str]) -> String {
        let o = self.cmd(args).output().unwrap();
        assert!(o.status.success(), "wsp {}: {}{}", args.join(" "), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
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

    fn daemon_alive(&mut self) -> bool {
        self.daemon.as_mut().is_some_and(|d| d.try_wait().unwrap().is_none())
    }

    fn daemon_out(&self) -> String {
        std::fs::read_to_string(self.dir.join("daemon.out")).unwrap_or_default()
    }

    fn threads(&self) -> Vec<String> {
        let pid = self.daemon.as_ref().expect("the daemon is up").id();
        let task = format!("/proc/{pid}/task");
        if !Path::new(&task).exists() {
            // No /proc (macOS): thread names cannot be read, so the worker is
            // known by what only it does, taking turns.
            return if self.turns() > 0 { vec!["hub-sync".to_string()] } else { Vec::new() };
        }
        std::fs::read_dir(task)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|t| std::fs::read_to_string(t.path().join("comm")).ok())
            .map(|n| n.trim().to_string())
            .collect()
    }

    /// The worker's `sync.json`.
    fn status(&self) -> Value {
        std::fs::read_to_string(self.state().join("hub/sync.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
    }

    fn turns(&self) -> u64 {
        self.status()["turns"].as_u64().unwrap_or(0)
    }

    /// The worker's lines in `cycle.log`.
    fn said(&self) -> Vec<String> {
        std::fs::read_to_string(self.state().join("cycle.log"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("hub-sync:"))
            .map(str::to_string)
            .collect()
    }

    fn wait(&mut self, what: &str, within: Duration, mut done: impl FnMut(&mut Rig) -> bool) {
        let end = Instant::now() + within;
        while !done(self) {
            assert!(
                Instant::now() < end,
                "{what} not within {within:?}; sync.json {}; said {:?}\ndaemon: {}",
                self.status(),
                self.said(),
                self.daemon_out()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Start the daemon and wait for the worker's first turn.
    fn daemon_turning(&mut self) {
        self.start_daemon();
        self.wait("the worker's first turn", Duration::from_secs(60), |r| r.turns() >= 1);
    }

    /// The id `id` names now: itself, or the hub's id it was renamed to.
    fn current_id(&self, id: &str) -> String {
        let out = self.ok(&["show", id, "--json"]);
        serde_json::from_str::<Value>(&out).ok().and_then(|v| v["id"].as_str().map(str::to_string)).unwrap_or_else(|| id.to_string())
    }

    /// Add a row titled `title`, in `ws` (`None` is the private workspace); its id.
    fn add(&self, title: &str, ws: Option<&str>) -> String {
        let mut args = vec!["add", title, "-p", "alpha"];
        if let Some(w) = ws {
            args.extend(["--workspace", w]);
        }
        self.ok(&args);
        let ls = self.ok(&["ls", "--json"]);
        let v: Value = serde_json::from_str(&ls).unwrap_or_else(|e| panic!("ls --json: {e}: {ls}"));
        let rows = v.as_array().cloned().or_else(|| v["rows"].as_array().cloned()).unwrap_or_default();
        rows.iter()
            .find(|r| r["title"].as_str() == Some(title))
            .and_then(|r| r["id"].as_str())
            .unwrap_or_else(|| panic!("{title} is not in ls --json: {ls}"))
            .to_string()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
        let _ = bare(&self.outer, &self.home).args(["sandbox", "rm", &self.name]).output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// ──────────────────────────────── the tests ────────────────────────────────

#[test]
fn a_shared_row_reaches_the_hub_as_one_object_within_two_turns_and_a_private_one_never_does() {
    let Some(mut rig) = Rig::up("a") else { return };
    rig.daemon_turning();
    assert!(rig.threads().iter().any(|t| t == "hub-sync"), "no hub-sync thread: {:?}", rig.threads());

    let private = rig.add("Kept at home", None);
    let shared = rig.add("Told to the team", Some(WORKSPACE));
    let from = rig.turns();
    rig.wait("the shared row on the hub", Duration::from_secs(30), |r| r.hub_head(&shared).is_some());
    let took = rig.turns() - from;
    assert!(took <= 2, "the shared row took {took} turns to reach the hub");

    // Two more turns: nothing else is sent.
    let now = rig.turns();
    rig.wait("two more turns", Duration::from_secs(30), |r| r.turns() >= now + 2);
    let objects = rig.hub_objects();
    assert_eq!(objects.len(), 1, "the hub holds one object: {objects:?}");
    assert!(objects[0].contains(&shared) && objects[0].contains("Told to the team"), "the object is the shared row: {}", objects[0]);
    let head = rig.hub_head(&shared).unwrap();
    assert_eq!(rig.hub.client(&rig.token).sync_get(vec![head]).unwrap().len(), 1, "the head is the object held");

    // The private row: in no object and in no frame.
    for o in &objects {
        assert!(!o.contains(&private) && !o.contains("Kept at home"), "an object on the hub names the private row: {o}");
    }
    let wire = rig.proxy.wire();
    assert!(wire.contains(&shared), "the frames were not recorded (no shared row in them)");
    assert!(!wire.contains(&private), "a frame carries the private row's id {private}");
    assert!(!wire.contains("Kept at home"), "a frame carries the private row's title");
    assert_eq!(rig.status()["link"], "up");
}

#[test]
fn with_the_hub_stopped_the_worker_says_so_once_keeps_running_and_syncs_when_it_is_back() {
    let Some(mut rig) = Rig::up("b") else { return };
    rig.daemon_turning();
    let first = rig.add("Before the outage", Some(WORKSPACE));
    rig.wait("the first row on the hub", Duration::from_secs(30), |r| r.hub_head(&first).is_some());

    rig.stop_hub();
    // Filed while the hub is away: a provisional local id, said so by `show`.
    let second = rig.add("During the outage", Some(WORKSPACE));
    assert!(rig.ok(&["show", &second]).contains("not yet published"), "a row filed during the outage is provisional");
    let from = rig.turns();
    // Several tries: the change, then 1 s and 2 s of backoff.
    rig.wait("three turns with the hub down", Duration::from_secs(30), |r| r.turns() >= from + 3);
    assert_eq!(rig.status()["link"], "down", "{}", rig.status());
    let down: Vec<String> = rig.said().into_iter().filter(|l| l.contains("unreachable")).collect();
    assert_eq!(down.len(), 1, "one line for the hub going away: {:?}", rig.said());
    assert!(rig.daemon_alive(), "the daemon ended: {}", rig.daemon_out());
    assert!(rig.threads().iter().any(|t| t == "hub-sync"), "the worker ended: {:?}", rig.threads());

    rig.start_hub();
    // At the reconnect it takes the hub's id (the old one still finds it),
    // and is pushed under that id.
    rig.wait("the second row on the hub", Duration::from_secs(60), |r| {
        let id = r.current_id(&second);
        id != second && r.hub_head(&id).is_some()
    });
    // The turn that moved the ref writes `sync.json` when it ends.
    rig.wait("the link up", Duration::from_secs(10), |r| r.status()["link"] == "up");
    let said = rig.said();
    assert_eq!(said.iter().filter(|l| l.contains("unreachable")).count(), 1, "still one line for it: {said:?}");
    assert_eq!(said.iter().filter(|l| l.contains("answers again")).count(), 1, "one line for its return: {said:?}");
}

// ──────────────────────────── two spokes, one hub (wsp-985) ────────────────────────────

/// One user's spoke: a fake sandbox whose hub home is logged in to `hub` as
/// `user`, and its daemon when it is up.
struct Side {
    dir: PathBuf,
    name: String,
    outer: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    home: PathBuf,
    daemon: Option<Child>,
}

impl Side {
    fn up(hub: &TestHub, tag: &str, user: &str, token: &str) -> Side {
        let dir = std::env::temp_dir().join(format!("hs{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("hubsync{tag}");
        let out = bare(&outer, &home).args(["sandbox", "--fake", "--json", "--name", &name]).env("WSP_SANDBOX_TETHER", std::process::id().to_string()).output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let env: BTreeMap<String, String> = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        hub.login(Path::new(&env["WSP_HUB_HOME"]), user, token);
        let side = Side { dir, name, outer, env, home, daemon: None };
        side.ok(&["init"]);
        side
    }

    fn ok(&self, args: &[&str]) -> String {
        let o = bare(&self.env, &self.home).args(args).output().unwrap();
        assert!(o.status.success(), "wsp {}: {}{}", args.join(" "), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    fn state(&self) -> PathBuf {
        PathBuf::from(&self.env["WSP_STATE"])
    }

    /// The turns the running daemon's worker has taken: none until its own
    /// `sync.json` (by its pid) is written.
    fn turns(&self) -> u64 {
        let v = std::fs::read_to_string(self.state().join("hub/sync.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let mine = self.daemon.as_ref().map(|d| u64::from(d.id()));
        match v {
            Some(v) if v["pid"].as_u64() == mine => v["turns"].as_u64().unwrap_or(0),
            _ => 0,
        }
    }

    /// The record this spoke keeps of message `id` in its box `file` (`inbox.json`, `sent.json`).
    fn record(&self, file: &str, id: &str) -> Value {
        std::fs::read_to_string(self.state().join("hub").join(file))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .map(|v| v[id].clone())
            .unwrap_or(Value::Null)
    }

    fn start(&mut self) {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let out = std::fs::File::create(self.dir.join("daemon.out")).unwrap();
        let err = out.try_clone().unwrap();
        let mut c = bare(&self.env, &self.home);
        c.arg("daemon").env("WSP_API_PORT", port.to_string()).env("WSP_HUB_SYNC_MS", TURN_MS).stdout(out).stderr(err);
        self.daemon = Some(c.spawn().unwrap());
    }

    fn stop(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
    }

    fn wait(&self, what: &str, within: Duration, done: impl Fn(&Side) -> bool) {
        let end = Instant::now() + within;
        while !done(self) {
            let log = std::fs::read_to_string(self.state().join("cycle.log")).unwrap_or_default();
            let said: Vec<&str> = log.lines().filter(|l| l.contains("hub-sync:")).collect();
            assert!(Instant::now() < end, "{what} not within {within:?}; said {said:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Side {
    fn drop(&mut self) {
        self.stop();
        let _ = bare(&self.outer, &self.home).args(["sandbox", "rm", &self.name]).output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn the_spoke_carries_its_users_messages_both_boxes_listed_on_reconnect_and_legs_followed() {
    use wsp_spoke::testhub::protocol::{Leg, MsgLeg};
    let Some(hub) = TestHub::start(Setup::default()) else { return };
    let tokens = hub.seed_members(&["mp"], &["jesper", "ed"]);
    let mut jesper = Side::up(&hub, "j", "jesper", &tokens["jesper"]);
    let mut ed = Side::up(&hub, "e", "ed", &tokens["ed"]);

    // Ed's spoke is down; jesper tells ed's agent from his shell.
    let out = jesper.ok(&["tell", "agent:ed", "lunch on friday?", "--json"]);
    let told: Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("tell --json: {e}: {out}"));
    let id = told["id"].as_str().unwrap_or_else(|| panic!("the hub's id: {told}")).to_string();
    assert_eq!(told["user"], "ed", "{told}");
    assert_eq!(jesper.record("sent.json", &id)["leg"], "delivered", "jesper keeps what he sent");

    // A send that speaks as the agent: what the spoke's msg.send carries.
    let mut as_agent = wsp_engine::addon::Outgoing::tell("agent:ed".into(), "person:jesper".into(), None, "from my agent".into(), None);
    as_agent.as_agent = true;
    let (agent_id, _) = hub.client(&tokens["jesper"]).msg_send(wsp_spoke::hub_sync::msg_send(as_agent)).unwrap();

    // Ed's spoke comes up: its first turn lists both boxes into its record.
    ed.start();
    ed.wait("ed's record of jesper's tell", Duration::from_secs(60), |e| !e.record("inbox.json", &id).is_null());
    let rec = ed.record("inbox.json", &id);
    assert_eq!((rec["by"].as_str(), rec["leg"].as_str()), (Some("person:jesper"), Some("delivered")), "{rec}");
    assert_eq!((rec["text"].as_str(), rec["from_user"].as_str(), rec["to"].as_str()), (Some("lunch on friday?"), Some("jesper"), Some("agent:ed")), "{rec}");
    ed.wait("ed's record of the agent's send", Duration::from_secs(30), |e| !e.record("inbox.json", &agent_id).is_null());
    assert_eq!(ed.record("inbox.json", &agent_id)["by"], "agent:jesper", "a send with as_agent is stamped agent:jesper");

    // Jesper's spoke is up; ed's side queues the message for ed: within one turn of jesper's it is in his record.
    jesper.start();
    jesper.wait("jesper's first turn", Duration::from_secs(60), |j| j.turns() >= 1);
    let ed_hub = || hub.client(&tokens["ed"]);
    ed_hub().msg_leg(MsgLeg { id: id.clone(), leg: Leg::Queued, as_agent: true, text: Some("needs ed".into()) }).unwrap();
    let from = jesper.turns();
    jesper.wait("the queued leg in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &id)["leg"] == "queued");
    let took = jesper.turns().saturating_sub(from);
    assert!(took <= 1, "the leg took {took} turns to reach jesper's record");
    jesper.wait("the agent's line on why", Duration::from_secs(30), |j| j.record("sent.json", &id)["why"] == "needs ed");

    // Jesper's spoke goes down; ed is shown it meanwhile; jesper's next turn has it.
    jesper.stop();
    ed_hub().msg_leg(MsgLeg { id: id.clone(), leg: Leg::Shown, as_agent: false, text: None }).unwrap();
    assert_eq!(jesper.record("sent.json", &id)["leg"], "queued", "nothing moves while jesper's spoke is down");
    jesper.start();
    jesper.wait("jesper's next turn", Duration::from_secs(60), |j| j.turns() >= 1);
    jesper.wait("the shown leg after jesper's next turn", Duration::from_secs(5), |j| j.record("sent.json", &id)["leg"] == "shown");
    // And ed's side follows its own move too: ed's record reads shown.
    ed.wait("ed's record at shown", Duration::from_secs(30), |e| e.record("inbox.json", &id)["leg"] == "shown");
    drop(hub);
}
