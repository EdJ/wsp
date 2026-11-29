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
//! [`Repos::grep`]. These run `git` and are for a verb, never the timer;
//! [`head_of`] reads a head from the refs with no child, for the daemon's
//! watch (the root's `src/knowledge.rs`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use wsp_store_contract::{KnowledgeRepo, KnowledgeScope, WorkspaceId};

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
pub fn files_at(root: &Path, commit: &str) -> Result<Vec<(String, String)>, String> {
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

