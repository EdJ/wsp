//! `wsp knowledge init org` and `init <group>` on a spoke (wsp-1097): an org
//! or group scope is an active hub admin's (`wsp_machines::knowledge`), and a
//! spoke's store folds no hub user, so the owner rule reads what the hub last
//! said of the login in `$WSP_STATE/hub/members.json` (`admin`, as the sync
//! worker keeps it) beside the store's own users. The hub stays the authority.
//!
//! A `wsp sandbox --fake` store, a hub login, a members.json as the sync
//! worker writes it, and the real `wsp` binary, with no test-only domain:
//!
//! - ann, whom the hub last said is an admin, records the org's and
//!   `shared:team`'s repos;
//! - bo, whom it said is no admin, is refused both, with why, and nothing is
//!   recorded; so is bo where the file kept is ann's (another login's).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use serde_json::{json, Value};
use wsp_server::{Composed, Mode};
use wsp_store_contract::store::Reads as _;
use wsp_store_contract::{KnowledgeScope, SharedName, WorkspaceId};

const WSP: &str = env!("CARGO_BIN_EXE_wsp");

/// `wsp` with none of this seat's own `WSP_*`, `COMPOUND_*` or `CLAUDE*`, and
/// `home` for both `HOME` and the hub home, so no developer's login is read.
fn bare(env: &BTreeMap<String, String>, home: &Path) -> Command {
    let mut c = Command::new(WSP);
    for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("WSP_") || k.starts_with("COMPOUND_") || k.starts_with("CLAUDE")) {
        c.env_remove(k);
    }
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        c.env_remove(k);
    }
    for (k, v) in [("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@t"), ("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@t")] {
        c.env(k, v);
    }
    c.envs(env).env("HOME", home).env("WSP_HUB_HOME", home).env_remove("XDG_CONFIG_HOME");
    c
}

struct Sandbox {
    name: String,
    outer: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    dir: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    /// A fake sandbox logged in to the hub as `user`, with no members.json yet.
    fn up(tag: &str, user: &str) -> Sandbox {
        // Short: the fake backend's unix socket lives under it, and macOS caps that path at 104 bytes.
        let dir = std::env::temp_dir().join(format!("ka-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("ka{tag}");
        let out = bare(&outer, &home)
            .args(["sandbox", "--fake", "--json", "--name", &name])
            .env("WSP_SANDBOX_TETHER", std::process::id().to_string())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let env = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        let sb = Sandbox { name, outer, env, dir, home };
        let out = sb.run(&["init"]);
        assert!(out.status.success(), "wsp init: {}", String::from_utf8_lossy(&out.stderr));
        sb.login(user);
        sb
    }

    fn state(&self) -> PathBuf {
        PathBuf::from(&self.env["WSP_STATE"])
    }

    fn run(&self, args: &[&str]) -> Output {
        bare(&self.env, &self.home).args(args).output().unwrap()
    }

    /// A hub login for `user`, as `wsp login` writes it. Read, never dialled:
    /// the url answers nothing, so no sync turn rewrites members.json.
    fn login(&self, user: &str) {
        let path = self.home.join(".config/wsp/hubs.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = format!(r#"{{"url":"tls://127.0.0.1:1","token":"t","user":"{user}","at":"2026-12-01T10:00:00Z"}}"#);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    }

    /// `$WSP_STATE/hub/members.json` as the sync worker keeps it
    /// (`wsp_spoke::hub_members::Members`): `user` a member of `shared:team`,
    /// and whether the hub holds them an active admin.
    fn members(&self, user: &str, admin: bool) {
        let dir = self.state().join("hub");
        std::fs::create_dir_all(&dir).unwrap();
        let body = json!({ "user": user, "workspaces": ["shared:team"], "with": {}, "admin": admin, "at": 1_764_583_200 });
        std::fs::write(dir.join("members.json"), body.to_string()).unwrap();
    }

    /// `wsp knowledge init <scope> --root <dir>/k/<scope> --json`.
    fn init(&self, scope: &str) -> (Output, PathBuf) {
        let root = self.dir.join("k").join(scope);
        let out = self.run(&["knowledge", "init", scope, "--root", &root.display().to_string(), "--json"]);
        (out, root)
    }

    /// The repos the state.db records, by scope, as the root it has.
    fn recorded(&self) -> BTreeMap<KnowledgeScope, String> {
        let db = wsp_store_sqlite::SqliteStore::open(self.state().join("state.db"), Arc::new(Composed::new(Mode::Mirrored))).unwrap();
        let (state, _) = db.snapshot().unwrap();
        state.knowledge.into_iter().map(|(scope, repo)| (scope, repo.root)).collect()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = bare(&self.outer, &self.home).args(["sandbox", "rm", &self.name]).output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn team() -> KnowledgeScope {
    KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("team".into())))
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn a_hub_admin_records_the_orgs_and_a_groups_repo_with_no_test_domain() {
    let sb = Sandbox::up("adm", "ann");
    sb.members("ann", true);

    let (org, org_root) = sb.init("org");
    assert!(org.status.success(), "init org: {}", text(&org));
    let said: Value = serde_json::from_slice(&org.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(&org)));
    assert_eq!(said["scope"], "org", "{said}");
    let (group, group_root) = sb.init("team");
    assert!(group.status.success(), "init team: {}", text(&group));

    let recorded = sb.recorded();
    let canon = |p: &Path| p.canonicalize().unwrap().display().to_string();
    assert_eq!(recorded.get(&KnowledgeScope::Org), Some(&canon(&org_root)), "{recorded:?}");
    assert_eq!(recorded.get(&team()), Some(&canon(&group_root)), "{recorded:?}");
}

#[test]
fn a_non_admin_is_refused_the_orgs_and_a_groups_repo() {
    let sb = Sandbox::up("non", "bo");
    sb.members("bo", false);
    for scope in ["org", "team"] {
        let (out, _) = sb.init(scope);
        assert_eq!(out.status.code(), Some(1), "init {scope} by a non-admin: {}", text(&out));
        let why = text(&out);
        assert!(why.contains("is a hub admin's") && why.contains("has not said bo is one"), "init {scope}: {why}");
    }

    // What is kept is another login's: it says nothing of bo.
    sb.members("ann", true);
    let (out, _) = sb.init("org");
    assert_eq!(out.status.code(), Some(1), "init org by bo on ann's members.json: {}", text(&out));
    assert!(sb.recorded().is_empty(), "nothing recorded: {:?}", sb.recorded());

    // Her own scope is still a person's.
    let (me, _) = sb.init("me");
    assert!(me.status.success(), "init me: {}", text(&me));
}
