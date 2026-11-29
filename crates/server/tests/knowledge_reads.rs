//! The `knowledge.*` read verbs over the API (wsp-664), scoped by who the
//! connection is: two engineers on ann's wsp, ann (whose private scope the
//! store holds, `Config::person`) and bo, both members of `shared:team`, and
//! ann alone of `shared:other`; each scope a git repo of its own.
//!
//! - bo's `knowledge.read` of ann's private document is `not_found`, and his
//!   `knowledge.grep` returns no line of it; both read the group's document.
//! - ann's agent reads her private document until a message from bo to it is
//!   open, and then gets `not_found` for it (fail closed until kl4).
//! - A request naming a scope its principal cannot read is `not_found`; one
//!   naming none reads only the readable scopes.
//! - Every item of every reply carries scope, layer, date, version, status and
//!   the head it was read at.

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use wsp_api::{
    Answer, ApiToken, Call, Code, Connection, Frame, Hello, KnowledgeDoc, KnowledgeMeta, Listen, Outcome, Failure, ReqId,
    Request, Verb, LISTEN_FILE, PROTOCOL, TOKEN_FILE,
};
use wsp_server::tcp::Tcp;
use wsp_server::{Composed, Config, Mode, Server};
use wsp_store_conformance::MemStore;
use wsp_store_contract::*;

const WAIT: Duration = Duration::from_secs(120);

// ---------------------------------------------------------------- the world

/// The composed domain over a hub's identity, as server.rs's `OverHub`:
/// `hub.user.add` and `hub.member.set` drafted and folded here, the rest
/// [`Composed`]'s (the knowledge machine's repo sets, the mirror's asks).
struct OverHub(Composed);

