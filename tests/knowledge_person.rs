//! The daemon tells its API whose wsp this is (wsp-1094): the user logged in
//! to the hub here is `wsp_server::Config::person`, so `knowledge.*` reads of
//! the private scope answer that person and nobody else.
//!
//! A `wsp sandbox --fake` store, its private scope a git repo recorded in its
//! `state.db`, and a real `wsp daemon` serving the API:
//!
//! - with a hub login for ann (`hubs.json` in the sandbox's home), a
//!   `knowledge.read` by `person:ann` of the private document answers it, and
//!   the same read by `person:bo` is `not_found`;
//! - with no login, the read by `person:ann` is `not_found`: no person, and the
//!   private scope fails closed.

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use wsp_api::{
    Answer, ApiToken, Call, Code, Connection, Failure, Frame, Hello, KnowledgeDoc, Listen, Outcome, ReqId, Request, Verb,
    LISTEN_FILE, PROTOCOL, TOKEN_FILE,
};
use wsp_server::tcp::Tcp;
use wsp_server::{Composed, Mode};
use wsp_store_contract::*;
// `Command` is the process builder here; the store's command is this.
use wsp_store_contract::Command as Command_;

const WSP: &str = env!("CARGO_BIN_EXE_wsp");
const WAIT: Duration = Duration::from_secs(60);
const SECRET: &str = "The deploy key is 4711. Tell no one.";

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

