//! The repos of record (docs/knowledge-layers.md, the storage rule; wsp-663):
//! the truth is files, one git repo per scope, and everything else is rebuilt
//! from them.
//!
//! A scope's repo of record is a git checkout on the store's host: the `root`
//! its [`KnowledgeRepo`] names, by default `$WSP_KNOWLEDGE/<scope>`
//! (`~/wsp-knowledge/<scope>`, [`default_root`]). A root that is a folder
//! inside another repo is allowed: its head is that repo's head. People edit
//! in a clone and push.
//!
//! [`Repos`] reads them: [`Repos::open`], [`Repos::list`], [`Repos::read`] (at
//! head, at a commit, or at a document's version, for a citation),
//! [`Repos::load`] (a layer whole, with its token estimate) and
//! [`Repos::grep`]. These run `git` and are for a verb, never the timer.
//!
//! [`start`] is the daemon's half: once a second, in process, it reads each
//! recorded repo's head by reading its refs, as `Store::fingerprint` reads
//! mtimes, and starts no child. When a head moved it applies
//! `knowledge.moved` as the instance and writes that head's lint findings
//! (wsp-660) to `cycle.log`. It fixes nothing. Which repos are recorded it
//! follows from the store's event log, so a second with nothing new reads one
//! number from the store and a few small files from disk.

// `Repos` is read by the verbs that come after it (the spec's `wsp knowledge`); the
// daemon uses the watch alone, and tests/knowledge_repo.rs the rest.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use wsp_server::SharedStore;
use wsp_store::store::Store;
use wsp_store_contract::{
    Command, EventId, EventKind, IdempotencyKey, KnowledgeRepo, KnowledgeScope, Principal, Subject, WorkspaceId,
};

/// How often the daemon reads each repo's head.
pub const EVERY: Duration = Duration::from_secs(1);

/// A layer [`fits`](Load::fits) a context when its estimate is under this many tokens.
pub const FITS_UNDER: usize = 200_000;

/// The principal the daemon moves a head as: the instance (wsp-662's `knowledge.moved`).
pub const INSTANCE: &str = "daemon";

/// Where a scope's repo is when none is recorded: `$WSP_KNOWLEDGE/<dir>`, else
/// `~/wsp-knowledge/<dir>`, where `<dir>` is [`dir_name`].
pub fn default_root(scope: &KnowledgeScope) -> PathBuf {
    let base = match std::env::var_os("WSP_KNOWLEDGE").filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("wsp-knowledge"),
    };
    base.join(dir_name(scope))
}

/// A scope as a directory name: `private`, `org`, and `shared-<name>` for
/// `shared:<name>` (no colon in a path), anything but `[A-Za-z0-9._-]` made `-`.
pub fn dir_name(scope: &KnowledgeScope) -> String {
    let raw = match scope {
        KnowledgeScope::Org => "org".to_string(),
        KnowledgeScope::Workspace(WorkspaceId::Private) => "private".to_string(),
        KnowledgeScope::Workspace(WorkspaceId::Shared(n)) => format!("shared-{}", n.0),
    };
    raw.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '-' }).collect()
}

// ---- reading a head in process ---------------------------------------------

/// The git directory `root` is in: `root/.git` or the first ancestor's, a
/// `.git` file's `gitdir:` followed. `None` when it is in no repo.
fn git_dir(root: &Path) -> Option<PathBuf> {
    for dir in root.ancestors() {
        let dot = dir.join(".git");
        if dot.is_dir() {
            return Some(dot);
        }
        if dot.is_file() {
            let text = std::fs::read_to_string(&dot).ok()?;
            let to = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
            return Some(dir.join(to));
        }
    }
    None
}

