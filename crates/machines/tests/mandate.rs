//! The mandate's own guards (wsp-654): what each of `mandate.set` and
//! `share.mark` accepts and drafts, and one table of every refusal, each with
//! its exact [`Refusal`] and no draft.

use serde_json::json;
use std::collections::BTreeSet;
use wsp_machines::mandate::{self, next_rev};
use wsp_store_contract::*;

fn ed() -> Principal {
    Principal::Person("ed".into())
}

fn user(n: &str) -> UserName {
    UserName(n.into())
}

/// Ed's mandate as his wsp holds it, at `rev`.
fn held(rev: &str) -> AgentMandate {
    AgentMandate { rev: Rev(rev.into()), ..AgentMandate::empty(user("ed")) }
}

/// The mandate Ed writes: `may_agree` names `schedule`.
fn written(of: &str) -> AgentMandate {
    let mut m = AgentMandate::empty(user(of));
    m.may_agree = BTreeSet::from([ProposalKind("schedule".into())]);
    m
}

fn row(id: &str) -> Subject {
    Subject::Row(RowId(id.into()))
}

/// Ed's wsp: `wsp-1` and the note `n-1` are private, `wsp-2` is in `shared:acme`, nothing else exists.
fn where_is(s: &Subject) -> Option<WorkspaceId> {
    match s {
        Subject::Row(r) if r.0 == "wsp-1" => Some(WorkspaceId::Private),
        Subject::Ask(a) if a.0 == "n-1" => Some(WorkspaceId::Private),
        Subject::Row(r) if r.0 == "wsp-2" => Some(WorkspaceId::Shared(SharedName("acme".into()))),
        Subject::Seat(_) => Some(WorkspaceId::Private),
        _ => None,
    }
}

fn set(of: &str, seen: &str) -> Command {
    Command::MandateSet { mandate: written(of), seen: Rev(seen.into()) }
}

fn mark(subject: Subject) -> Command {
    Command::ShareMark { subject, on: true }
}

#[test]
fn the_person_sets_their_own_mandate_and_the_store_mints_its_rev() {
    let drafts = mandate::decide(&held(""), where_is, &set("ed", ""), &ed()).unwrap();
    assert_eq!(drafts.len(), 1);
    let d = &drafts[0];
    assert_eq!(d.kind, EventKind::MandateSet);
    assert_eq!(d.subject, Subject::User(user("ed")));
    assert_eq!(d.workspace, WorkspaceId::Private);
    let stored: AgentMandate = serde_json::from_value(d.payload.clone()).unwrap();
    assert_eq!(stored, AgentMandate { rev: Rev("1".into()), ..written("ed") });

    // The next set names what it read; the rev the command carries is not read.
    let mut again = written("ed");
    again.rev = Rev("99".into());
    let cmd = Command::MandateSet { mandate: again, seen: Rev("1".into()) };
    let d = &mandate::decide(&held("1"), where_is, &cmd, &ed()).unwrap()[0];
    assert_eq!(d.payload["rev"], json!("2"));
}

#[test]
fn next_rev_counts_from_the_never_set_one() {
    assert_eq!(next_rev(&Rev::default()), Rev("1".into()));
    assert_eq!(next_rev(&Rev("41".into())), Rev("42".into()));
    assert_eq!(next_rev(&Rev("not-a-number".into())), Rev("1".into()));
}

#[test]
fn the_person_marks_and_clears_a_private_row_or_note() {
    for subject in [row("wsp-1"), Subject::Ask(AskId("n-1".into()))] {
        for on in [true, false] {
            let drafts =
                mandate::decide(&held(""), where_is, &Command::ShareMark { subject: subject.clone(), on }, &ed()).unwrap();
            assert_eq!(
                drafts,
                vec![Draft {
                    kind: EventKind::ShareMarked,
                    subject: subject.clone(),
                    workspace: WorkspaceId::Private,
                    payload: json!({ "on": on }),
                }]
            );
        }
    }
}

