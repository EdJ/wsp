//! The agent's mandate (docs/personal-agents.md, "The mandate, as built"): its
//! own commands, who may set the mandate and who may mark a record shareable
//! (wsp-654), and the agent's rule, what `agent:<user>` may do and read under
//! it (wsp-647), as pure functions.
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
//!
//! # The agent's rule (wsp-647)
//!
//! "wsp enforces the mandate, not only the agent's prompt." Every place that
//! refuses an agent (the agent seat's door, wsp-649, and the CLI's own
//! refusals) asks [`may_do`] and [`may_read`], so all read one table. The rule
//! narrows what the person may do and never widens it: it is asked only for
//! `agent:<user>`, and what it allows still passes the store's own guards. A
//! refusal is [`OutsideMandate`], the contract's `outside_mandate { why }`
//! ([`Refusal::OutsideMandate`]), and its `why` names the rule. An agent that is
//! not the mandate's person's (`agent:bo` under ed's) is refused everything.
//!
//! **Commands**, [`may_do`], by the verb's line in [`LINES`] ([`line`]):
//!
//! | verb | line |
//! |---|---|
//! | `ask.raise`, `ask.answer`, `ask.queue` | allowed |
//! | `ask.withdraw` | allowed on a message the agent sent (`from` is `agent:<user>`), refused on any other |
//! | `seat.spawn`, `row.claim`, `row.review`, `row.land`, `row.add`, `row.edit`, `list.*`, `hub.*`, `mandate.set`, `share.mark` | refused by name, whatever the mandate says |
//! | any other (`row.block`, `order.*`, `ask.ack`, `mirror`, ..., and every verb the contract gains later) | **no line: refused**, until the row that builds it adds its line (pa3's filing of a note, pa4's answer to a proposal whose kind is in `may_agree`) |
//!
//! No field of the mandate changes a line today: tell, ask, answer and queue
//! are the rule's constant, so no mandate widens it (the empty and a full one
//! decide alike).
//!
//! **Reads**, [`may_read`], of a [`Record`] as the person's wsp finds it:
//!
//! | record | readable when | refused with |
//! |---|---|---|
//! | of `shared:<name>` | the person is a member (the hub's membership, as the spoke keeps it) | "ed is not a member of shared:<name>" |
//! | a message or note of the private workspace | the agent sent it or it is to the agent (its inbox, its queue, its notes), or it carries a share mark | "... is private to ed and not marked shareable" |
//! | the mandate | always: the agent may read it and may not set it | |
//! | a topic of the private workspace | it is in `may_share.topics` (an `unknown` topic never) | "the topic ... is not turned on in ed's mandate" |
//! | any other record of the private workspace | it carries a share mark | "... is private to ed and not marked shareable" |
//!
//! Another person's private workspace is on their machine and never reaches
//! this one (d7), so it is not [`may_read`]'s question. An absent mandate is
//! [`AgentMandate::empty`] (wsp-646), which turns no topic on.
//!
//! # Urgent (wsp-650)
//!
//! [`urgent_allowed`] decides whether a message marked urgent may interrupt
//! the person: its sender listed in `urgent.from` (by principal, or by user
//! as either their person or their agent), its kind in `urgent.kinds`, and
//! fewer than `urgent.per_hour` of that sender's urgent messages allowed in
//! the hour before. Anything else is downgraded to `when_active`, with a
//! line for the sender that does not tell them what the list names.

use serde_json::{json, Value};
use std::collections::BTreeSet;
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

/// The contract's `outside_mandate { why }`: what the agent asked for is not
/// within its mandate, and `why` names the rule, in words the agent seat's
/// verb prints. Converts into [`Refusal::OutsideMandate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutsideMandate {
    pub why: String,
}

impl OutsideMandate {
    fn new(why: impl Into<String>) -> OutsideMandate {
        OutsideMandate { why: why.into() }
    }
}

impl From<OutsideMandate> for Refusal {
    fn from(o: OutsideMandate) -> Refusal {
        Refusal::OutsideMandate { why: o.why }
    }
}

impl std::fmt::Display for OutsideMandate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "outside the mandate: {}", self.why)
    }
}

/// A verb's line in the agent's table ([`LINES`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// The agent may issue it.
    Allowed,
    /// The agent may issue it on a message it sent, and on no other.
    OwnMessage,
    /// Refused whatever the mandate says, and why.
    Refused(&'static str),
}

