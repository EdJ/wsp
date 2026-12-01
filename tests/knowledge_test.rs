//! `wsp knowledge test`, the question harness (wsp-667), in a `wsp sandbox
//! --fake` with a hub login for ann and her private scope initialised:
//!
//! - a fake agent (`WSP_KNOWLEDGE_AGENT`) reads a Layer 1 document through
//!   `wsp knowledge read`, answers on stdout, and logs when its seat starts
//!   and ends; two questions make `results.json` hold, per question, the
//!   question, the answer, the knowledge call (verb, document, version) and
//!   the seconds, with an empty verdict, and `results.md` beside it;
//! - `--judge` sets a verdict, and `--baseline` against the first run names
//!   exactly the one question whose verdict changed;
//! - the fake agents' log shows no two seats alive at once, and the
//!   sandbox's `wsp wip --json` shows no seat after the run;
//! - each seat's prompt carries the Layer 1 of the scope under test, built by
//!   the harness with no pane and no daemon: ann's premises as `knowledge
//!   init me` wrote them, and for `shared:team` (ann a member by the spoke's
//!   members.json) the org's, the group's and the person's blocks in that
//!   order, the agent's read of the group's premises recorded in its scope;
//! - a scope with no Layer 1 ann may read is refused before any seat starts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use serde_json::{json, Value};
use wsp_server::{Composed, Mode};
use wsp_store_contract::Command as Command_;
use wsp_store_contract::*;

const WSP: &str = env!("CARGO_BIN_EXE_wsp");

/// `wsp` with none of this seat's own `WSP_*`, `COMPOUND_*` or `CLAUDE*`,
/// `home` for `HOME` and the hub home, and a git identity for `init`'s commit.
fn bare(env: &BTreeMap<String, String>, home: &Path) -> Command {
    let mut c = Command::new(WSP);
    for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("WSP_") || k.starts_with("COMPOUND_") || k.starts_with("CLAUDE")) {
        c.env_remove(k);
    }
    c.envs(env).env("HOME", home).env("WSP_HUB_HOME", home).env_remove("XDG_CONFIG_HOME");
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        c.env_remove(k);
    }
    for (k, v) in [("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@t"), ("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@t")] {
        c.env(k, v);
    }
    c
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// The fake agent: logs its seat's start, reads the premises through the
/// knowledge verbs (`__READ__`), keeps the prompt it was given, answers, logs
/// its end.
const FAKE_AGENT: &str = r#"#!/bin/sh
echo "start $WSP_KNOWLEDGE_SEAT $$" >> "__DIR__/seats.log"
cat > "__DIR__/prompt-of-$WSP_KNOWLEDGE_SEAT"
wsp knowledge read __READ__ > /dev/null 2>&1
sleep 0.5
echo "From premises: an answer to \"$WSP_QUESTION\""
echo "end $WSP_KNOWLEDGE_SEAT $$" >> "__DIR__/seats.log"
"#;

