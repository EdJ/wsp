//! The sync verbs: a spoke and the hub sync as git fetches and pushes, and
//! the hub hands out row ids, leases shared rows and routes messages.
//!
//! - `sync.heads { workspace }` → [`Answer::Heads`]: the workspace's [`Refs`].
//! - `sync.have { ids }` → [`Answer::Missing`]: those of `ids` the hub does
//!   not hold, in the order asked.
//! - `sync.put { objects }` → [`Answer::Stored`]: how many were written.
//! - `sync.get { ids }` → [`Answer::Objects`]: those of `ids` the hub holds.
//! - `refs.move { workspace, subject, from, to }` → [`Answer::Move`]:
//!   [`Move::Moved`], or [`Move::Stale`] with the head there is (an answer,
//!   not an `err`).
//! - `refs.retire { workspace, subject, from, successor? }` →
//!   [`Answer::Retired`], or [`Answer::Move`] with [`Move::Stale`] when the
//!   head is not `from`: the subject is taken out of the workspace's heads for
//!   good and listed in its `retired` ([`Refs::retired`]) with the subject it
//!   continues as; `ref.retired` announces it. A `refs.move` of a retired
//!   subject is answered `stale` with no head, whatever its `from`.
//! - `ids.alloc { workspace, project, n, past? }` → [`Answer::Ids`].
//! - `lease.take { workspace, row }` and `lease.renew { row, token }` →
//!   [`Answer::Lease`]; `lease.release { row, token, workspace?, admin? }` →
//!   [`Answer::Released`]: `admin: true` is a hub admin's release of
//!   another's lease ([`LeaseRelease`]).
//!   A lease is held by a user on the machine its hello named
//!   ([`crate::Machine`]): the user's other machine is refused `held`, the
//!   text naming the machine that holds it. A hello that named none holds
//!   and matches by user alone.
//! - `msg.send { to, from, seat?, text, re?, as_agent?, kind?, deliver? }` →
//!   [`Answer::Queued`]; `msg.take {}` → [`Answer::Messages`];
//!   `msg.ack { ids }` → [`Answer::Acked`].
//! - `msg.leg { id, leg, as_agent?, text? }` → [`Answer::Message`]: a 1:1
//!   message moved to another leg, by the leg table in docs/personal-agents.md
//!   ("Phase 1 on the hub"), which is the rule the hub applies ([`MsgLeg`]).
//! - `msg.list { box, leg?, after? }` → [`Answer::Messages`]: the caller's
//!   sent or received messages, kept as records after they are taken
//!   ([`MsgList`]).
//!
//! The safeguards (wsp-995; the hub's side is wsp-988, wsp-989 and wsp-991,
//! the person's verbs wsp-996):
//!
//! - `msg.block { user, on }` and `msg.mute { user, on }` → [`Answer::Blocks`]:
//!   the caller's user blocks or mutes `user` (`on: true`), or stops
//!   (`on: false`), for itself alone ([`MsgPeer`]); `msg.blocks {}` →
//!   [`Answer::Blocks`]: whom it has blocked and muted ([`MsgBlocks`]). A send
//!   from a user the receiver blocked is refused exactly as a send with no
//!   shared workspace is: `not_found`, naming the address, so the sender
//!   cannot tell a block from any other refusal; the receiver's agent never
//!   sees it. A muted user's message is delivered marked
//!   [`HubMessage::muted`], to the receiver alone.
//! - A send past a per-sender limit ([`crate::HubQuotas`]'s
//!   `max_per_sender_hour`, `max_per_sender_day`, `max_queue_share`) is refused
//!   [`crate::Code::RateLimited`], with [`crate::RateLimited`] saying which
//!   limit and when a send may pass. A user whose messaging an admin
//!   suspended (`hub.user.messaging`) is refused `forbidden`, the text saying
//!   so and until when; their rows and leases are untouched.
//! - `msg.report { id, why }` → [`Answer::Reported`]: the caller reports a
//!   message it received, and the hub keeps it and its envelope as a
//!   [`Report`], evidence that the sender's withdraw does not erase for the
//!   reporter. An admin reads the reports with `hub.reports`.
//! - `agent.usage { turns, spend_micros }` → [`Answer::Usage`]: the caller's
//!   wsp adds its agent's turns and spend to the day's count, always counted
//!   against the connection's own user; `agent.usage.read {}` → [`Answer::Usage`]:
//!   that user's totals for the day and the hub's caps ([`AgentUsage`]).
//!
//! `msg.leg` and `msg.list` came after the rest, and the safeguard verbs after
//! them: a hub older than a verb answers it `unsupported`. Nothing an older
//! peer sends changes, so they bump no `PROTOCOL`. A move is announced by a
//! `msg.leg` event in the feeds of both ends.
//!
//! None carries an idempotency key: a put is idempotent by hash, a move by
//! its `from`, and a retire by what it leaves (a repeat finds the subject
//! retired and is answered the same `retired`, writing nothing). A block or a
//! mute is idempotent by what it sets, and a report by its message: a user's
//! second report of one message answers the report kept the first time. An
//! `agent.usage` is not: a retry after a lost reply may count a turn twice,
//! which errs toward the cap.

