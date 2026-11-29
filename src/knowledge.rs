//! The daemon's watch over the repos of record (docs/knowledge-layers.md, the
//! storage rule; wsp-663): the truth is files, one git repo per scope, and
//! everything else is rebuilt from them.
//!
//! The reader, `Repos` (open, list, read, load, grep) with `head_of` and the
//! default roots, is `wsp_server::knowledge` (wsp-1093), where the server's
//! `knowledge.*` verbs reach it; the watch reads a head and a commit's files
//! through it and has no git reader of its own.
//!
//! [`start`] is the daemon's half: once a second, in process, it reads each
//! recorded repo's head by reading its refs, as `Store::fingerprint` reads
//! mtimes, and starts no child. When a head moved it applies
//! `knowledge.moved` as the instance and writes that head's lint findings
//! (wsp-660) to `cycle.log`. It fixes nothing. Which repos are recorded it
//! follows from the store's event log, so a second with nothing new reads one
//! number from the store and a few small files from disk.

// `Counts` and `Watch`'s fields are read by tests/knowledge_repo.rs alone.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use wsp_server::knowledge::{files_at, head_of};
use wsp_server::SharedStore;
use wsp_store::store::Store;
use wsp_store_contract::{
    Command, EventId, EventKind, IdempotencyKey, KnowledgeRepo, KnowledgeScope, Principal, Subject,
};

/// How often the daemon reads each repo's head.
pub const EVERY: Duration = Duration::from_secs(1);

/// The principal the daemon moves a head as: the instance (wsp-662's `knowledge.moved`).
pub const INSTANCE: &str = "daemon";

// ---- the daemon's watch ----------------------------------------------------

/// What the watch has done, for a test to read: children started (only on a
/// move, for the lint) and `knowledge.moved` applied.
#[derive(Debug, Default)]
pub struct Counts {
    pub children: AtomicUsize,
    pub applied: AtomicUsize,
    pub ticks: AtomicUsize,
}

/// A running watch: its thread, the flag that stops it and its [`Counts`].
pub struct Watch {
    pub stop: Arc<AtomicBool>,
    pub counts: Arc<Counts>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// The recorded repos, followed from the event log.
struct Follow {
    repos: BTreeMap<KnowledgeScope, KnowledgeRepo>,
    seen: EventId,
}

impl Follow {
    fn snapshot(db: &SharedStore) -> Option<Follow> {
        let (state, seen) = db.snapshot().ok()?;
        Some(Follow { repos: state.knowledge, seen })
    }

    /// Fold the events since the last look; a log that no longer reaches back
    /// that far is read whole again.
    fn catch_up(&mut self, db: &SharedStore) {
        let Ok(head) = db.head() else { return };
        while self.seen < head {
            match db.events_after(self.seen, 1000) {
                Ok(events) if events.is_empty() => break,
                Ok(events) => {
                    for e in &events {
                        self.seen = e.id;
                        let Subject::KnowledgeRepo(scope) = &e.subject else { continue };
                        match e.kind {
                            EventKind::KnowledgeRepoSet => {
                                if let Ok(r) = serde_json::from_value::<KnowledgeRepo>(e.payload.clone()) {
                                    self.repos.insert(scope.clone(), r);
                                }
                            }
                            EventKind::KnowledgeMoved => {
                                let h = e.payload.get("head").and_then(|h| h.as_str()).map(str::to_string);
                                if let Some(r) = self.repos.get_mut(scope) {
                                    r.head = h;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Err(_) => {
                    if let Some(fresh) = Follow::snapshot(db) {
                        *self = fresh;
                    }
                    break;
                }
            }
        }
    }
}

/// One look: each recorded repo whose head is not the one recorded gets its
/// `knowledge.moved` and its lint in `cycle.log`.
fn tick(store: &Store, db: &SharedStore, follow: &mut Follow, counts: &Counts) {
    follow.catch_up(db);
    let moved: Vec<(KnowledgeScope, PathBuf, String)> = follow
        .repos
        .iter()
        .filter_map(|(scope, r)| {
            let root = PathBuf::from(&r.root);
            let now = head_of(&root)?;
            (r.head.as_deref() != Some(now.as_str())).then(|| (scope.clone(), root, now))
        })
        .collect();
    for (scope, root, head) in moved {
        let key = IdempotencyKey(format!("knowledge.moved:{scope}:{head}:{}", follow.seen.0));
        let cmd = Command::KnowledgeMoved { scope: scope.clone(), head: head.clone() };
        match db.apply(cmd, key, Principal::Wsp(INSTANCE.into())) {
            Ok(_) => {
                counts.applied.fetch_add(1, Ordering::SeqCst);
                if let Some(r) = follow.repos.get_mut(&scope) {
                    r.head = Some(head.clone());
                }
                say_lint(store, &scope, &root, &head, counts);
            }
            Err(e) => {
                wsp_store::store::log_line(store, &format!("knowledge: {scope} moved to {head}, not recorded ({e:?})"));
                // Said once: the next look tries again only when the head moves again.
                if let Some(r) = follow.repos.get_mut(&scope) {
                    r.head = Some(head.clone());
                }
            }
        }
    }
}

fn say_lint(store: &Store, scope: &KnowledgeScope, root: &Path, head: &str, counts: &Counts) {
    let short = &head[..head.len().min(12)];
    // One `ls-tree`, then a `show` per document.
    counts.children.fetch_add(1, Ordering::SeqCst);
    let files = files_at(root, head);
    if let Ok(files) = &files {
        counts.children.fetch_add(files.len(), Ordering::SeqCst);
    }
    match files.map(|files| {
        let refs: Vec<wsp_knowledge::File> = files.iter().map(|(p, t)| wsp_knowledge::File { path: p, text: t }).collect();
        wsp_knowledge::lint(&refs)
    }) {
        Ok(found) => {
            wsp_store::store::log_line(
                store,
                &format!("knowledge: {scope} moved to {short}; {} lint finding(s)", found.len()),
            );
            for f in &found {
                wsp_store::store::log_line(store, &format!("knowledge: {scope} {short} {} {}: {}", f.name(), f.path, f.detail));
            }
        }
        Err(e) => wsp_store::store::log_line(store, &format!("knowledge: {scope} moved to {short}; not linted ({e})")),
    }
}

/// Start the watch: a thread that looks at once and then every [`EVERY`].
/// With no repo recorded it reads the store's event head once a second and
/// does nothing else.
pub fn start(store: &Store, db: SharedStore) -> Watch {
    let (root, state) = (store.root.clone(), store.state.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let counts = Arc::new(Counts::default());
    let (flag, c) = (stop.clone(), counts.clone());
    let handle = std::thread::Builder::new()
        .name("knowledge".into())
        .spawn(move || {
            let store = Store::at(root, state); // a Store is not Send: built here
            let mut follow = None;
            while !flag.load(Ordering::SeqCst) {
                if follow.is_none() {
                    follow = Follow::snapshot(&db);
                }
                if let Some(f) = follow.as_mut() {
                    tick(&store, &db, f, &c);
                }
                c.ticks.fetch_add(1, Ordering::SeqCst);
                for _ in 0..(EVERY.as_millis() / 50) {
                    if flag.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        })
        .expect("the knowledge thread starts");
    Watch { stop, counts, handle: Some(handle) }
}
