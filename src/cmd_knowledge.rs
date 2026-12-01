//! `wsp knowledge`: the CLI's knowledge verbs (docs/knowledge-layers.md,
//! phase 1; wsp-665).
//!
//! - `init [me|<group>|org] [--root PATH]` makes a scope's skeleton
//!   (`layer1/premises.md`, `layer1/routing.md` with the spec's four authority
//!   rows, `layer2/`), commits it in the repo at the root (made when there is
//!   none) and records the root with `knowledge.repo.set`, applied to
//!   `state.db` (the API runs no knowledge command; the daemon's watch follows
//!   the event log and finds it there).
//! - `ls [scope]`, `read <doc> [--at VERSION]`, `load <scope> [--layer 1|2]`
//!   and `grep <pattern> [scope]` are wsp-664's `knowledge.*` verbs, asked of
//!   the daemon's API as the caller (`person:<login>`, or `agent:<login>` in
//!   the agent's seat). With no API answering, the same verbs are answered here
//!   over `state.db` read-only, by the same code the server runs
//!   (`wsp_server::knowledge::answer`), with the login as the store's person.
//!   Each item is a line of scope, layer, date, version and path, and `draft`
//!   or `superseded` where it is one. A document in no scope the caller may
//!   read prints what a missing one prints, and exits the same.
//! - `lint [scope] [--root PATH]` is wsp-660's lint over the files in a
//!   scope's root as they are on disk (what is about to be committed): a
//!   finding a line, exit 1 where there is one. `over_budget` names what to
//!   move to Layer 2.
//! - `test <scope> --questions FILE` is wsp-667's question harness
//!   (`crate::knowledge_test`): one fresh seat per question, one at a time.
//!   Each of the four reading verbs above notes its call for that harness
//!   (`knowledge_test::note_call`) when the seat's environment asks.
//!
//! A scope is written `me` (or `private`), `org`, `shared:<name>`, or a bare
//! group name for `shared:<name>`. wsp-knowledge's `Scope` and the contract's
//! `KnowledgeScope` meet through their shared text form, never a second
//! mapping (the governor's rule on this row).

use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use wsp_api::{Answer, Code, KnowledgeHit, KnowledgeMeta, Verb};
use wsp_store_contract::store::{Commands as _, Reads as _};
use wsp_store_contract::{
    Command, IdempotencyKey, KnowledgeScope, Principal, Refusal, SharedName, State, WorkspaceId,
};

use crate::base::args::Args;
use crate::store::Store;

const USAGE: &str = "usage: wsp knowledge init [me|<group>|org] [--root PATH] | ls [scope] | read <doc> [--at VERSION] [--scope S] \
| load <scope> [--layer 1|2] | grep <pattern> [scope] | lint [scope] [--root PATH]   (each takes --json) \
| test <scope> --questions FILE [--baseline RESULTS.json] [--out DIR] [--timeout SECS] | test --judge RESULTS.json <n> <verdict>";

/// What `read` prints for a document in no scope the caller may read, the
/// same whether it exists elsewhere or nowhere, so the line says nothing of
/// another engineer's private documents.
pub const NO_DOCUMENT: &str = "wsp knowledge read: no such document in a knowledge scope you may read";

/// How long a verb waits for the daemon's API before it answers here.
const DIAL_WAIT: Duration = Duration::from_secs(2);

/// The principal a caller with no login reads as: it may read no scope.
const NOBODY: &str = "knowledge";

// ---- scopes and callers ----------------------------------------------------

/// `me`/`private`, `org`, `shared:<name>`, or a group's bare name.
pub fn scope_of(word: &str) -> Result<KnowledgeScope, String> {
    let w = word.trim();
    match w {
        "" => Err("no scope: me, <group> or org".into()),
        "me" | "private" => Ok(KnowledgeScope::Workspace(WorkspaceId::Private)),
        "org" => Ok(KnowledgeScope::Org),
        _ if w.starts_with("shared:") => w.parse(),
        _ if w.contains([':', '/', ' ']) => Err(format!("`{w}` is no scope: me, <group>, shared:<group> or org")),
        _ => Ok(KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName(w.to_string())))),
    }
}

