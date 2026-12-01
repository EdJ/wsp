//! The knowledge machine's guards (wsp-662), one case per row of the guard
//! table in `src/knowledge.rs`: each legal command writes its one event and
//! the fold holds it, each illegal one is refused by name and writes none, and
//! a repeat writes none.

use serde_json::json;
use wsp_machines::knowledge::{Admins, Knowledge, NOT_INSTANCE, NOT_OWNER};
use wsp_store_contract::*;

fn person(n: &str) -> Principal {
    Principal::Person(n.into())
}

fn me() -> Principal {
    Principal::Wsp("wsp".into())
}

fn private() -> KnowledgeScope {
    KnowledgeScope::Workspace(WorkspaceId::Private)
}

fn acme() -> KnowledgeScope {
    KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("acme".into())))
}

fn user(name: &str, admin: bool, state: IdentityState) -> User {
    User { name: UserName(name.into()), state, admin }
}

/// The hub as the identity domain left it: `ann` an admin, `bo` a member of
/// `acme` and no admin, `cy` an admin since revoked.
fn hub() -> State {
    let mut s = State::default();
    for u in [user("ann", true, IdentityState::Active), user("bo", false, IdentityState::Active), user("cy", true, IdentityState::Revoked)] {
        s.users.insert(u.name.clone(), u);
    }
    s.workspaces.insert(SharedName("acme".into()), SharedWorkspace { name: SharedName("acme".into()) });
    s.members.insert(SharedName("acme".into()), [UserName("ann".into()), UserName("bo".into())].into());
    s
}

fn set(scope: KnowledgeScope, root: &str) -> Command {
    Command::KnowledgeRepoSet { scope, root: root.into() }
}

fn moved(scope: KnowledgeScope, head: &str) -> Command {
    Command::KnowledgeMoved { scope, head: head.into() }
}

/// `state` after `drafts`, each an event by `by`.
fn fold(state: State, drafts: Vec<Draft>, by: &Principal) -> State {
    drafts.into_iter().enumerate().fold(state, |s, (i, d)| {
        let e = Event {
            workspace: d.workspace,
            id: EventId(i as u64 + 1),
            at: At(0),
            principal: by.clone(),
            kind: d.kind,
            subject: d.subject,
            payload: d.payload,
        };
        Knowledge.evolve(s, &e)
    })
}

/// `cmd` by `by` writes exactly one event of `kind` about `scope`; the state it folds to.
fn one(state: State, cmd: Command, by: Principal, kind: EventKind, scope: &KnowledgeScope) -> State {
    let drafts = Knowledge.decide(&state, &cmd, &by).unwrap_or_else(|r| panic!("{cmd:?} by {by:?} refused: {r:?}"));
    assert_eq!(drafts.len(), 1, "{cmd:?} writes one event: {drafts:?}");
    assert_eq!((drafts[0].kind, &drafts[0].subject), (kind, &Subject::KnowledgeRepo(scope.clone())));
    fold(state, drafts, &by)
}

fn refused(state: &State, cmd: Command, by: Principal) -> Refusal {
    match Knowledge.decide(state, &cmd, &by) {
        Err(r) => r,
        Ok(d) => panic!("{cmd:?} by {by:?} was not refused, and drafts {d:?}"),
    }
}

fn illegal(scope: &KnowledgeScope, state: &str, verb: &str) -> Refusal {
    Refusal::Illegal { subject: Subject::KnowledgeRepo(scope.clone()), state: state.into(), verb: verb.into() }
}

// ---------------------------------------------------------------- knowledge.repo.set: legal

#[test]
fn the_person_sets_their_private_scopes_repo() {
    let s = one(State::default(), set(private(), "/home/ed/knowledge"), person("ed"), EventKind::KnowledgeRepoSet, &private());
    assert_eq!(s.knowledge[&private()], KnowledgeRepo { scope: private(), root: "/home/ed/knowledge".into(), head: None });
}