fn git(root: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn private() -> KnowledgeScope {
    KnowledgeScope::Workspace(WorkspaceId::Private)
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
    /// A fake sandbox whose private scope is a repo holding `secret.md`.
    fn up(tag: &str) -> Sandbox {
        // Short: the fake backend's unix socket lives under it, and macOS caps that path at 104 bytes.
        let dir = std::env::temp_dir().join(format!("kp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let outer: BTreeMap<String, String> = [
            ("WSP_HOME".to_string(), dir.join("store").display().to_string()),
            ("WSP_STATE".to_string(), dir.join("state").display().to_string()),
        ]
        .into();
        bare(&outer, &home).arg("init").output().unwrap();
        let name = format!("kp{tag}");
        let out = bare(&outer, &home)
            .args(["sandbox", "--fake", "--json", "--name", &name])
            .env("WSP_SANDBOX_TETHER", std::process::id().to_string())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("sandbox json: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        let env = v["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
        let sb = Sandbox { name, outer, env, dir, home, daemon: None };
        let o = bare(&sb.env, &sb.home).arg("init").output().unwrap();
        assert!(o.status.success(), "wsp init: {}", String::from_utf8_lossy(&o.stderr));

        // The private scope's repo, recorded in the state.db the daemon opens.
        let repo = sb.dir.join("private");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let text = format!(
            "---\nid: secret\ntitle: secret\nscope: private\nlayer: 2\ndate: 2026-11-29\nversion: 1\nsummary: secret.\nstatus: draft\n---\n\n{SECRET}\n"
        );
        std::fs::write(repo.join("secret.md"), text).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "secret"]);
        {
            let domain = Arc::new(Composed::new(Mode::Mirrored));
            let db = wsp_store_sqlite::SqliteStore::open(sb.state().join("state.db"), domain).unwrap();
            let set = Command_::KnowledgeRepoSet { scope: private(), root: repo.display().to_string() };
            db.apply(set, IdempotencyKey("set".into()), Principal::Person("ann".into())).unwrap();
        }
        sb
    }

    fn state(&self) -> PathBuf {
        PathBuf::from(&self.env["WSP_STATE"])
    }

    /// A hub login for `user`, as `wsp login` writes it: 0600, a url and the user.
    /// The url answers nothing; the login is read, never dialled, for the person.
    fn login(&self, user: &str) {
        let path = self.home.join(".config/wsp/hubs.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = format!(r#"{{"url":"tls://127.0.0.1:1","token":"t","user":"{user}","at":"2026-11-29T10:00:00Z"}}"#);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    }

    fn start_daemon(&mut self) {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let out = std::fs::File::create(self.dir.join("daemon.out")).unwrap();
        let err = out.try_clone().unwrap();
        let mut c = bare(&self.env, &self.home);
        c.arg("daemon").env("WSP_API_PORT", port.to_string()).stdout(out).stderr(err);
        self.daemon = Some(c.spawn().unwrap());
    }

    fn daemon_out(&self) -> String {
        std::fs::read_to_string(self.dir.join("daemon.out")).unwrap_or_default()
    }

    /// A connection to the daemon's API as `by`, once it listens.
    fn connect(&mut self, by: Principal) -> Client {
        let state = self.state();
        let end = Instant::now() + WAIT;
        let (listen, token) = loop {
            let listen = std::fs::read_to_string(state.join(LISTEN_FILE)).ok().and_then(|t| serde_json::from_str::<Listen>(&t).ok());
            let token = std::fs::read_to_string(state.join(TOKEN_FILE)).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
            if let (Some(l), Some(t)) = (listen, token) {
                break (l, t);
            }
            if let Some(status) = self.daemon.as_mut().and_then(|d| d.try_wait().unwrap()) {
                panic!("the daemon exited ({status}) before it listened: {}", self.daemon_out());
            }
            assert!(Instant::now() < end, "the daemon's API did not listen within {WAIT:?}: {}", self.daemon_out());
            std::thread::sleep(Duration::from_millis(100));
        };
        let addr: SocketAddr = listen.addrs[0].parse().unwrap();
        let mut conn = Tcp::dial(addr, WAIT).unwrap();
        let hello = Frame::Hello(Hello { token: ApiToken(token), by: by.clone(), client: "knowledge_person".into(), protocol: PROTOCOL });
        conn.send(&hello).unwrap();
        match conn.recv(WAIT).unwrap() {
            Some(Frame::Welcome(_)) => {}
            other => panic!("expected a welcome, got {other:?}"),
        }
        Client { conn, by, next: 1 }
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

struct Client {
    conn: Tcp,
    by: Principal,
    next: u64,
}

impl Client {
    fn read(&mut self, doc: &str) -> std::result::Result<KnowledgeDoc, Failure> {
        let id = ReqId(self.next);
        self.next += 1;
        let verb = Verb::KnowledgeRead { doc: doc.into(), at: None, scope: None };
        let req = Request { v: PROTOCOL, id, key: None, by: self.by.clone(), call: Call::Verb(verb) };
        self.conn.send(&Frame::Request(req)).unwrap();
        loop {
            match self.conn.recv(WAIT).unwrap() {
                Some(Frame::Reply(r)) if r.id == id => {
                    return match r.outcome {
                        Outcome::Ok(Answer::KnowledgeRead(d)) => Ok(d),
                        Outcome::Ok(other) => panic!("expected knowledge.read, got {other:?}"),
                        Outcome::Err(f) => Err(f),
                    }
                }
                None => {}
                Some(_) => {}
            }
        }
    }
}

fn not_found(r: std::result::Result<KnowledgeDoc, Failure>, what: &str) {
    match r {
        Err(f) => assert_eq!(f.code, Code::NotFound, "{what}: {f:?}"),
        Ok(d) => panic!("{what} was answered: {d:?}"),
    }
}

#[test]
fn with_a_hub_login_for_ann_the_private_scope_answers_ann_and_not_bo() {
    let mut sb = Sandbox::up("in");
    sb.login("ann");
    sb.start_daemon();

    let mut ann = sb.connect(Principal::Person("ann".into()));
    let doc = ann.read("secret").unwrap_or_else(|f| panic!("ann's read of her private document: {f:?}\n{}", sb.daemon_out()));
    assert_eq!((doc.meta.scope.clone(), doc.path.as_str()), (private(), "secret.md"));
    assert!(doc.text.as_deref().unwrap_or_default().contains(SECRET), "{doc:?}");

    let mut bo = sb.connect(Principal::Person("bo".into()));
    not_found(bo.read("secret"), "bo's read of ann's private document");
    not_found(bo.read("secret.md"), "bo's read of it by path");
}

#[test]
fn with_no_login_the_private_scope_is_not_found_to_ann() {
    let mut sb = Sandbox::up("out");
    assert!(!sb.home.join(".config/wsp/hubs.json").exists(), "the home starts with a login");
    sb.start_daemon();

    let mut ann = sb.connect(Principal::Person("ann".into()));
    not_found(ann.read("secret"), "ann's read of the private document with no login");
}