/// The scope as wsp-knowledge writes it in front matter: the same text.
fn doc_scope(scope: &KnowledgeScope) -> wsp_knowledge::Scope {
    scope.to_string().parse().expect("the contract's scope text is wsp-knowledge's (wsp-661)")
}

fn login() -> Option<String> {
    crate::address::logged_in_user().map(|u| u.trim().to_string()).filter(|u| !u.is_empty())
}

/// Who reads: `person:<login>`, `agent:<login>` in the agent's seat, and with
/// no login a principal that may read no scope.
fn caller(store: &Store) -> Principal {
    crate::cmd_agent_mandate::caller(store).map(|c| c.by).unwrap_or_else(|| Principal::Wsp(NOBODY.into()))
}

// ---- asking the knowledge verbs --------------------------------------------

/// Why a verb has no answer.
enum Fail {
    /// `not_found`: the scope or document is in nothing the caller may read.
    NotFound(String),
    Other(String),
}

impl Fail {
    fn text(&self) -> &str {
        match self {
            Fail::NotFound(t) | Fail::Other(t) => t,
        }
    }
}

fn from_failure(f: wsp_api::Failure) -> Fail {
    match (f.code, f.refusal) {
        (Code::NotFound, _) | (_, Some(Refusal::NotFound { .. })) => Fail::NotFound(f.text),
        (_, Some(r)) => Fail::Other(format!("{r:?}")),
        (code, None) => Fail::Other(format!("{code:?}: {}", f.text)),
    }
}

fn from_client(e: wsp_client::Error) -> Fail {
    match e {
        wsp_client::Error::Failed(f) => from_failure(f),
        wsp_client::Error::Refused(Refusal::NotFound { subject }) => Fail::NotFound(format!("not found: {subject:?}")),
        other => Fail::Other(other.to_string()),
    }
}

/// The store's state, read-only from `state.db`; empty where there is none.
fn state_of(store: &Store) -> State {
    wsp_store_sqlite::SqliteStore::open_read_only(store.state.join("state.db"))
        .ok()
        .and_then(|db| db.snapshot().ok())
        .map(|(s, _)| s)
        .unwrap_or_default()
}

/// One `knowledge.*` verb, asked of the daemon's API as the caller; with no
/// API answering, answered here by the server's own code over `state.db` and
/// the spoke's membership, as the daemon hands it the server (wsp-1095).
fn ask(store: &Store, verb: Verb) -> Result<Answer, Fail> {
    let by = caller(store);
    if let Ok(mut client) = wsp_client::Client::dial(&store.state, by.clone(), DIAL_WAIT) {
        return match verb {
            Verb::KnowledgeList { scope } => client.knowledge_list(scope).map(Answer::KnowledgeList),
            Verb::KnowledgeRead { doc, at, scope } => client.knowledge_read(&doc, at.as_deref(), scope).map(Answer::KnowledgeRead),
            Verb::KnowledgeLoad { scope, layer } => {
                client.knowledge_load(scope, layer).map(|(docs, tokens, fits)| Answer::KnowledgeLoad { docs, tokens, fits })
            }
            Verb::KnowledgeGrep { pattern, scope } => client.knowledge_grep(&pattern, scope).map(Answer::KnowledgeGrep),
            other => return Err(Fail::Other(format!("not a knowledge verb: {other:?}"))),
        }
        .map_err(from_client);
    }
    let state = state_of(store);
    // The instance the daemon's server names itself (wsp_server::Config's default).
    let members = crate::daemon::spoke_members(store);
    wsp_server::knowledge::answer_with(&state, &members, login().as_deref(), "wsp", &by, verb).map_err(from_failure)
}

/// `scope`'s Layer 1 as `(path, text)`, read as the caller through the same
/// path the knowledge verbs take ([`ask`]: the API, else in-process), and
/// noted as no call: the question harness briefs its seats with it (wsp-667).
pub fn layer1_docs(store: &Store, scope: &KnowledgeScope) -> Result<Vec<(String, String)>, String> {
    match ask(store, Verb::KnowledgeLoad { scope: scope.clone(), layer: 1 }) {
        Ok(Answer::KnowledgeLoad { docs, .. }) => Ok(docs.into_iter().filter_map(|d| Some((d.path, d.text?))).collect()),
        Ok(other) => Err(format!("answered {other:?}")),
        Err(f) => Err(f.text().to_string()),
    }
}

