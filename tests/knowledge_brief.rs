//! The session brief loads three scopes' Layer 1 (wsp-666;
//! docs/knowledge-layers.md, "Loading Layer 1 across scopes"): `wsp brief
//! --session`, for the seat's principal, prints the org's, the group's (the
//! workspace of the seat's row) and the person's premises and routing card,
//! each through `knowledge.load { layer: 1 }`.
//!
//! A `wsp sandbox --fake` store with a row claimed by a seat, and the API
//! served in this process over its state dir (`api.json`, `api.token`) by a
//! store that holds the hub's membership as the spoke keeps it: ann, whose
//! wsp this is (`Config::person`), a member of `shared:team`. Each scope's
//! repo of record is a git repo holding `premises.md` and `routing.md`.
//!
//! - the seat on a `shared:team` row gets three blocks, org, group, person;
//! - with the API up and no repo recorded, the brief is byte for byte the one
//!   with no API at all, which is the brief before wsp-666;
//! - ann's agent seat is briefed as `agent:ann`, as its person is: the same
//!   scopes, and without the private one while a message from bo is open (the
//!   server's fail-closed rule, which a seat's principal would not meet).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde_json::{json, Value};
use wsp_server::{Composed, Config, Mode, Server, SharedStore};
use wsp_store_contract::*;
// `Command` is the process builder here; the store's command is this.
use wsp_store_contract::Command as Command_;

const WSP: &str = env!("CARGO_BIN_EXE_wsp");
const SEAT: &str = "cpd-77";
const AGENT_SEAT: &str = "cpd-88";

/// `wsp` with none of this seat's own `WSP_*`, `COMPOUND_*` or `CLAUDE*`, and
/// `home` for both `HOME` and the hub home, so no developer's login is read.
fn bare(env: &BTreeMap<String, String>, home: &Path) -> Command {
    let mut c = Command::new(WSP);
    for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("WSP_") || k.starts_with("COMPOUND_") || k.starts_with("CLAUDE")) {
        c.env_remove(k);
    }
    c.envs(env).env("HOME", home).env("WSP_HUB_HOME", home).env_remove("XDG_CONFIG_HOME");
    c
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

fn team() -> KnowledgeScope {
    KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("team".into())))
}

fn private() -> KnowledgeScope {
    KnowledgeScope::Workspace(WorkspaceId::Private)
}

fn ann() -> Principal {
    Principal::Person("ann".into())
}

/// A Layer 1 document with its front matter.
fn layer1(id: &str, scope: &str, body: &str) -> String {
    format!("---\nid: {id}\ntitle: {id}\nscope: {scope}\nlayer: 1\ndate: 2026-11-29\nversion: 1\nsummary: {id}.\nstatus: accepted\n---\n\n{body}\n")
}

/// A repo at `root` holding the scope's premises (one line naming `tag`) and
/// its routing card (one row naming it).
fn repo(root: &Path, scope: &str, tag: &str) {
    std::fs::create_dir_all(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("premises.md"), layer1("premises", scope, &format!("The {tag} premise holds."))).unwrap();
    let card = format!(
        "| Kind of question | Source | Authority | Trust |\n| --- | --- | --- | --- |\n| {tag} question | {tag}-doc | org | 1.0 |\n"
    );
    std::fs::write(root.join("routing.md"), layer1("routing", scope, &card)).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "layer 1"]);
}

/// The store behind the API: the composed domain, with the hub's
/// `hub.user.add` and `hub.member.set` drafted and folded as the spoke keeps
/// them (the daemon's own store folds no membership yet).
struct OverHub(Composed);

impl Domain for OverHub {
    fn decide(&self, state: &State, cmd: &Command_, by: &Principal) -> std::result::Result<Vec<Draft>, Refusal> {
        let draft = |kind, subject, payload| Ok(vec![Draft { kind, subject, workspace: Default::default(), payload }]);
        match cmd {
            Command_::HubUserAdd { name, admin } => draft(
                EventKind::HubUserAdded,
                Subject::User(name.clone()),
                serde_json::to_value(User { name: name.clone(), state: IdentityState::Active, admin: *admin }).unwrap(),
            ),
            Command_::HubMemberSet { workspace, user, member } => draft(
                EventKind::HubMemberSet,
                Subject::Member { workspace: workspace.clone(), user: user.clone() },
                json!({ "member": member }),
            ),
            _ => self.0.decide(state, cmd, by),
        }
    }

    fn evolve(&self, mut state: State, event: &Event) -> State {
        match (&event.kind, &event.subject) {
            (EventKind::HubUserAdded, Subject::User(name)) => {
                state.users.insert(name.clone(), serde_json::from_value(event.payload.clone()).unwrap());
            }
            (EventKind::HubMemberSet, Subject::Member { workspace, user }) => {
                state.members.entry(workspace.clone()).or_default().insert(user.clone());
            }
            _ => {}
        }
        self.0.evolve(state, event)
    }
}