#[test]
fn every_refusal_names_its_reason_and_drafts_nothing() {
    let agent = Principal::Agent(user("ed"));
    let seat = Principal::Seat(SeatId("cpd-1".into()));
    let manager = Principal::Manager(MachineName("box".into()));
    let executor = Principal::Executor(MachineName("box".into()));
    let wsp = Principal::Wsp("w1".into());
    let bo = Principal::Person("bo".into());
    let forbidden = |by: &Principal| Refusal::Forbidden { by: by.clone() };
    let shared_why = "row wsp-2 is in shared:acme, whose records its members' agents may share already: \
                      a share mark is set on a record of the private workspace";

    let cases: Vec<(&str, AgentMandate, Command, Principal, Refusal)> = vec![
        // mandate.set: the person only, for their own.
        ("set by the agent", held(""), set("ed", ""), agent.clone(), forbidden(&agent)),
        ("set by a seat", held(""), set("ed", ""), seat.clone(), forbidden(&seat)),
        ("set by a manager", held(""), set("ed", ""), manager.clone(), forbidden(&manager)),
        ("set by an executor", held(""), set("ed", ""), executor.clone(), forbidden(&executor)),
        ("set by wsp", held(""), set("ed", ""), wsp.clone(), forbidden(&wsp)),
        ("set by another person", held(""), set("ed", ""), bo.clone(), forbidden(&bo)),
        ("set by another person, naming theirs", held(""), set("bo", ""), bo.clone(), forbidden(&bo)),
        ("set naming another user's mandate", held(""), set("bo", ""), ed(), forbidden(&ed())),
        // mandate.set: a stale `seen`.
        ("first set over one already there", held("3"), set("ed", ""), ed(), Refusal::Conflict { current: Rev("3".into()) }),
        ("a stale seen", held("3"), set("ed", "2"), ed(), Refusal::Conflict { current: Rev("3".into()) }),
        ("a seen from the future", held(""), set("ed", "1"), ed(), Refusal::Conflict { current: Rev::default() }),
        // share.mark: the person only.
        ("mark by the agent", held(""), mark(row("wsp-1")), agent.clone(), forbidden(&agent)),
        ("mark by a seat", held(""), mark(row("wsp-1")), seat.clone(), forbidden(&seat)),
        ("mark by a manager", held(""), mark(row("wsp-1")), manager.clone(), forbidden(&manager)),
        ("mark by another person", held(""), mark(row("wsp-1")), bo.clone(), forbidden(&bo)),
        // share.mark: a private row or note only.
        ("mark on a shared row", held(""), mark(row("wsp-2")), ed(), Refusal::Invalid { reason: shared_why.into() }),
        ("mark on a row this wsp lacks", held(""), mark(row("wsp-9")), ed(), Refusal::NotFound { subject: row("wsp-9") }),
        (
            "mark on a note this wsp lacks",
            held(""),
            mark(Subject::Ask(AskId("n-9".into()))),
            ed(),
            Refusal::NotFound { subject: Subject::Ask(AskId("n-9".into())) },
        ),
        (
            "mark on a seat",
            held(""),
            mark(Subject::Seat(SeatId("cpd-1".into()))),
            ed(),
            Refusal::Invalid { reason: "a share mark is set on a row or a note, not on seat cpd-1".into() },
        ),
        // Not the mandate's.
        (
            "another verb",
            held(""),
            Command::OrderCancel { order: OrderId("o-1".into()) },
            ed(),
            Refusal::Invalid { reason: "order.cancel is not the mandate's".into() },
        ),
    ];
    for (what, held, cmd, by, want) in cases {
        assert_eq!(mandate::decide(&held, where_is, &cmd, &by), Err(want), "{what}");
    }
}

#[test]
fn owns_the_two_verbs_alone() {
    assert!(mandate::owns(&set("ed", "")));
    assert!(mandate::owns(&mark(row("wsp-1"))));
    assert!(!mandate::owns(&Command::OrderCancel { order: OrderId("o-1".into()) }));
}