// ---- lines -----------------------------------------------------------------

/// `private  layer 1  2026-11-29  v1  layer1/premises.md  draft`: what every
/// item says, `-` for what its document does not say.
fn line(meta: &KnowledgeMeta, path: &str) -> String {
    let layer = meta.layer.map(|l| format!("layer {l}")).unwrap_or_else(|| "layer -".into());
    let date = meta.date.clone().unwrap_or_else(|| "-".into());
    let version = meta.version.map(|v| format!("v{v}")).unwrap_or_else(|| "v-".into());
    let mut out = format!("{}  {layer}  {date}  {version}  {path}", meta.scope);
    if let Some(s) = meta.status.as_deref().filter(|s| matches!(*s, "draft" | "superseded")) {
        out.push_str("  ");
        out.push_str(s);
    }
    out
}

/// A call the question harness's seat made, with the documents it answered
/// with (wsp-667); nothing unless the seat's environment asks for it. A grep's
/// documents are named once each, however many of their lines matched.
fn noted<'a>(verb: &str, docs: impl IntoIterator<Item = (&'a str, &'a KnowledgeMeta)>) {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for (path, meta) in docs {
        if !seen.contains(&path) {
            seen.push(path);
            out.push(crate::knowledge_test::document(path, meta));
        }
    }
    crate::knowledge_test::note_call(verb, out, false);
}

/// A call that found nothing the caller may read.
fn missed(verb: &str) {
    crate::knowledge_test::note_call(verb, Vec::new(), true);
}

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn fail(json: bool, verb: &str, text: &str, code: i32) -> i32 {
    match json {
        true => print_json(&json!({ "error": text })),
        false => eprintln!("wsp knowledge {verb}: {text}"),
    }
    code
}

// ---- the verbs -------------------------------------------------------------

