//! wsp-651: `wsp agent said` on a person's own wsp, against a real hub.
//!
//! The harness is tests/pa_verbs.rs's: a real `wsp-hub` and two `wsp sandbox
//! --fake` spokes, jesper's and ed's (skipped with no `WSP_HUB_BIN`, a failure
//! under `WSP_HUB_REQUIRED=1`). Jesper's agent seat, recorded while his daemon
//! is down, tells ed, answers an ask from ed, queues another for jesper and is
//! refused `wsp add` by its door.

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
/// Jesper's agent seat: a compound seat's id.
const AGENT_PANE: &str = "cpd-902";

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
        let dir = std::env::temp_dir().join(format!("pas{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("pasaid{tag}");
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
        assert!(out.contains("\"as\":\"agent:jesper\""), "the agent seat does not speak as agent:jesper: {out}{err}");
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

#[test]
fn agent_said_lists_what_the_agent_did_and_only_on_its_persons_wsp() {
    let Some(hub) = TestHub::start(Setup::default()) else { return };
    let tokens = hub.seed(&["mp"], &[("jesper", &["mp"]), ("ed", &["mp"])]);
    let mut jesper = Side::up("j", Some((&hub, "jesper", &tokens["jesper"])));
    let mut ed = Side::up("e", Some((&hub, "ed", &tokens["ed"])));
    assert_eq!(jesper.json(&["agent", "said", "--json"]), serde_json::json!([]));

    let id_of = |v: &Value| v["id"].as_str().unwrap_or_else(|| panic!("the hub's id: {v}")).to_string();
    let answer_me = id_of(&ed.json(&["ask", "agent:jesper", "is friday free?", "--json"]));
    let queue_me = id_of(&ed.json(&["ask", "agent:jesper", "will you lead the release?", "--json"]));
    jesper.start();
    for id in [&answer_me, &queue_me] {
        jesper.wait("jesper's record of what ed asked", Duration::from_secs(60), |j| !j.record("inbox.json", id).is_null());
    }
    jesper.stop();

    jesper.seat_the_agent();
    let seat = Some(AGENT_PANE);
    let told = id_of(&jesper.json_in(seat, &["tell", "@ed", "friday is taken", "--json"]));
    jesper.say_idle();
    jesper.ok_in(seat, &["reply", &answer_me, "no, friday is full"]);
    jesper.ok_in(seat, &["ask", "queue", &queue_me, "--why", "leading it is Jesper's call"]);
    let (ok, out, err) = jesper.run_in(seat, &["add", "a row of the agent's"]);
    assert!(!ok, "the door let the agent add a row: {out}{err}");

    let said = jesper.json(&["agent", "said", "--json"]);
    let all = said.as_array().unwrap();
    let one = |kind: &str| {
        let hits: Vec<&Value> = all.iter().filter(|l| l["kind"] == kind).collect();
        assert_eq!(hits.len(), 1, "one `{kind}`: {said}");
        hits[0]
    };
    assert_eq!(all.len(), 4, "{said}");
    assert_eq!((one("told")["id"].as_str(), one("told")["to"].as_str()), (Some(told.as_str()), Some("Ed's agent (agent:ed)")), "{said}");
    assert_eq!((one("answered")["id"].as_str(), one("answered")["to"].as_str()), (Some(answer_me.as_str()), Some("Ed (person:ed)")), "{said}");
    assert_eq!(
        (one("queued")["id"].as_str(), one("queued")["why"].as_str()),
        (Some(queue_me.as_str()), Some("leading it is Jesper's call")),
        "{said}"
    );
    let refused = one("refused");
    assert!(refused["id"].as_str().is_some_and(|i| !i.is_empty()) && refused["text"] == "`wsp add`", "{said}");
    assert!(refused["why"].as_str().is_some_and(|w| !w.is_empty()), "{said}");
    let text = jesper.ok(&["agent", "said"]);
    assert!(text.contains(&told) && text.contains(&queue_me) && text.contains("refused"), "{text}");

    // Ed's wsp holds copies of what jesper's agent sent him, and none is his agent's.
    ed.start();
    ed.wait("ed's record of the tell", Duration::from_secs(60), |e| !e.record("inbox.json", &told).is_null());
    ed.stop();
    assert_eq!(ed.json(&["agent", "said", "--json"]), serde_json::json!([]));
    drop(hub);
}