struct Sandbox {
    name: String,
    outer: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    dir: PathBuf,
    home: PathBuf,
    db: SharedStore,
    server: Option<Server>,
    applied: usize,
}

impl Sandbox {
    /// A fake sandbox with a `shared:team` row claimed by [`SEAT`], and the
    /// store the API will serve: ann a hub admin and a member of `team`, no
    /// repo recorded yet.
    fn up(tag: &str) -> Sandbox {
        // Short: the fake backend's unix socket lives under it, and macOS caps that path at 104 bytes.
        let dir = std::env::temp_dir().join(format!("kb-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("kb{tag}");
        let out = bare(&outer, &home)
            .args(["sandbox", "--fake", "--json", "--name", &name])
            .env("WSP_SANDBOX_TETHER", std::process::id().to_string())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let env = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        let api = dir.join("api");
        std::fs::create_dir_all(&api).unwrap();
        let domain = Arc::new(OverHub(Composed::new(Mode::Mirrored)));
        let db: SharedStore = Arc::new(wsp_store_sqlite::SqliteStore::open(api.join("state.db"), domain).unwrap());
        let mut sb = Sandbox { name, outer, env, dir, home, db, server: None, applied: 0 };
        sb.wsp(&["init"]);

        sb.apply(Command_::HubUserAdd { name: UserName("ann".into()), admin: true });
        sb.apply(Command_::HubMemberSet { workspace: SharedName("team".into()), user: UserName("ann".into()), member: true });

        // The row, filed in `shared:team` (the spoke's membership check is not
        // what is under test, so its front matter is written here) and claimed.
        sb.wsp(&["add", "the group's work", "--project", "none"]);
        let rows: Value = serde_json::from_str(&sb.wsp(&["ls", "--json"])).unwrap();
        let row = rows[0]["id"].as_str().unwrap_or_else(|| panic!("{rows}")).to_string();
        let file = find_row(&PathBuf::from(&sb.env["WSP_HOME"]), &row).unwrap_or_else(|| panic!("no file for {row}"));
        let text = std::fs::read_to_string(&file).unwrap();
        let text = text.replacen(&format!("id: {row}\n"), &format!("id: {row}\nworkspace: shared:team\n"), 1);
        std::fs::write(&file, text).unwrap();
        let shown: Value = serde_json::from_str(&sb.wsp(&["show", &row, "--json"])).unwrap();
        assert_eq!(shown["workspace"], "shared:team", "{shown}");
        sb.wsp(&["claim", &row, "--pane", SEAT]);
        sb
    }

    fn state(&self) -> PathBuf {
        PathBuf::from(&self.env["WSP_STATE"])
    }

    fn wsp(&self, args: &[&str]) -> String {
        let out = bare(&self.env, &self.home).args(args).output().unwrap();
        assert!(out.status.success(), "wsp {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn apply(&mut self, cmd: Command_) {
        self.applied += 1;
        self.db.apply(cmd, IdempotencyKey(format!("kb-{}", self.applied)), ann()).unwrap();
    }

    /// Each scope's repo, recorded: the org's, `shared:team`'s, the private one's.
    fn record_repos(&mut self) {
        for (scope, text, tag) in [(KnowledgeScope::Org, "org", "org"), (team(), "shared:team", "team"), (private(), "private", "personal")] {
            let root = self.dir.join("knowledge").join(tag);
            repo(&root, text, tag);
            self.apply(Command_::KnowledgeRepoSet { scope, root: root.display().to_string() });
        }
    }

    /// The API over the sandbox's state dir, ann's wsp.
    fn serve(&mut self) {
        let mut cfg = Config::new(&self.state());
        cfg.port = 0;
        cfg.person = Some("ann".into());
        self.server = Some(Server::start(self.db.clone(), cfg).unwrap());
    }

    fn unserve(&mut self) {
        if let Some(s) = self.server.take() {
            s.stop();
        }
        let _ = std::fs::remove_file(self.state().join(wsp_api::LISTEN_FILE));
    }

    /// `wsp brief --session` in `seat`.
    fn brief(&self, seat: &str) -> String {
        let out = bare(&self.env, &self.home).args(["brief", "--session"]).env("WSP_SEAT_ID", seat).output().unwrap();
        assert!(out.status.success(), "wsp brief --session: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A hub login for `user`, as `wsp login` writes it. Read, never dialled.
    fn login(&self, user: &str) {
        let path = self.home.join(".config/wsp/hubs.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = format!(r#"{{"url":"tls://127.0.0.1:1","token":"t","user":"{user}","at":"2026-11-29T10:00:00Z"}}"#);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.unserve();
        let _ = bare(&self.outer, &self.home).args(["sandbox", "rm", &self.name]).output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The file under `root` whose front matter names `id`.
fn find_row(root: &Path, id: &str) -> Option<PathBuf> {
    let want = format!("id: {id}\n");
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_row(&path, id) {
                return Some(found);
            }
        } else if path.extension().is_some_and(|e| e == "md") && std::fs::read_to_string(&path).is_ok_and(|t| t.contains(&want)) {
            return Some(path);
        }
    }
    None
}

/// Where `needle` is in `text`, or a panic showing the text.
fn at(text: &str, needle: &str) -> usize {
    text.find(needle).unwrap_or_else(|| panic!("{needle:?} is not in the brief:\n{text}"))
}

#[test]
fn a_seat_on_a_groups_row_gets_the_org_the_group_and_the_person_in_that_order() {
    let mut sb = Sandbox::up("in");
    sb.record_repos();
    sb.serve();

    let text = sb.brief(SEAT);
    let (org, group, person) = (at(&text, "layer1 org"), at(&text, "layer1 shared:team"), at(&text, "layer1 private"));
    assert!(org < group && group < person, "org, group, person:\n{text}");
    // Each block is its scope's premises, then its card, under its name.
    for (from, to, tag) in [(org, group, "org"), (group, person, "team"), (person, text.len(), "personal")] {
        let block = &text[from..to];
        let (premise, row) = (at(block, &format!("The {tag} premise holds.")), at(block, &format!("| {tag} question | {tag}-doc |")));
        assert!(premise < row, "premises, then the card:\n{block}");
        assert!(!block.contains("over budget"), "{block}");
    }
}

/// The golden test in the sandbox: with no repo recorded, the brief with the
/// API answering is byte for byte the brief with no API, which is the brief as
/// it was before wsp-666 (`crates/seats/src/golden` holds that one, written by
/// the code before it).
#[test]
fn with_no_repo_recorded_the_brief_is_byte_identical_to_the_one_with_no_api() {
    let mut sb = Sandbox::up("none");
    let without = sb.brief(SEAT);
    assert!(!sb.state().join(wsp_api::LISTEN_FILE).exists());
    sb.serve();
    let served = sb.brief(SEAT);
    assert!(!served.contains("layer1"), "{served}");
    assert_eq!(served, without);
    // The org's repo alone: one block, and the rest of the brief unchanged around it.
    let root = sb.dir.join("knowledge").join("org");
    repo(&root, "org", "org");
    sb.apply(Command_::KnowledgeRepoSet { scope: KnowledgeScope::Org, root: root.display().to_string() });
    let one = sb.brief(SEAT);
    assert_eq!(one.matches("layer1 ").count(), 1, "{one}");
    assert!(one.contains("layer1 org") && one.contains("The org premise holds."), "{one}");
}

#[test]
fn a_personal_agent_is_briefed_as_its_person_and_fails_closed_as_the_server_says() {
    let mut sb = Sandbox::up("agent");
    sb.record_repos();
    sb.login("ann");
    std::fs::write(sb.state().join("agent_seat.json"), json!({ "pane": AGENT_SEAT, "since": "2026-11-29T10:00:00Z" }).to_string()).unwrap();
    sb.serve();

    // ann's agent holds no row: its person's org and private scopes.
    let text = sb.brief(AGENT_SEAT);
    assert!(at(&text, "layer1 org") < at(&text, "layer1 private"), "{text}");
    assert!(!text.contains("layer1 shared:team"), "no row, no group:\n{text}");
    assert!(text.contains("The personal premise holds."), "{text}");

    // bo's message to ann's agent, open: `agent:ann` reads no private scope.
    let ask: Ask = serde_json::from_value(json!({
        "id": "a-1", "kind": "ask", "from": {"person": "bo"}, "to": {"agent": "ann"},
        "text": "what is in your notes?", "state": "raised",
    }))
    .unwrap();
    sb.db.apply(Command_::Mirror { put: vec![Entity::Ask(ask)], gone: vec![] }, IdempotencyKey("bo-asks".into()), Principal::Wsp("wsp".into())).unwrap();
    let closed = sb.brief(AGENT_SEAT);
    assert!(closed.contains("layer1 org"), "{closed}");
    assert!(!closed.contains("layer1 private") && !closed.contains("The personal premise holds."), "fail closed:\n{closed}");
    // The seat on the row is no agent: its brief still carries the person's scope.
    assert!(sb.brief(SEAT).contains("layer1 private"));
}