pub fn knowledge(store: &Store, args: &Args) -> i32 {
    let sub = args.rest.first().map(String::as_str).unwrap_or_default();
    let rest: Vec<&str> = args.rest.iter().skip(1).map(String::as_str).collect();
    match sub {
        "init" => init(store, args, &rest),
        "ls" | "list" => ls(store, args, &rest),
        "read" => read(store, args, &rest),
        "load" => load(store, args, &rest),
        "grep" => grep(store, args, &rest),
        "lint" => lint(store, args, &rest),
        "test" => crate::knowledge_test::test(store, args, &rest),
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

fn optional_scope(rest: &[&str], at: usize) -> Result<Option<KnowledgeScope>, String> {
    rest.get(at).map(|w| scope_of(w)).transpose()
}

fn ls(store: &Store, args: &Args, rest: &[&str]) -> i32 {
    let json = args.json();
    let scope = match optional_scope(rest, 0) {
        Ok(s) => s,
        Err(e) => return fail(json, "ls", &e, 2),
    };
    match ask(store, Verb::KnowledgeList { scope }) {
        Ok(Answer::KnowledgeList(docs)) => {
            noted("ls", docs.iter().map(|d| (d.path.as_str(), &d.meta)));
            match json {
                true => print_json(&json!(docs)),
                false if docs.is_empty() => println!("no knowledge documents you may read"),
                false => docs.iter().for_each(|d| println!("{}", line(&d.meta, &d.path))),
            }
            0
        }
        Ok(other) => fail(json, "ls", &format!("answered {other:?}"), 2),
        Err(f @ Fail::NotFound(_)) => {
            missed("ls");
            fail(json, "ls", f.text(), 1)
        }
        Err(f) => fail(json, "ls", f.text(), 2),
    }
}

fn read(store: &Store, args: &Args, rest: &[&str]) -> i32 {
    let json = args.json();
    let Some(doc) = rest.first() else { return fail(json, "read", "which document? wsp knowledge read <doc>", 2) };
    let scope = match args.get("scope").map(|s| scope_of(&s)).transpose() {
        Ok(s) => s,
        Err(e) => return fail(json, "read", &e, 2),
    };
    let verb = Verb::KnowledgeRead { doc: doc.to_string(), at: args.get("at"), scope };
    match ask(store, verb) {
        Ok(Answer::KnowledgeRead(d)) => {
            noted("read", [(d.path.as_str(), &d.meta)]);
            match json {
                true => print_json(&json!(d)),
                false => {
                    let at = d.meta.head.as_deref().map(|h| format!("  at {}", &h[..h.len().min(12)])).unwrap_or_default();
                    println!("{}{at}\n", line(&d.meta, &d.path));
                    print!("{}", d.text.as_deref().unwrap_or_default());
                }
            }
            0
        }
        Ok(other) => fail(json, "read", &format!("answered {other:?}"), 2),
        // One line and one exit for out of scope and missing alike.
        Err(Fail::NotFound(_)) => {
            missed("read");
            match json {
                true => print_json(&json!({ "error": NO_DOCUMENT })),
                false => eprintln!("{NO_DOCUMENT}"),
            }
            1
        }
        Err(f) => fail(json, "read", f.text(), 2),
    }
}

fn load(store: &Store, args: &Args, rest: &[&str]) -> i32 {
    let json = args.json();
    let Some(word) = rest.first() else { return fail(json, "load", "which scope? wsp knowledge load <scope> [--layer 1|2]", 2) };
    let scope = match scope_of(word) {
        Ok(s) => s,
        Err(e) => return fail(json, "load", &e, 2),
    };
    let layer = match args.get("layer").as_deref().unwrap_or("1") {
        "1" => 1,
        "2" => 2,
        other => return fail(json, "load", &format!("layer `{other}`: 1 or 2"), 2),
    };
    match ask(store, Verb::KnowledgeLoad { scope, layer }) {
        Ok(Answer::KnowledgeLoad { docs, tokens, fits }) => {
            noted("load", docs.iter().map(|d| (d.path.as_str(), &d.meta)));
            match json {
                true => print_json(&json!({ "docs": docs, "tokens": tokens, "fits": fits })),
                false => {
                    for d in &docs {
                        println!("{}\n", line(&d.meta, &d.path));
                        let text = d.text.as_deref().unwrap_or_default();
                        print!("{text}");
                        if !text.ends_with('\n') {
                            println!();
                        }
                        println!();
                    }
                    let fit = if fits { "fits a context" } else { "does not fit a context: search it instead" };
                    println!("{} document(s), about {tokens} tokens: {fit}", docs.len());
                }
            }
            0
        }
        Ok(other) => fail(json, "load", &format!("answered {other:?}"), 2),
        Err(f @ Fail::NotFound(_)) => {
            missed("load");
            fail(json, "load", f.text(), 1)
        }
        Err(f) => fail(json, "load", f.text(), 2),
    }
}

fn grep(store: &Store, args: &Args, rest: &[&str]) -> i32 {
    let json = args.json();
    let Some(pattern) = rest.first() else { return fail(json, "grep", "what pattern? wsp knowledge grep <pattern> [scope]", 2) };
    let scope = match optional_scope(rest, 1) {
        Ok(s) => s,
        Err(e) => return fail(json, "grep", &e, 2),
    };
    match ask(store, Verb::KnowledgeGrep { pattern: pattern.to_string(), scope }) {
        Ok(Answer::KnowledgeGrep(hits)) => {
            noted("grep", hits.iter().map(|h| (h.path.as_str(), &h.meta)));
            match json {
                true => print_json(&json!(hits)),
                false => hits.iter().for_each(|h: &KnowledgeHit| println!("{}:{}: {}", line(&h.meta, &h.path), h.line, h.text)),
            }
            // As grep: 1 where nothing matched.
            i32::from(hits.is_empty())
        }
        Ok(other) => fail(json, "grep", &format!("answered {other:?}"), 2),
        Err(f @ Fail::NotFound(_)) => {
            missed("grep");
            fail(json, "grep", f.text(), 1)
        }
        Err(f) => fail(json, "grep", f.text(), 2),
    }
}

// ---- init ------------------------------------------------------------------

/// Where `scope`'s repo is: `--root`, else the root recorded, else the default.
fn root_of(store: &Store, args: &Args, scope: &KnowledgeScope) -> PathBuf {
    if let Some(r) = args.get("root").filter(|r| !r.trim().is_empty()) {
        let p = PathBuf::from(r);
        return match p.is_absolute() {
            true => p,
            false => std::env::current_dir().map(|d| d.join(&p)).unwrap_or(p),
        };
    }
    match state_of(store).knowledge.get(scope) {
        Some(r) => PathBuf::from(&r.root),
        None => wsp_server::knowledge::default_root(scope),
    }
}

fn premises(scope: &KnowledgeScope, date: &str) -> String {
    let s = doc_scope(scope);
    format!(
        "---\nid: premises\ntitle: Premises\nscope: {s}\nlayer: 1\ndate: {date}\nversion: 1\n\
summary: What this scope always holds true. An agent loads it whole.\nstatus: accepted\n---\n\n\
# Premises\n\nWhat {s} owns, how it works, and what never changes without its owner. \
Keep it under {} words: detail moves to Layer 2 with one line pointing to it.\n",
        wsp_knowledge::PREMISES_WORDS
    )
}

/// The routing card: the spec's four authority rows (docs/knowledge-layers.md,
/// "When scopes disagree").
fn routing(scope: &KnowledgeScope, date: &str) -> String {
    let row = |kind: &str, source: &str, authority: wsp_knowledge::Authority| wsp_knowledge::Route {
        kind: kind.into(),
        source: source.into(),
        authority: authority.as_str().into(),
        trust: "1.0".into(),
    };
    use wsp_knowledge::Authority::*;
    let card = wsp_knowledge::Card {
        rows: vec![
            row("Policy, security, spend", "premises", Org),
            row("How this group works", "premises", Group),
            row("How I like to work", "premises", Personal),
            row("Facts about current work", "`wsp show <row> --json`", Live),
        ],
    };
    format!(
        "---\nid: routing\ntitle: Routing card\nscope: {}\nlayer: 1\ndate: {date}\nversion: 1\n\
summary: Which scope answers each kind of question. Live facts are fetched, never stored.\nstatus: accepted\n---\n\n\
# Routing card\n\n{}",
        doc_scope(scope),
        card.render()
    )
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Process::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .map_err(|e| format!("git: {e}"))?;
    match out.status.success() {
        true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
        false => Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())),
    }
}

