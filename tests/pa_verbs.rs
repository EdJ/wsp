//! wsp-877: the personal agents' verbs, driven as a person and an agent seat
//! would, against a real hub.
//!
//! One real `wsp-hub` (`wsp_spoke::testhub`: `WSP_HUB_BIN` or `WSP_HUB_IMAGE`;
//! with neither the test is skipped, and `WSP_HUB_REQUIRED=1` makes that a
//! failure; `wsp check` runs a step with every `WSP_*` variable unset, so the
//! row's check line names the hub itself, `WSP_HUB_BIN=<a wsp-hub with
//! msg.leg, msg.list and agent: addresses> WSP_HUB_REQUIRED=1 cargo test
//! --test pa_verbs`) and two spokes, jesper's and ed's,
//! each a `wsp sandbox --fake` logged in to it, as tests/hub_sync.rs and
//! tests/multiplayer_v1.rs build them. A third sandbox has no login. `zed` is a
//! user on the hub who shares no workspace with jesper.
//!
//! Ed's agent seat is a compound seat whose session is this test's process
//! and whose Claude Code said `idle` just now, recorded as the agent seat
//! (`agent_seat.json`) while ed's daemon is down (a daemon whose agent is not
//! enabled ends a recorded seat): a command run with `WSP_SEAT_ID` naming it
//! speaks as `agent:ed`, which is what the hub stamps.
//!
//! What it drives, each with its output asserted, `--json` included: `wsp
//! who`; `wsp tell @ed` with `--agent-only`; `wsp ask @ed` with `--by`, and
//! `--wait`; `wsp ask <id>` at each leg; `wsp pending` as the person, as the
//! agent seat, and as the sender; `wsp reply` as the person and as the agent;
//! `wsp answer` on a hub id; `wsp ask withdraw` while delivered and after
//! shown. And the refusals for `@name` with no login and `@name` the hub does
//! not route.

use std::collections::BTreeMap;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use wsp_spoke::testhub::protocol::{Leg, MsgLeg};
use wsp_spoke::testhub::{Setup, TestHub};

const WSP: &str = env!("CARGO_BIN_EXE_wsp");
const MACHINE: &str = r#"{"cores": 8, "load": [1.5, 1.25, 1.0], "mem_free": 60, "swap": [512, 4096], "thermal": 100}"#;
/// The worker's turn here: half a second, not ten.
const TURN_MS: &str = "500";
/// Ed's agent seat: a compound seat's id.
const AGENT_PANE: &str = "cpd-901";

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
        .env("NO_COLOR", "1")
        .env("WSP_HOST", "manager");
    c
}

/// One user's spoke: a fake sandbox whose hub home is logged in to the hub as
/// `user` (or not at all), and its daemon when it is up.
struct Side {
    dir: PathBuf,
    name: String,
    outer: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    home: PathBuf,
    daemon: Option<Child>,
}

impl Side {
    fn up(tag: &str, login: Option<(&TestHub, &str, &str)>) -> Side {
        let dir = std::env::temp_dir().join(format!("pav{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("paverbs{tag}");
        let out = bare(&outer, &home).args(["sandbox", "--fake", "--json", "--name", &name]).env("WSP_SANDBOX_TETHER", std::process::id().to_string()).output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let env: BTreeMap<String, String> = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        if let Some((hub, user, token)) = login {
            hub.login(Path::new(&env["WSP_HUB_HOME"]), user, token);
        }
        let side = Side { dir, name, outer, env, home, daemon: None };
        side.ok(&["init"]);
        side
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = bare(&self.env, &self.home);
        c.args(args).current_dir(&self.dir);
        c
    }

    fn run_in(&self, seat: Option<&str>, args: &[&str]) -> (bool, String, String) {
        let mut c = self.cmd(args);
        if let Some(s) = seat {
            c.env("WSP_SEAT_ID", s);
        }
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"").unwrap();
        let o = child.wait_with_output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    }

    fn ok(&self, args: &[&str]) -> String {
        self.ok_in(None, args)
    }

    fn ok_in(&self, seat: Option<&str>, args: &[&str]) -> String {
        let (ok, out, err) = self.run_in(seat, args);
        assert!(ok, "wsp {}: {out}{err}", args.join(" "));
        out
    }

    fn json(&self, args: &[&str]) -> Value {
        self.json_in(None, args)
    }

    fn json_in(&self, seat: Option<&str>, args: &[&str]) -> Value {
        let out = self.ok_in(seat, args);
        serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("wsp {}: {e}: {out}", args.join(" ")))
    }