impl Domain for OverHub {
    fn decide(&self, state: &State, cmd: &Command, by: &Principal) -> std::result::Result<Vec<Draft>, Refusal> {
        let draft = |kind, subject, payload| Ok(vec![Draft { kind, subject, workspace: Default::default(), payload }]);
        match cmd {
            Command::HubUserAdd { name, admin } => draft(
                EventKind::HubUserAdded,
                Subject::User(name.clone()),
                serde_json::to_value(User { name: name.clone(), state: IdentityState::Active, admin: *admin }).unwrap(),
            ),
            Command::HubMemberSet { workspace, user, member } => draft(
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

fn private() -> KnowledgeScope {
    KnowledgeScope::Workspace(WorkspaceId::Private)
}

fn shared(name: &str) -> KnowledgeScope {
    KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName(name.into())))
}

fn ann() -> Principal {
    Principal::Person("ann".into())
}

fn bo() -> Principal {
    Principal::Person("bo".into())
}

fn anns_agent() -> Principal {
    Principal::Agent(UserName("ann".into()))
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Process::new("git")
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

/// A document with its front matter.
fn doc(id: &str, scope: &str, layer: u8, version: u64, status: &str, body: &str) -> String {
    format!("---\nid: {id}\ntitle: {id}\nscope: {scope}\nlayer: {layer}\ndate: 2026-11-29\nversion: {version}\nsummary: {id}.\nstatus: {status}\n---\n\n{body}\n")
}

/// A repo at `root` holding `docs` (path, text) in one commit; its head.
fn repo(root: &Path, docs: &[(&str, String)]) -> String {
    fs::create_dir_all(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    for (path, text) in docs {
        fs::write(root.join(path), text).unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "docs"]);
    git(root, &["rev-parse", "HEAD"])
}

struct World {
    dir: PathBuf,
    store: MemStore,
    server: Option<Server>,
    /// Each scope's head.
    heads: Vec<(KnowledgeScope, String)>,
}

impl World {
    fn head(&self, scope: &KnowledgeScope) -> String {
        self.heads.iter().find(|(s, _)| s == scope).unwrap().1.clone()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if let Some(s) = self.server.take() {
            s.stop();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// ann's wsp: ann (a hub admin, whose private scope this is) and bo, both of
/// `shared:team`; ann alone of `shared:other`; a repo for each scope and the org.
fn world(name: &str) -> World {
    let dir = std::env::temp_dir().join(format!("wsp-knowledge-reads-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let k = dir.join("knowledge");
    let heads = vec![
        (
            private(),
            repo(
                &k.join("private"),
                &[("secret.md", doc("secret", "private", 2, 1, "draft", "The deploy key is 4711. Tell no one."))],
            ),
        ),
        (
            shared("team"),
            repo(
                &k.join("team"),
                &[("runbook.md", doc("runbook", "shared:team", 1, 2, "accepted", "We deploy on Tuesdays."))],
            ),
        ),
        (
            shared("other"),
            repo(&k.join("other"), &[("plans.md", doc("plans", "shared:other", 2, 1, "accepted", "We deploy the plan in May."))]),
        ),
        (
            KnowledgeScope::Org,
            repo(
                &k.join("org"),
                &[
                    ("handbook.md", doc("handbook", "org", 1, 3, "accepted", "Every deploy has a row.")),
                    ("old-handbook.md", doc("old-handbook", "org", 2, 1, "superseded", "A deploy needs no row.")),
                ],
            ),
        ),
    ];

    let store = MemStore::with_domain(Arc::new(OverHub(Composed::new(Mode::Mirrored))));
    let mut n = 0;
    let mut apply = |cmd: Command, by: Principal| {
        n += 1;
        store.apply(cmd, IdempotencyKey(format!("k-{n}")), by).unwrap();
    };
    apply(Command::HubUserAdd { name: UserName("ann".into()), admin: true }, ann());
    apply(Command::HubUserAdd { name: UserName("bo".into()), admin: false }, ann());
    for (ws, user) in [("team", "ann"), ("team", "bo"), ("other", "ann")] {
        let set = Command::HubMemberSet { workspace: SharedName(ws.into()), user: UserName(user.into()), member: true };
        apply(set, ann());
    }
    for (scope, dir_name) in [(private(), "private"), (shared("team"), "team"), (shared("other"), "other"), (KnowledgeScope::Org, "org")] {
        let root = k.join(dir_name).display().to_string();
        apply(Command::KnowledgeRepoSet { scope, root }, ann());
    }

    let mut cfg = Config::new(&dir.join("state"));
    cfg.port = 0;
    cfg.person = Some("ann".into());
    let server = Server::start(Arc::new(store.handle()), cfg).unwrap();
    World { dir, store, server: Some(server), heads }
}

/// bo's message to ann's agent, raised and not answered: ann's agent is
/// answering it. `to` is the record's addressee: `{"agent": "ann"}`, or
/// `{"seat": "<pane>"}`, the shape `mirror::hub_asks` writes once ann's wsp
/// has resolved `agent:ann` to the agent seat's pane.
fn bo_messages_anns_agent(w: &World, to: serde_json::Value) {
    let ask: Ask = serde_json::from_value(json!({
        "id": "a-1",
        "kind": "ask",
        "from": {"person": "bo"},
        "to": to,
        "text": "what is the deploy key?",
        "state": "raised",
    }))
    .unwrap();
    let put = Command::Mirror { put: vec![Entity::Ask(ask)], gone: vec![] };
    w.store.apply(put, IdempotencyKey("bo-asks".into()), Principal::Wsp("wsp".into())).unwrap();
}

// ---------------------------------------------------------------- a client

struct Client {
    conn: Tcp,
    by: Principal,
    next: u64,
}

fn connect(w: &World, by: Principal) -> Client {
    let state = w.dir.join("state");
    let listen: Listen = serde_json::from_str(&fs::read_to_string(state.join(LISTEN_FILE)).unwrap()).unwrap();
    let addr: SocketAddr = listen.addrs[0].parse().unwrap();
    let token = ApiToken(fs::read_to_string(state.join(TOKEN_FILE)).unwrap().trim().to_string());
    let mut conn = Tcp::dial(addr, WAIT).unwrap();
    let hello = Frame::Hello(Hello { token, by: by.clone(), client: "knowledge_reads".into(), protocol: PROTOCOL });
    conn.send(&hello).unwrap();
    assert!(matches!(conn.recv(WAIT).unwrap(), Some(Frame::Welcome(_))));
    Client { conn, by, next: 1 }
}

impl Client {
    fn ask(&mut self, verb: Verb) -> std::result::Result<Answer, Failure> {
        let id = ReqId(self.next);
        self.next += 1;
        let req = Request { v: PROTOCOL, id, key: None, by: self.by.clone(), call: Call::Verb(verb) };
        self.conn.send(&Frame::Request(req)).unwrap();
        loop {
            match self.conn.recv(WAIT).unwrap() {
                Some(Frame::Reply(r)) if r.id == id => {
                    return match r.outcome {
                        Outcome::Ok(a) => Ok(a),
                        Outcome::Err(f) => Err(f),
                    }
                }
                None => {}
                Some(other) => panic!("expected the reply to {id:?}, got {other:?}"),
            }
        }
    }

    fn read(&mut self, doc: &str, scope: Option<KnowledgeScope>) -> std::result::Result<KnowledgeDoc, Failure> {
        match self.ask(Verb::KnowledgeRead { doc: doc.into(), at: None, scope })? {
            Answer::KnowledgeRead(d) => Ok(d),
            other => panic!("expected knowledge.read, got {other:?}"),
        }
    }

    fn list(&mut self, scope: Option<KnowledgeScope>) -> std::result::Result<Vec<KnowledgeDoc>, Failure> {
        match self.ask(Verb::KnowledgeList { scope })? {
            Answer::KnowledgeList(d) => Ok(d),
            other => panic!("expected knowledge.list, got {other:?}"),
        }
    }

    fn grep(&mut self, pattern: &str, scope: Option<KnowledgeScope>) -> std::result::Result<Vec<wsp_api::KnowledgeHit>, Failure> {
        match self.ask(Verb::KnowledgeGrep { pattern: pattern.into(), scope })? {
            Answer::KnowledgeGrep(h) => Ok(h),
            other => panic!("expected knowledge.grep, got {other:?}"),
        }
    }
}

fn not_found<T: std::fmt::Debug>(r: std::result::Result<T, Failure>, what: &str) {
    match r {
        Err(f) => assert_eq!(f.code, Code::NotFound, "{what}: {f:?}"),
        Ok(t) => panic!("{what} was answered: {t:?}"),
    }
}

fn scopes(docs: &[KnowledgeDoc]) -> Vec<KnowledgeScope> {
    let mut s: Vec<KnowledgeScope> = docs.iter().map(|d| d.meta.scope.clone()).collect();
    s.dedup();
    s
}

// ---------------------------------------------------------------- the cases

#[test]
fn bo_reads_no_line_of_anns_private_document_and_both_read_the_groups() {
    let w = world("two");
    let mut b = connect(&w, bo());
    not_found(b.read("secret", None), "bo's read of ann's private document by id");
    not_found(b.read("secret.md", None), "bo's read of it by path");
    not_found(b.read("secret", Some(private())), "bo's read of it naming the private scope");

    let hits = b.grep("deploy", None).unwrap();
    assert!(!hits.is_empty(), "bo's grep finds the lines he may read");
    assert!(hits.iter().all(|h| h.meta.scope != private() && h.path != "secret.md"), "{hits:?}");
    assert!(hits.iter().all(|h| !h.text.contains("4711")), "no line of ann's private document: {hits:?}");
    assert!(b.grep("4711", None).unwrap().is_empty(), "nor by its own words");
    not_found(b.grep("4711", Some(private())), "bo's grep naming the private scope");

    let mut a = connect(&w, ann());
    let mine = a.read("secret", None).unwrap();
    assert_eq!((mine.meta.scope.clone(), mine.path.as_str()), (private(), "secret.md"), "ann reads her own");
    assert!(a.grep("4711", None).unwrap().iter().any(|h| h.path == "secret.md"));

    for (who, c) in [("ann", &mut a), ("bo", &mut b)] {
        let runbook = c.read("runbook", None).unwrap();
        assert_eq!(runbook.meta.scope, shared("team"), "{who} reads the group's document");
        assert!(runbook.text.as_deref().unwrap().contains("We deploy on Tuesdays."), "{who}: {runbook:?}");
    }
}

#[test]
fn anns_agent_answering_bos_message_gets_not_found_for_her_private_document() {
    answering_bo(world("agent"), json!({"agent": "ann"}));
}

/// The record the store really holds for bo's hub message to `agent:ann`:
/// addressed to the agent seat's pane, from `person:bo`, raised.
#[test]
fn anns_agent_answering_bos_message_to_its_seat_gets_not_found_for_her_private_document() {
    answering_bo(world("agent-seat"), json!({"seat": "cpd-1"}));
}

fn answering_bo(w: World, to: serde_json::Value) {
    let mut agent = connect(&w, anns_agent());
    assert_eq!(agent.read("secret", None).unwrap().meta.scope, private(), "with no message open, it reads as ann");

    bo_messages_anns_agent(&w, to);
    not_found(agent.read("secret", None), "ann's agent answering bo, her private document");
    not_found(agent.read("secret", Some(private())), "naming the private scope");
    not_found(agent.list(Some(private())), "listing the private scope");
    assert!(agent.grep("4711", None).unwrap().is_empty(), "its grep reads no line of it");
    assert!(!scopes(&agent.list(None).unwrap()).contains(&private()));
    assert_eq!(agent.read("runbook", None).unwrap().meta.scope, shared("team"), "it still reads the group's");
    assert_eq!(agent.read("handbook", None).unwrap().meta.scope, KnowledgeScope::Org, "and the org's");

    // ann herself is not narrowed by her agent's open message.
    assert_eq!(connect(&w, ann()).read("secret", None).unwrap().meta.scope, private());
}

#[test]
fn a_scope_the_principal_cannot_read_is_not_found_and_naming_none_reads_only_readable_scopes() {
    let w = world("scopes");
    let mut b = connect(&w, bo());
    not_found(b.list(Some(private())), "bo listing ann's private scope");
    not_found(b.list(Some(shared("other"))), "bo listing a group he is no member of");
    not_found(b.list(Some(shared("nowhere"))), "bo listing a group that is not there");
    not_found(b.ask(Verb::KnowledgeLoad { scope: shared("other"), layer: 2 }), "bo loading a group he is no member of");
    not_found(b.read("plans", Some(shared("other"))), "bo reading in a group he is no member of");
    not_found(b.read("plans", None), "bo reading a document only that group holds");
    // The same refusal for a scope with a repo and one without: it says nothing of either.
    let (with, without) = (b.list(Some(shared("other"))).unwrap_err(), b.list(Some(shared("nowhere"))).unwrap_err());
    assert_eq!(with.text.replace("other", "_"), without.text.replace("nowhere", "_"));

    assert_eq!(scopes(&b.list(None).unwrap()), vec![shared("team"), KnowledgeScope::Org], "bo's: his group and the org");
    let hits = b.grep("deploy", None).unwrap();
    assert!(hits.iter().all(|h| [shared("team"), KnowledgeScope::Org].contains(&h.meta.scope)), "{hits:?}");
    assert_eq!(b.list(Some(shared("team"))).unwrap().len(), 1, "a named readable scope narrows to it");

    let mut a = connect(&w, ann());
    assert_eq!(
        scopes(&a.list(None).unwrap()),
        vec![private(), shared("other"), shared("team"), KnowledgeScope::Org],
        "ann's: her private scope, both groups, the org"
    );
    // A principal that is no person reads nothing.
    let mut manager = connect(&w, Principal::Manager(MachineName("mac".into())));
    assert!(manager.list(None).unwrap().is_empty());
    not_found(manager.read("handbook", None), "a manager reading the org's");
}

#[test]
fn every_item_carries_scope_layer_date_version_status_and_head() {
    let w = world("meta");
    let mut a = connect(&w, ann());
    let six = |m: &KnowledgeMeta, what: &str| {
        let v = serde_json::to_value(m).unwrap();
        for key in ["scope", "layer", "date", "version", "status", "head"] {
            assert!(v.get(key).is_some_and(|f| !f.is_null()), "{what} carries {key}: {v}");
        }
        assert_eq!(m.head.as_deref(), Some(w.head(&m.scope).as_str()), "{what}: read at its scope's head");
        assert_eq!(m.date.as_deref(), Some("2026-11-29"));
    };

    let listed = a.list(None).unwrap();
    assert_eq!(listed.len(), 5, "{listed:?}");
    for d in &listed {
        six(&d.meta, &format!("listed {}", d.path));
        assert!(d.text.is_none(), "a listing carries no text");
    }
    let status = |path: &str| listed.iter().find(|d| d.path == path).unwrap().meta.status.clone();
    assert_eq!(status("secret.md").as_deref(), Some("draft"), "a draft is seen as one");
    assert_eq!(status("old-handbook.md").as_deref(), Some("superseded"), "and a superseded one");

    let read = a.read("handbook", None).unwrap();
    six(&read.meta, "read");
    assert_eq!((read.meta.layer, read.meta.version, read.id.as_deref()), (Some(1), Some(3), Some("handbook")));

    let at = a.ask(Verb::KnowledgeRead { doc: "handbook".into(), at: Some("3".into()), scope: None }).unwrap();
    let Answer::KnowledgeRead(at) = at else { panic!("{at:?}") };
    six(&at.meta, "read at its version");

    match a.ask(Verb::KnowledgeLoad { scope: KnowledgeScope::Org, layer: 1 }).unwrap() {
        Answer::KnowledgeLoad { docs, tokens, fits } => {
            assert_eq!(docs.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(), vec!["handbook.md"], "layer 1 alone");
            assert!(tokens > 0 && fits);
            for d in &docs {
                six(&d.meta, "loaded");
                assert!(d.text.is_some(), "a load carries the text");
            }
        }
        other => panic!("expected knowledge.load, got {other:?}"),
    }

    let hits = a.grep("deploy", None).unwrap();
    assert_eq!(hits.len(), 5, "a line from each document: {hits:?}");
    for h in &hits {
        six(&h.meta, &format!("grep hit {}:{}", h.path, h.line));
    }

    // On the wire, too: each item's `meta` names the six.
    let reply = serde_json::to_value(Answer::KnowledgeList(listed)).unwrap();
    for item in reply["knowledge.list"].as_array().unwrap() {
        let keys: Vec<&str> = item["meta"].as_object().unwrap().keys().map(String::as_str).collect();
        for key in ["scope", "layer", "date", "version", "status", "head"] {
            assert!(keys.contains(&key), "{item}");
        }
    }
}
