//! The daemon hands its API the spoke's membership (wsp-1095): the store's
//! fold never writes `State::members` (the mirror refuses `hub.member.set`),
//! so the server reads who is in which shared workspace from
//! `$WSP_STATE/hub/members.json`, as the sync worker keeps it, beside the
//! store's own (`wsp_server::Config::members`). Read for each scope resolved,
//! so a membership kept after the daemon started is seen without a restart.
//!
//! A `wsp sandbox --fake` store with a `shared:team` row claimed by a seat,
//! the org's, `shared:team`'s and the private scope's repos recorded in its
//! `state.db`, a hub login (whose wsp this is) and a real `wsp daemon` serving
//! the API, which `wsp brief --session` reads Layer 1 through (wsp-666):
//!
//! - ann's seat, while members.json keeps no `shared:team` for her, gets no
//!   group block; once it keeps her a member, the same daemon gives the seat
//!   the group's Layer 1 block, between the org's and the person's;
//! - bo's seat, where members.json names ann and cy in `shared:team` and not
//!   bo, gets no group block.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use wsp_api::{LISTEN_FILE, TOKEN_FILE};
use wsp_server::{Composed, Mode};
use wsp_store_contract::*;
// `Command` is the process builder here; the store's command is this.
use wsp_store_contract::Command as Command_;

const WSP: &str = env!("CARGO_BIN_EXE_wsp");
const WAIT: Duration = Duration::from_secs(60);
const SEAT: &str = "cpd-77";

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

/// What records the repos: the composed domain, with the hub's
/// `hub.user.add` drafted and folded so `user` is the hub admin who owns the
/// org's and `shared:team`'s scopes (`wsp_machines::knowledge`). It folds no
/// `hub.member.set`: the membership under test is members.json's alone, and
/// the daemon opens the same state.db over its own `Composed`.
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

struct Sandbox {
    name: String,
    outer: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    dir: PathBuf,
    home: PathBuf,
    daemon: Option<Child>,
}