use serde::{Deserialize, Serialize};
use wsp_objects::{ObjectId, WorkspaceId};
use wsp_store_contract::{AskKind, At, Deliver, Leg, Principal, RowId, Subject, Token, UserName};

#[cfg(doc)]
use crate::Answer;
#[cfg(doc)]
use wsp_objects::Refs;

/// The sync verbs, as [`SyncCall`] names them on the wire.
pub const SYNC_VERBS: &[&str] = &[
    "sync.heads",
    "sync.have",
    "sync.put",
    "sync.get",
    "refs.move",
    "ids.alloc",
    "lease.take",
    "lease.renew",
    "lease.release",
    "msg.send",
    "msg.take",
    "msg.ack",
    "refs.retire",
    "msg.leg",
    "msg.list",
    "msg.block",
    "msg.mute",
    "msg.blocks",
    "msg.report",
    "agent.usage",
    "agent.usage.read",
];

/// The most ids one `ids.alloc` hands out; more is refused `invalid`.
pub const MAX_IDS: u32 = 1000;

/// The highest `past` an `ids.alloc` may name; higher is refused `invalid`.
pub const MAX_PAST: u64 = 1_000_000_000;

/// The payload field a verdict's or a landing's lease token is in.
pub const FENCE_TOKEN: &str = "token";

