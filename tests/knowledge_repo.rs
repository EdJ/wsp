//! The repos of record (wsp-663, docs/knowledge-layers.md's storage rule):
//! the daemon's watch over a scope's repo, against a real `state.db` under
//! the server's composed domain and a real git repo.
//!
//! - A commit in the scope's repo is exactly one `knowledge.moved`, with the
//!   new head, within 2 s; [`Repos::read`] at the earlier commit gives the
//!   earlier text; the head's lint is in `cycle.log`.
//! - A second with no change starts no child process and applies no command.
//! - With no `KnowledgeRepo` recorded the watch does nothing.
//!
//! `src/knowledge.rs` is taken in whole: the binary has no library to link.

#[path = "../src/knowledge.rs"]
mod knowledge;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wsp_server::knowledge::{self as reader, At, Repos};
use wsp_server::{Composed, Mode, SharedStore};
use wsp_store::store::Store;
use wsp_store_contract::*;

/// A fresh directory of its own, gone when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let base = std::env::var_os("WSP_SCRATCH").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d = base.join(format!("knowledge-repo-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn doc(version: u64, body: &str) -> String {
    format!(
        "---\nid: ports\ntitle: Ports\nscope: private\nlayer: 2\ndate: 2026-11-29\nversion: {version}\nsummary: Which ports are taken.\n---\n{body}\n"
    )
}

/// Write `ports.md` and commit it; the new head.
fn commit(root: &Path, version: u64, body: &str) -> String {
    std::fs::write(root.join("ports.md"), doc(version, body)).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", &format!("v{version}")]);
    git(root, &["rev-parse", "HEAD"])
}

fn open_db(dir: &Path) -> SharedStore {
    let domain = Arc::new(Composed::new(Mode::Owned));
    Arc::new(wsp_store_sqlite::SqliteStore::open(dir.join("state.db"), domain).unwrap())
}

