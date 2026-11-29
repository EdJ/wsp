//! The agent's mandate, its own commands (wsp-654; docs/personal-agents.md,
//! "The mandate, as built"): who may set the mandate and who may mark a record
//! shareable, as pure guards. wsp-647 adds the agent's rule, what
//! `agent:<user>` may do under the mandate, to this module.
//!
//! The mandate and the share marks are records of the person's private
//! workspace on their own wsp (d7): they are in no [`State`], so these guards
//! are not a [`Domain`]. [`decide`] is handed what they read instead: the
//! mandate as the person's wsp holds it ([`AgentMandate::empty`] when it holds
//! none), whose `user` is the person whose wsp it is, and a lookup of the
//! workspace a subject lives in. wsp-engine's `agent_mandate` keeps both and
//! writes what [`decide`] drafts.
//!
//! | verb | accepted from | drafts | refused otherwise with |
//! |---|---|---|---|
//! | `mandate.set { mandate, seen }` | `person:<user>`, the mandate's `user` theirs, `seen` the current `rev` | `mandate.set`, subject `user:<user>`, the mandate as stored with its next `rev` ([`next_rev`]) | `forbidden` (a seat, a manager, an executor, wsp, `agent:<user>`, another person, or a mandate naming another user), `conflict { current }` |
//! | `share.mark { subject, on }` | `person:<user>`, on a row or a note of the private workspace | `share.marked`, subject the record, `{"on"}` | `forbidden` (as above), `invalid` (a subject that is no row or note; a record of a shared workspace, which is shareable already), `not_found { subject }` |
//!
//! The principal is checked first, so nobody but the person learns whether a
//! revision is current or a record exists. Every command here is recorded in
//! the private workspace (the drafts carry no workspace) and fenced by
//! nothing. A refusal drafts nothing. Every other verb is `invalid`.
//!
//! `seen` decides against the stored `rev` alone: `mandate.rev`, as the command
//! carries it, is not read, and the stored one is minted here so `decide`
//! stays pure (`"1"`, `"2"`, ...: one past the current, which is [`Rev::default`]
//! for a mandate never set).

use serde_json::{json, Value};
use std::result::Result;
use wsp_store_contract::*;

/// Whether `cmd` is one of the mandate's own: `mandate.set` and `share.mark`.
pub fn owns(cmd: &Command) -> bool {
    matches!(cmd, Command::MandateSet { .. } | Command::ShareMark { .. })
}

/// The revision a `mandate.set` stores after `current`: one past it, counted
/// from the never-set [`Rev::default`] as 0. A revision that is no number
/// (none this module mints) counts as 0 too, so the next is `"1"`.
pub fn next_rev(current: &Rev) -> Rev {
    let n: u64 = current.0.parse().unwrap_or(0);
    Rev((n + 1).to_string())
}

/// The events `cmd`, issued by `by`, would record on the person's wsp, or the
/// named reason it is refused (the table in the module docs).
///
/// `held` is the mandate the wsp holds, the empty one when it holds none; its
/// `user` is the person whose wsp it is. `workspace_of` says which workspace a
/// record lives in, `None` when the wsp has no such record.
pub fn decide(
    held: &AgentMandate,
    workspace_of: impl Fn(&Subject) -> Option<WorkspaceId>,
    cmd: &Command,
    by: &Principal,
) -> Result<Vec<Draft>, Refusal> {
    match cmd {
        Command::MandateSet { mandate, seen } => {
            the_person(held, by)?;
            if mandate.user != held.user {
                return Err(Refusal::Forbidden { by: by.clone() });
            }
            if *seen != held.rev {
                return Err(Refusal::Conflict { current: held.rev.clone() });
            }
            let stored = AgentMandate { rev: next_rev(&held.rev), ..mandate.clone() };
            Ok(vec![Draft {
                kind: EventKind::MandateSet,
                subject: Subject::User(held.user.clone()),
                workspace: WorkspaceId::Private,
                payload: serde_json::to_value(&stored).unwrap_or(Value::Null),
            }])
        }
        Command::ShareMark { subject, on } => {
            the_person(held, by)?;
            let what = match subject {
                Subject::Row(r) => format!("row {}", r.0),
                Subject::Ask(a) => format!("note {}", a.0),
                other => {
                    return Err(Refusal::Invalid {
                        reason: format!("a share mark is set on a row or a note, not on {}", name(other)),
                    })
                }
            };
            match workspace_of(subject) {
                None => Err(Refusal::NotFound { subject: subject.clone() }),
                Some(WorkspaceId::Shared(ws)) => Err(Refusal::Invalid {
                    reason: format!(
                        "{what} is in shared:{}, whose records its members' agents may share already: \
                         a share mark is set on a record of the private workspace",
                        ws.0
                    ),
                }),
                Some(WorkspaceId::Private) => Ok(vec![Draft {
                    kind: EventKind::ShareMarked,
                    subject: subject.clone(),
                    workspace: WorkspaceId::Private,
                    payload: json!({ "on": on }),
                }]),
            }
        }
        _ => Err(Refusal::Invalid { reason: format!("{} is not the mandate's", verb(cmd)) }),
    }
}

/// `by` is `person:<user>`, the person whose wsp holds `held`; anyone else is
/// `forbidden`: the agent, a seat, a manager, an executor, wsp, another person.
fn the_person(held: &AgentMandate, by: &Principal) -> Result<(), Refusal> {
    match by {
        Principal::Person(p) if *p == held.user.0 => Ok(()),
        _ => Err(Refusal::Forbidden { by: by.clone() }),
    }
}

/// A command's verb (`share.mark`), as a refusal's words name it.
fn verb(cmd: &Command) -> String {
    serde_json::to_value(cmd).ok().and_then(|v| v.get("verb")?.as_str().map(str::to_string)).unwrap_or_default()
}

/// A subject as the refusal's words name it: its kind and id (`seat cpd-1`).
fn name(subject: &Subject) -> String {
    match serde_json::to_value(subject) {
        Ok(Value::Object(m)) => match m.into_iter().next() {
            Some((kind, Value::String(id))) => format!("{kind} {id}"),
            Some((kind, v)) => format!("{kind} {v}"),
            None => "nothing".into(),
        },
        _ => "nothing".into(),
    }
}
