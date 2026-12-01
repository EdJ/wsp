//! The entities of docs/state-core.md section 2.1, with the states of section
//! 3's tables as enums, and [`State`], the whole domain as `snapshot()` returns
//! it. Records only: which transition is legal is the domain's (section 3,
//! [`Domain`](crate::Domain)), never this crate's.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::id::*;

/// A row's state (3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowState {
    Todo,
    Doing,
    Review,
    SentBack,
    Blocked,
    Parked,
    Done,
}

/// A list's or a group's state (3.4). One enum for both, as the table has one
/// column: a list is `planned`, `running` or `finished`; a group is `pending`,
/// `running`, `barrier`, `held` or `passed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListState {
    Planned,
    Running,
    Pending,
    Barrier,
    Held,
    Passed,
    Finished,
}

/// A seat's state (3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeatState {
    Requested,
    Spawning,
    Started,
    Working,
    Idle,
    Ending,
    Gone,
    Lost,
}

/// An order's state (3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderState {
    Queued,
    Typed,
    Delivered,
    Acknowledged,
    Done,
    Cancelled,
    Failed,
}

/// Which kind an [`Ask`] is (2.1's `Ask` / `Note` / `Flag`, and a `Tell`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    Ask,
    Note,
    Flag,
    /// A message that wants no answer (docs/personal-agents.md, "Agent to agent").
    Tell,
}

/// How an [`Ask`] is handed to its person once it is in their agent's inbox
/// (docs/personal-agents.md, "Asynchronous by default"). An ask from before
/// this field reads as [`WhenActive`](Deliver::WhenActive).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Deliver {
    /// Held until the person is next active, then handed over.
    #[default]
    WhenActive,
    /// Handed over now, as a notification.
    Urgent,
    /// Filed by the agent as knowledge; never queued for the person.
    AgentOnly,
    /// When the person is next active, and expired at this moment if not.
    By(At),
}

impl Deliver {
    /// Whether this is the default (what a record's `skip_serializing_if` asks).
    pub fn is_when_active(&self) -> bool {
        matches!(self, Deliver::WhenActive)
    }
}

/// Where an [`Ask`] is on its two legs: the sender's to the agent's inbox, then
/// the agent's to its person. An ask from before this field reads as
/// [`Delivered`](Leg::Delivered). Which move is legal is the hub's leg table
/// (wsp-984; docs/personal-agents.md, "Phase 1 on the hub"); an end's record
/// only follows the leg the hub reports.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Leg {
    /// In the agent's inbox.
    #[default]
    Delivered,
    /// In the agent's queue for its person.
    Queued,
    /// Shown to the person.
    Shown,
    /// Answered, by the person or the agent ([`Ask::answered_by`]).
    Answered,
    /// Taken back by its sender while it was delivered or queued, never once
    /// shown.
    Withdrawn,
    /// Past its [`Deliver::By`] with nobody to answer.
    Expired,
}

impl Leg {
    /// Whether this is the default (what a record's `skip_serializing_if` asks).
    pub fn is_delivered(&self) -> bool {
        matches!(self, Leg::Delivered)
    }
}

/// An ask's state (2.1: raised, acked, answered).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskState {
    Raised,
    Acked,
    Answered,
}

/// What a [`Run`] runs (2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    Check,
    Verification,
    Barrier,
}

/// A run's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Finished,
    /// Its runner went away before a verdict.
    Abandoned,
}

/// A finished run's verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunVerdict {
    Pass,
    Fail,
}

/// A hub user's or token record's state: live, or revoked and kept as a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityState {
    Active,
    Revoked,
}

/// How wsp reaches a machine's executor.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// In this process, or on this host's socket.
    Local,
    /// TCP to `addr` (`host:port`).
    Tcp { addr: String },
}

/// A row (2.1, 3.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub id: RowId,
    pub project: ProjectId,
    /// The workspace it belongs to; none reads as private.
    #[serde(default, skip_serializing_if = "WorkspaceId::is_private")]
    pub workspace: WorkspaceId,
    pub title: String,
    pub state: RowState,
    /// The state `unblock` returns to; set while `blocked`.
    #[serde(default)]
    pub before_block: Option<RowState>,
    /// The seat that serves it, while it has one.
    #[serde(default)]
    pub seat: Option<SeatId>,
    /// The group it is a member of.
    #[serde(default)]
    pub group: Option<GroupId>,
    /// The commit `review` recorded.
    #[serde(default)]
    pub commit: Option<String>,
    /// Its other fields, by name (tier, kind, tags, ...).
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