/// A sync verb, tagged by `verb`, with its `args`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verb", content = "args")]
pub enum SyncCall {
    #[serde(rename = "sync.heads")]
    Heads { workspace: WorkspaceId },
    #[serde(rename = "sync.have")]
    Have { ids: Vec<ObjectId> },
    #[serde(rename = "sync.put")]
    Put { objects: Vec<Blob> },
    #[serde(rename = "sync.get")]
    Get { ids: Vec<ObjectId> },
    #[serde(rename = "refs.move")]
    Move(RefMove),
    #[serde(rename = "ids.alloc")]
    Alloc(IdsAlloc),
    #[serde(rename = "lease.take")]
    LeaseTake(LeaseTake),
    #[serde(rename = "lease.renew")]
    LeaseRenew(LeaseHold),
    #[serde(rename = "lease.release")]
    LeaseRelease(LeaseRelease),
    #[serde(rename = "msg.send")]
    MsgSend(MsgSend),
    #[serde(rename = "msg.take")]
    MsgTake(#[serde(default)] crate::NoArgs),
    #[serde(rename = "msg.ack")]
    MsgAck { ids: Vec<String> },
    #[serde(rename = "refs.retire")]
    Retire(RefRetire),
    #[serde(rename = "msg.leg")]
    MsgLeg(MsgLeg),
    #[serde(rename = "msg.list")]
    MsgList(MsgList),
    #[serde(rename = "msg.block")]
    MsgBlock(MsgPeer),
    #[serde(rename = "msg.mute")]
    MsgMute(MsgPeer),
    #[serde(rename = "msg.blocks")]
    MsgBlocks(#[serde(default)] crate::NoArgs),
    #[serde(rename = "msg.report")]
    MsgReport(MsgReport),
    #[serde(rename = "agent.usage")]
    AgentUsage(AgentTurn),
    #[serde(rename = "agent.usage.read")]
    AgentUsageRead(#[serde(default)] crate::NoArgs),
}

impl SyncCall {
    /// The verb's name on the wire, one of [`SYNC_VERBS`].
    pub fn verb(&self) -> &'static str {
        match self {
            SyncCall::Heads { .. } => "sync.heads",
            SyncCall::Have { .. } => "sync.have",
            SyncCall::Put { .. } => "sync.put",
            SyncCall::Get { .. } => "sync.get",
            SyncCall::Move(_) => "refs.move",
            SyncCall::Alloc(_) => "ids.alloc",
            SyncCall::LeaseTake(_) => "lease.take",
            SyncCall::LeaseRenew(_) => "lease.renew",
            SyncCall::LeaseRelease(_) => "lease.release",
            SyncCall::MsgSend(_) => "msg.send",
            SyncCall::MsgTake(_) => "msg.take",
            SyncCall::MsgAck { .. } => "msg.ack",
            SyncCall::Retire(_) => "refs.retire",
            SyncCall::MsgLeg(_) => "msg.leg",
            SyncCall::MsgList(_) => "msg.list",
            SyncCall::MsgBlock(_) => "msg.block",
            SyncCall::MsgMute(_) => "msg.mute",
            SyncCall::MsgBlocks(_) => "msg.blocks",
            SyncCall::MsgReport(_) => "msg.report",
            SyncCall::AgentUsage(_) => "agent.usage",
            SyncCall::AgentUsageRead(_) => "agent.usage.read",
        }
    }
}

/// One object on the wire: its id and its canonical bytes, base64 (RFC 4648,
/// the standard alphabet, padded).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blob {
    pub id: ObjectId,
    #[serde(with = "base64")]
    pub bytes: Vec<u8>,
}

/// `refs.move`'s `args`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefMove {
    pub workspace: WorkspaceId,
    pub subject: Subject,
    /// The head the writer saw: none for a subject it saw no head for.
    pub from: Option<ObjectId>,
    pub to: ObjectId,
}

/// `refs.retire`'s `args`: `subject` is gone from `workspace`, and continues
/// as `successor` where there is one (a row moved to a new id).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefRetire {
    pub workspace: WorkspaceId,
    pub subject: Subject,
    /// The head the writer saw: a subject is retired only from its head.
    pub from: ObjectId,
    /// The subject it continues as: one of the same kind with a head in the
    /// same workspace. None: it is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub successor: Option<Subject>,
}

/// `ids.alloc`'s `args`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdsAlloc {
    /// The shared workspace the ids are for.
    pub workspace: WorkspaceId,
    /// The id prefix the rows number under: the counter is this one's.
    pub project: String,
    /// How many, at most [`MAX_IDS`].
    pub n: u32,
    /// The caller's highest number under `project`, at most [`MAX_PAST`]:
    /// every id handed out is above it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub past: Option<u64>,
}

/// `lease.take`'s `args`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseTake {
    /// The shared workspace the row is in.
    pub workspace: WorkspaceId,
    pub row: RowId,
}

/// `lease.renew`'s `args`, and those `lease.release` had before
/// [`LeaseRelease`]: the row and the token its `lease.take` answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseHold {
    pub row: RowId,
    pub token: Token,
}

/// `lease.release`'s `args`: the row and the token its `lease.take`
/// answered, and two fields added after them, each left out when not said
/// (so a holder's release is the bytes it was):
///
/// - `admin: true`: a hub admin releases the lease whoever holds it, in a
///   workspace it is a member of. Without it a release is the holder's own,
///   and another's current token is `forbidden`, as ever. A hub older than
///   the field passes it over and answers as to a holder's release.
/// - `workspace`: the shared workspace the lease is in; absent, the caller's
///   workspaces are searched, as before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRelease {
    pub row: RowId,
    pub token: Token,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub admin: bool,
}

impl LeaseRelease {
    /// The holder's own release of `row` under `token`: what `lease.release`
    /// was before its additive fields, the same bytes.
    pub fn own(row: RowId, token: Token) -> LeaseRelease {
        LeaseRelease { row, token, workspace: None, admin: false }
    }
}