/// `knowledge.repo.set` as the caller's person, applied to `state.db` here:
/// the API runs only the orders machine's commands, and the daemon, which
/// follows the event log, reads the record from the same file (a store's
/// cached state is keyed to the file's own fold point).
///
/// An org or group scope is an active hub admin's. The spoke's store folds no
/// hub user, so the owner rule also reads what the hub last said of this
/// login in `$WSP_STATE/hub/members.json` (wsp-1097; the sync worker keeps it
/// on every turn that reaches the hub): the hub stays the authority.
fn record(store: &Store, scope: &KnowledgeScope, root: &str) -> Result<(), String> {
    // The owner rule reads a person; with no login, the user here.
    let who = login().or_else(|| std::env::var("USER").ok().filter(|u| !u.is_empty())).unwrap_or_else(|| "me".into());
    let admins = crate::hub_members::Members::read(store).map(|m| m.admins(&who)).unwrap_or_default();
    let by = Principal::Person(who.clone());
    let key = IdempotencyKey(format!("knowledge.repo.set:{scope}:{root}:{}", crate::util::now_iso()));
    let domain = Arc::new(wsp_server::Composed::new(crate::orders::server_mode(crate::orders::mode())).with_admins(admins));
    let db = wsp_store_sqlite::SqliteStore::open(store.state.join("state.db"), domain).map_err(|e| format!("state.db: {e:?}"))?;
    let cmd = Command::KnowledgeRepoSet { scope: scope.clone(), root: root.to_string() };
    db.apply(cmd, key, by).map(|_| ()).map_err(|e| match &e {
        // The knowledge machine's NOT_OWNER (wsp_machines, which this crate does not link).
        wsp_store_contract::Error::Refused(Refusal::Illegal { state, .. }) if state == "not_owner" => format!(
            "refused: the {scope} scope is a hub admin's, and the hub has not said {who} is one (a sync that reaches the hub keeps what it says; an admin makes one with `wsp hub user admin {who}`)"
        ),
        _ => format!("refused: {e:?}"),
    })
}