#[test]
fn a_hub_admin_sets_a_groups_repo_and_the_event_is_in_its_workspace() {
    let cmd = set(acme(), "/srv/acme/knowledge");
    let drafts = Knowledge.decide(&hub(), &cmd, &person("ann")).unwrap();
    assert_eq!(drafts[0].workspace, WorkspaceId::Shared(SharedName("acme".into())));
    assert_eq!(drafts[0].payload, json!({"scope": "shared:acme", "root": "/srv/acme/knowledge"}));
    let s = one(hub(), cmd, person("ann"), EventKind::KnowledgeRepoSet, &acme());
    assert_eq!(s.knowledge[&acme()].root, "/srv/acme/knowledge");
}

#[test]
fn a_hub_admin_sets_the_orgs_repo() {
    let s = one(hub(), set(KnowledgeScope::Org, "/srv/org"), person("ann"), EventKind::KnowledgeRepoSet, &KnowledgeScope::Org);
    assert_eq!(s.knowledge[&KnowledgeScope::Org].root, "/srv/org");
}

#[test]
fn a_new_root_replaces_the_repo_and_clears_its_head() {
    let s = one(State::default(), set(private(), "/a"), person("ed"), EventKind::KnowledgeRepoSet, &private());
    let s = one(s, moved(private(), "c1"), me(), EventKind::KnowledgeMoved, &private());
    let s = one(s, set(private(), "/b"), person("ed"), EventKind::KnowledgeRepoSet, &private());
    assert_eq!(s.knowledge[&private()], KnowledgeRepo { scope: private(), root: "/b".into(), head: None });
}

// ---------------------------------------------------------------- knowledge.repo.set: refused

#[test]
fn a_member_who_is_no_admin_is_not_the_groups_owner() {
    assert_eq!(refused(&hub(), set(acme(), "/srv/acme"), person("bo")), illegal(&acme(), NOT_OWNER, "knowledge.repo.set"));
}

#[test]
fn a_member_who_is_no_admin_is_not_the_orgs_owner() {
    let org = KnowledgeScope::Org;
    assert_eq!(refused(&hub(), set(org.clone(), "/srv/org"), person("bo")), illegal(&org, NOT_OWNER, "knowledge.repo.set"));
}

#[test]
fn a_revoked_admin_and_a_stranger_own_nothing_shared() {
    for by in ["cy", "dee"] {
        for scope in [acme(), KnowledgeScope::Org] {
            assert_eq!(refused(&hub(), set(scope.clone(), "/r"), person(by)), illegal(&scope, NOT_OWNER, "knowledge.repo.set"), "{by}");
        }
    }
}

#[test]
fn no_principal_but_a_person_owns_a_scope() {
    let others = [
        Principal::Agent(UserName("ann".into())),
        Principal::Seat(SeatId("cpd-1".into())),
        Principal::Manager(MachineName("mac".into())),
        Principal::Executor(MachineName("mac".into())),
        me(),
    ];
    for by in others {
        for scope in [private(), acme(), KnowledgeScope::Org] {
            assert_eq!(refused(&hub(), set(scope.clone(), "/r"), by.clone()), illegal(&scope, NOT_OWNER, "knowledge.repo.set"), "{by:?}");
        }
    }
}

/// wsp-1097: admins kept outside the store (a spoke's members.json, as the
/// hub last said) own the org's and a group's scope where the store holds no
/// user; anyone they do not name is still refused, and a person's agent is
/// no person.
#[test]
fn a_kept_admin_owns_shared_scopes_where_the_store_holds_no_user() {
    let kept: Admins = [UserName("ed".into())].into();
    let empty = State::default();
    for scope in [KnowledgeScope::Org, acme()] {
        assert!(Knowledge::owner_with(&empty, &kept, &scope, &person("ed")), "{scope}");
        let drafts = Knowledge.kept(&empty, &kept, &set(scope.clone(), "/srv/k"), &person("ed")).unwrap();
        assert_eq!(drafts.len(), 1, "{scope}: {drafts:?}");
        assert_eq!(
            Knowledge.kept(&empty, &kept, &set(scope.clone(), "/srv/k"), &person("bo")),
            Err(illegal(&scope, NOT_OWNER, "knowledge.repo.set")),
            "{scope}"
        );
        assert!(!Knowledge::owner_with(&empty, &kept, &scope, &Principal::Agent(UserName("ed".into()))), "{scope}");
        assert!(!Knowledge::owner(&empty, &scope, &person("ed")), "{scope}: none kept, none in the store");
    }
}