/// `msg.send`'s `args`: a tell to an address the sending spoke does not hold.
///
/// `as_agent`, `kind`, `deliver` and `corrects` came after the rest: each is
/// left out when it is the default, so a send that says none of them is the
/// bytes it was, and one written before them reads as a tell, delivered when
/// the person is active, from the connection's own principal, correcting
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MsgSend {
    /// The address as the sender wrote it: `seat:<row>`, `governor:<list>`,
    /// `primary:<user>`, or `agent:<user>` (that user's personal agent: a 1:1
    /// message the hub keeps as a record, readable by its two ends; see
    /// docs/personal-agents.md, "Phase 1 on the hub").
    pub to: String,
    /// The sender as an address its own spoke resolves: what a reply names.
    pub from: String,
    /// The sending seat's pane, where a seat sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<String>,
    pub text: String,
    /// The message this one answers, by the hub's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub re: Option<String>,
    /// Speak as the agent: the hub stamps `agent:<user>` where the
    /// connection is `person:<user>`. No field names another user, so only a
    /// user's own login can send as that user's agent. False: the hub stamps
    /// the connection's principal, as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub as_agent: bool,
    /// What the message is: a tell (the default, what every message was
    /// before this field), an ask, a note or a flag.
    #[serde(default = "tell", skip_serializing_if = "is_tell")]
    pub kind: AskKind,
    /// How the recipient's agent hands it to its person.
    #[serde(default, skip_serializing_if = "Deliver::is_when_active")]
    pub deliver: Deliver,
    /// The message this one corrects, by the hub's id: a visible correction
    /// (docs/personal-agents.md, "Accountability"), sent as a message of its
    /// own. Left out when absent, so a send that says none is the bytes it
    /// was.
    ///
    /// Who may correct what is the hub's guard (wsp-hub-006): only the
    /// corrected message's sender user, as person or as agent, and only to
    /// the same recipient. Anyone else is refused, with nothing written.
    /// Nothing is rewritten either way: the first message keeps its text, and
    /// the correction is a second message that names it. The store keeps its
    /// copy as `Ask::corrects` (wsp-store-contract).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrects: Option<String>,
}

impl MsgSend {
    /// A tell from the connection's own principal, delivered when the person
    /// is active: what `msg.send` was before its additive fields, the same
    /// bytes.
    pub fn tell(to: String, from: String, seat: Option<String>, text: String, re: Option<String>) -> MsgSend {
        MsgSend { to, from, seat, text, re, as_agent: false, kind: AskKind::Tell, deliver: Deliver::WhenActive, corrects: None }
    }
}

/// [`AskKind::Tell`], the default a message's `kind` reads as.
fn tell() -> AskKind {
    AskKind::Tell
}

fn is_tell(kind: &AskKind) -> bool {
    *kind == AskKind::Tell
}

/// One message the hub routes: what `msg.take` hands a spoke, and what
/// `msg.leg` and `msg.list` answer.
///
/// `by`, `kind`, `deliver`, `leg`, `answered_by`, `why`, `muted` and
/// `corrects` came after the rest: each is left out when it is the default,
/// so a message written before them reads as a tell at leg `delivered`, not
/// muted, correcting nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubMessage {
    /// The hub's id for it, unique on the hub.
    pub id: String,
    /// The address it was sent to.
    pub to: String,
    /// The user it was routed to.
    pub user: String,
    /// The user who sent it.
    pub from_user: String,
    /// The sender as an address on the sender's spoke ([`MsgSend::from`]).
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub re: Option<String>,
    /// When the hub queued it.
    pub at: At,
    /// The principal the hub stamped from the sending connection's token, in
    /// the text form: `person:<from_user>`, or `agent:<from_user>` where the
    /// send asked [`MsgSend::as_agent`]. Absent from a hub older than it.
    #[serde(default, with = "crate::principal::optional", skip_serializing_if = "Option::is_none")]
    pub by: Option<Principal>,
    /// As sent ([`MsgSend::kind`]).
    #[serde(default = "tell", skip_serializing_if = "is_tell")]
    pub kind: AskKind,
    /// As sent ([`MsgSend::deliver`]).
    #[serde(default, skip_serializing_if = "Deliver::is_when_active")]
    pub deliver: Deliver,
    /// Where it is on its two legs; `delivered` until a `msg.leg` moves it.
    #[serde(default, skip_serializing_if = "Leg::is_delivered")]
    pub leg: Leg,
    /// Who answered it, in the text form, once it is at leg `answered`: the
    /// principal the hub stamped, so a person's answer reads as theirs and
    /// the agent's as the agent's.
    #[serde(default, with = "crate::principal::optional", skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<Principal>,
    /// The agent's line on why it queued the message for its person (the
    /// `text` of the `msg.leg` that moved it to `queued`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The receiver has muted the sender (`msg.mute`): its wsp records the
    /// message without notifying its person or interrupting them. Said only
    /// on the receiver's copy (`msg.take`, `msg.list` of `received`), never
    /// on the sender's, so a sender cannot tell it was muted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    /// As sent ([`MsgSend::corrects`]), on both ends' copies (`msg.take`,
    /// `msg.list`). Left out when absent, so a message written before it
    /// reads as correcting nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrects: Option<String>,
}

