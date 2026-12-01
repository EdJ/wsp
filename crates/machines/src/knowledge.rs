//! The knowledge machine (docs/knowledge-layers.md; wsp-662): who may say
//! where a scope's knowledge repo is, and who may say which commit it is at,
//! as a pure [`Domain`] over wsp-661's two commands. [`Knowledge::owns`] says
//! which commands are its, so a server routes them here.
//!
//! | verb | from | writes | refused otherwise with |
//! |---|---|---|---|
//! | `knowledge.repo.set` | the scope's owner (below), a `root` that is not blank | `knowledge.repo.set`, the [`KnowledgeRepo`] as it is now; nothing when the root is the one it has | `illegal` (repo, [`NOT_OWNER`]), `invalid` |
//! | `knowledge.moved` | the instance (`wsp:<instance>`), a scope whose repo is set, a `head` that is not blank | `knowledge.moved`, `{"head"}`; nothing when the head is the one it has | `illegal` (repo, [`NOT_INSTANCE`]), `invalid`, `not_found` (repo) |
//!
//! Who is checked first, then the command's shape, then the state, so a
//! stranger learns nothing of a scope's repo from the refusal.
//!
//! **The scope's owner.** Multiplayer phase 1's roles, and no new one
//! (docs/multiplayer.md, "Later": groups and leads are not built yet; a
//! workspace has members and the hub has admins):
//! - `private`: a person (`person:<p>`). A private store is one person's,
//!   and its scope names no engineer (docs/knowledge-layers.md, assumption 1).
//! - `shared:<name>`, a group's: an active hub admin, who stands for the
//!   group's lead until groups have leads. A member who is no admin is
//!   refused [`NOT_OWNER`].
//! - `org`: an active hub admin.
//!
//! A person's agent (`agent:<p>`), a seat, a manager, an executor and the
//! instance own no scope.
//!
//! **Admins kept outside the store** (wsp-1097). A spoke's store folds no
//! `hub.user.add` (the mirror refuses it), so its [`State::users`] is empty
//! and nobody there is an admin by it. The hub stays the authority: the spoke
//! keeps what the hub last said of its user, admin or not, in
//! `members.json`, and hands the admins it names to [`Knowledge::kept`]
//! (the server's composed domain carries them). A person is an active hub
//! admin when either the store's users or those kept say so.
//!
//! **The refusals.** The contract has no `not_owner` or `not_instance` code,
//! and a new one is a contract change of its own (R5), so each is
//! [`Refusal::Illegal`] on the scope's repo with the name as its state, as
//! the server's `owned` and `mirrored` are.
//!
//! **Choices.** A new root clears the head: it is another repo, and the
//! instance says its commit at its next look. Any `wsp:<instance>` is the
//! instance: the domain does not know its own name, and the server lets no
//! other instance reach it. An event of a shared scope is in that workspace;
//! the org's is private, as the org has no workspace.
//!
//! [`Knowledge::evolve`](Domain::evolve) folds `knowledge.repo.set` and
//! `knowledge.moved` into [`State::knowledge`] and leaves the state as it
//! was for every other event.

use serde_json::json;
use std::collections::BTreeSet;
use std::result::Result;
use wsp_store_contract::*;

/// The state a `knowledge.repo.set` from someone who owns no such scope is
/// refused `illegal` with.
pub const NOT_OWNER: &str = "not_owner";

/// The state a `knowledge.moved` from anyone but the instance is refused
/// `illegal` with.
pub const NOT_INSTANCE: &str = "not_instance";

/// The knowledge machine. Stateless: everything it knows is in the [`State`] it is given.
#[derive(Clone, Copy, Debug, Default)]
pub struct Knowledge;

/// Active hub admins as someone outside the store keeps them (wsp-1097: a
/// spoke's `members.json`, as the hub last said), read beside [`State::users`].
pub type Admins = BTreeSet<UserName>;

impl Knowledge {
    /// Whether `cmd` is one of this machine's: `knowledge.repo.set` and `knowledge.moved`.
    pub fn owns(cmd: &Command) -> bool {
        matches!(cmd, Command::KnowledgeRepoSet { .. } | Command::KnowledgeMoved { .. })
    }

    /// Whether `by` owns `scope` in `state`: may set its repo.
    pub fn owner(state: &State, scope: &KnowledgeScope, by: &Principal) -> bool {
        Knowledge::owner_with(state, &Admins::new(), scope, by)
    }