struct Sandbox {
    name: String,
    outer: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    dir: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    fn up(tag: &str) -> Sandbox {
        // Short: the fake backend's unix socket lives under it (macOS caps that path at 104 bytes).
        let dir = std::env::temp_dir().join(format!("kt-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("kt{tag}");
        let out = bare(&outer, &home)
            .args(["sandbox", "--fake", "--json", "--name", &name])
            .env("WSP_SANDBOX_TETHER", std::process::id().to_string())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let mut env: BTreeMap<String, String> =
            v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        env.insert("WSP_KNOWLEDGE".into(), dir.join("knowledge").display().to_string());
        let sb = Sandbox { name, outer, env, dir, home };
        let o = sb.wsp(&["init"]);
        assert!(o.status.success(), "wsp init: {}", text(&o));
        // A hub login for ann, as `wsp login` writes it; read, never dialled.
        let path = sb.home.join(".config/wsp/hubs.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"url":"tls://127.0.0.1:1","token":"t","user":"ann","at":"2026-11-29T10:00:00Z"}"#).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        sb
    }

    fn wsp(&self, args: &[&str]) -> Output {
        bare(&self.env, &self.home).args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let o = self.wsp(args);
        assert!(o.status.success(), "wsp {args:?}: {}", text(&o));
        String::from_utf8_lossy(&o.stdout).to_string()
    }

    /// The fake agent, written into the sandbox, as `WSP_KNOWLEDGE_AGENT`
    /// names it; `read` is what it reads (`wsp knowledge read <read>`).
    fn agent(&mut self, read: &str) {
        let at = self.dir.join("fake-agent.sh");
        std::fs::write(&at, FAKE_AGENT.replace("__DIR__", &self.dir.display().to_string()).replace("__READ__", read)).unwrap();
        std::fs::set_permissions(&at, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        self.env.insert("WSP_KNOWLEDGE_AGENT".into(), at.display().to_string());
    }

    fn prompt(&self, n: usize) -> String {
        std::fs::read_to_string(self.dir.join(format!("prompt-of-knowledge-test-{n}"))).unwrap()
    }

    /// Ann a hub admin, who owns the org's and the groups' scopes, and each
    /// of `scopes` (`(scope, its text, a tag)`) a repo whose premises name
    /// the tag, recorded in the sandbox's state.db; then members.json keeping
    /// ann in `shared:team`, as the sync worker writes it.
    fn group_repos(&self, scopes: &[(KnowledgeScope, &str, &str)]) {
        let domain = Arc::new(Admin(Composed::new(Mode::Mirrored)));
        let db = wsp_store_sqlite::SqliteStore::open(PathBuf::from(&self.env["WSP_STATE"]).join("state.db"), domain).unwrap();
        let by = Principal::Person("ann".into());
        db.apply(Command_::HubUserAdd { name: UserName("ann".into()), admin: true }, IdempotencyKey("admin".into()), by.clone()).unwrap();
        for (scope, text, tag) in scopes {
            let root = self.dir.join("repos").join(tag);
            repo(&root, text, tag);
            let set = Command_::KnowledgeRepoSet { scope: scope.clone(), root: root.display().to_string() };
            db.apply(set, IdempotencyKey(format!("set-{tag}")), by.clone()).unwrap();
        }
        let hub = PathBuf::from(&self.env["WSP_STATE"]).join("hub");
        std::fs::create_dir_all(&hub).unwrap();
        let body = json!({ "user": "ann", "workspaces": ["shared:team"], "with": { "shared:team": ["cy"] }, "at": 1_764_410_400 });
        std::fs::write(hub.join("members.json"), body.to_string()).unwrap();
    }

    fn results(&self, dir: &str) -> Value {
        let at = self.dir.join(dir).join("results.json");
        serde_json::from_str(&std::fs::read_to_string(&at).unwrap_or_else(|e| panic!("{}: {e}", at.display()))).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = bare(&self.outer, &self.home).args(["sandbox", "rm", &self.name]).output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(root)
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A repo at `root` holding the scope's premises (one line naming `tag`) and
/// its routing card (one row naming it).
fn repo(root: &Path, scope: &str, tag: &str) {
    let doc = |id: &str, body: &str| {
        format!("---\nid: {id}\ntitle: {id}\nscope: {scope}\nlayer: 1\ndate: 2026-11-29\nversion: 1\nsummary: {id}.\nstatus: accepted\n---\n\n{body}\n")
    };
    std::fs::create_dir_all(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("premises.md"), doc("premises", &format!("The {tag} premise holds."))).unwrap();
    let card = format!("| Kind of question | Source | Authority | Trust |\n| --- | --- | --- | --- |\n| {tag} question | {tag}-doc | org | 1.0 |\n");
    std::fs::write(root.join("routing.md"), doc("routing", &card)).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "layer 1"]);
}

/// The composed domain, with `hub.user.add` drafted and folded so ann is the
/// hub admin who owns the org's and `shared:team`'s scopes
/// (`wsp_machines::knowledge`); membership is members.json's alone.
struct Admin(Composed);

impl Domain for Admin {
    fn decide(&self, state: &State, cmd: &Command_, by: &Principal) -> std::result::Result<Vec<Draft>, Refusal> {
        match cmd {
            Command_::HubUserAdd { name, admin } => Ok(vec![Draft {
                kind: EventKind::HubUserAdded,
                subject: Subject::User(name.clone()),
                workspace: Default::default(),
                payload: serde_json::to_value(User { name: name.clone(), state: IdentityState::Active, admin: *admin }).unwrap(),
            }]),
            _ => self.0.decide(state, cmd, by),
        }
    }

    fn evolve(&self, mut state: State, event: &Event) -> State {
        if let (EventKind::HubUserAdded, Subject::User(name)) = (&event.kind, &event.subject) {
            state.users.insert(name.clone(), serde_json::from_value(event.payload.clone()).unwrap());
        }
        self.0.evolve(state, event)
    }
}

const QUESTIONS: [&str; 2] = ["Who owns this scope?", "What never changes without its owner?"];

#[test]
fn two_questions_are_asked_of_one_seat_at_a_time_recorded_judged_and_compared() {
    let mut sb = Sandbox::up("run");
    sb.ok(&["knowledge", "init", "me"]);
    sb.agent("layer1/premises.md");
    let qfile = sb.dir.join("questions.md");
    std::fs::write(&qfile, format!("# the test's questions\n\n- {}\n- {}\n", QUESTIONS[0], QUESTIONS[1])).unwrap();
    let qfile = qfile.display().to_string();
    let first = sb.dir.join("first").display().to_string();
    let second = sb.dir.join("second").display().to_string();

    // The org's scope has no repo: no Layer 1 to brief with, so no seat is asked.
    let o = sb.wsp(&["knowledge", "test", "org", "--questions", &qfile, "--out", &sb.dir.join("org").display().to_string()]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("the org scope has no Layer 1 you may read"), "{}", text(&o));
    assert!(!sb.dir.join("seats.log").exists() && !sb.dir.join("org/results.json").exists(), "no seat was asked: {}", text(&o));

    let said = sb.ok(&["knowledge", "test", "me", "--questions", &qfile, "--out", &first]);
    assert!(said.contains("results.json") && said.contains("results.md"), "{said}");

    // The four recorded fields per question, and an empty verdict.
    let r = sb.results("first");
    assert_eq!(r["scope"], "private", "{r}");
    assert_eq!(r["briefed"], json!(["private"]), "the org has no repo, so ann's own Layer 1 alone: {r}");
    let qs = r["questions"].as_array().unwrap();
    assert_eq!(qs.len(), 2, "{r}");
    for (i, q) in qs.iter().enumerate() {
        assert_eq!(q["n"], i as u64 + 1, "{q}");
        assert_eq!(q["question"], QUESTIONS[i], "{q}");
        assert_eq!(q["answer"].as_str(), Some(format!("From premises: an answer to \"{}\"", QUESTIONS[i]).as_str()), "{q}");
        let calls = q["calls"].as_array().unwrap_or_else(|| panic!("calls: {q}"));
        assert_eq!(calls.len(), 1, "one knowledge call: {q}");
        assert_eq!(calls[0]["verb"], "read", "{q}");
        let docs = calls[0]["documents"].as_array().unwrap();
        assert_eq!(docs.len(), 1, "{q}");
        assert_eq!((docs[0]["path"].as_str(), docs[0]["scope"].as_str(), docs[0]["version"].as_u64()), (Some("layer1/premises.md"), Some("private"), Some(1)), "{q}");
        let seconds = q["seconds"].as_f64().unwrap_or_else(|| panic!("seconds: {q}"));
        assert!(seconds >= 0.5, "the seat took its half second: {q}");
        assert_eq!(q["verdict"], "", "the verdict is left for the person: {q}");
    }
    let md = std::fs::read_to_string(sb.dir.join("first/results.md")).unwrap();
    assert!(md.contains(QUESTIONS[0]) && md.contains("read: layer1/premises.md v1 (private)") && md.contains("Verdicts: unjudged 2"), "{md}");

    // Each seat was given its own question and the private scope's Layer 1:
    // the premises `knowledge init me` wrote, with no pane and no daemon.
    for (i, q) in QUESTIONS.iter().enumerate() {
        let prompt = sb.prompt(i + 1);
        assert!(prompt.contains(&format!("Question: {q}")), "{prompt}");
        let layer1 = &prompt[prompt.find("--- your brief: Layer 1 ---").unwrap_or_else(|| panic!("no Layer 1 section: {prompt}"))..];
        assert!(layer1.contains("layer1 private"), "{prompt}");
        assert!(layer1.contains("What private owns, how it works, and what never changes without its owner."), "the premises' text: {prompt}");
    }

    // A second run, with the first as its baseline: nothing judged, nothing changed.
    let said = sb.ok(&["knowledge", "test", "me", "--questions", &qfile, "--out", &second, "--baseline", &format!("{first}/results.json")]);
    assert!(said.contains("no verdict changed against the baseline"), "{said}");

    // One seat at a time: four seats, each ended before the next started.
    let log = std::fs::read_to_string(sb.dir.join("seats.log")).unwrap();
    let lines: Vec<Vec<&str>> = log.lines().map(|l| l.split(' ').collect()).collect();
    assert_eq!(lines.len(), 8, "{log}");
    for pair in lines.chunks(2) {
        assert_eq!((pair[0][0], pair[1][0]), ("start", "end"), "no two seats alive at once:\n{log}");
        assert_eq!((pair[0][1], pair[0][2]), (pair[1][1], pair[1][2]), "a seat ends before the next starts:\n{log}");
    }
    // …and every one of them is gone.
    for pid in lines.iter().map(|l| l[2]) {
        let alive = Command::new("kill").args(["-0", pid]).output().unwrap().status.success();
        assert!(!alive, "seat process {pid} outlived the run");
    }
    let wip: Value = serde_json::from_str(&sb.ok(&["wip", "--json"])).unwrap();
    let agents = wip["agents"].as_array().unwrap_or_else(|| panic!("wip --json lists its seats under agents: {wip}"));
    assert!(agents.is_empty(), "wip shows no seat after the run: {wip}");

    // A verdict, judged; the baseline names exactly the question that changed.
    let (r1, r2) = (format!("{first}/results.json"), format!("{second}/results.json"));
    for (file, n, verdict) in [(&r1, "1", "right"), (&r1, "2", "right"), (&r2, "1", "right"), (&r2, "2", "lacked_recall")] {
        sb.ok(&["knowledge", "test", "--judge", file, n, verdict]);
    }
    assert_eq!(sb.results("second")["questions"][1]["verdict"], "lacked_recall");
    assert_eq!(sb.results("first")["questions"][0]["verdict"], "right");
    let md = std::fs::read_to_string(sb.dir.join("second/results.md")).unwrap();
    assert!(md.contains("Verdicts: right 1, lacked_recall 1"), "{md}");
    let o = sb.wsp(&["knowledge", "test", "--judge", &r2, "1", "maybe"]);
    assert_eq!(o.status.code(), Some(2), "no such verdict: {}", text(&o));

    let said = sb.ok(&["knowledge", "test", "--baseline", &r1, &r2]);
    let changed: Vec<&str> = said.lines().filter(|l| l.starts_with("changed ")).collect();
    assert_eq!(changed, [format!("changed 2. {}: right -> lacked_recall", QUESTIONS[1])], "{said}");
}

#[test]
fn a_groups_seat_is_briefed_with_the_org_the_group_and_the_person_with_no_pane_and_no_daemon() {
    let mut sb = Sandbox::up("grp");
    let team = KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("team".into())));
    let private = KnowledgeScope::Workspace(WorkspaceId::Private);
    sb.group_repos(&[(KnowledgeScope::Org, "org", "org"), (team, "shared:team", "team"), (private, "private", "personal")]);
    sb.agent("premises.md --scope shared:team");
    let qfile = sb.dir.join("questions.md");
    std::fs::write(&qfile, format!("- {}\n", QUESTIONS[0])).unwrap();
    let out = sb.dir.join("team").display().to_string();
    sb.ok(&["knowledge", "test", "team", "--questions", &qfile.display().to_string(), "--out", &out]);

    let r = sb.results("team");
    assert_eq!(r["scope"], "shared:team", "{r}");
    assert_eq!(r["briefed"], json!(["org", "shared:team", "private"]), "{r}");
    let prompt = sb.prompt(1);
    let layer1 = &prompt[prompt.find("--- your brief: Layer 1 ---").unwrap_or_else(|| panic!("no Layer 1 section: {prompt}"))..];
    let at = |needle: &str| layer1.find(needle).unwrap_or_else(|| panic!("{needle:?} is not in the prompt:\n{prompt}"));
    let (org, group, person) = (at("layer1 org"), at("layer1 shared:team"), at("layer1 private"));
    assert!(org < group && group < person, "org, group, person:\n{prompt}");
    let premise = at("The team premise holds.");
    assert!(group < premise && premise < person, "the group's premises, in its block:\n{prompt}");
    assert!(at("team question") > group, "the group's routing card:\n{prompt}");

    // The seat's own read of the group's premises, recorded in its scope.
    let calls = r["questions"][0]["calls"].as_array().unwrap_or_else(|| panic!("calls: {r}"));
    assert_eq!(calls.len(), 1, "{r}");
    assert_eq!((calls[0]["verb"].as_str(), calls[0]["documents"][0]["path"].as_str(), calls[0]["documents"][0]["scope"].as_str()), (Some("read"), Some("premises.md"), Some("shared:team")), "{r}");
    let md = std::fs::read_to_string(sb.dir.join("team/results.md")).unwrap();
    assert!(md.contains("Briefed with the Layer 1 of: org, shared:team, private"), "{md}");
}