    /// A refusal: the exit is not 0, and what it said on stderr.
    fn fail(&self, args: &[&str]) -> String {
        let (ok, out, err) = self.run_in(None, args);
        assert!(!ok, "wsp {} was expected to be refused: {out}{err}", args.join(" "));
        err
    }

    fn state(&self) -> PathBuf {
        PathBuf::from(&self.env["WSP_STATE"])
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
        let mut c = self.cmd(&["daemon"]);
        c.env("WSP_API_PORT", port.to_string()).env("WSP_HUB_SYNC_MS", TURN_MS).stdout(out).stderr(err);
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
            let said: Vec<&str> = log.lines().filter(|l| l.contains("hub")).collect();
            assert!(Instant::now() < end, "{what} not within {within:?}; said {said:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The agent seat: a compound seat whose session is this test's own
    /// process (so it runs) with a Claude Code in it that said `idle` just
    /// now, and the record that names it.
    fn seat_the_agent(&self) {
        let dir = self.state().join("compound-seats").join(AGENT_PANE);
        std::fs::create_dir_all(&dir).unwrap();
        let seat = serde_json::json!({ "pid": std::process::id(), "agent": { "kind": "claude" }, "started_at": "2026-01-01T00:00:00Z" });
        std::fs::write(dir.join("seat.json"), seat.to_string()).unwrap();
        self.say_idle();
        std::fs::write(self.state().join("agent_seat.json"), serde_json::json!({ "pane": AGENT_PANE, "since": "2026-11-29T00:00:00Z" }).to_string())
            .unwrap();
        let (_, out, err) = self.run_in(Some(AGENT_PANE), &["pending", "--json"]);
        assert!(out.contains("\"as\":\"agent:ed\""), "the agent seat does not speak as agent:ed: {out}{err}");
    }

    /// The agent seat's last hook, now: `idle` (a hook's word is vouched for a while).
    fn say_idle(&self) {
        let dir = self.state().join("compound-seats").join(AGENT_PANE);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let (days, secs) = (now.div_euclid(86_400), now.rem_euclid(86_400));
        let (y, m, d) = civil(days);
        let at = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs % 3600 / 60, secs % 60);
        std::fs::write(dir.join("said.json"), serde_json::json!({ "state": "idle", "at": at }).to_string()).unwrap();
    }
}

/// The civil date of a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

impl Drop for Side {
    fn drop(&mut self) {
        self.stop();
        let _ = bare(&self.outer, &self.home).args(["sandbox", "rm", &self.name]).output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The hub's id a `--json` send printed, with its leg asserted `delivered`.
fn sent_id(v: &Value) -> String {
    assert_eq!((v["leg"].as_str(), v["via"].as_str(), v["user"].as_str()), (Some("delivered"), Some("hub"), Some("ed")), "{v}");
    v["id"].as_str().unwrap_or_else(|| panic!("the hub's id: {v}")).to_string()
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array().unwrap_or_else(|| panic!("a list: {list}")).iter().map(|m| m["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn the_personal_agents_verbs_against_a_real_hub() {
    let Some(hub) = TestHub::start(Setup::default()) else { return };
    let tokens = hub.seed(&["mp", "elsewhere"], &[("jesper", &["mp"]), ("ed", &["mp"]), ("zed", &["elsewhere"])]);
    let mut jesper = Side::up("j", Some((&hub, "jesper", &tokens["jesper"])));
    let mut ed = Side::up("e", Some((&hub, "ed", &tokens["ed"])));
    let lone = Side::up("n", None);

    // ── Refusals: no login, and a name the hub does not route ──
    let why = lone.fail(&["tell", "@ed", "hi"]);
    assert!(why.contains("`@ed`") && why.contains("needs a login") && why.contains("wsp login"), "{why}");
    let why = lone.fail(&["ask", "@ed", "lunch?"]);
    assert!(why.contains("needs a login") && why.contains("wsp login"), "{why}");
    let why = jesper.fail(&["tell", "@zed", "hi"]);
    assert!(why.contains("`@zed` is another user's, and the hub did not take it"), "{why}");
    let why = jesper.fail(&["ask", "@zed", "lunch?"]);
    assert!(why.contains("the hub did not take it"), "{why}");
    assert!(jesper.json(&["pending", "--json"])["sent"].as_array().unwrap().is_empty(), "nothing refused is kept as sent");
    let why = jesper.fail(&["tell", "@ed", "hi", "--urgent", "--agent-only"]);
    assert!(why.contains("give one"), "{why}");

    // ── who ──
    let who = jesper.ok(&["who"]);
    assert!(who.contains("Ed's agent (agent:ed)  @ed · shares mp"), "{who}");
    assert!(!who.contains("zed"), "zed shares nothing with jesper: {who}");
    let who = jesper.json(&["who", "--json"]);
    let ed_row = who["people"].as_array().unwrap().iter().find(|p| p["user"] == "ed").unwrap_or_else(|| panic!("ed: {who}")).clone();
    assert_eq!((ed_row["name"].as_str(), ed_row["address"].as_str(), ed_row["agent"].as_str()), (Some("Ed's agent (agent:ed)"), Some("@ed"), Some("agent:ed")));
    assert_eq!(ed_row["workspaces"], serde_json::json!(["shared:mp"]));
    assert!(who["people"].as_array().unwrap().iter().all(|p| p["user"] != "zed"), "{who}");
    let lone_who = lone.fail(&["who"]);
    assert!(lone_who.contains("not logged in to a hub"), "{lone_who}");

    // ── tell and ask @ed, from jesper's shell, with ed's machine down ──
    let told = jesper.ok(&["tell", "@ed", "the API moved to port 7488", "--agent-only"]);
    assert!(told.contains("→ agent:ed · through the hub to ed · ") && told.contains(" · leg delivered · for the agent only"), "{told}");
    let tell_id = told.trim().split(" · ").nth(2).unwrap().to_string();
    let rec = jesper.record("sent.json", &tell_id);
    assert_eq!((rec["kind"].as_str(), rec["deliver"].as_str(), rec["leg"].as_str()), (Some("tell"), Some("agent_only"), Some("delivered")), "{rec}");

    let lunch = jesper.json(&["ask", "@ed", "lunch on friday?", "--by", "+2h", "--json"]);
    let lunch_id = sent_id(&lunch);
    assert_eq!((lunch["kind"].as_str(), lunch["target"].as_str()), (Some("ask"), Some("agent:ed")), "{lunch}");
    assert!(lunch["deliver"]["by"].as_u64().is_some(), "--by is stored as a moment: {lunch}");

    let asked = jesper.ok(&["ask", "@ed", "may I take the release?"]);
    assert!(asked.starts_with("? ") && asked.contains("asked of Ed's agent (agent:ed) · through the hub · leg delivered"), "{asked}");
    let release_id = asked.split_whitespace().nth(1).unwrap().to_string();
    let port_id = sent_id(&jesper.json(&["ask", "agent:ed", "which port is the API on?", "--json"]));

    // Where each is, from the record: delivered to ed's agent.
    let at = jesper.ok(&["ask", &release_id]);
    assert!(at.starts_with(&format!("{release_id} · ask to Ed's agent (agent:ed) · delivered to Ed's agent (agent:ed)")), "{at}");
    assert!(at.contains("\"may I take the release?\"") && at.contains(&format!("`wsp ask withdraw {release_id}`")), "{at}");
    let at = jesper.json(&["ask", &lunch_id, "--json"]);
    assert_eq!((at["box"].as_str(), at["leg"].as_str(), at["where"].as_str()), (Some("sent"), Some("delivered"), Some("delivered to Ed's agent (agent:ed)")), "{at}");

    // What jesper sent and nobody answered, with its leg.
    let p = jesper.json(&["pending", "--json"]);
    assert_eq!(p["as"], "person:jesper", "{p}");
    assert!(p["waiting"].as_array().unwrap().is_empty(), "{p}");
    assert_eq!(ids(&p["sent"]), vec![tell_id.clone(), lunch_id.clone(), release_id.clone(), port_id.clone()], "{p}");
    assert!(p["sent"].as_array().unwrap().iter().all(|m| m["leg"] == "delivered"), "{p}");
    let p = jesper.ok(&["pending"]);
    assert!(p.contains("sent by person:jesper, not answered (4)") && p.contains("ask · delivered to Ed's agent (agent:ed) · \"lunch on friday?\""), "{p}");

    // Withdrawn while delivered.
    let gone = jesper.ok(&["ask", "withdraw", &tell_id]);
    assert_eq!(gone.trim(), format!("↶ {tell_id} withdrawn: it is no longer handed to Ed (person:ed)"));
    assert_eq!(jesper.record("sent.json", &tell_id)["leg"], "withdrawn");
    assert!(!ids(&jesper.json(&["pending", "--json"])["sent"]).contains(&tell_id), "a withdrawn message waits on nobody");

    // ── Ed's machine comes up: its record of each; ed's agent queues the release for ed ──
    jesper.start();
    ed.start();
    for id in [&lunch_id, &release_id, &port_id] {
        ed.wait("ed's record of what jesper sent", Duration::from_secs(60), |e| !e.record("inbox.json", id).is_null());
    }
    let ed_hub = || hub.client(&tokens["ed"]);
    ed_hub().msg_leg(MsgLeg { id: release_id.clone(), leg: Leg::Queued, as_agent: true, text: Some("this is Ed's to decide".into()) }).unwrap();
    ed.wait("the queued leg in ed's record", Duration::from_secs(30), |e| e.record("inbox.json", &release_id)["leg"] == "queued");
    jesper.wait("the queued leg in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &release_id)["leg"] == "queued");
    jesper.wait("the agent's line on why in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &release_id)["why"] == "this is Ed's to decide");
    ed.stop();
    let at = jesper.ok(&["ask", &release_id]);
    assert!(at.contains("queued for Ed (person:ed), as Ed's agent (agent:ed) said: \"this is Ed's to decide\""), "{at}");

    // Ed, the person, at a shell: what is queued for him.
    let p = ed.json(&["pending", "--json"]);
    assert_eq!(p["as"], "person:ed", "{p}");
    assert_eq!(ids(&p["waiting"]), vec![release_id.clone()], "{p}");
    let w = &p["waiting"][0];
    assert_eq!((w["sender"].as_str(), w["from"].as_str(), w["leg"].as_str(), w["why"].as_str()), (Some("Jesper (person:jesper)"), Some("person:jesper"), Some("queued"), Some("this is Ed's to decide")), "{w}");
    let p = ed.ok(&["pending"]);
    assert!(p.contains("waiting on person:ed (1)") && p.contains(&format!("{release_id}  ask from Jesper (person:jesper) · queued: \"this is Ed's to decide\"")), "{p}");
    assert!(p.contains(&format!("`wsp reply {release_id} -` answers it")), "{p}");

    // Ed's agent seat: its inbox, what is at delivered.
    ed.seat_the_agent();
    let p = ed.json_in(Some(AGENT_PANE), &["pending", "--json"]);
    assert_eq!(p["as"], "agent:ed", "{p}");
    assert_eq!(ids(&p["waiting"]), vec![lunch_id.clone(), port_id.clone()], "{p}");
    assert!(p["waiting"].as_array().unwrap().iter().all(|m| m["leg"] == "delivered" && m["sender"] == "Jesper (person:jesper)"), "{p}");
    let at = ed.ok(&["ask", &lunch_id]);
    assert!(at.starts_with(&format!("{lunch_id} · ask from Jesper (person:jesper) · delivered to Ed's agent (agent:ed)")), "{at}");

    // ── Shown to ed (his `wsp pending` above read it: wsp-880): withdrawing it now is the hub's refusal, as it stands ──
    assert_eq!(ed.record("inbox.json", &release_id)["leg"], "shown", "the person's read is shown");
    jesper.wait("the shown leg in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &release_id)["leg"] == "shown");
    let why = jesper.fail(&["ask", "withdraw", &release_id]);
    assert!(why.starts_with(&format!("wsp: {release_id} is not withdrawn: ")), "{why}");
    assert_eq!(jesper.record("sent.json", &release_id)["leg"], "shown", "a refused withdraw moves nothing");
    let at = jesper.ok(&["ask", &release_id]);
    assert!(at.contains("shown to Ed (person:ed)"), "{at}");

    // ── Ed answers the release, as himself ──
    let r = ed.ok(&["reply", &release_id, "yes, take it"]);
    assert_eq!(r.trim(), format!("↩ {release_id} answered, as Ed (person:ed) · it goes back to Jesper (person:jesper)"));
    assert_eq!(ed.record("inbox.json", &release_id)["answered_by"], "person:ed");
    jesper.wait("the answer in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &release_id)["leg"] == "answered");
    // The words come back as a message for jesper's person, which his spoke keeps.
    jesper.wait("the answer's words in jesper's inbox", Duration::from_secs(30), |j| {
        j.json(&["ask", &release_id, "--json"])["answer"] == "yes, take it"
    });
    let at = jesper.json(&["ask", &release_id, "--json"]);
    assert_eq!((at["where"].as_str(), at["answered_by"].as_str()), (Some("answered by Ed (person:ed)"), Some("person:ed")), "{at}");
    let at = jesper.ok(&["ask", &release_id]);
    assert!(at.contains("answered by Ed (person:ed)") && at.contains("↩ \"yes, take it\""), "{at}");

    // ── `wsp answer` on a hub id does what reply does: from the agent's seat, it is the agent's ──
    let a = ed.json_in(Some(AGENT_PANE), &["answer", &port_id, "7488", "--json"]);
    assert_eq!((a["leg"].as_str(), a["answered_by"].as_str(), a["to"].as_str()), (Some("answered"), Some("agent:ed"), Some("person:jesper")), "{a}");

    // ── jesper waits on lunch; ed's agent answers it from its seat ──
    let mut waiter = jesper.cmd(&["ask", &lunch_id, "--wait", "--timeout", "90", "--json"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let r = ed.ok_in(Some(AGENT_PANE), &["reply", &lunch_id, "friday works"]);
    assert_eq!(r.trim(), format!("↩ {lunch_id} answered, as Ed's agent (agent:ed) · it goes back to Jesper (person:jesper)"));
    let end = Instant::now() + Duration::from_secs(100);
    while waiter.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "the wait did not end");
        std::thread::sleep(Duration::from_millis(100));
    }
    let o = waiter.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}{}", String::from_utf8_lossy(&o.stderr));
    let w: Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("{e}: {out}"));
    assert_eq!((w["outcome"].as_str(), w["answered_by"].as_str(), w["by"].as_str()), (Some("answered"), Some("agent:ed"), Some("Ed's agent (agent:ed)")), "{w}");
    assert_eq!(w["answer"], "friday works", "the words come back with the answer: {w}");

    // ── Nothing jesper sent waits on an answer now; nothing waits on ed's agent ──
    jesper.wait("every answer in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &port_id)["leg"] == "answered");
    let p = jesper.json(&["pending", "--json"]);
    assert!(p["sent"].as_array().unwrap().is_empty(), "{p}");
    let p = jesper.ok(&["pending"]);
    assert!(p.contains("nothing waits on person:jesper, and nothing person:jesper sent through the hub waits on an answer"), "{p}");
    assert!(ed.json_in(Some(AGENT_PANE), &["pending", "--json"])["waiting"].as_array().unwrap().is_empty());

    // ── A reply names a hub message that came here; anything else is refused ──
    let why = ed.fail(&["reply", "nothing-like-it", "hi"]);
    assert!(why.contains("no message `nothing-like-it` came here through the hub"), "{why}");
    let why = jesper.fail(&["ask", "withdraw", "nothing-like-it"]);
    assert!(why.contains("was sent from here through the hub"), "{why}");
    jesper.stop();
    drop(hub);
}
