//! wsp-880: the second leg against a real hub. Ed's agent hands jesper's
//! questions to ed with `wsp ask queue`; they are in ed's Needs you, with
//! their sender and the agent's line, and in nobody else's; each is shown
//! only once ed reads it outside a seat (`wsp ask <id>`, `wsp ask shown`,
//! `wsp pending`), never by a seat's read; and ed's answer is his own,
//! `answered_by: person:ed`, which reaches jesper as a reply. Jesper's `wsp
//! ask <id>` reads delivered, queued, shown and answered, in turn.
//!
//! The harness is tests/pa_verbs.rs's: one real `wsp-hub`
//! (`wsp_spoke::testhub`: `WSP_HUB_BIN` or `WSP_HUB_IMAGE`; with neither the
//! test is skipped, and `WSP_HUB_REQUIRED=1` makes that a failure) and two
//! spokes, jesper's and ed's, each a `wsp sandbox --fake` logged in to it.
//! Ed's agent seat is a compound seat whose session is this test's process,
//! recorded as the agent seat while ed's daemon is down; `cpd-77` is another
//! seat on ed's wsp that is not the agent.

use std::collections::BTreeMap;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use wsp_spoke::testhub::{Setup, TestHub};

const WSP: &str = env!("CARGO_BIN_EXE_wsp");
const MACHINE: &str = r#"{"cores": 8, "load": [1.5, 1.25, 1.0], "mem_free": 60, "swap": [512, 4096], "thermal": 100}"#;
/// The worker's turn here: half a second, not ten.
const TURN_MS: &str = "500";
/// Ed's agent seat: a compound seat's id.
const AGENT_PANE: &str = "cpd-901";