/// `msg.leg`'s `args`: move the 1:1 message `id` to `leg`. Answered with the
/// message as it now stands ([`Answer::Message`]).
///
/// Which move is legal, and from whom, is the leg table in
/// docs/personal-agents.md ("Phase 1 on the hub"), which the hub applies: the
/// actor is the principal it stamps, as for [`MsgSend::as_agent`]. Any other
/// move is refused, by name, with nothing written; a caller who is neither
/// end reads `not_found`. A hub older than this verb answers `unsupported`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MsgLeg {
    /// The hub's id for the message.
    pub id: String,
    /// The leg to move it to.
    pub leg: Leg,
    /// Move it as the agent: the hub stamps `agent:<user>` where the
    /// connection is `person:<user>`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub as_agent: bool,
    /// To `queued`: the agent's line on why ([`HubMessage::why`]); to
    /// `answered`: the answer, which goes back to the sender as a reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// `msg.list`'s `args`: the caller's user's 1:1 messages in one box, oldest
/// first, answered [`Answer::Messages`]. Each carries the leg it is at, by
/// the leg table in docs/personal-agents.md ("Phase 1 on the hub"). A hub
/// older than this verb answers `unsupported`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MsgList {
    /// Sent by the caller's user, or received by it (as person or agent).
    #[serde(rename = "box")]
    pub mailbox: MsgBox,
    /// Only those at this leg; absent, every leg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leg: Option<Leg>,
    /// Only those after this one, by the hub's id, so a list can be read on
    /// from where it was last read; absent, from the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// Which of the caller's boxes [`MsgList`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MsgBox {
    Sent,
    Received,
}

/// `msg.block`'s and `msg.mute`'s `args`: the caller's user blocks (or mutes)
/// `user` with `on: true`, and stops with `on: false`. It is the caller's
/// alone: no field names whose list it is, so a user sets only their own.
/// Answered with the caller's lists as they now stand ([`Answer::Blocks`]).
/// Setting what is, is no change; a `user` the hub does not know is
/// `not_found`.
///
/// A block refuses `user`'s sends to the caller's user (to `agent:`,
/// `primary:`, or a seat or governor it holds) `not_found`, naming the
/// address, as a send with no shared workspace is; a mute delivers them
/// marked [`HubMessage::muted`]. A user both blocked and muted is blocked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MsgPeer {
    pub user: UserName,
    pub on: bool,
}

/// Whom the caller's user has blocked and muted, each in name order: what
/// `msg.blocks`, `msg.block` and `msg.mute` answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MsgBlocks {
    #[serde(default)]
    pub blocked: Vec<UserName>,
    #[serde(default)]
    pub muted: Vec<UserName>,
}

/// `msg.report`'s `args`: the caller reports the message `id`, which its user
/// received (as person or agent), saying `why`. A caller who did not receive
/// it reads `not_found`. Answered with the report as kept ([`Answer::Reported`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MsgReport {
    /// The hub's id for the message.
    pub id: String,
    /// The reporter's line on why.
    pub why: String,
}