impl Sandbox {
    /// A fake sandbox with a `shared:team` row claimed by [`SEAT`], each
    /// scope's repo recorded in the state.db the daemon opens, logged in to
    /// the hub as `user`, and no members.json yet.
    fn up(tag: &str, user: &str) -> Sandbox {
        // Short: the fake backend's unix socket lives under it, and macOS caps that path at 104 bytes.
        let dir = std::env::temp_dir().join(format!("km-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("km{tag}");
        let out = bare(&outer, &home)
            .args(["sandbox", "--fake", "--json", "--name", &name])
            .env("WSP_SANDBOX_TETHER", std::process::id().to_string())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let env = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        let sb = Sandbox { name, outer, env, dir, home, daemon: None };
        sb.wsp(&["init"]);

        // The row, filed in `shared:team` (the spoke's filing check is not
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

        // Each scope's repo, recorded in the state.db the daemon opens.
        {
            let domain = Arc::new(Admin(Composed::new(Mode::Mirrored)));
            let db = wsp_store_sqlite::SqliteStore::open(sb.state().join("state.db"), domain).unwrap();
            let by = Principal::Person(user.into());
            db.apply(Command_::HubUserAdd { name: UserName(user.into()), admin: true }, IdempotencyKey("admin".into()), by.clone()).unwrap();
            let team = KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("team".into())));
            let private = KnowledgeScope::Workspace(WorkspaceId::Private);
            for (scope, text, tag) in [(KnowledgeScope::Org, "org", "org"), (team, "shared:team", "team"), (private, "private", "personal")] {
                let root = sb.dir.join("knowledge").join(tag);
                repo(&root, text, tag);
                let set = Command_::KnowledgeRepoSet { scope, root: root.display().to_string() };
                db.apply(set, IdempotencyKey(format!("set-{tag}")), by.clone()).unwrap();
            }
        }
        sb.login(user);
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

    /// A hub login for `user`, as `wsp login` writes it. Read, never dialled:
    /// the url answers nothing, so no sync turn rewrites members.json.
    fn login(&self, user: &str) {
        let path = self.home.join(".config/wsp/hubs.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = format!(r#"{{"url":"tls://127.0.0.1:1","token":"t","user":"{user}","at":"2026-11-29T10:00:00Z"}}"#);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    }

    /// `$WSP_STATE/hub/members.json` as the sync worker keeps it
    /// (`wsp_spoke::hub_members::Members`): `user`'s shared workspaces, and
    /// the other members of each.
    fn members(&self, user: &str, with: &[(&str, &[&str])]) {
        let dir = self.state().join("hub");
        std::fs::create_dir_all(&dir).unwrap();
        let workspaces: Vec<&str> = with.iter().map(|(w, _)| *w).collect();
        let others: BTreeMap<&str, &[&str]> = with.iter().copied().collect();
        let body = json!({ "user": user, "workspaces": workspaces, "with": others, "at": 1_764_410_400 });
        std::fs::write(dir.join("members.json"), body.to_string()).unwrap();
    }

    /// A real `wsp daemon` on a free port, waited for until its API listens.
    fn start_daemon(&mut self) {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let out = std::fs::File::create(self.dir.join("daemon.out")).unwrap();
        let err = out.try_clone().unwrap();
        let mut c = bare(&self.env, &self.home);
        c.arg("daemon").env("WSP_API_PORT", port.to_string()).stdout(out).stderr(err);
        self.daemon = Some(c.spawn().unwrap());
        let state = self.state();
        let end = Instant::now() + WAIT;
        while !(state.join(LISTEN_FILE).exists() && state.join(TOKEN_FILE).exists()) {
            if let Some(status) = self.daemon.as_mut().and_then(|d| d.try_wait().unwrap()) {
                panic!("the daemon exited ({status}) before it listened: {}", self.daemon_out());
            }
            assert!(Instant::now() < end, "the daemon's API did not listen within {WAIT:?}: {}", self.daemon_out());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn daemon_out(&self) -> String {
        std::fs::read_to_string(self.dir.join("daemon.out")).unwrap_or_default()
    }

    /// `wsp brief --session` in [`SEAT`], once the daemon's API gives it the
    /// org's block (so a brief that missed the API is not taken for an answer).
    fn brief(&self) -> String {
        let end = Instant::now() + WAIT;
        loop {
            let out = bare(&self.env, &self.home).args(["brief", "--session"]).env("WSP_SEAT_ID", SEAT).output().unwrap();
            assert!(out.status.success(), "wsp brief --session: {}", String::from_utf8_lossy(&out.stderr));
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            if text.contains("layer1 org") {
                return text;
            }
            assert!(Instant::now() < end, "no Layer 1 from the daemon within {WAIT:?}:\n{text}\n{}", self.daemon_out());
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn stop_daemon(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.stop_daemon();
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
fn a_members_seat_gets_the_groups_layer1_from_the_daemon_once_members_json_keeps_her() {
    let mut sb = Sandbox::up("in", "ann");
    sb.members("ann", &[]);
    sb.start_daemon();

    // Kept a member of nothing: the org's and her own, no group.
    let before = sb.brief();
    assert!(at(&before, "layer1 org") < at(&before, "layer1 private"), "{before}");
    assert!(!before.contains("layer1 shared:team") && !before.contains("The team premise holds."), "not yet a member:\n{before}");

    // The sync worker keeps her in `shared:team`: the same daemon, no restart.
    sb.members("ann", &[("shared:team", &["cy"])]);
    let text = sb.brief();
    let (org, group, person) = (at(&text, "layer1 org"), at(&text, "layer1 shared:team"), at(&text, "layer1 private"));
    assert!(org < group && group < person, "org, group, person:\n{text}");
    let block = &text[group..person];
    let (premise, row) = (at(block, "The team premise holds."), at(block, "| team question | team-doc |"));
    assert!(premise < row, "premises, then the card:\n{block}");
}

#[test]
fn a_non_members_seat_gets_no_group_block_from_the_daemon() {
    let mut sb = Sandbox::up("out", "bo");
    // What the spoke keeps names ann and cy in `shared:team`, and not bo.
    sb.members("ann", &[("shared:team", &["cy"])]);
    sb.start_daemon();

    let text = sb.brief();
    assert!(at(&text, "layer1 org") < at(&text, "layer1 private"), "bo's own scopes:\n{text}");
    assert!(!text.contains("layer1 shared:team") && !text.contains("The team premise holds."), "bo is no member:\n{text}");
}