/// A group of a list (2.1, 3.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub state: ListState,
    pub members: Vec<RowId>,
    /// The barrier attempt it is on, from 0.
    #[serde(default)]
    pub attempt: u32,
    /// Its other fields, by name, as today's files say them (its stop, ...);
    /// untyped until step 4 types the ones that stay (wsp-070).
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

/// A list (2.1, 3.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    pub id: ListId,
    /// The workspace it belongs to; none reads as private.
    #[serde(default, skip_serializing_if = "WorkspaceId::is_private")]
    pub workspace: WorkspaceId,
    pub state: ListState,
    pub groups: Vec<Group>,
    /// Its other fields, by name, as today's files say them (its caption, ...);
    /// untyped until step 4 types the ones that stay (wsp-070).
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

/// A seat (2.1, 3.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
    pub id: SeatId,
    pub machine: MachineName,
    /// The agent kind (`claude`, ...).
    pub kind: String,
    #[serde(default)]
    pub model: Option<String>,
    pub state: SeatState,
    /// The state a returning beat restores; set while `lost`.
    #[serde(default)]
    pub before_lost: Option<SeatState>,
    /// The row it serves, and the attempt: the spawn's idempotency key (3.2).
    #[serde(default)]
    pub row: Option<RowId>,
    #[serde(default)]
    pub attempt: u32,
    /// The agent's pid, as the executor recorded it.
    #[serde(default)]
    pub pid: Option<u32>,
    /// Its other fields, by name, as today's files say them (its role, the row a
    /// governor governs, its said or working word, ...); untyped until step 4
    /// types the ones that stay (wsp-070).
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

/// A claim: the lease `claim:<row>`, held by a seat (2.1, 2.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub row: RowId,
    pub seat: SeatId,
    pub token: Token,
    pub expires: At,
}

/// An order to a seat (2.1, 3.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    pub id: OrderId,
    /// The workspace it belongs to; none reads as private.
    #[serde(default, skip_serializing_if = "WorkspaceId::is_private")]
    pub workspace: WorkspaceId,
    pub from: Principal,
    pub to: SeatId,
    /// The text, or a reference to where it is kept.
    pub text: String,
    pub state: OrderState,
    #[serde(default)]
    pub attempts: u32,
    /// The spawn's first work order, which went out inside `seat.spawn` rather
    /// than through delivery (3.1, wsp-117).
    #[serde(default)]
    pub first: bool,
    /// The last refusal's words, which wip draws (wsp-117).
    #[serde(default)]
    pub why: Option<String>,
}

/// An ask, a note or a flag (2.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub id: AskId,
    /// The workspace it belongs to; none reads as private.
    #[serde(default, skip_serializing_if = "WorkspaceId::is_private")]
    pub workspace: WorkspaceId,
    pub kind: AskKind,
    pub from: Principal,
    /// Whom it is for; none is everybody who reads asks.
    #[serde(default)]
    pub to: Option<Principal>,
    /// What it is about.
    #[serde(default)]
    pub about: Option<crate::Subject>,
    pub text: String,
    pub state: AskState,
    #[serde(default)]
    pub answer: Option<String>,
    /// How it is handed to its person; the default is written without the
    /// field, so an ask stored before it keeps its bytes.
    #[serde(default, skip_serializing_if = "Deliver::is_when_active")]
    pub deliver: Deliver,
    /// Where it is on its two legs; the default is written without the field.
    #[serde(default, skip_serializing_if = "Leg::is_delivered")]
    pub leg: Leg,
    /// Who answered it: its person, or their agent for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<Principal>,
    /// The ask it replies to, for a thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub re: Option<AskId>,
    /// The ask it corrects: the store's copy of the hub's `corrects`
    /// (docs/personal-agents.md, "Accountability"). Who may correct is the
    /// hub's guard (the corrected message's sender), never this record's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrects: Option<AskId>,
    /// Its other fields, by name, as today's files say them; untyped until step
    /// 4 types the ones that stay (wsp-070).
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

/// A topic of a person's private workspace that their [`AgentMandate`] turns
/// on (docs/personal-agents.md, "The mandate, as built"). A topic is derived
/// when it is asked for, never stored: turning one on shares what it derives
/// and no record. A topic this build does not know, from a newer writer,
/// reads as `Unknown`, which shares nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareTopic {
    /// Whether the person is active, and their quiet hours ([`Quiet`]).
    Availability,
    /// The titles of the person's rows in `doing`.
    WorkingOn,
    /// A topic this build does not know, from a newer writer.
    #[serde(other)]
    Unknown,
}