/// A report the hub keeps: what `msg.report` answers and `hub.reports` lists.
///
/// `message` is the message and its envelope (its sender, stamped principal,
/// time, and the `re` it answers) as it stood when it was reported. The
/// sender's withdraw, and an admin's `hub.messages.purge`, do not erase it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The hub's id for the report, unique on the hub.
    pub id: String,
    /// The user who reported it.
    pub reporter: UserName,
    /// The reporter's line on why.
    pub why: String,
    /// When the hub kept it.
    pub at: At,
    /// The message as reported.
    pub message: HubMessage,
}

/// `agent.usage`'s `args`: turns and spend to add to the day's count of the
/// connection's own user (no field names another), from any of that user's
/// machines. Answered with the day's totals after the add ([`Answer::Usage`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTurn {
    /// Agent turns to add, usually 1.
    pub turns: u64,
    /// Their spend, in millionths of the unit wsp counts a seat's spend in
    /// (a seat's `cost_micros`).
    pub spend_micros: u64,
}

/// One user's agent usage for the day, and the hub's caps on it: what
/// `agent.usage` and `agent.usage.read` answer. The day is the hub's, in
/// UTC; the count survives a restart of the hub, and every spoke of the user
/// adds to one total.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUsage {
    /// When the day counted began, on the hub's clock (midnight UTC).
    pub since: At,
    /// Agent turns counted since then.
    pub turns: u64,
    /// Their spend, as [`AgentTurn::spend_micros`] counts it.
    pub spend_micros: u64,
    /// [`crate::HubQuotas::max_agent_turns_day`]; absent where the hub does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_agent_turns_day: Option<u64>,
    /// [`crate::HubQuotas::max_agent_spend_day`]; absent where the hub does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_agent_spend_day: Option<u64>,
}

/// What `refs.move` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Move {
    /// The head was `from`, and is now `head` (the move's `to`).
    Moved { head: ObjectId },
    /// The head is not `from` but `head` (none: the subject has no head).
    Stale { head: Option<ObjectId> },
}

/// Bytes as base64 text, for `#[serde(with = "base64")]`: padded standard
/// base64 (RFC 4648), written and read here so the crate takes no dependency
/// for it.
pub mod base64 {
    use serde::{Deserialize, Deserializer, Serializer};

    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    /// `bytes` as padded standard base64.
    pub fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let at = |i: usize| chunk.get(i).copied().unwrap_or(0) as u32;
            let n = (at(0) << 16) | (at(1) << 8) | at(2);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    /// Padded standard base64 read back; anything else is refused with why.
    pub fn decode(text: &str) -> Result<Vec<u8>, String> {
        let s = text.as_bytes();
        if !s.len().is_multiple_of(4) {
            return Err(format!("base64 of {} characters, not a multiple of 4", s.len()));
        }
        let value = |c: u8| match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        };
        let quads = s.len() / 4;
        let mut out = Vec::with_capacity(quads * 3);
        for (q, chunk) in s.chunks(4).enumerate() {
            let pad = chunk.iter().rev().take_while(|c| **c == b'=').count();
            if pad > 2 || (pad > 0 && q + 1 != quads) {
                return Err("base64 padding before the end".into());
            }
            let mut n = 0u32;
            for (i, c) in chunk.iter().enumerate() {
                let v = if i >= 4 - pad { 0 } else { value(*c).ok_or_else(|| format!("{:?} is not base64", *c as char))? };
                n = (n << 6) | v as u32;
            }
            out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8][..3 - pad]);
        }
        Ok(out)
    }

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        decode(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::base64::{decode, encode};

    #[test]
    fn base64_is_rfc_4648s() {
        // RFC 4648 section 10's vectors.
        for (raw, text) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode(raw.as_bytes()), text);
            assert_eq!(decode(text).unwrap(), raw.as_bytes());
        }
        let every: Vec<u8> = (0..=255).collect();
        assert_eq!(decode(&encode(&every)).unwrap(), every);
        for bad in ["Zg=", "Z===", "Zg==Zm9v", "Zm9!", "Zm=v"] {
            assert!(decode(bad).is_err(), "{bad}");
        }
    }
}