fn init(store: &Store, args: &Args, rest: &[&str]) -> i32 {
    let json = args.json();
    let scope = match scope_of(rest.first().copied().unwrap_or("me")) {
        Ok(s) => s,
        Err(e) => return fail(json, "init", &e, 2),
    };
    let root = root_of(store, args, &scope);
    let date = crate::util::now_iso().chars().take(10).collect::<String>();
    let files: [(&str, String); 3] = [
        ("layer1/premises.md", premises(&scope, &date)),
        ("layer1/routing.md", routing(&scope, &date)),
        ("layer2/.gitkeep", String::new()),
    ];
    let mut made = Vec::new();
    let mut kept = Vec::new();
    for (path, text) in &files {
        let at = root.join(path);
        if at.exists() {
            kept.push(*path);
            continue;
        }
        if let Err(e) = at.parent().map(std::fs::create_dir_all).unwrap_or(Ok(())).and_then(|_| std::fs::write(&at, text)) {
            return fail(json, "init", &format!("{}: {e}", at.display()), 2);
        }
        made.push(*path);
    }
    if git(&root, &["rev-parse", "--is-inside-work-tree"]).is_err() {
        if let Err(e) = git(&root, &["init", "-q"]) {
            return fail(json, "init", &e, 2);
        }
    }
    let paths: Vec<&str> = files.iter().map(|(p, _)| *p).collect();
    let mut add = vec!["add", "--"];
    add.extend(&paths);
    if let Err(e) = git(&root, &add) {
        return fail(json, "init", &e, 2);
    }
    let mut staged = vec!["diff", "--cached", "--quiet", "--"];
    staged.extend(&paths);
    let committed = match git(&root, &staged) {
        Ok(_) => None, // nothing new: the skeleton is committed already
        Err(_) => {
            let msg = format!("knowledge: the {scope} scope's skeleton");
            let mut commit = vec!["commit", "-q", "-m", msg.as_str(), "--"];
            commit.extend(&paths);
            if let Err(e) = git(&root, &commit) {
                return fail(json, "init", &e, 2);
            }
            git(&root, &["rev-parse", "HEAD"]).ok()
        }
    };
    let root_text = root.canonicalize().unwrap_or(root.clone()).display().to_string();
    if let Err(e) = record(store, &scope, &root_text) {
        return fail(json, "init", &format!("the skeleton is at {root_text}, but its root is not recorded: {e}"), 1);
    }
    match json {
        true => print_json(&json!({ "scope": scope, "root": root_text, "made": made, "kept": kept, "commit": committed })),
        false => {
            println!("{scope}: {root_text}");
            for p in &made {
                println!("  made {p}");
            }
            for p in &kept {
                println!("  kept {p}");
            }
            match &committed {
                Some(c) => println!("  committed {}", &c[..c.len().min(12)]),
                None => println!("  nothing new to commit"),
            }
            println!("  recorded: knowledge.repo.set {scope}");
        }
    }
    0
}

// ---- lint ------------------------------------------------------------------

/// Every `.md` under `root` as it is on disk, by path from the root, `.git`
/// left out, in path order.
fn files_on_disk(root: &Path) -> Result<Vec<(String, String)>, String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let p = e.path();
            if e.file_type()?.is_dir() {
                if e.file_name() != ".git" {
                    walk(root, &p, out)?;
                }
            } else if p.extension().is_some_and(|x| x == "md") {
                let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                out.push((rel, std::fs::read_to_string(&p)?));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, root, &mut out).map_err(|e| format!("{}: {e}", root.display()))?;
    out.sort();
    Ok(out)
}