fn store_at(dir: &Path) -> Store {
    let (root, state) = (dir.join("wsp"), dir.join("state"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    Store::at(root, state)
}

/// The heads `knowledge.moved` said, in order.
fn moved(db: &SharedStore) -> Vec<String> {
    db.events_after(EventId(0), 100_000)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == EventKind::KnowledgeMoved)
        .filter_map(|e| e.payload.get("head").and_then(|h| h.as_str()).map(str::to_string))
        .collect()
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> Option<Duration> {
    let t = Instant::now();
    while t.elapsed() < limit {
        if done() {
            return Some(t.elapsed());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done().then(|| t.elapsed())
}

/// Wait until the watch has looked at least `n` more times.
fn ticks(watch: &knowledge::Watch, n: usize) {
    let from = watch.counts.ticks.load(Ordering::SeqCst);
    wait_until(Duration::from_secs(10), || watch.counts.ticks.load(Ordering::SeqCst) >= from + n)
        .expect("the watch keeps ticking");
}

#[test]
fn a_commit_is_one_knowledge_moved_within_two_seconds_and_the_earlier_text_stays_readable() {
    let dir = Dir::new("moved");
    let repo = dir.0.join("private");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let first = commit(&repo, 1, "8080 is the API.");

    let db = open_db(&dir.0);
    let store = store_at(&dir.0);
    let scope = KnowledgeScope::Workspace(WorkspaceId::Private);
    let set = Command::KnowledgeRepoSet { scope: scope.clone(), root: repo.display().to_string() };
    db.apply(set, IdempotencyKey("set".into()), Principal::Person("p".into())).unwrap();

    let watch = knowledge::start(&store, db.clone());
    // At start-up the recorded repo has no head yet: the watch says the one it is at.
    wait_until(Duration::from_secs(2), || moved(&db) == [first.clone()])
        .unwrap_or_else(|| panic!("the first look says the head it is at: {:?}", moved(&db)));

    let second = commit(&repo, 2, "8080 is the API; 8081 is the hub.");
    let took = wait_until(Duration::from_secs(2), || moved(&db).len() >= 2)
        .unwrap_or_else(|| panic!("no knowledge.moved within 2 s of the commit: {:?}", moved(&db)));
    assert!(took <= Duration::from_secs(2), "{took:?}");
    ticks(&watch, 2);
    assert_eq!(moved(&db), [first.clone(), second.clone()], "exactly one knowledge.moved, with the new head");
    let (state, _) = db.snapshot().unwrap();
    assert_eq!(state.knowledge[&scope].head.as_deref(), Some(second.as_str()), "the state is at the new head");

    // The head's lint is in cycle.log; the document is clean, so it found nothing.
    let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
    let short = &second[..12];
    assert!(log.contains(&format!("knowledge: private moved to {short}; 0 lint finding(s)")), "cycle.log: {log}");

    // A second with no change: no child, no command, no event.
    let (children, applied, head) =
        (watch.counts.children.load(Ordering::SeqCst), watch.counts.applied.load(Ordering::SeqCst), db.head().unwrap());
    ticks(&watch, 2);
    assert_eq!(watch.counts.children.load(Ordering::SeqCst), children, "a quiet second starts no child");
    assert_eq!(watch.counts.applied.load(Ordering::SeqCst), applied, "a quiet second applies no command");
    assert_eq!(db.head().unwrap(), head, "a quiet second writes no event");
    drop(watch);

    // Reading back, at head, at the earlier commit and at a version.
    let repos = Repos::new(state.knowledge.clone());
    assert_eq!(repos.read(&scope, "ports.md", &At::Head).unwrap(), doc(2, "8080 is the API; 8081 is the hub."));
    assert_eq!(repos.read(&scope, "ports.md", &At::Commit(first.clone())).unwrap(), doc(1, "8080 is the API."));
    assert_eq!(repos.read(&scope, "ports", &At::Version(1)).unwrap(), doc(1, "8080 is the API."), "by id, at its version");
    assert_eq!(repos.list(&scope).unwrap(), ["ports.md"]);
    let hits = repos.grep(&scope, "8081").unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].path, "ports.md");
    let load = repos.load(&scope, wsp_knowledge::Layer::Two).unwrap();
    assert_eq!(load.docs.len(), 1);
    assert_eq!(load.tokens, doc(2, "8080 is the API; 8081 is the hub.").chars().count() / 4);
    assert!(load.fits);
    assert_eq!(repos.open(&scope).unwrap().head.as_deref(), Some(second.as_str()));
}

#[test]
fn with_no_knowledge_repo_recorded_the_watch_does_nothing() {
    let dir = Dir::new("none");
    let db = open_db(&dir.0);
    let store = store_at(&dir.0);
    let head = db.head().unwrap();
    let watch = knowledge::start(&store, db.clone());
    ticks(&watch, 2);
    assert_eq!(watch.counts.children.load(Ordering::SeqCst), 0);
    assert_eq!(watch.counts.applied.load(Ordering::SeqCst), 0);
    assert_eq!(db.head().unwrap(), head, "no event");
    let log = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
    assert!(!log.contains("knowledge:"), "cycle.log: {log}");
}

#[test]
fn a_head_is_read_through_loose_and_packed_refs_and_a_folder_inside_a_repo() {
    let dir = Dir::new("refs");
    let repo = dir.0.join("r");
    std::fs::create_dir_all(repo.join("knowledge")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    assert_eq!(reader::head_of(&repo), None, "no commit yet");
    let head = commit(&repo, 1, "x");
    assert_eq!(reader::head_of(&repo).as_deref(), Some(head.as_str()), "a loose ref");
    git(&repo, &["pack-refs", "--all"]);
    assert!(!repo.join(".git/refs/heads/main").exists(), "the ref is packed");
    assert_eq!(reader::head_of(&repo).as_deref(), Some(head.as_str()), "a packed ref");
    assert_eq!(reader::head_of(&repo.join("knowledge")).as_deref(), Some(head.as_str()), "a folder in a repo");
}

#[test]
fn a_scope_is_a_path_safe_directory_under_wsp_knowledge() {
    assert_eq!(reader::dir_name(&KnowledgeScope::Workspace(WorkspaceId::Private)), "private");
    assert_eq!(reader::dir_name(&KnowledgeScope::Org), "org");
    let shared = KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("team a".into())));
    assert_eq!(reader::dir_name(&shared), "shared-team-a");
}