/// What of the person's private workspace their agent may share, beyond the
/// records carrying a share mark ([`Command::ShareMark`](crate::Command::ShareMark)).
/// The shared workspaces the person is a member of are always shareable and
/// are not listed here. Empty by default: nothing private is shared.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MayShare {
    /// The topics turned on.
    #[serde(default)]
    pub topics: BTreeSet<ShareTopic>,
}

/// A proposal's kind (`information`, `schedule`), as a quorum names it. Any
/// string is a kind here: nothing parses or checks one, and which kinds there
/// are is phase 4's (docs/personal-agents.md, "Quorum").
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProposalKind(pub String);

/// Whose message may interrupt: one principal, or a user as either of theirs.
/// Serialized in serde's derived form (`{"user": "bo"}`,
/// `{"principal": {"agent": "bo"}}`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sender {
    /// Exactly this principal (`agent:bo` and not `person:bo`).
    Principal(Principal),
    /// The user, as `person:<user>` or as `agent:<user>`.
    User(UserName),
}

/// Which messages marked [`Deliver::Urgent`] may interrupt the person. A
/// message interrupts when its sender is in `from`, its kind is in `kinds`
/// and its sender has interrupted fewer than `per_hour` times in the last
/// hour; every other urgent message is handed over as `when_active`. Empty by
/// default on all three, so the person is interrupted by nobody.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Urgent {
    /// The senders who may interrupt.
    #[serde(default)]
    pub from: BTreeSet<Sender>,
    /// The kinds of message that may interrupt.
    #[serde(default)]
    pub kinds: BTreeSet<AskKind>,
    /// The most interruptions one sender is allowed in an hour; 0 is none.
    #[serde(default)]
    pub per_hour: u32,
}

/// One span of quiet hours, every day, in a zone. `from` and `to` are minutes
/// after midnight (0 to 1439) on that zone's clock; a `to` at or before `from`
/// ends on the next day (`22:00` to `07:00` is 1320 to 420). `zone` is an IANA
/// name (`Europe/Copenhagen`). Nothing here reads a clock or checks a value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    pub from: u16,
    pub to: u16,
    pub zone: String,
}

/// When the person is not to be disturbed, whatever [`Urgent`] allows: inside
/// any of `hours`, and before `until`. Empty by default: no quiet time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quiet {
    /// The daily quiet hours.
    #[serde(default)]
    pub hours: Vec<QuietHours>,
    /// Do not disturb until this moment; past, it says nothing.
    #[serde(default)]
    pub until: Option<At>,
}

/// A personal agent's mandate: what `agent:<user>` may share, agree to and
/// interrupt its person for (docs/personal-agents.md, "The mandate, as
/// built"). One per person, a record of that person's private workspace on
/// their own wsp, so it is in no [`State`], no [`Entity`] and no snapshot, and
/// nothing sends it. Not `wsp mandate`, a seat's standing direction, which the
/// contract does not name.
///
/// Every field but `user` defaults to empty, so `{"user": "ed"}` is the empty
/// mandate, which is also what a person with no mandate has
/// ([`AgentMandate::empty`]). What the agent may do (tell, ask, answer, vote)
/// is no field: it is the rule's constant (wsp-647).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMandate {
    /// Whose it is.
    pub user: UserName,
    /// Its revision, stamped by the store that keeps it; the empty one's is
    /// [`Rev::default`].
    #[serde(default)]
    pub rev: Rev,
    #[serde(default)]
    pub may_share: MayShare,
    /// The proposal kinds the agent may answer yes or no to; any other is
    /// "needs my person".
    #[serde(default)]
    pub may_agree: BTreeSet<ProposalKind>,
    #[serde(default)]
    pub urgent: Urgent,
    #[serde(default)]
    pub quiet: Quiet,
    /// Whether the agent answers for its person while they are active; when
    /// `false` it files and surfaces, and leaves answering to them.
    #[serde(default)]
    pub answer_while_active: bool,
}

impl AgentMandate {
    /// The mandate of a person who has written none: it shares nothing
    /// private, agrees to nothing, is interrupted by nobody, has no quiet time
    /// and does not answer while its person is active. A reader that finds no
    /// mandate for `user` reads this one.
    pub fn empty(user: UserName) -> AgentMandate {
        AgentMandate {
            user,
            rev: Rev::default(),
            may_share: MayShare::default(),
            may_agree: BTreeSet::new(),
            urgent: Urgent::default(),
            quiet: Quiet::default(),
            answer_while_active: false,
        }
    }
}

