//! The repos of record's reader (docs/knowledge-layers.md, the storage rule;
//! wsp-663, moved here by wsp-1093 so the server's `knowledge.*` verbs read
//! them without the binary): the truth is files, one git repo per scope.
//!
//! A scope's repo of record is a git checkout on the store's host: the `root`
//! its [`KnowledgeRepo`] names, by default `$WSP_KNOWLEDGE/<scope>`
//! (`~/wsp-knowledge/<scope>`, [`default_root`]). A root that is a folder
//! inside another repo is allowed: its head is that repo's head.
//!
//! [`Repos`] reads them: [`Repos::open`], [`Repos::list`], [`Repos::read`] (at
//! head, at a commit, or at a document's version, for a citation),
//! [`Repos::load`] (a layer whole, with its token estimate) and
//! [`Repos::grep`]. All but `open` run `git` and are for a verb, never the
//! timer; [`head_of`] reads a head from the refs with no child, for the
//! daemon's watch (the root's `src/knowledge.rs`).
//!
//! **The read verbs** ([`answer`], wsp-664): `knowledge.list`, `.read`,
//! `.load` and `.grep` read only the scopes [`scopes_for`] gives the
//! connection's principal; a scope it may not read is `not_found`, and every
//! item carries its [`KnowledgeMeta`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use wsp_api::{Answer, Code, Failure, KnowledgeDoc, KnowledgeHit, KnowledgeMeta, Verb};
use wsp_store_contract::{AskState, KnowledgeRepo, KnowledgeScope, Principal, SharedName, State, UserName, WorkspaceId};

/// Shared workspaces' members, by workspace, as [`State::members`] keeps them.
pub type Members = BTreeMap<SharedName, BTreeSet<UserName>>;

/// A layer [`fits`](Load::fits) a context when its estimate is under this many tokens.
pub const FITS_UNDER: usize = 200_000;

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