/// What an `over_budget` says to move to Layer 2: a card's rows past the
/// budget, by their kind of question; the premises' last sections (by their
/// headings) that hold the words over, or the last words where it has none.
fn to_move(path: &str, text: &str, over: usize) -> String {
    let doc = wsp_knowledge::Doc::parse(text);
    if path.rsplit('/').next() == Some(wsp_knowledge::ROUTING) {
        let rows = wsp_knowledge::Card::parse(doc.body()).rows;
        let kinds: Vec<String> = rows.iter().skip(wsp_knowledge::CARD_ROWS).map(|r| format!("\"{}\"", r.kind)).collect();
        return format!("move to Layer 2: the row(s) {}", kinds.join(", "));
    }
    let mut sections: Vec<(String, usize)> = Vec::new();
    for l in doc.body().lines() {
        match l.trim_start().strip_prefix("## ") {
            Some(h) => sections.push((h.trim().to_string(), 0)),
            None => match sections.last_mut() {
                Some(s) => s.1 += wsp_knowledge::words(l),
                None => {}
            },
        }
    }
    let mut picked = Vec::new();
    let mut freed = 0;
    for (h, n) in sections.iter().rev() {
        if freed >= over {
            break;
        }
        picked.push(format!("\"{h}\""));
        freed += n;
    }
    match freed >= over && !picked.is_empty() {
        true => {
            picked.reverse();
            format!("move to Layer 2: the section(s) {}, each left as one line pointing to it", picked.join(", "))
        }
        false => format!("move to Layer 2: about {over} words of detail, each part left as one line pointing to it"),
    }
}

fn lint(store: &Store, args: &Args, rest: &[&str]) -> i32 {
    let json = args.json();
    let scopes: Vec<(KnowledgeScope, PathBuf)> = match optional_scope(rest, 0) {
        Err(e) => return fail(json, "lint", &e, 2),
        Ok(Some(s)) => vec![(s.clone(), root_of(store, args, &s))],
        Ok(None) if args.get("root").is_some() => {
            let s = KnowledgeScope::Workspace(WorkspaceId::Private);
            vec![(s.clone(), root_of(store, args, &s))]
        }
        Ok(None) => state_of(store).knowledge.into_values().map(|r| (r.scope, PathBuf::from(r.root))).collect(),
    };
    if scopes.is_empty() {
        return fail(json, "lint", "no knowledge scope is recorded: `wsp knowledge init` first, or name one", 2);
    }
    let mut found: Vec<Value> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for (scope, root) in &scopes {
        let files = match files_on_disk(root) {
            Ok(f) => f,
            Err(e) => return fail(json, "lint", &e, 2),
        };
        let refs: Vec<wsp_knowledge::File> = files.iter().map(|(p, t)| wsp_knowledge::File { path: p, text: t }).collect();
        for f in wsp_knowledge::lint(&refs) {
            let mut v = f.json();
            v["scope"] = json!(scope);
            let mut said = format!("{scope}  {}  {}: {}", f.name(), f.path, f.detail);
            if let Some(over) = f.over {
                let text = files.iter().find(|(p, _)| *p == f.path).map(|(_, t)| t.as_str()).unwrap_or_default();
                let mv = to_move(&f.path, text, over);
                said.push_str(&format!("; {mv}"));
                v["move"] = json!(mv);
            }
            lines.push(said);
            found.push(v);
        }
    }
    match json {
        true => print_json(&json!(found)),
        false if lines.is_empty() => {
            let names: Vec<String> = scopes.iter().map(|(s, _)| s.to_string()).collect();
            println!("{}: no findings", names.join(", "));
        }
        false => lines.iter().for_each(|l| println!("{l}")),
    }
    i32::from(!found.is_empty())
}