/// A check, a verification or a barrier run (2.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub key: RunKey,
    pub state: RunState,
    #[serde(default)]
    pub verdict: Option<RunVerdict>,
    /// Where its log is kept.
    #[serde(default)]
    pub log: Option<String>,
}

/// A machine: an executor and what it last said (2.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub name: MachineName,
    pub transport: Transport,
    /// When it last beat.
    #[serde(default)]
    pub beat: Option<At>,
    /// Its load facts, by name, as it reported them.
    #[serde(default)]
    pub facts: BTreeMap<String, String>,
}

/// A lease (2.1, 2.2, 8.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub name: LeaseName,
    pub holder: Principal,
    pub token: Token,
    pub expires: At,
}

/// A person on the hub (multiplayer v1: users and tokens only).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub name: UserName,
    pub state: IdentityState,
    #[serde(default)]
    pub admin: bool,
}

/// A token's record on the hub. `hash` is the hex SHA-256 of the token; the
/// token itself is never in a command, event or entity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    pub id: TokenId,
    pub user: UserName,
    pub hash: String,
    pub state: IdentityState,
    pub issued: At,
    #[serde(default)]
    pub revoked: Option<At>,
}

/// A shared workspace on the hub: a sync scope its members read and write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedWorkspace {
    pub name: SharedName,
}

/// A user's membership of a shared workspace: the user may read and write it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub workspace: SharedName,
    pub user: UserName,
}

/// One entity of 2.1, whole, as [`Command::Mirror`](crate::Command::Mirror)
/// puts it and `mirror.put` carries it. Serialized in serde's derived form, as
/// [`Subject`](crate::Subject) is (`{"seat": {...}}`). Step 1's alone (wsp-070):
/// steps 2-4 remove it as each machine takes its entities over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entity {
    Row(Row),
    List(List),
    Seat(Seat),
    Claim(Claim),
    Order(Order),
    Ask(Ask),
    Machine(Machine),
}

/// The whole domain, as `snapshot()` returns it beside the id it is consistent
/// at. It equals the fold of [`Domain::evolve`](crate::Domain::evolve) over
/// every event up to that id (2.3 case 6).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub rows: BTreeMap<RowId, Row>,
    #[serde(default)]
    pub lists: BTreeMap<ListId, List>,
    #[serde(default)]
    pub seats: BTreeMap<SeatId, Seat>,
    #[serde(default)]
    pub claims: BTreeMap<RowId, Claim>,
    #[serde(default)]
    pub orders: BTreeMap<OrderId, Order>,
    #[serde(default)]
    pub asks: BTreeMap<AskId, Ask>,
    /// Runs, in the order they began (their key is a triple, which a JSON map cannot key by).
    #[serde(default)]
    pub runs: Vec<Run>,
    #[serde(default)]
    pub machines: BTreeMap<MachineName, Machine>,
    #[serde(default)]
    pub leases: BTreeMap<LeaseName, Lease>,
    /// The hub's users (wsp-159's identity domain folds them).
    #[serde(default)]
    pub users: BTreeMap<UserName, User>,
    /// The hub's token records, by id.
    #[serde(default)]
    pub credentials: BTreeMap<TokenId, Credential>,
    /// The hub's shared workspaces, by name (wsp-478's identity domain folds them).
    #[serde(default)]
    pub workspaces: BTreeMap<SharedName, SharedWorkspace>,
    /// Each shared workspace's members: the users `hub.member.set` made so.
    #[serde(default)]
    pub members: BTreeMap<SharedName, BTreeSet<UserName>>,
    /// Each scope's knowledge repo, by scope (wsp-661). Written only when not
    /// empty, so a state from before it keeps its bytes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub knowledge: BTreeMap<KnowledgeScope, KnowledgeRepo>,
}

/// Where a scope's knowledge documents are, and the commit they are at
/// (wsp-661). The documents themselves stay files in git (docs/state-core.md
/// 2.5, option C): the store holds no document, only this.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeRepo {
    pub scope: KnowledgeScope,
    /// The repo of record: a checkout on the store's host, or a folder in one.
    pub root: String,
    /// The commit it is at, as `knowledge.moved` last said; none before the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}