/// A document [`Repos::find`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Its path under the root.
    pub path: String,
    pub text: String,
    /// The commit it was read at; `None` only at the head of a repo with no commit.
    pub commit: Option<String>,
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
    /// Over the repos `knowledge` records (a [`State`]'s).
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
        self.find(scope, doc, at).map(|f| f.text)
    }

    /// [`Repos::read`], with the path the document is at and the commit it
    /// was read at (wsp-664: a reply says the head it was read at).
    pub fn find(&self, scope: &KnowledgeScope, doc: &str, at: &At) -> Result<Found, String> {
        let repo = self.open(scope)?;
        let found = |commit: &str| show_doc(&repo.root, commit, doc);
        match at {
            At::Head => {
                let (path, text) = found("HEAD")?;
                Ok(Found { path, text, commit: repo.head.clone() })
            }
            At::Commit(c) => {
                let (path, text) = found(c)?;
                let commit = git(&repo.root, &["rev-parse", "--verify", "--end-of-options", &format!("{c}^{{commit}}")])
                    .map(|o| o.trim().to_string())
                    .unwrap_or_else(|_| c.clone());
                Ok(Found { path, text, commit: Some(commit) })
            }
            At::Version(v) => {
                let log = git(&repo.root, &["log", "--format=%H", "HEAD"])?;
                for commit in log.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    if let Ok((path, text)) = found(commit) {
                        if wsp_knowledge::Doc::parse(&text).version() == Some(*v) {
                            return Ok(Found { path, text, commit: Some(commit.to_string()) });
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
pub fn files_at(root: &Path, commit: &str) -> Result<Vec<(String, String)>, String> {
    list_at(root, commit)?
        .into_iter()
        .map(|p| git(root, &["show", &format!("{commit}:./{p}")]).map(|t| (p, t)))
        .collect()
}

/// `doc` at `commit`, with its path: by path, then path + `.md`, then by its id.
fn show_doc(root: &Path, commit: &str, doc: &str) -> Result<(String, String), String> {
    let doc = doc.trim_start_matches("./");
    if let Ok(t) = git(root, &["show", &format!("{commit}:./{doc}")]) {
        return Ok((doc.to_string(), t));
    }
    if !doc.ends_with(".md") {
        let path = format!("{doc}.md");
        if let Ok(t) = git(root, &["show", &format!("{commit}:./{path}")]) {
            return Ok((path, t));
        }
    }
    let want = wsp_base::util::slugify(doc);
    for (path, text) in files_at(root, commit)? {
        if wsp_knowledge::Doc::parse(&text).id().is_some_and(|id| wsp_base::util::slugify(&id) == want) {
            return Ok((path, text));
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


// ---- the read verbs: who reads which scope (wsp-664) -----------------------

/// The scopes `by` may read, in the order a `knowledge.read` looks in them:
/// private, the groups' by name, the org's. Picked from the connection's
/// principal and the store's own records, never from a request
/// (docs/knowledge-layers.md, Privacy: "the server picks the indexes from the
/// token, not from the request").
///
/// mp2's workspace rule, as the store keeps it: `crates/machines/src/scope.rs`,
/// which the row names, was never built, so this reads the membership mp2's
/// reads go by, [`State::members`] (the hub's `hub.member.set`, as the spoke
/// keeps it, which `wsp_machines::mandate::may_read` also reads for a shared
/// record), and the private workspace's one owner.
///
/// - `person:<p>`: the private scope when `p` is `person`, the store's own
///   person (one store holds one private scope, which names no engineer: the
///   server is told whose it is, [`crate::Config::person`]); `shared:<n>` for
///   each workspace `p` is a member of; `org`.
/// - `agent:<p>`, a person's agent: what `p` reads, but **fail closed until
///   kl4**: while a message from another principal to it or its person is
///   open ([`answering`]), the private scope is not among them.
/// - `seat:<s>`: what the store's person reads; a seat on this wsp works for
///   them. None where the server was told no person.
/// - Anyone else (a manager, an executor, `wsp:<instance>`): nothing.
///
/// `kept` is membership the store does not fold (wsp-1095: the daemon's spoke
/// keeps it in `members.json`, [`crate::Config::members`]), read beside
/// [`State::members`]: a member in either reads the workspace.
pub fn scopes_for(state: &State, kept: &Members, person: Option<&str>, instance: &str, by: &Principal) -> Vec<KnowledgeScope> {
    let of = |p: &str, private: bool| {
        let mut out = Vec::new();
        if private && person == Some(p) {
            out.push(KnowledgeScope::Workspace(WorkspaceId::Private));
        }
        let me = UserName(p.to_string());
        let names: BTreeSet<&SharedName> =
            state.members.iter().chain(kept.iter()).filter(|(_, users)| users.contains(&me)).map(|(name, _)| name).collect();
        for name in names {
            out.push(KnowledgeScope::Workspace(WorkspaceId::Shared(name.clone())));
        }
        out.push(KnowledgeScope::Org);
        out
    };
    match by {
        Principal::Person(p) => of(p, true),
        Principal::Agent(UserName(p)) => of(p, !answering(state, p, instance)),
        Principal::Seat(_) => person.map(|p| of(p, true)).unwrap_or_default(),
        Principal::Manager(_) | Principal::Executor(_) | Principal::Wsp(_) => Vec::new(),
    }
}

/// Whether `agent:<person>` is answering a message from another principal:
/// the store holds an open ask (raised or acked, not answered) to it, to its
/// person, to everybody or to any seat, from anyone but the person, their
/// agent, this instance or a seat this store records. Read from the store's
/// own asks, never from a request. A sender it cannot place counts as another,
/// so the rule fails closed.
///
/// A hub message to `agent:<p>` is recorded with the agent seat's pane
/// (`address::agent` resolves it, `cmd_message::receive` records the pane and
/// `mirror::hub_asks` writes `to: seat:<pane>`). The server cannot yet tell
/// which seat is the agent's, so an open ask to any seat counts.
pub fn answering(state: &State, person: &str, instance: &str) -> bool {
    let me = [Principal::Person(person.to_string()), Principal::Agent(UserName(person.to_string()))];
    let own = |from: &Principal| {
        me.contains(from)
            || matches!(from, Principal::Wsp(i) if i == instance)
            || matches!(from, Principal::Seat(s) if state.seats.contains_key(s))
    };
    state.asks.values().any(|a| {
        a.state != AskState::Answered
            && a.to.as_ref().is_none_or(|to| me.contains(to) || matches!(to, Principal::Seat(_)))
            && !own(&a.from)
    })
}

fn refused(code: Code, text: String) -> Failure {
    Failure { code, text, refusal: None }
}

fn not_readable(scope: &KnowledgeScope) -> Failure {
    // One text whether the scope has a repo or not, so a refusal says nothing of one.
    refused(Code::NotFound, format!("no knowledge scope {scope} that you may read"))
}

/// The scopes a request reads: every readable one, or the one it names when
/// that is readable; `not_found` when it is not.
fn pick(readable: &[KnowledgeScope], asked: Option<&KnowledgeScope>) -> Result<Vec<KnowledgeScope>, Failure> {
    match asked {
        None => Ok(readable.to_vec()),
        Some(s) if readable.contains(s) => Ok(vec![s.clone()]),
        Some(s) => Err(not_readable(s)),
    }
}

/// A document's metadata, read from its front matter.
fn meta(scope: &KnowledgeScope, text: &str, head: Option<&str>) -> KnowledgeMeta {
    let d = wsp_knowledge::Doc::parse(text);
    KnowledgeMeta {
        scope: scope.clone(),
        layer: d.layer().map(|l| l.number()),
        date: d.date(),
        version: d.version(),
        status: d.status().map(|s| s.as_str().to_string()),
        head: head.map(str::to_string),
    }
}

fn item(scope: &KnowledgeScope, path: String, text: String, head: Option<&str>, whole: bool) -> KnowledgeDoc {
    let id = wsp_knowledge::Doc::parse(&text).id();
    KnowledgeDoc { path, id, meta: meta(scope, &text, head), text: whole.then_some(text) }
}

/// A `doc` or `at` that would reach outside a scope's root, or that git would
/// read as an option, is refused before git sees it.
fn checked(doc: &str, at: Option<&str>) -> Result<(), Failure> {
    if doc.is_empty() || doc.starts_with('/') || doc.starts_with('-') || doc.split('/').any(|seg| seg == "..") {
        return Err(refused(Code::Invalid, format!("`{doc}` is no document: a path under a scope's root, or an id")));
    }
    if let Some(at) = at {
        let ok = !at.is_empty() && !at.starts_with('-') && at.chars().all(|c| c.is_ascii_alphanumeric() || "._/~^-".contains(c));
        if !ok {
            return Err(refused(Code::Invalid, format!("`{at}` is no version or commit")));
        }
    }
    Ok(())
}

/// Answer a `knowledge.*` read verb for `by`, over `state` (the store's, read
/// for this request): its scopes from [`scopes_for`], its repos from
/// `state.knowledge`. Out of scope is `not_found`, never `forbidden`.
pub fn answer(state: &State, person: Option<&str>, instance: &str, by: &Principal, verb: Verb) -> Result<Answer, Failure> {
    answer_with(state, &Members::new(), person, instance, by, verb)
}

/// [`answer`], with membership the store does not fold read beside its own
/// ([`scopes_for`]'s `kept`; the server's [`crate::Config::members`]).
pub fn answer_with(state: &State, kept: &Members, person: Option<&str>, instance: &str, by: &Principal, verb: Verb) -> Result<Answer, Failure> {
    let readable = scopes_for(state, kept, person, instance, by);
    let repos = Repos::new(state.knowledge.clone());
    // A scope with no repo here is passed over when the request named none, and `not_found` when it did.
    let open = |scope: &KnowledgeScope, named: bool| match repos.open(scope) {
        Ok(r) => Ok(Some(r)),
        Err(_) if !named => Ok(None),
        Err(e) => Err(refused(Code::NotFound, e)),
    };
    match verb {
        Verb::KnowledgeList { scope } => {
            let mut docs = Vec::new();
            for s in pick(&readable, scope.as_ref())? {
                let Some(repo) = open(&s, scope.is_some())? else { continue };
                let Some(head) = repo.head.as_deref() else { continue };
                for (path, text) in files_at(&repo.root, "HEAD").map_err(|e| refused(Code::Backend, e))? {
                    docs.push(item(&s, path, text, Some(head), false));
                }
            }
            Ok(Answer::KnowledgeList(docs))
        }
        Verb::KnowledgeRead { doc, at, scope } => {
            checked(&doc, at.as_deref())?;
            let at = match at.as_deref() {
                None => At::Head,
                Some(a) => match a.parse::<u64>() {
                    // A commit spelled in digits alone is read as a version: a version is what a citation names.
                    Ok(v) => At::Version(v),
                    Err(_) => At::Commit(a.to_string()),
                },
            };
            for s in pick(&readable, scope.as_ref())? {
                let Some(repo) = open(&s, scope.is_some())? else { continue };
                if repo.head.is_none() {
                    continue;
                }
                if let Ok(f) = repos.find(&s, &doc, &at) {
                    return Ok(Answer::KnowledgeRead(item(&s, f.path, f.text, f.commit.as_deref(), true)));
                }
            }
            Err(refused(Code::NotFound, format!("no document {doc} in a knowledge scope you may read")))
        }
        Verb::KnowledgeLoad { scope, layer } => {
            let Some(layer) = wsp_knowledge::Layer::parse(&layer.to_string()) else {
                return Err(refused(Code::Invalid, format!("layer {layer} is stored by no document: layer 1 or 2")));
            };
            pick(&readable, Some(&scope))?;
            let repo = open(&scope, true)?.expect("a named scope is opened or refused");
            let load = match repo.head {
                Some(_) => repos.load(&scope, layer).map_err(|e| refused(Code::Backend, e))?,
                None => Load { docs: Vec::new(), tokens: 0, fits: true },
            };
            let head = repo.head.as_deref();
            let docs = load.docs.into_iter().map(|(p, t)| item(&scope, p, t, head, true)).collect();
            Ok(Answer::KnowledgeLoad { docs, tokens: load.tokens as u64, fits: load.fits })
        }
        Verb::KnowledgeGrep { pattern, scope } => {
            let mut hits = Vec::new();
            for s in pick(&readable, scope.as_ref())? {
                let Some(repo) = open(&s, scope.is_some())? else { continue };
                let Some(head) = repo.head.as_deref() else { continue };
                let docs: BTreeMap<String, String> =
                    files_at(&repo.root, "HEAD").map_err(|e| refused(Code::Backend, e))?.into_iter().collect();
                for h in repos.grep(&s, &pattern).map_err(|e| refused(Code::Invalid, e))? {
                    // Every item carries its document's metadata: a line of a file that is no document is left out.
                    let Some(text) = docs.get(&h.path) else { continue };
                    hits.push(KnowledgeHit { meta: meta(&s, text, Some(head)), path: h.path, line: h.line as u64, text: h.text });
                }
            }
            Ok(Answer::KnowledgeGrep(hits))
        }
        _ => Err(refused(Code::Backend, "only a knowledge.* verb is answered here".into())),
    }
}