/// `wsp` with none of this seat's own `WSP_*`, `COMPOUND_*` or `CLAUDE*`.
fn bare(env: &BTreeMap<String, String>, home: &Path) -> Command {
    let mut c = wsp_testkit::command(WSP, home);
    c.envs(env)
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
        let dir = std::env::temp_dir().join(format!("pah{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("pahand{tag}");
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

/// Another seat on ed's wsp: not the agent, and not ed.
const OTHER_PANE: &str = "cpd-77";

fn id_of(v: &Value) -> String {
    assert_eq!((v["leg"].as_str(), v["user"].as_str()), (Some("delivered"), Some("ed")), "{v}");
    v["id"].as_str().unwrap_or_else(|| panic!("the hub's id: {v}")).to_string()
}

/// Ed's Needs you, through `wsp yours --json`: the hub's messages handed to him, by id.
fn needs_you(side: &Side) -> BTreeMap<String, Value> {
    let y = side.json(&["yours", "--json"]);
    y["messages"].as_array().unwrap_or_else(|| panic!("messages: {y}")).iter().map(|m| (m["id"].as_str().unwrap().to_string(), m.clone())).collect()
}

#[test]
fn a_message_queued_for_the_person_is_handed_over_shown_once_read_and_answered_as_them() {
    let Some(hub) = TestHub::start(Setup::default()) else { return };
    let tokens = hub.seed(&["mp"], &[("jesper", &["mp"]), ("ed", &["mp"])]);
    let mut jesper = Side::up("j", Some((&hub, "jesper", &tokens["jesper"])));
    let mut ed = Side::up("e", Some((&hub, "ed", &tokens["ed"])));

    // ── jesper asks ed's agent three things; the first is delivered ──
    let release = id_of(&jesper.json(&["ask", "@ed", "may I take the release?", "--json"]));
    let lunch = id_of(&jesper.json(&["ask", "@ed", "lunch on friday?", "--json"]));
    let port = id_of(&jesper.json(&["ask", "@ed", "which port is the API on?", "--json"]));
    let at = jesper.ok(&["ask", &release]);
    assert!(at.contains("delivered to Ed's agent (agent:ed)"), "1. delivered: {at}");

    jesper.start();
    ed.start();
    for id in [&release, &lunch, &port] {
        ed.wait("ed's record of what jesper asked", Duration::from_secs(60), |e| !e.record("inbox.json", id).is_null());
    }
    ed.stop();
    ed.seat_the_agent();
    assert!(needs_you(&ed).is_empty(), "nothing is ed's before his agent hands it over");

    // ── Only the agent seat queues ──
    let why = ed.fail(&["ask", "queue", &release, "--why", "mine"]);
    assert!(why.contains("is the agent seat's") && why.contains("wsp whoami"), "{why}");
    let (ok, _, why) = ed.run_in(Some(OTHER_PANE), &["ask", "queue", &release]);
    assert!(!ok && why.contains("is the agent seat's"), "{why}");
    assert_eq!(ed.record("inbox.json", &release)["leg"], "delivered", "a refused queue moves nothing");

    let q = ed.json_in(Some(AGENT_PANE), &["ask", "queue", &release, "--why", "this is Ed's to decide", "--json"]);
    assert_eq!((q["leg"].as_str(), q["for"].as_str(), q["why"].as_str()), (Some("queued"), Some("person:ed"), Some("this is Ed's to decide")), "{q}");
    let said = ed.ok_in(Some(AGENT_PANE), &["ask", "queue", &lunch, "--why", "a date in Ed's calendar"]);
    assert_eq!(said.trim(), format!("⇢ {lunch} queued for Ed (person:ed): it is in Needs you on their wsp until they read it"));
    ed.ok_in(Some(AGENT_PANE), &["ask", "queue", &port, "--why", "only Ed knows"]);
    assert_eq!(ed.record("inbox.json", &release)["leg"], "queued");
    jesper.wait("the queued leg in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &release)["leg"] == "queued");
    jesper.wait("the agent's line in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &release)["why"] == "this is Ed's to decide");
    let at = jesper.ok(&["ask", &release]);
    assert!(at.contains("queued for Ed (person:ed), as Ed's agent (agent:ed) said: \"this is Ed's to decide\""), "2. queued: {at}");

    // ── In ed's Needs you, with its sender and the agent's line; in nobody else's ──
    let n = needs_you(&ed);
    assert_eq!(n.keys().collect::<Vec<_>>().len(), 3, "{n:?}");
    let e = &n[&release];
    let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
    assert_eq!(
        (s("for"), s("from"), s("sender"), s("why"), s("leg"), s("kind"), s("text")),
        ("person:ed".into(), "person:jesper".into(), "Jesper (person:jesper)".into(), "this is Ed's to decide".into(), "queued".into(), "ask".into(), "may I take the release?".into()),
        "{e}"
    );
    assert_eq!((s("reply"), s("shown")), (format!("wsp reply {release} -"), format!("wsp ask shown {release}")));
    assert_eq!(n[&lunch]["why"], "a date in Ed's calendar");
    let y = ed.ok(&["yours"]);
    assert!(
        y.contains(&format!("{release}  Jesper (person:jesper) asks \"may I take the release?\" · your agent: \"this is Ed's to decide\" · `wsp reply {release} -` answers it as you")),
        "{y}"
    );
    assert!(needs_you(&jesper).is_empty(), "jesper's Needs you holds none of it");
    assert!(ed.json_in(Some(AGENT_PANE), &["pending", "--json"])["waiting"].as_array().unwrap().is_empty(), "the agent's inbox is what is delivered to it");

    // ── A seat's read never makes it shown; Needs you itself is not a read ──
    // The agent seat's `ask shown` stops at its door (wsp-649), before the
    // verb; any other seat's stops in the verb.
    for (seat, refused) in [
        (AGENT_PANE, "outside the mandate: an agent may raise, answer, queue and withdraw its asks, and ask.shown has no line"),
        (OTHER_PANE, "a seat's read never makes it shown"),
    ] {
        ed.ok_in(Some(seat), &["pending"]);
        ed.ok_in(Some(seat), &["ask", &release]);
        let (ok, _, why) = ed.run_in(Some(seat), &["ask", "shown", &release]);
        assert!(!ok && why.contains(refused), "{seat}: {why}");
    }
    for id in [&release, &lunch, &port] {
        assert_eq!(ed.record("inbox.json", id)["leg"], "queued", "{id}: read by a seat, or listed in Needs you");
    }
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(jesper.record("sent.json", &release)["leg"], "queued", "nothing told the hub it was shown");

    // ── Ed reads each outside a seat: shown, once ──
    let at = ed.ok(&["ask", &release]);
    assert!(at.contains("ask from Jesper (person:jesper)") && at.contains("\"may I take the release?\""), "{at}");
    assert_eq!(ed.record("inbox.json", &release)["leg"], "shown", "`wsp ask <id>` by the person");
    jesper.wait("the shown leg in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &release)["leg"] == "shown");
    let at = jesper.ok(&["ask", &release]);
    assert!(at.contains("shown to Ed (person:ed)"), "3. shown: {at}");

    let s = ed.ok(&["ask", "shown", &lunch]);
    assert_eq!(s.trim(), format!("✓ {lunch} shown to Ed (person:ed)"));
    assert_eq!(ed.record("inbox.json", &lunch)["leg"], "shown", "`wsp ask shown`, as the app runs it");
    let again = ed.json(&["ask", "shown", &lunch, "--json"]);
    assert_eq!(again["leg"], "shown", "shown twice is shown: {again}");

    let p = ed.json(&["pending", "--json"]);
    assert_eq!(p["as"], "person:ed", "{p}");
    let waiting: Vec<&str> = p["waiting"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(waiting.len(), 3, "the person's pending lists what is queued and what is shown: {p}");
    assert_eq!(ed.record("inbox.json", &port)["leg"], "shown", "`wsp pending` by the person");
    assert!(needs_you(&ed).values().all(|m| m["leg"] == "shown"), "read, and still his to answer");

    // ── The answer is the person's: a seat that is not the agent may not give it ──
    let (ok, _, why) = ed.run_in(Some(OTHER_PANE), &["reply", &release, "yes"]);
    assert!(!ok && why.contains("would be answered as the person") && why.contains("--as-person"), "{why}");
    assert_eq!(ed.record("inbox.json", &release)["leg"], "shown", "a refused answer moves nothing");

    let r = ed.json(&["reply", &release, "yes, take it", "--json"]);
    assert_eq!((r["leg"].as_str(), r["answered_by"].as_str(), r["to"].as_str()), (Some("answered"), Some("person:ed"), Some("person:jesper")), "{r}");
    assert_eq!(ed.record("inbox.json", &release)["answered_by"], "person:ed");
    jesper.wait("the answer in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &release)["leg"] == "answered");
    jesper.wait("the answer's words at jesper", Duration::from_secs(30), |j| j.json(&["ask", &release, "--json"])["answer"] == "yes, take it");
    let at = jesper.json(&["ask", &release, "--json"]);
    assert_eq!((at["leg"].as_str(), at["answered_by"].as_str(), at["where"].as_str()), (Some("answered"), Some("person:ed"), Some("answered by Ed (person:ed)")), "4. answered: {at}");
    let at = jesper.ok(&["ask", &release]);
    assert!(at.contains("answered by Ed (person:ed)") && at.contains("↩ \"yes, take it\""), "{at}");

    // `wsp answer` on a hub id is the person's too; the agent seat's answer is the agent's.
    let a = ed.json(&["answer", &lunch, "friday works", "--json"]);
    assert_eq!(a["answered_by"], "person:ed", "{a}");
    let a = ed.json_in(Some(AGENT_PANE), &["reply", &port, "7488", "--json"]);
    assert_eq!(a["answered_by"], "agent:ed", "{a}");
    assert!(needs_you(&ed).is_empty(), "answered, it leaves Needs you");
    jesper.wait("every answer in jesper's record", Duration::from_secs(30), |j| j.record("sent.json", &port)["leg"] == "answered");
    assert_eq!(jesper.record("sent.json", &lunch)["answered_by"], "person:ed");
    jesper.stop();
    drop(hub);
}
