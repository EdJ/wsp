//! The agent's mandate and the share marks, where they live: the person's own
//! wsp (wsp-654; docs/personal-agents.md, "The mandate, as built").
//!
//! Both are records of the person's private workspace (d7), kept in one state
//! file ([`FILE`]) beside the agent seat's record: the state directory is
//! never synced, and nothing here sends anything, so they never leave the
//! machine and no other user can read them. Every write goes through
//! `wsp_machines::mandate::decide`, the pure guards: only `person:<user>` sets
//! their own mandate (a `seen` that is not the current `rev` is refused
//! `conflict`), and only they mark a record of their private workspace
//! shareable. The agent seat may read both ([`mandate`], [`marked`]) and set
//! neither: its `mandate.set` and `share.mark` are refused `forbidden`.
//!
//! Each accepted command is recorded as the event the guard drafted, stamped
//! with its principal and time, so the person can read what was set and by
//! whom ([`said`]: `mandate.set`, `share.marked`), which `wsp agent said`
//! (wsp-651) lists. A refusal of these commands writes nothing. What the agent
//! seat's door refuses (wsp-649, `agent_gate`) is recorded beside them as
//! `mandate.refused` ([`refused`]), so the person reads what their agent tried.
//!
//! The file: `{"mandates": {<user>: AgentMandate}, "marks": [Subject],
//! "said": [Event]}`. A wsp has one person, so `mandates` holds one entry in
//! practice; keyed by user so a reader asking for another user reads the
//! empty mandate rather than the person's. Who the person is, and who is
//! calling, is the caller's to say (wsp-648's verbs, `cmd_whoami`).

use std::collections::BTreeSet;

use serde_json::{json, Value};
use wsp_machines::mandate as guard;
use wsp_store_contract::{
    AgentMandate, At, Command, Draft, Event, EventId, EventKind, Principal, Refusal, Rev, Subject, UserName,
    WorkspaceId,
};

use crate::store::{write_atomic, Store};

/// The state file the mandates, the share marks and their record live in.
pub const FILE: &str = "agent_mandate.json";

/// `user`'s mandate as this wsp holds it; [`AgentMandate::empty`] when it holds
/// none. What the person, and their agent seat, read.
pub fn mandate(store: &Store, user: &UserName) -> AgentMandate {
    mandate_in(&store.read_json_shared(FILE), user)
}

/// The records carrying a share mark: those the agent may share beyond the
/// shared workspaces and the mandate's topics.
pub fn marked(store: &Store) -> BTreeSet<Subject> {
    marks_in(&store.read_json_shared(FILE))
}

/// Whether `subject` carries a share mark.
pub fn is_marked(store: &Store, subject: &Subject) -> bool {
    marked(store).contains(subject)
}

/// Every accepted `mandate.set` and `share.mark`, and every `mandate.refused`
/// the agent seat's door wrote, oldest first, each with who issued it and when.
pub fn said(store: &Store) -> Vec<Event> {
    said_in(&store.read_json_shared(FILE))
}

/// Replace `user`'s mandate with `mandate`, `by` issuing it having read `seen`
/// ([`Rev::default`] when they read none). Returns the mandate as stored, with
/// its new `rev`.
pub fn set(store: &Store, user: &UserName, by: &Principal, mandate: AgentMandate, seen: Rev) -> Result<AgentMandate, Refusal> {
    let events = apply(store, user, by, &Command::MandateSet { mandate, seen })?;
    events
        .first()
        .and_then(|e| serde_json::from_value(e.payload.clone()).ok())
        .ok_or_else(|| Refusal::Invalid { reason: "mandate.set recorded no mandate".into() })
}

/// Set (`on`) or clear the share mark on `subject`, a record of `user`'s
/// private workspace, `by` issuing it.
pub fn mark(store: &Store, user: &UserName, by: &Principal, subject: Subject, on: bool) -> Result<(), Refusal> {
    apply(store, user, by, &Command::ShareMark { subject, on }).map(|_| ())
}

/// Decide `cmd` (`mandate.set` or `share.mark`) on `user`'s wsp through the
/// guards, and write what they draft: the mandate or the mark, and the event,
/// stamped `by` and now. One read and one write under the state lock, so two
/// sets that read the same `rev` cannot both land. Returns the events written.
pub fn apply(store: &Store, user: &UserName, by: &Principal, cmd: &Command) -> Result<Vec<Event>, Refusal> {
    apply_at(store, user, by, cmd, now())
}

