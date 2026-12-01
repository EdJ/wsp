//! wsp-651: what a person's agent said for them is corrected visibly, against
//! a real hub. The harness is tests/pa_verbs.rs's: one `wsp-hub`
//! (`WSP_HUB_BIN` or `WSP_HUB_IMAGE`; with neither the test is skipped, and
//! `WSP_HUB_REQUIRED=1` makes that a failure) and two `wsp sandbox --fake`
//! spokes, jesper's and ed's. Jesper's agent seat is a compound seat recorded
//! in `agent_seat.json`; a command run with `WSP_SEAT_ID` naming it speaks as
//! `agent:jesper`.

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
/// The agent seat: a compound seat's id.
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
        let dir = std::env::temp_dir().join(format!("paa{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("paacc{tag}");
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
    fn seat_the_agent(&self, user: &str) {
        let dir = self.state().join("compound-seats").join(AGENT_PANE);
        std::fs::create_dir_all(&dir).unwrap();
        let seat = serde_json::json!({ "pid": std::process::id(), "agent": { "kind": "claude" }, "started_at": "2026-01-01T00:00:00Z" });
        std::fs::write(dir.join("seat.json"), seat.to_string()).unwrap();
        self.say_idle();
        std::fs::write(self.state().join("agent_seat.json"), serde_json::json!({ "pane": AGENT_PANE, "since": "2026-11-29T00:00:00Z" }).to_string())
            .unwrap();
        let (_, out, err) = self.run_in(Some(AGENT_PANE), &["pending", "--json"]);
        assert!(out.contains(&format!("\"as\":\"agent:{user}\"")), "the agent seat does not speak as agent:{user}: {out}{err}");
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
fn a_correction_shows_on_both_ends_with_the_first_text_kept() {
    let Some(hub) = TestHub::start(Setup::default()) else { return };
    let tokens = hub.seed(&["mp"], &[("jesper", &["mp"]), ("ed", &["mp"])]);
    let jesper = Side::up("j", Some((&hub, "jesper", &tokens["jesper"])));
    let mut ed = Side::up("e", Some((&hub, "ed", &tokens["ed"])));
    jesper.seat_the_agent("jesper");

    // ── Jesper's agent tells @ed, then corrects it ──
    jesper.say_idle();
    let told = jesper.json_in(Some(AGENT_PANE), &["tell", "@ed", "the API is on port 7488", "--json"]);
    let first = told["id"].as_str().unwrap_or_else(|| panic!("{told}")).to_string();
    assert_eq!(told["as_agent"], true, "{told}");
    jesper.say_idle();
    let fixed = jesper.json_in(Some(AGENT_PANE), &["ask", "correct", &first, "it is on port 7489", "--json"]);
    let fix = fixed["id"].as_str().unwrap_or_else(|| panic!("{fixed}")).to_string();
    assert_eq!((fixed["corrects"].as_str(), fixed["target"].as_str(), fixed["as_agent"].as_bool()), (Some(first.as_str()), Some("agent:ed"), Some(true)), "{fixed}");
    // Ed's machine comes up and lists both. Jesper's stays down: a daemon
    // whose agent is not enabled would end the seat recorded here.
    ed.start();
    ed.wait("ed's record of the correction", Duration::from_secs(60), |e| e.record("inbox.json", &fix)["corrects"] == first.as_str());

    // ── Both ends: the first text, and the correction beside it ──
    let line = format!("  ✎ corrected by Jesper's agent (agent:jesper) ({fix}): \"it is on port 7489\"");
    for side in [&jesper, &ed] {
        let at = side.ok(&["ask", &first]);
        assert!(at.contains("\"the API is on port 7488\"") && at.contains(&line), "{at}");
        let at = side.json(&["ask", &first, "--json"]);
        assert_eq!(at["text"], "the API is on port 7488", "{at}");
        let c = &at["corrections"];
        assert_eq!(
            (c.as_array().map(Vec::len), c[0]["id"].as_str(), c[0]["by"].as_str(), c[0]["text"].as_str()),
            (Some(1), Some(fix.as_str()), Some("Jesper's agent (agent:jesper)"), Some("it is on port 7489")),
            "{at}"
        );
        let at = side.ok(&["ask", &fix]);
        assert!(at.contains(&format!("  corrects {first}")), "{at}");
        assert_eq!(side.json(&["ask", &fix, "--json"])["corrects"], first.as_str());
    }

    // ── Ed, who it was sent to, may not correct it: the hub's why, as it stands ──
    let why = ed.fail(&["ask", "correct", &first, "it is on port 1"]);
    assert!(why.starts_with(&format!("wsp: {first} is not corrected: ")), "{why}");
    assert!(!why.contains("another user's"), "{why}");
    println!("the hub's why: {why}");
    assert_eq!(ed.json(&["ask", &first, "--json"])["corrections"].as_array().map(Vec::len), Some(1));

    ed.stop();
    drop(hub);
}

#[test]
fn a_withdraw_shows_to_the_recipient_and_a_downgrade_to_the_sender() {
    let Some(hub) = TestHub::start(Setup::default()) else { return };
    let tokens = hub.seed(&["mp"], &[("jesper", &["mp"]), ("ed", &["mp"])]);
    let mut jesper = Side::up("wj", Some((&hub, "jesper", &tokens["jesper"])));
    let mut ed = Side::up("we", Some((&hub, "ed", &tokens["ed"])));
    jesper.seat_the_agent("jesper");
    ed.seat_the_agent("ed");

    // ── Jesper's agent tells @ed, and sends one marked urgent that Ed's mandate does not list ──
    jesper.say_idle();
    let told = jesper.json_in(Some(AGENT_PANE), &["tell", "@ed", "the API is on port 7488", "--json"]);
    let first = told["id"].as_str().unwrap_or_else(|| panic!("{told}")).to_string();
    jesper.say_idle();
    let urgent = jesper.json_in(Some(AGENT_PANE), &["tell", "@ed", "the build is on fire", "--urgent", "--json"]);
    let hot = urgent["id"].as_str().unwrap_or_else(|| panic!("{urgent}")).to_string();

    // ── Ed's agent queues the first for Ed ──
    ed.start();
    ed.wait("ed's record of both", Duration::from_secs(60), |e| {
        e.record("inbox.json", &first)["text"].is_string() && e.record("inbox.json", &hot)["urgent"]["noted"] == true
    });
    // A daemon whose agent is not enabled ends the seat recorded here: seat it again.
    ed.seat_the_agent("ed");
    ed.ok_in(Some(AGENT_PANE), &["ask", "queue", &first, "--why", "yours to know"]);
    ed.wait("the first queued", Duration::from_secs(60), |e| e.record("inbox.json", &first)["leg"] == "queued");

    // ── Jesper, at his shell, withdraws it: Ed sees it withdrawn, its words kept ──
    jesper.ok(&["ask", "withdraw", &first]);
    ed.wait("ed's record withdrawn", Duration::from_secs(60), |e| e.record("inbox.json", &first)["leg"] == "withdrawn");
    let waiting = ed.json(&["pending", "--json"]);
    let w = waiting["waiting"].as_array().unwrap().iter().find(|w| w["id"] == first.as_str()).unwrap_or_else(|| panic!("{waiting}"));
    assert_eq!((w["leg"].as_str(), w["text"].as_str()), (Some("withdrawn"), Some("the API is on port 7488")), "{waiting}");
    let yours = ed.json(&["yours", "--json"]);
    assert!(yours["messages"].as_array().unwrap().iter().any(|m| m["id"] == first.as_str() && m["leg"] == "withdrawn"), "{yours}");
    let at = ed.ok(&["ask", &first]);
    assert!(at.contains("withdrawn by its sender") && at.contains("\"the API is on port 7488\"") && at.contains("from Jesper's agent"), "{at}");
    assert_eq!(ed.json(&["ask", &first, "--json"])["leg"], "withdrawn");

    // ── The note on the urgent one arrives: Jesper's line says why ──
    jesper.start();
    jesper.wait("the downgrade on jesper's record", Duration::from_secs(60), |j| j.record("sent.json", &hot)["downgraded"].is_string());
    let at = jesper.ok(&["ask", &hot]);
    assert!(at.contains("downgraded: not on Ed's urgent list"), "{at}");
    let at = jesper.json(&["ask", &hot, "--json"]);
    assert_eq!(at["downgraded"], "not on Ed's urgent list", "{at}");
    println!("the urgent one: {at}");

    ed.stop();
    jesper.stop();
    drop(hub);
}