/// The agent's table: each verb with a line, keyed by its wire name, and
/// `list.*` and `hub.*` for every verb of those families. A verb with no line
/// is refused ([`line`], [`may_do`]).
pub const LINES: &[(&str, Line)] = &[
    ("ask.raise", Line::Allowed),
    ("ask.answer", Line::Allowed),
    ("ask.queue", Line::Allowed),
    ("ask.withdraw", Line::OwnMessage),
    ("seat.spawn", Line::Refused("an agent may not start a seat: that stays its person's")),
    ("row.claim", Line::Refused("an agent may not claim a row: that stays its person's")),
    ("row.review", Line::Refused("an agent may not put a row up for review: that stays its person's")),
    ("row.land", Line::Refused("an agent may not land a row: that stays its person's")),
    ("row.add", Line::Refused("an agent may not add a row: that stays its person's")),
    ("row.edit", Line::Refused("an agent may not edit a row: that stays its person's")),
    ("list.*", Line::Refused("an agent may not drive a list: that stays its person's")),
    (
        "hub.*",
        Line::Refused(
            "an agent may not change the hub's users, tokens, workspaces or members: that stays its person's",
        ),
    ),
    ("mandate.set", Line::Refused("an agent may not set its mandate: only its person does")),
    ("share.mark", Line::Refused("an agent may not mark a record shareable: only its person does")),
];

/// `verb`'s line in [`LINES`]: its own, else its family's (`list.go` is
/// `list.*`'s), else `None`, which [`may_do`] refuses.
pub fn line(verb: &str) -> Option<Line> {
    let family = verb.split_once('.').map(|(f, _)| format!("{f}.*"));
    let find = |key: &str| LINES.iter().find(|(k, _)| *k == key).map(|(_, l)| *l);
    find(verb).or_else(|| family.as_deref().and_then(find))
}

/// Whether `agent:<agent>` may issue `cmd` under `mandate` (the table in the
/// module docs). `sender_of` says who sent a message (`None` when this wsp
/// has no such message); only `ask.withdraw` reads it.
pub fn may_do(
    agent: &UserName,
    mandate: &AgentMandate,
    sender_of: impl Fn(&AskId) -> Option<Principal>,
    cmd: &Command,
) -> Result<(), OutsideMandate> {
    its_persons(agent, mandate)?;
    let verb = verb(cmd);
    match line(&verb) {
        Some(Line::Allowed) => Ok(()),
        Some(Line::OwnMessage) => {
            let me = Principal::Agent(agent.clone());
            let Command::AskWithdraw { ask } = cmd else {
                return Err(OutsideMandate::new(format!("an agent may {verb} only its own messages")));
            };
            match sender_of(ask) {
                Some(from) if from == me => Ok(()),
                Some(from) => Err(OutsideMandate::new(format!(
                    "an agent may withdraw only a message it sent: {} is from {}",
                    ask.0,
                    principal(&from)
                ))),
                None => Err(OutsideMandate::new(format!(
                    "an agent may withdraw only a message it sent: this wsp has no message {} from agent:{}",
                    ask.0, agent.0
                ))),
            }
        }
        Some(Line::Refused(why)) => Err(OutsideMandate::new(why)),
        None => Err(OutsideMandate::new(format!(
            "an agent may raise, answer, queue and withdraw its asks, and {verb} has no line in the mandate's rule: \
             it stays its person's"
        ))),
    }
}

/// A record the agent asks to read, as its person's wsp finds it ([`may_read`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    /// A record of `shared:<workspace>`. `member` is whether the person is a
    /// member of it, by the hub's membership as the spoke keeps it.
    Shared { workspace: SharedName, subject: Subject, member: bool },
    /// A message or note of the private workspace: its id, who sent it, whom
    /// it is to, and whether it carries a share mark.
    Ask { id: AskId, from: Principal, to: Option<Principal>, marked: bool },
    /// The person's mandate.
    Mandate,
    /// A topic of the private workspace, derived when it is asked for.
    Topic(ShareTopic),
    /// Any other record of the private workspace (a row, a seat, an order,
    /// ...), and whether it carries a share mark.
    Private { subject: Subject, marked: bool },
}

/// Whether `agent:<agent>` may read `record` under `mandate` (the table in
/// the module docs).
pub fn may_read(agent: &UserName, mandate: &AgentMandate, record: &Record) -> Result<(), OutsideMandate> {
    its_persons(agent, mandate)?;
    let person = &mandate.user.0;
    let private = |what: String| OutsideMandate::new(format!("{what} is private to {person} and not marked shareable"));
    match record {
        Record::Shared { member: true, .. } | Record::Mandate => Ok(()),
        Record::Shared { workspace, subject, member: false } => Err(OutsideMandate::new(format!(
            "{} is in shared:{}, and {person} is not a member of it",
            name(subject),
            workspace.0
        ))),
        Record::Ask { id, from, to, marked } => {
            let me = Principal::Agent(agent.clone());
            if *marked || *from == me || to.as_ref() == Some(&me) {
                Ok(())
            } else {
                Err(private(format!("ask {}", id.0)))
            }
        }
        Record::Topic(t) => {
            if *t != ShareTopic::Unknown && mandate.may_share.topics.contains(t) {
                Ok(())
            } else {
                Err(OutsideMandate::new(format!("the topic {} is not turned on in {person}'s mandate", topic(*t))))
            }
        }
        Record::Private { marked: true, .. } => Ok(()),
        Record::Private { subject, marked: false } => Err(private(name(subject))),
    }
}