#[test]
fn a_blank_root_is_invalid() {
    assert!(matches!(refused(&State::default(), set(private(), "  "), person("ed")), Refusal::Invalid { .. }));
}

// ---------------------------------------------------------------- knowledge.repo.set: repeated

#[test]
fn the_same_root_again_writes_nothing() {
    let s = one(hub(), set(acme(), "/srv/acme"), person("ann"), EventKind::KnowledgeRepoSet, &acme());
    assert_eq!(Knowledge.decide(&s, &set(acme(), "/srv/acme"), &person("ann")), Ok(vec![]));
}

// ---------------------------------------------------------------- knowledge.moved: legal

#[test]
fn the_instance_moves_a_set_repos_head() {
    let s = one(State::default(), set(private(), "/k"), person("ed"), EventKind::KnowledgeRepoSet, &private());
    let cmd = moved(private(), &"ab".repeat(20));
    assert_eq!(Knowledge.decide(&s, &cmd, &me()).unwrap()[0].payload, json!({"head": "ab".repeat(20)}));
    let s = one(s, cmd, me(), EventKind::KnowledgeMoved, &private());
    assert_eq!(s.knowledge[&private()].head.as_deref(), Some("ab".repeat(20).as_str()));
    assert_eq!(s.knowledge[&private()].root, "/k", "a move keeps the root");
}

// ---------------------------------------------------------------- knowledge.moved: refused

#[test]
fn nobody_but_the_instance_moves_a_head() {
    let s = one(hub(), set(acme(), "/srv/acme"), person("ann"), EventKind::KnowledgeRepoSet, &acme());
    let others = [
        person("ann"),
        person("bo"),
        Principal::Agent(UserName("ann".into())),
        Principal::Seat(SeatId("cpd-1".into())),
        Principal::Manager(MachineName("mac".into())),
        Principal::Executor(MachineName("mac".into())),
    ];
    for by in others {
        assert_eq!(refused(&s, moved(acme(), "c1"), by.clone()), illegal(&acme(), NOT_INSTANCE, "knowledge.moved"), "{by:?}");
    }
}

#[test]
fn a_scope_with_no_repo_is_not_found() {
    assert_eq!(
        refused(&hub(), moved(KnowledgeScope::Org, "c1"), me()),
        Refusal::NotFound { subject: Subject::KnowledgeRepo(KnowledgeScope::Org) }
    );
}

#[test]
fn a_blank_head_is_invalid() {
    let s = one(State::default(), set(private(), "/k"), person("ed"), EventKind::KnowledgeRepoSet, &private());
    assert!(matches!(refused(&s, moved(private(), ""), me()), Refusal::Invalid { .. }));
}

// ---------------------------------------------------------------- knowledge.moved: repeated

#[test]
fn the_same_head_again_writes_nothing() {
    let s = one(State::default(), set(private(), "/k"), person("ed"), EventKind::KnowledgeRepoSet, &private());
    let s = one(s, moved(private(), "c1"), me(), EventKind::KnowledgeMoved, &private());
    assert_eq!(Knowledge.decide(&s, &moved(private(), "c1"), &me()), Ok(vec![]));
}

// ---------------------------------------------------------------- what is not its own

#[test]
fn it_owns_the_two_knowledge_verbs_alone_and_folds_nothing_else() {
    assert!(Knowledge::owns(&set(private(), "/k")) && Knowledge::owns(&moved(private(), "c")));
    let cancel = Command::OrderCancel { order: OrderId("o-1".into()) };
    assert!(!Knowledge::owns(&cancel));
    assert!(matches!(refused(&State::default(), cancel, person("ed")), Refusal::Invalid { .. }));
    let e = Event {
        workspace: Default::default(),
        id: EventId(1),
        at: At(0),
        principal: person("ed"),
        kind: EventKind::RowParked,
        subject: Subject::KnowledgeRepo(private()),
        payload: json!(null),
    };
    assert_eq!(Knowledge.evolve(hub(), &e), hub());
}
