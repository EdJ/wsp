//! wsp-996: the person's safeguards and the admin's, against a real hub
//! that has wsp-988 (block, mute), wsp-989 (per-sender limits) and wsp-991
//! (reports, an admin's messaging suspend and purge).
//!
//! Jesper and ed share `mp`; zed shares nothing with jesper; `root` is the
//! hub's admin. Ed blocks jesper (jesper's send reads exactly as one to zed),
//! mutes him (the message is recorded on ed's wsp and told to no one: not
//! typed into ed's agent seat, not in its `wsp pending`), and reports what he
//! sent. The hub allows three messages an hour from one person to another, so
//! jesper's fourth is refused `rate_limited`, saying when he may send again.
//! The admin reads the limits in `wsp hub state` and the reports in `wsp hub
//! reports`, suspends jesper's messaging and lifts it, and purges what he
//! queued. Every verb is driven as a process, its text and its `--json`
//! asserted, and its refusals.
//!
//! The harness is tests/pa_handover.rs's: one real `wsp-hub`
//! (`wsp_spoke::testhub`: `WSP_HUB_BIN` or `WSP_HUB_IMAGE`; with neither the
//! test is skipped, and `WSP_HUB_REQUIRED=1` makes that a failure) and the
//! spokes, each a `wsp sandbox --fake` logged in to it. A hub older than the
//! limits (`WSP_HUB_OLDER_BIN`, where it is named) shows that `wsp hub state`
//! says nothing of them.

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
        let name = format!("pasafe{tag}");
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

    /// `--json` output of a command given `input` on stdin.
    fn json_stdin(&self, args: &[&str], input: &str) -> Value {
        let mut child = self.cmd(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = child.wait_with_output().unwrap();
        let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success(), "wsp {}: {out}{err}", args.join(" "));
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

fn id_of(v: &Value) -> String {
    assert_eq!((v["via"].as_str(), v["user"].as_str()), (Some("hub"), Some("ed")), "{v}");
    v["id"].as_str().unwrap_or_else(|| panic!("the hub's id: {v}")).to_string()
}

/// A refusal with `--json`: exit 1, the sentence on stderr, `{"error": {"code", "message"}}` on stdout.
fn refused(side: &Side, args: &[&str], code: &str) -> String {
    let (ok, out, err) = side.run_in(None, args);
    assert!(!ok, "wsp {} was expected to be refused: {out}{err}", args.join(" "));
    let v: Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("wsp {}: not JSON ({e}): {out}{err}", args.join(" ")));
    assert_eq!(v["error"]["code"], code, "wsp {}: {v} {err}", args.join(" "));
    assert!(err.contains(v["error"]["message"].as_str().unwrap()), "the same sentence on stderr: {err} / {v}");
    err
}