/// [`apply`] at a stated moment.
pub fn apply_at(store: &Store, user: &UserName, by: &Principal, cmd: &Command, at: At) -> Result<Vec<Event>, Refusal> {
    store.locked(|| {
        let v = (*store.read_json_shared(FILE)).clone();
        let held = mandate_in(&v, user);
        let drafts = guard::decide(&held, |s| workspace_of(store, s), cmd, by)?;
        let mut file = match v {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let mut said = said_in(&Value::Object(file.clone()));
        let mut marks = marks_in(&Value::Object(file.clone()));
        let mut written = vec![];
        for d in drafts {
            let e = stamp(d, EventId(said.len() as u64 + 1), at, by);
            match e.kind {
                EventKind::MandateSet => {
                    let mandates = file.entry("mandates").or_insert_with(|| json!({}));
                    if !mandates.is_object() {
                        *mandates = json!({});
                    }
                    mandates[user.0.as_str()] = e.payload.clone();
                }
                EventKind::ShareMarked => {
                    if e.payload.get("on").and_then(Value::as_bool).unwrap_or(false) {
                        marks.insert(e.subject.clone());
                    } else {
                        marks.remove(&e.subject);
                    }
                }
                _ => {}
            }
            said.push(e.clone());
            written.push(e);
        }
        file.insert("marks".into(), serde_json::to_value(&marks).unwrap_or_else(|_| json!([])));
        file.insert("said".into(), serde_json::to_value(&said).unwrap_or_else(|_| json!([])));
        let text = serde_json::to_string_pretty(&Value::Object(file)).unwrap_or_default();
        write_atomic(&store.state_file(FILE), &text)
            .map_err(|e| Refusal::Invalid { reason: format!("{FILE} could not be written: {e}") })?;
        Ok(written)
    })
}

/// Record that `agent:<user>` was refused `verb` with `why` by its door
/// (wsp-649): `mandate.refused`, subject `user:<user>`, payload `{"verb",
/// "why"}`, stamped `agent:<user>` and now, after the events in [`said`].
pub fn refused(store: &Store, user: &UserName, verb: &str, why: &str) -> Result<Event, String> {
    refused_at(store, user, verb, why, now())
}

/// [`refused`] at a stated moment.
pub fn refused_at(store: &Store, user: &UserName, verb: &str, why: &str, at: At) -> Result<Event, String> {
    store.locked(|| {
        let mut file = match (*store.read_json_shared(FILE)).clone() {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let mut said = said_in(&Value::Object(file.clone()));
        let draft = Draft {
            kind: EventKind::MandateRefused,
            subject: Subject::User(user.clone()),
            workspace: WorkspaceId::Private,
            payload: json!({ "verb": verb, "why": why }),
        };
        let e = stamp(draft, EventId(said.len() as u64 + 1), at, &Principal::Agent(user.clone()));
        said.push(e.clone());
        file.insert("said".into(), serde_json::to_value(&said).unwrap_or_else(|_| json!([])));
        let text = serde_json::to_string_pretty(&Value::Object(file)).unwrap_or_default();
        write_atomic(&store.state_file(FILE), &text).map_err(|e| format!("{FILE} could not be written: {e}"))?;
        Ok(e)
    })
}

/// The workspace a record lives in on this wsp, as the guards ask it. A row is
/// a task's record; a note has no subject of its own until phase 3 (wsp-882),
/// so none is found yet.
fn workspace_of(store: &Store, subject: &Subject) -> Option<WorkspaceId> {
    match subject {
        // Live or archived: `show` reads an archived row, so its mark is read too.
        Subject::Row(r) => store.task(&r.0).or_else(|| store.archived_task(&r.0).map(|(t, _)| t)).map(|t| t.workspace),
        // A hub message kept here, either box, is the person's own record
        // (wsp-649: `pending` and `ask <id>` read its mark).
        Subject::Ask(a) => crate::cmd_message::hub_record(store, &a.0).map(|_| WorkspaceId::Private),
        _ => None,
    }
}

fn stamp(d: Draft, id: EventId, at: At, by: &Principal) -> Event {
    Event { id, at, principal: by.clone(), kind: d.kind, subject: d.subject, workspace: d.workspace, payload: d.payload }
}

fn now() -> At {
    At(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0))
}

fn mandate_in(v: &Value, user: &UserName) -> AgentMandate {
    v.get("mandates")
        .and_then(|m| m.get(user.0.as_str()))
        .and_then(|m| serde_json::from_value::<AgentMandate>(m.clone()).ok())
        .filter(|m| m.user == *user)
        .unwrap_or_else(|| AgentMandate::empty(user.clone()))
}

fn marks_in(v: &Value) -> BTreeSet<Subject> {
    v.get("marks").and_then(|m| serde_json::from_value(m.clone()).ok()).unwrap_or_default()
}

fn said_in(v: &Value) -> Vec<Event> {
    v.get("said").and_then(|m| serde_json::from_value(m.clone()).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Task;
    use crate::testkit::store;
    use std::collections::BTreeSet;
    use wsp_store_contract::{ProposalKind, RowId, SeatId, SharedName, ShareTopic};

    fn ed() -> UserName {
        UserName("ed".into())
    }

    fn person() -> Principal {
        Principal::Person("ed".into())
    }

    fn written() -> AgentMandate {
        let mut m = AgentMandate::empty(ed());
        m.may_share.topics = BTreeSet::from([ShareTopic::Availability]);
        m.may_agree = BTreeSet::from([ProposalKind("schedule".into())]);
        m
    }

    fn task(store: &Store, id: &str, workspace: WorkspaceId) {
        let mut t = Task::new("a row", id);
        t.workspace = workspace;
        store.save_task(&t).unwrap();
    }

    #[test]
    fn an_absent_mandate_reads_as_the_empty_default() {
        let s = store("am-empty");
        assert_eq!(mandate(&s, &ed()), AgentMandate::empty(ed()));
        assert!(marked(&s).is_empty());
        assert!(said(&s).is_empty());
    }

    #[test]
    fn the_person_sets_and_reads_their_mandate_and_it_is_recorded() {
        let s = store("am-set");
        let stored = set(&s, &ed(), &person(), written(), Rev::default()).unwrap();
        assert_eq!(stored, AgentMandate { rev: Rev("1".into()), ..written() });
        assert_eq!(mandate(&s, &ed()), stored);
        // Another user's reads as empty: the record is the person's alone.
        assert_eq!(mandate(&s, &UserName("bo".into())), AgentMandate::empty(UserName("bo".into())));

        let again = set(&s, &ed(), &person(), AgentMandate::empty(ed()), Rev("1".into())).unwrap();
        assert_eq!(again.rev, Rev("2".into()));
        assert_eq!(mandate(&s, &ed()), again);

        let log = said(&s);
        assert_eq!(log.len(), 2);
        assert!(log.iter().all(|e| e.kind == EventKind::MandateSet && e.principal == person()));
        assert_eq!(log[0].subject, Subject::User(ed()));
        assert_eq!(log[1].payload["rev"], json!("2"));
        assert!(log[0].at.0 > 0 && log[0].id < log[1].id);
    }

    #[test]
    fn a_stale_seen_is_refused_conflict_and_writes_nothing() {
        let s = store("am-stale");
        let first = set(&s, &ed(), &person(), written(), Rev::default()).unwrap();
        let second = set(&s, &ed(), &person(), written(), first.rev.clone()).unwrap();
        // A writer that read the first revision, or none.
        for seen in [first.rev.clone(), Rev::default()] {
            assert_eq!(
                set(&s, &ed(), &person(), AgentMandate::empty(ed()), seen),
                Err(Refusal::Conflict { current: second.rev.clone() })
            );
        }
        assert_eq!(mandate(&s, &ed()), second);
        assert_eq!(said(&s).len(), 2);
    }

    #[test]
    fn the_agent_seats_set_is_refused_and_it_may_read() {
        let s = store("am-agent");
        let agent = Principal::Agent(ed());
        assert_eq!(set(&s, &ed(), &agent, written(), Rev::default()), Err(Refusal::Forbidden { by: agent.clone() }));
        let seat = Principal::Seat(SeatId("cpd-1".into()));
        assert_eq!(set(&s, &ed(), &seat, written(), Rev::default()), Err(Refusal::Forbidden { by: seat }));
        assert_eq!(mandate(&s, &ed()), AgentMandate::empty(ed()));
        assert!(said(&s).is_empty());

        task(&s, "wsp-1", WorkspaceId::Private);
        let row = Subject::Row(RowId("wsp-1".into()));
        assert_eq!(mark(&s, &ed(), &agent, row.clone(), true), Err(Refusal::Forbidden { by: agent }));
        assert!(!is_marked(&s, &row));

        // What the person set, the agent seat reads: the reads take no principal.
        let stored = set(&s, &ed(), &person(), written(), Rev::default()).unwrap();
        assert_eq!(mandate(&s, &ed()), stored);
    }

    #[test]
    fn the_person_marks_and_clears_a_private_row() {
        let s = store("am-mark");
        task(&s, "wsp-1", WorkspaceId::Private);
        let row = Subject::Row(RowId("wsp-1".into()));
        mark(&s, &ed(), &person(), row.clone(), true).unwrap();
        assert!(is_marked(&s, &row));
        assert_eq!(marked(&s), BTreeSet::from([row.clone()]));
        mark(&s, &ed(), &person(), row.clone(), false).unwrap();
        assert!(!is_marked(&s, &row));

        let log = said(&s);
        assert_eq!(log.len(), 2);
        assert!(log.iter().all(|e| e.kind == EventKind::ShareMarked && e.subject == row && e.principal == person()));
        assert_eq!((log[0].payload["on"].clone(), log[1].payload["on"].clone()), (json!(true), json!(false)));
    }

    #[test]
    fn a_share_mark_on_a_shared_row_is_refused_with_why_and_on_an_absent_one_not_found() {
        let s = store("am-shared");
        task(&s, "wsp-2", WorkspaceId::Shared(SharedName("acme".into())));
        let shared = Subject::Row(RowId("wsp-2".into()));
        match mark(&s, &ed(), &person(), shared.clone(), true) {
            Err(Refusal::Invalid { reason }) => {
                assert!(reason.contains("row wsp-2 is in shared:acme"), "{reason}");
                assert!(reason.contains("may share already"), "{reason}");
            }
            other => panic!("a shared row's mark is refused invalid with why, not {other:?}"),
        }
        let absent = Subject::Row(RowId("wsp-9".into()));
        assert_eq!(mark(&s, &ed(), &person(), absent.clone(), true), Err(Refusal::NotFound { subject: absent }));
        assert!(marked(&s).is_empty());
        assert!(said(&s).is_empty());
    }
}