/// The agent is its mandate's person's: `agent:bo` has no line under ed's.
fn its_persons(agent: &UserName, mandate: &AgentMandate) -> Result<(), OutsideMandate> {
    if *agent == mandate.user {
        Ok(())
    } else {
        Err(OutsideMandate::new(format!(
            "agent:{} is not {}'s agent, and this is {}'s mandate",
            agent.0, mandate.user.0, mandate.user.0
        )))
    }
}

/// A principal as the refusal's words name it (`person:ed`).
fn principal(p: &Principal) -> String {
    match p {
        Principal::Person(n) => format!("person:{n}"),
        Principal::Seat(s) => format!("seat:{}", s.0),
        Principal::Manager(m) => format!("manager:{}", m.0),
        Principal::Executor(m) => format!("executor:{}", m.0),
        Principal::Wsp(i) => format!("wsp:{i}"),
        Principal::Agent(u) => format!("agent:{}", u.0),
    }
}

/// A topic as the refusal's words name it (`working_on`).
fn topic(t: ShareTopic) -> String {
    serde_json::to_value(t).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

// ── Urgent (wsp-650) ─────────────────────────────────────────────────────────
//
// "Urgent: delivered now, as a notification. Allowed only for senders and kinds
// the receiver's mandate lists, and rate-limited per sender." The receiver's
// wsp decides it when the message arrives, against the mandate it holds (d7).

/// How long the per-sender limit ([`Urgent::per_hour`]) counts back.
pub const URGENT_WINDOW_MS: u64 = 60 * 60 * 1000;

/// What [`urgent_allowed`] decides of a message marked [`Deliver::Urgent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrgentDecision {
    /// It may interrupt the person now.
    Allowed,
    /// It is handed over as `when_active`, and `why` is the line its sender
    /// is told: "not on Ed's urgent list" or "over Ed's limit for you this
    /// hour", which says nothing of who or what the list names.
    Downgraded { why: String },
}

/// Whether `sender`'s urgent message of `kind` may interrupt `mandate`'s
/// person at `now`. `recent` is when each of that sender's earlier urgent
/// messages to this person was allowed (the receiver's records, not memory);
/// only those less than [`URGENT_WINDOW_MS`] before `now` count, so one
/// allowed exactly an hour ago no longer does.
///
/// A sender is listed by principal ([`Sender::Principal`], that principal
/// only) or by user ([`Sender::User`], as `person:<user>` or as
/// `agent:<user>`, who speak with the same standing). A sender or kind not
/// listed is "not on <person>'s urgent list", either way alike; a listed one
/// with `per_hour` or more in the hour is "over <person>'s limit for you this
/// hour". The empty mandate lists nobody, so it downgrades every message.
pub fn urgent_allowed(mandate: &AgentMandate, sender: &Principal, kind: AskKind, recent: &[At], now: At) -> UrgentDecision {
    let urgent = &mandate.urgent;
    let person = display(&mandate.user);
    if !listed(&urgent.from, sender) || !urgent.kinds.contains(&kind) {
        return UrgentDecision::Downgraded { why: format!("not on {person}'s urgent list") };
    }
    let in_hour = recent.iter().filter(|t| t.0 <= now.0 && now.0 - t.0 < URGENT_WINDOW_MS).count();
    if in_hour >= urgent.per_hour as usize {
        return UrgentDecision::Downgraded { why: format!("over {person}'s limit for you this hour") };
    }
    UrgentDecision::Allowed
}

/// Whether `sender` is in `from`: by its own principal, or by its user where
/// it is that user's person or agent.
fn listed(from: &BTreeSet<Sender>, sender: &Principal) -> bool {
    if from.contains(&Sender::Principal(sender.clone())) {
        return true;
    }
    let user = match sender {
        Principal::Person(u) => UserName(u.clone()),
        Principal::Agent(u) => u.clone(),
        _ => return false,
    };
    from.contains(&Sender::User(user))
}

/// A person's name as a downgrade's line says it: their user, its first
/// letter upper case (`ed` is "Ed").
fn display(user: &UserName) -> String {
    let mut c = user.0.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}