#[test]
fn block_mute_report_limits_and_the_admins_tools_against_a_real_hub() {
    let Some(hub) = TestHub::start(Setup::default().key("quotas", serde_json::json!({ "max_per_sender_hour": 3 }))) else { return };
    let tokens = hub.seed(&["mp", "elsewhere"], &[("jesper", &["mp"]), ("ed", &["mp"]), ("zed", &["elsewhere"])]);
    let jesper = Side::up("j", Some((&hub, "jesper", &tokens["jesper"])));
    let mut ed = Side::up("e", Some((&hub, "ed", &tokens["ed"])));
    let root = Side::up("r", Some((&hub, "root", hub.admin_token())));
    let lone = Side::up("n", None);

    // ── wsp blocks: nobody yet; no login is refused ──
    assert_eq!(ed.ok(&["blocks"]).trim(), "you have blocked nobody and muted nobody");
    assert_eq!(ed.json(&["blocks", "--json"]), serde_json::json!({ "blocked": [], "muted": [] }));
    let why = refused(&lone, &["blocks", "--json"], "not_logged_in");
    assert!(why.starts_with("wsp: blocks: "), "{why}");
    let why = refused(&ed, &["block", "@ed", "--json"], "invalid");
    assert!(why.contains("ed"), "nobody blocks themselves: {why}");
    let (ok, _, why) = ed.run_in(None, &["block", "@"]);
    assert!(!ok && why.contains("names no user"), "{why}");

    // ── block: jesper's send reads exactly as one with no shared workspace ──
    let said = ed.ok(&["block", "@jesper"]);
    assert_eq!(said.trim(), "⊘ jesper is blocked: their messages to you are refused as a send with no shared workspace is, and they are not told");
    let again = ed.json(&["block", "@jesper", "--json"]);
    assert_eq!(again, serde_json::json!({ "user": "jesper", "blocked": true, "muted": false, "changed": false, "blocks": { "blocked": ["jesper"], "muted": [] } }));
    assert_eq!(ed.ok(&["blocks"]).trim(), "blocked  jesper\nmuted    nobody");
    let to_ed = jesper.fail(&["tell", "@ed", "are you there?"]);
    let to_zed = jesper.fail(&["tell", "@zed", "are you there?"]);
    assert!(to_ed.contains("the hub did not take it"), "{to_ed}");
    assert_eq!(to_ed, to_zed.replace("zed", "ed"), "a block is the existing not_found, word for word");
    assert!(jesper.json(&["pending", "--json"])["sent"].as_array().unwrap().is_empty(), "nothing refused is kept as sent");
    // `wsp block <row>` is still the row's.
    let (ok, _, why) = ed.run_in(None, &["block", "wsp-404", "waiting on ops"]);
    assert!(!ok && !why.contains("names no user") && !why.contains("hub"), "core's block: {why}");

    let said = ed.ok(&["unblock", "@jesper"]);
    assert_eq!(said.trim(), "jesper is no longer blocked: their messages reach you again");
    assert_eq!(ed.ok(&["unblock", "jesper"]).trim(), "jesper was not blocked");

    // ── mute: recorded, told to no one ──
    let m = ed.json(&["mute", "@jesper", "--json"]);
    assert_eq!((m["muted"].as_bool(), m["blocked"].as_bool(), m["changed"].as_bool()), (Some(true), Some(false), Some(true)), "{m}");
    assert_eq!(ed.ok(&["mute", "@jesper"]).trim(), "jesper was muted already");
    assert_eq!(ed.json(&["blocks", "--json"]), serde_json::json!({ "blocked": [], "muted": ["jesper"] }));
    let muted = id_of(&jesper.json(&["ask", "@ed", "can you look at my PR now?", "--json"]));
    assert_eq!(jesper.record("sent.json", &muted).get("muted"), None, "the sender's copy never says it was muted");
    assert_eq!(ed.ok(&["unmute", "@jesper"]).trim(), "jesper is no longer muted: their messages are handed over as any other");
    assert_eq!(ed.ok(&["unmute", "agent:jesper"]).trim(), "jesper was not muted");
    let heard = id_of(&jesper.json(&["ask", "@ed", "lunch on friday?", "--json"]));

    ed.start();
    for id in [&muted, &heard] {
        ed.wait("ed's record of what jesper sent", Duration::from_secs(60), |e| !e.record("inbox.json", id).is_null());
    }
    ed.stop();
    let rec = ed.record("inbox.json", &muted);
    assert_eq!((rec["muted"].as_bool(), rec["listed"].as_bool()), (Some(true), Some(true)), "kept, never typed into a seat: {rec}");
    assert!(rec.get("order").is_none() && rec.get("pane").is_none(), "{rec}");
    assert_eq!(ed.record("inbox.json", &heard).get("muted"), None);
    let log = std::fs::read_to_string(ed.state().join("cycle.log")).unwrap_or_default();
    assert!(log.contains(&format!("kept {muted} from jesper muted: nobody told")), "{log}");
    ed.seat_the_agent();
    let waiting: Vec<String> = ed.json_in(Some(AGENT_PANE), &["pending", "--json"])["waiting"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(waiting, vec![heard.clone()], "the agent's inbox holds what is not muted");

    // ── report: kept with its envelope, for the admins ──
    let said = ed.ok(&["report", &muted, "pushing for a review all day"]);
    assert!(said.starts_with(&format!("⚑ {muted} from Jesper (person:jesper) is reported (hr-")), "{said}");
    let first = said.split("reported (").nth(1).unwrap().split(')').next().unwrap().to_string();
    let r = ed.json_stdin(&["report", &heard, "-", "--json"], "asks the same thing every hour\n");
    let hr = r["id"].as_str().unwrap_or_else(|| panic!("the report's id: {r}")).to_string();
    assert_eq!((r["reporter"].as_str(), r["why"].as_str(), r["message"]["id"].as_str()), (Some("ed"), Some("asks the same thing every hour"), Some(heard.as_str())), "{r}");
    assert_eq!((r["message"]["by"].as_str(), r["message"]["text"].as_str()), (Some("person:jesper"), Some("lunch on friday?")), "the envelope: {r}");
    let again = ed.json(&["report", &muted, "twice", "--json"]);
    assert_eq!(again["id"].as_str(), Some(first.as_str()), "a second report of one message is the first: {again}");
    refused(&jesper, &["report", &muted, "not mine to report", "--json"], "not_found");
    refused(&ed, &["report", "hm-999999", "no such message", "--json"], "not_found");
    let (ok, _, why) = ed.run_in(None, &["report", &muted]);
    assert!(!ok && why.contains("say why"), "{why}");

    // ── the per-sender limit: three an hour, so the fourth is refused, saying when ──
    let third = id_of(&jesper.json(&["tell", "@ed", "one more thing", "--json"]));
    let why = jesper.fail(&["tell", "@ed", "and another"]);
    assert!(why.contains("rate_limited") && why.contains("send again in"), "{why}");
    assert!(jesper.fail(&["tell", "@zed", "hi"]).contains("the hub did not take it"), "zed is still the not_found it was");

    // ── the admin: the limits, the reports ──
    let state = root.ok(&["hub", "state"]);
    assert!(
        state.contains("limits      messages from one person to another: 3 an hour, 100 a day, 10% of a queue; a person's agent a day: 200 turns, 5000000 spend_micros"),
        "{state}"
    );
    let state = root.json(&["hub", "state", "--json"]);
    assert_eq!(state["hub"]["info"]["quotas"]["max_per_sender_hour"], 3, "{state}");
    let reports = root.ok(&["hub", "reports"]);
    let lines: Vec<&str> = reports.lines().collect();
    assert_eq!(lines.len(), 2, "{reports}");
    assert!(lines[0].starts_with(&format!("{first}  ")), "{reports}");
    assert!(
        lines[0].contains(&format!("ed reported {muted} from Jesper (person:jesper) to agent:ed: \"pushing for a review all day\" · \"can you look at my PR now?\"")),
        "{reports}"
    );
    assert!(lines[1].starts_with(&format!("{hr}  ")) && lines[1].contains("\"lunch on friday?\""), "{reports}");
    let all = root.json(&["hub", "reports", "--json"]);
    let ids: Vec<&str> = all["reports"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec![first.as_str(), hr.as_str()], "{all}");
    assert_eq!(all["reports"][0]["message"]["muted"], true, "the receiver's copy, as reported: {all}");
    let after = root.json(&["hub", "reports", "--after", &first, "--json"]);
    assert_eq!(after["reports"].as_array().unwrap().len(), 1, "{after}");
    assert_eq!(after["reports"][0]["id"].as_str(), Some(hr.as_str()));
    refused(&ed, &["hub", "reports", "--json"], "forbidden");

    // ── the admin purges what jesper queued and nobody took ──
    let queued = |hub: &TestHub| -> Vec<String> { hub.client(&tokens["ed"]).msg_take().unwrap().into_iter().map(|m| m.id).collect() };
    assert!(queued(&hub).contains(&third), "jesper's third waits for ed's wsp");
    let p = root.json(&["hub", "purge-messages", "jesper", "--json"]);
    assert_eq!((p["user"].as_str(), p["purged"].as_bool()), (Some("jesper"), Some(true)), "{p}");
    assert!(!queued(&hub).contains(&third), "purged");
    let said = root.ok(&["hub", "reports"]);
    assert_eq!(said.lines().count(), 2, "every report's copy is kept: {said}");
    refused(&ed, &["hub", "purge-messages", "jesper", "--json"], "forbidden");

    // ── the admin suspends jesper's messaging, and lifts it ──
    let s = root.json(&["hub", "user", "mute-messaging", "jesper", "--until", "2h", "--json"]);
    assert_eq!((s["user"].as_str(), s["suspended"].as_bool(), s["changed"].as_bool()), (Some("jesper"), Some(true), Some(true)), "{s}");
    assert!(s["until"].as_str().is_some_and(|u| u.ends_with('Z')), "{s}");
    assert!(s["lines"][0].as_str().unwrap().starts_with("jesper's messaging is suspended until "), "{s}");
    let why = jesper.fail(&["tell", "@zed", "anyone?"]);
    assert!(why.contains("suspended"), "a suspended sender is refused before anything else: {why}");
    assert!(jesper.ok(&["blocks"]).contains("you have blocked nobody"), "the rest of jesper's verbs are untouched");
    let said = root.ok(&["hub", "user", "mute-messaging", "jesper"]);
    assert!(said.starts_with("jesper's messaging is suspended until an admin lifts it (`--remove`)"), "no end now: {said}");
    let lifted = root.json(&["hub", "user", "mute-messaging", "jesper", "--remove", "--json"]);
    assert_eq!((lifted["suspended"].as_bool(), lifted["changed"].as_bool(), lifted["until"].is_null()), (Some(false), Some(true), true), "{lifted}");
    assert_eq!(root.ok(&["hub", "user", "mute-messaging", "jesper", "--remove"]).trim(), "jesper's messaging was not suspended");
    assert!(!jesper.fail(&["tell", "@zed", "anyone?"]).contains("suspended"), "lifted");
    refused(&ed, &["hub", "user", "mute-messaging", "jesper", "--json"], "forbidden");
    let (ok, _, why) = root.run_in(None, &["hub", "user", "mute-messaging", "jesper", "--until", "yesterday"]);
    assert!(!ok && why.contains("--until takes a time"), "{why}");
    let (ok, _, why) = root.run_in(None, &["hub", "user", "mute-messaging", "jesper", "--until", "2h", "--remove"]);
    assert!(!ok && why.contains("do not go together"), "{why}");
    let verbs = root.json(&["hub", "status", "--json"])["admin_verbs"].clone();
    for v in ["reports", "user mute-messaging", "purge-messages"] {
        assert!(verbs.as_array().unwrap().contains(&serde_json::json!(v)), "{v}: {verbs}");
    }
    drop(hub);
}

/// A hub older than the per-sender limits (`WSP_HUB_OLDER_BIN`): `wsp hub
/// state` says nothing of them, its `--json` quotas none of their keys.
#[test]
fn hub_state_says_no_limits_for_a_hub_that_does_not_report_them() {
    let Some(hub) = TestHub::start_older(Setup::default()) else { return };
    let root = Side::up("o", Some((&hub, "root", hub.admin_token())));
    let state = root.ok(&["hub", "state"]);
    assert!(state.contains("quotas      ") && !state.contains("limits"), "{state}");
    let quotas = root.json(&["hub", "state", "--json"])["hub"]["info"]["quotas"].clone();
    assert!(quotas.get("max_queue").is_some() && quotas.get("max_per_sender_hour").is_none(), "{quotas}");
    drop(hub);
}
