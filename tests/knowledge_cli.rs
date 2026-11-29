//! The CLI's knowledge verbs (wsp-665), in a `wsp sandbox --fake` with a hub
//! login for ann:
//!
//! - with the daemon serving the API, `wsp knowledge init me` makes and commits
//!   the skeleton and records it, so `ls` shows the two Layer 1 files and the
//!   store's state holds the `KnowledgeRepo`; bo's `read` of ann's private
//!   document prints the line and exits the code that a document no one has
//!   gets, while ann reads it;
//! - with no daemon, `init` records the root in `state.db` itself, `lint` of
//!   the fresh skeleton exits 0, and with an undated document and a 16-row
//!   card it names both and exits 1.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

use serde_json::Value;
use wsp_store_contract::store::Reads as _;
use wsp_store_contract::{KnowledgeScope, WorkspaceId};

const WSP: &str = env!("CARGO_BIN_EXE_wsp");
const WAIT: Duration = Duration::from_secs(60);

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

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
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
    fn up(tag: &str) -> Sandbox {
        // Short: the fake backend's unix socket lives under it (macOS caps that path at 104 bytes).
        let dir = std::env::temp_dir().join(format!("kc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("kc{tag}");
        let out = bare(&outer, &home)
            .args(["sandbox", "--fake", "--json", "--name", &name])
            .env("WSP_SANDBOX_TETHER", std::process::id().to_string())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let mut env: BTreeMap<String, String> =
            v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        // Each scope's default root, inside the sandbox.
        env.insert("WSP_KNOWLEDGE".into(), dir.join("knowledge").display().to_string());
        let sb = Sandbox { name, outer, env, dir, home, daemon: None };
        let o = sb.wsp(&["init"]);
        assert!(o.status.success(), "wsp init: {}", text(&o));
        sb.login("ann");
        sb
    }

    fn wsp(&self, args: &[&str]) -> Output {
        bare(&self.env, &self.home).args(args).output().unwrap()
    }

    fn state(&self) -> PathBuf {
        PathBuf::from(&self.env["WSP_STATE"])
    }

    fn private_root(&self) -> PathBuf {
        self.dir.join("knowledge").join("private")
    }

    /// A hub login for `user`, as `wsp login` writes it; read, never dialled.
    fn login(&self, user: &str) {
        let path = self.home.join(".config/wsp/hubs.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = format!(r#"{{"url":"tls://127.0.0.1:1","token":"t","user":"{user}","at":"2026-11-29T10:00:00Z"}}"#);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    }

    /// The daemon, serving the API, once its listen file is written.
    fn start_daemon(&mut self) {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let out = std::fs::File::create(self.dir.join("daemon.out")).unwrap();
        let err = out.try_clone().unwrap();
        let mut c = bare(&self.env, &self.home);
        c.arg("daemon").env("WSP_API_PORT", port.to_string()).stdout(out).stderr(err);
        self.daemon = Some(c.spawn().unwrap());
        let end = Instant::now() + WAIT;
        while !self.state().join(wsp_api::LISTEN_FILE).exists() || !self.state().join(wsp_api::TOKEN_FILE).exists() {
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

    fn repo_root(&self) -> Option<String> {
        let db = wsp_store_sqlite::SqliteStore::open_read_only(self.state().join("state.db")).unwrap();
        let (state, _) = db.snapshot().unwrap();
        state.knowledge.get(&KnowledgeScope::Workspace(WorkspaceId::Private)).map(|r| r.root.clone())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
        let _ = bare(&self.outer, &self.home).args(["sandbox", "rm", &self.name]).output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn init_me_then_ls_shows_layer_1_and_a_private_document_reads_as_a_missing_one_to_bo() {
    let mut sb = Sandbox::up("api");
    sb.start_daemon();

    let o = sb.wsp(&["knowledge", "init", "me"]);
    assert!(o.status.success(), "init me: {}\n{}", text(&o), sb.daemon_out());
    let root = sb.private_root();
    for f in ["layer1/premises.md", "layer1/routing.md"] {
        assert!(root.join(f).is_file(), "{f} is made");
    }
    assert!(root.join("layer2").is_dir(), "layer2/ is made");
    let root_text = root.canonicalize().unwrap().display().to_string();
    assert_eq!(sb.repo_root().as_deref(), Some(root_text.as_str()), "state holds the KnowledgeRepo");

    // The daemon's watch records the head; `ls` lists the head's documents.
    let end = Instant::now() + WAIT;
    let listed = loop {
        let o = sb.wsp(&["knowledge", "ls"]);
        assert!(o.status.success(), "ls: {}", text(&o));
        let out = String::from_utf8_lossy(&o.stdout).to_string();
        if out.contains("routing.md") || Instant::now() > end {
            break out;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    for f in ["layer1/premises.md", "layer1/routing.md"] {
        let line = listed.lines().find(|l| l.ends_with(f)).unwrap_or_else(|| panic!("ls shows {f}:\n{listed}"));
        assert!(line.starts_with("private  layer 1  ") && line.contains("  v1  "), "{line}");
    }
    let o = sb.wsp(&["knowledge", "ls", "--json"]);
    let docs: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(docs.as_array().map(Vec::len), Some(2), "{docs}");

    // Ann's private document, committed.
    std::fs::write(
        root.join("layer2/secret.md"),
        "---\nid: secret\ntitle: secret\nscope: private\nlayer: 2\ndate: 2026-11-29\nversion: 1\nsummary: secret.\nstatus: draft\n---\n\nThe deploy key is 4711.\n",
    )
    .unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "secret"]);
    let o = sb.wsp(&["knowledge", "read", "secret"]);
    assert!(o.status.success(), "ann reads her private document: {}", text(&o));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("4711") && out.lines().next().unwrap().contains("layer2/secret.md  draft"), "{out}");

    // Bo, on ann's wsp: hers and one nobody has read the same.
    sb.login("bo");
    let hers = sb.wsp(&["knowledge", "read", "secret"]);
    let none = sb.wsp(&["knowledge", "read", "no-such-document"]);
    assert!(!hers.status.success(), "bo read ann's private document: {}", text(&hers));
    assert_eq!(hers.status.code(), none.status.code(), "the same exit");
    assert_eq!(text(&hers), text(&none), "the same line");
    assert!(!text(&hers).contains("4711") && !text(&hers).contains("secret"), "{}", text(&hers));
}

#[test]
fn lint_names_an_undated_document_and_a_16_row_card_and_passes_a_clean_scope() {
    let sb = Sandbox::up("lint");
    // No daemon: init records the root in state.db itself.
    let o = sb.wsp(&["knowledge", "init", "me"]);
    assert!(o.status.success(), "init me: {}", text(&o));
    assert!(sb.repo_root().is_some(), "state holds the KnowledgeRepo with no daemon");

    let o = sb.wsp(&["knowledge", "lint", "me"]);
    assert_eq!(o.status.code(), Some(0), "the fresh skeleton is clean: {}", text(&o));
    let o = sb.wsp(&["knowledge", "lint"]);
    assert_eq!(o.status.code(), Some(0), "every recorded scope is clean: {}", text(&o));

    let root = sb.private_root();
    std::fs::write(
        root.join("layer2/ports.md"),
        "---\nid: ports\ntitle: Ports\nscope: private\nlayer: 2\nversion: 1\nsummary: Which ports.\n---\n\nPorts.\n",
    )
    .unwrap();
    let card = std::fs::read_to_string(root.join("layer1/routing.md")).unwrap();
    let extra: String = (1..=12).map(|i| format!("| Question {i} | premises | personal | 1.0 |\n")).collect();
    std::fs::write(root.join("layer1/routing.md"), format!("{card}{extra}")).unwrap();

    let o = sb.wsp(&["knowledge", "lint", "me"]);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(out.lines().any(|l| l.starts_with("private  undated  layer2/ports.md:")), "{out}");
    let over = out.lines().find(|l| l.starts_with("private  over_budget  layer1/routing.md:")).unwrap_or_else(|| panic!("{out}"));
    assert!(over.contains("16 rows") && over.contains("move to Layer 2") && over.contains("\"Question 12\""), "{over}");
    assert_eq!(out.lines().count(), 2, "one finding a line, nothing else: {out}");

    let o = sb.wsp(&["knowledge", "lint", "me", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    let found: Value = serde_json::from_slice(&o.stdout).unwrap();
    let rules: Vec<&str> = found.as_array().unwrap().iter().map(|f| f["rule"].as_str().unwrap()).collect();
    assert_eq!(rules, ["over_budget", "undated"]);
}