/// The commit `root`'s repo is at, read from its refs with no child process:
/// `HEAD`, a symbolic ref followed through loose refs and `packed-refs` (a
/// worktree's through its `commondir`). `None` with no repo or no commit yet.
pub fn head_of(root: &Path) -> Option<String> {
    let git = git_dir(root)?;
    let common = match std::fs::read_to_string(git.join("commondir")) {
        Ok(c) => git.join(c.trim()),
        Err(_) => git.clone(),
    };
    let mut name = "HEAD".to_string();
    for _ in 0..8 {
        let loose = [git.join(&name), common.join(&name)].into_iter().find_map(|p| std::fs::read_to_string(p).ok());
        let text = match loose {
            Some(t) => t,
            None => packed(&common, &name)?,
        };
        let text = text.trim();
        match text.strip_prefix("ref:") {
            Some(next) => name = next.trim().to_string(),
            None => return is_oid(text).then(|| text.to_string()),
        }
    }
    None
}

fn packed(common: &Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(common.join("packed-refs")).ok()?;
    text.lines().filter(|l| !l.starts_with('#') && !l.starts_with('^')).find_map(|l| {
        let (oid, r) = l.split_once(' ')?;
        (r.trim() == name).then(|| oid.to_string())
    })
}

fn is_oid(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// ---- Repos: what a verb reads --------------------------------------------

/// Where a document is read at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum At {
    /// The repo's head.
    Head,
    /// A commit, or anything `git show` takes for one.
    Commit(String),
    /// The newest commit at which the document's `version` was this.
    Version(u64),
}

/// An open repo of record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub scope: KnowledgeScope,
    pub root: PathBuf,
    /// The commit it is at; `None` before its first.
    pub head: Option<String>,
}

/// A layer whole ([`Repos::load`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Load {
    /// The layer's documents, by path, each its whole text.
    pub docs: Vec<(String, String)>,
    /// Characters / 4, over every document.
    pub tokens: usize,
    /// `tokens` under [`FITS_UNDER`].
    pub fits: bool,
}

/// A line [`Repos::grep`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: String,
    pub line: usize,
    pub text: String,
}

/// The scopes' repos of record, as the store records them.
#[derive(Clone, Debug, Default)]
pub struct Repos {
    recorded: BTreeMap<KnowledgeScope, KnowledgeRepo>,
}

impl Repos {
    /// Over the repos `knowledge` records (a [`State`](wsp_store_contract::State)'s).
    pub fn new(knowledge: BTreeMap<KnowledgeScope, KnowledgeRepo>) -> Repos {
        Repos { recorded: knowledge }
    }

    /// The root `scope`'s repo is at: the recorded one, else [`default_root`].
    pub fn root(&self, scope: &KnowledgeScope) -> PathBuf {
        match self.recorded.get(scope) {
            Some(r) => PathBuf::from(&r.root),
            None => default_root(scope),
        }
    }

    /// `scope`'s repo, refused when its root is in no git repo.
    pub fn open(&self, scope: &KnowledgeScope) -> Result<Repo, String> {
        let root = self.root(scope);
        if !root.is_dir() {
            return Err(format!("{scope}'s knowledge repo {} is not there", root.display()));
        }
        if git_dir(&root).is_none() {
            return Err(format!("{scope}'s knowledge repo {} is in no git repo", root.display()));
        }
        let head = head_of(&root);
        Ok(Repo { scope: scope.clone(), root, head })
    }

    /// The documents (`*.md`) at `scope`'s head, by path under its root.
    pub fn list(&self, scope: &KnowledgeScope) -> Result<Vec<String>, String> {
        let repo = self.open(scope)?;
        if repo.head.is_none() {
            return Ok(Vec::new());
        }
        list_at(&repo.root, "HEAD")
    }

    /// `doc`'s text in `scope` at `at`. `doc` is a path under the root, with
    /// or without its `.md`, or a document's id.
    pub fn read(&self, scope: &KnowledgeScope, doc: &str, at: &At) -> Result<String, String> {
        let repo = self.open(scope)?;
        match at {
            At::Head => show_doc(&repo.root, "HEAD", doc),
            At::Commit(c) => show_doc(&repo.root, c, doc),
            At::Version(v) => {
                let log = git(&repo.root, &["log", "--format=%H", "HEAD"])?;
                for commit in log.lines().filter(|l| !l.trim().is_empty()) {
                    if let Ok(text) = show_doc(&repo.root, commit.trim(), doc) {
                        if wsp_knowledge::Doc::parse(&text).version() == Some(*v) {
                            return Ok(text);
                        }
                    }
                }
                Err(format!("{doc} is at no version {v} in {scope}'s repo"))
            }
        }
    }