    /// [`Knowledge::owner`], with `kept` admins read beside the store's users.
    pub fn owner_with(state: &State, kept: &Admins, scope: &KnowledgeScope, by: &Principal) -> bool {
        let Principal::Person(p) = by else { return false };
        match scope {
            KnowledgeScope::Workspace(WorkspaceId::Private) => true,
            KnowledgeScope::Workspace(WorkspaceId::Shared(_)) | KnowledgeScope::Org => {
                let me = UserName(p.clone());
                kept.contains(&me) || state.users.get(&me).is_some_and(|u| u.admin && active(u))
            }
        }
    }

    /// [`Domain::decide`], with `kept` admins read beside the store's users
    /// ([`Knowledge::owner_with`]).
    pub fn kept(&self, state: &State, kept: &Admins, cmd: &Command, by: &Principal) -> Result<Vec<Draft>, Refusal> {
        decide(state, kept, cmd, by)
    }
}

/// Whether `user` is active, read by its state's wire name (`active`), as the
/// orders machine reads its states: tests/layering.rs keeps the old hub's
/// identity machine out of this crate by its name, which the contract's type
/// for a user's state shares.
fn active(user: &User) -> bool {
    serde_json::to_value(&user.state).ok().is_some_and(|v| v == "active")
}

fn subject(scope: &KnowledgeScope) -> Subject {
    Subject::KnowledgeRepo(scope.clone())
}

fn illegal(scope: &KnowledgeScope, state: &str, verb: &str) -> Refusal {
    Refusal::Illegal { subject: subject(scope), state: state.into(), verb: verb.into() }
}

fn workspace(scope: &KnowledgeScope) -> WorkspaceId {
    match scope {
        KnowledgeScope::Workspace(w) => w.clone(),
        KnowledgeScope::Org => WorkspaceId::Private,
    }
}

fn blank(what: &str, verb: &str) -> Refusal {
    Refusal::Invalid { reason: format!("{verb} names no {what}") }
}

fn decide(state: &State, kept: &Admins, cmd: &Command, by: &Principal) -> Result<Vec<Draft>, Refusal> {
    match cmd {
        Command::KnowledgeRepoSet { scope, root } => {
            const VERB: &str = "knowledge.repo.set";
            if !Knowledge::owner_with(state, kept, scope, by) {
                return Err(illegal(scope, NOT_OWNER, VERB));
            }
            if root.trim().is_empty() {
                return Err(blank("root", VERB));
            }
            if state.knowledge.get(scope).is_some_and(|r| r.root == *root) {
                return Ok(vec![]);
            }
            let repo = KnowledgeRepo { scope: scope.clone(), root: root.clone(), head: None };
            Ok(vec![Draft {
                kind: EventKind::KnowledgeRepoSet,
                subject: subject(scope),
                workspace: workspace(scope),
                payload: serde_json::to_value(&repo).unwrap_or_default(),
            }])
        }
        Command::KnowledgeMoved { scope, head } => {
            const VERB: &str = "knowledge.moved";
            if !matches!(by, Principal::Wsp(_)) {
                return Err(illegal(scope, NOT_INSTANCE, VERB));
            }
            if head.trim().is_empty() {
                return Err(blank("head", VERB));
            }
            let repo = state.knowledge.get(scope).ok_or_else(|| Refusal::NotFound { subject: subject(scope) })?;
            if repo.head.as_deref() == Some(head.as_str()) {
                return Ok(vec![]);
            }
            Ok(vec![Draft {
                kind: EventKind::KnowledgeMoved,
                subject: subject(scope),
                workspace: workspace(scope),
                payload: json!({ "head": head }),
            }])
        }
        _ => Err(Refusal::Invalid { reason: "the knowledge machine decides knowledge.repo.set and knowledge.moved alone".into() }),
    }
}

impl Domain for Knowledge {
    fn decide(&self, state: &State, cmd: &Command, by: &Principal) -> Result<Vec<Draft>, Refusal> {
        decide(state, &Admins::new(), cmd, by)
    }

    fn evolve(&self, mut state: State, event: &Event) -> State {
        let Subject::KnowledgeRepo(scope) = &event.subject else { return state };
        match event.kind {
            EventKind::KnowledgeRepoSet => {
                if let Ok(repo) = serde_json::from_value::<KnowledgeRepo>(event.payload.clone()) {
                    state.knowledge.insert(scope.clone(), repo);
                }
            }
            EventKind::KnowledgeMoved => {
                let head = event.payload.get("head").and_then(|h| h.as_str());
                if let (Some(repo), Some(head)) = (state.knowledge.get_mut(scope), head) {
                    repo.head = Some(head.to_string());
                }
            }
            _ => {}
        }
        state
    }
}