pub const VERBS: &[crate::verbs::Verb] = &[crate::verbs::Verb {
    names: &["knowledge"],
    run: knowledge,
    help: &[
        crate::verbs::Help {
            section: crate::verbs::Section::Knowledge,
            order: 10,
            text: r##"  wsp knowledge init [me|<group>|org] [--root PATH] [--json]
                                    make a scope's skeleton (layer1/premises.md,
                                    layer1/routing.md with the four authority
                                    rows, layer2/), commit it, and record its root"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Knowledge,
            order: 20,
            text: r##"  wsp knowledge ls [scope] [--json]
                                    the documents you may read: scope, layer,
                                    date, version, path, and draft or superseded
  wsp knowledge list [scope] [--json]
                                    the same as ls"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Knowledge,
            order: 30,
            text: r##"  wsp knowledge read <doc> [--at VERSION] [--scope S] [--json]
                                    one document whole, by path or id, at its
                                    head or a version; one you may not read is
                                    answered as one that does not exist"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Knowledge,
            order: 40,
            text: r##"  wsp knowledge load <scope> [--layer 1|2] [--json]
                                    a scope's layer whole, with its token estimate"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Knowledge,
            order: 50,
            text: r##"  wsp knowledge grep <pattern> [scope] [--json]
                                    the documents' lines that match, each with
                                    its document's scope, layer, date and version"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Knowledge,
            order: 60,
            text: r##"  wsp knowledge lint [scope] [--root PATH] [--json]
                                    the method's findings on a scope's files as
                                    they are on disk, one a line; exits 1 on any.
                                    over_budget names what to move to Layer 2.
                                    A scope is me, <group>, shared:<group> or org"##,
        },
        crate::verbs::Help {
            section: crate::verbs::Section::Knowledge,
            order: 70,
            text: r##"  wsp knowledge test <scope> --questions FILE [--baseline RESULTS.json] [--out DIR] [--timeout SECS]
                                    ask each question of a fresh seat, one at a
                                    time ($WSP_KNOWLEDGE_AGENT, else claude -p
                                    --allowedTools 'Bash(wsp knowledge:*)'),
                                    briefed with the Layer 1 of the org, the
                                    group (for shared:<g>) and the person, as
                                    you may read it; write results.json and
                                    results.md: answer, knowledge calls, seconds
                                    and an empty verdict. --baseline prints the
                                    questions whose verdict changed
  wsp knowledge test --judge RESULTS.json <n> <verdict>
                                    set one verdict: right, wrong_routing,
                                    lacked_recall, retrieval_miss,
                                    conflict_unnamed or private_quoted
  wsp knowledge test --baseline BASE.json RESULTS.json
                                    the questions whose verdict changed"##,
        },
    ],
}];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skeleton_lints_clean_and_its_card_holds_the_four_authority_rows() {
        for scope in ["me", "platform", "org"].map(|w| scope_of(w).unwrap()) {
            let (p, r) = (premises(&scope, "2026-11-29"), routing(&scope, "2026-11-29"));
            let files = [
                wsp_knowledge::File { path: "layer1/premises.md", text: &p },
                wsp_knowledge::File { path: "layer1/routing.md", text: &r },
            ];
            assert_eq!(wsp_knowledge::lint(&files), vec![], "{scope}");
            let card = wsp_knowledge::Card::parse(wsp_knowledge::Doc::parse(&r).body());
            let authorities: Vec<&str> = card.rows.iter().map(|r| r.authority.as_str()).collect();
            assert_eq!(authorities, ["org", "group", "personal", "live"]);
            assert_eq!(wsp_knowledge::Doc::parse(&r).scope(), Some(doc_scope(&scope)));
        }
    }

    #[test]
    fn a_scope_is_me_a_group_or_org() {
        assert_eq!(scope_of("me").unwrap().to_string(), "private");
        assert_eq!(scope_of("platform").unwrap().to_string(), "shared:platform");
        assert_eq!(scope_of("shared:platform").unwrap().to_string(), "shared:platform");
        assert_eq!(scope_of("org").unwrap(), KnowledgeScope::Org);
        assert!(scope_of("a/b").is_err());
    }

    #[test]
    fn over_budget_names_the_rows_or_sections_to_move() {
        let rows: String = (1..=17).map(|i| format!("| kind {i} | premises | org | 1.0 |\n")).collect();
        let card = format!("---\nid: routing\n---\n\n| Kind of question | Source | Authority | Trust |\n| --- | --- | --- | --- |\n{rows}");
        assert_eq!(to_move("layer1/routing.md", &card, 2), "move to Layer 2: the row(s) \"kind 16\", \"kind 17\"");
        let prem = "---\nid: premises\n---\n\n## Ports\none two three\n\n## Tone\nfour five\n";
        assert!(to_move("layer1/premises.md", prem, 2).contains("\"Tone\""));
        assert!(to_move("layer1/premises.md", prem, 4).contains("\"Ports\", \"Tone\""));
    }
}