    /// Layer `layer`'s documents at `scope`'s head, whole, with the token estimate.
    pub fn load(&self, scope: &KnowledgeScope, layer: wsp_knowledge::Layer) -> Result<Load, String> {
        let repo = self.open(scope)?;
        let mut docs = Vec::new();
        for (path, text) in files_at(&repo.root, "HEAD")? {
            if wsp_knowledge::Doc::parse(&text).layer() == Some(layer) {
                docs.push((path, text));
            }
        }
        let tokens = docs.iter().map(|(_, t)| t.chars().count()).sum::<usize>() / 4;
        Ok(Load { docs, tokens, fits: tokens < FITS_UNDER })
    }

    /// The lines at `scope`'s head that match `pattern` (git's basic regex).
    pub fn grep(&self, scope: &KnowledgeScope, pattern: &str) -> Result<Vec<Hit>, String> {
        let repo = self.open(scope)?;
        if repo.head.is_none() {
            return Ok(Vec::new());
        }
        let out = Process::new("git")
            .current_dir(&repo.root)
            .args(["grep", "-n", "-I", "-e", pattern, "HEAD", "--", "."])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .map_err(|e| format!("git grep: {e}"))?;
        // 1 is "nothing matched".
        if !out.status.success() && out.status.code() != Some(1) {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| {
                let l = l.strip_prefix("HEAD:")?;
                let (path, rest) = l.split_once(':')?;
                let (line, text) = rest.split_once(':')?;
                Some(Hit { path: path.to_string(), line: line.parse().ok()?, text: text.to_string() })
            })
            .collect())
    }
}

/// `git <args>` in `root`, its stdout; refused with its stderr.
fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Process::new("git")
        .current_dir(root)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    match out.status.success() {
        true => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

/// The `*.md` paths under `root` at `commit`, relative to `root`.
fn list_at(root: &Path, commit: &str) -> Result<Vec<String>, String> {
    let out = git(root, &["ls-tree", "-r", "--name-only", commit, "--", "."])?;
    Ok(out.lines().filter(|l| l.ends_with(".md")).map(str::to_string).collect())
}

/// Every document at `commit`, by path, with its text.
fn files_at(root: &Path, commit: &str) -> Result<Vec<(String, String)>, String> {
    list_at(root, commit)?
        .into_iter()
        .map(|p| git(root, &["show", &format!("{commit}:./{p}")]).map(|t| (p, t)))
        .collect()
}

/// `doc` at `commit`: by path, then path + `.md`, then by its id.
fn show_doc(root: &Path, commit: &str, doc: &str) -> Result<String, String> {
    let doc = doc.trim_start_matches("./");
    if let Ok(t) = git(root, &["show", &format!("{commit}:./{doc}")]) {
        return Ok(t);
    }
    if !doc.ends_with(".md") {
        if let Ok(t) = git(root, &["show", &format!("{commit}:./{doc}.md")]) {
            return Ok(t);
        }
    }
    let want = wsp_base::util::slugify(doc);
    for (_, text) in files_at(root, commit)? {
        if wsp_knowledge::Doc::parse(&text).id().is_some_and(|id| wsp_base::util::slugify(&id) == want) {
            return Ok(text);
        }
    }
    Err(format!("no document {doc} at {commit}"))
}

/// The lint findings (wsp-660) of `root`'s documents at `head`.
pub fn lint_at(root: &Path, head: &str) -> Result<Vec<wsp_knowledge::Finding>, String> {
    let files = files_at(root, head)?;
    let refs: Vec<wsp_knowledge::File> = files.iter().map(|(p, t)| wsp_knowledge::File { path: p, text: t }).collect();
    Ok(wsp_knowledge::lint(&refs))
}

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
