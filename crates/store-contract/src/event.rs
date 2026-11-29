//! Events (docs/state-core.md sections 2.1 and 2.2): what happened, by whom, to
//! what. Every transition of section 3 writes one with its principal; the log of
//! events is the store's history and what `subscribe` streams (4.3).

use serde::{Deserialize, Serialize};

use crate::id::*;

/// One event, as the store committed it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: EventId,
    pub at: At,
    pub principal: Principal,
    pub kind: EventKind,
    pub subject: Subject,
    /// The workspace it belongs to; none reads as private.
    #[serde(default, skip_serializing_if = "WorkspaceId::is_private")]
    pub workspace: WorkspaceId,
    /// What the kind carries beyond its subject; `null` when nothing.
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// An event before the store gave it an id and a moment: what
/// [`Domain::decide`](crate::Domain::decide) returns. The backend stamps each
/// with the next id, its clock and the command's principal, in one atomic write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub kind: EventKind,
    pub subject: Subject,
    /// The workspace it belongs to; none reads as private.
    #[serde(default, skip_serializing_if = "WorkspaceId::is_private")]
    pub workspace: WorkspaceId,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// What an event is about (2.1's keys). Written `row:<id>`, `seat:<id>`, ... in
/// the text forms; serde writes the derived form (`{"row":"wsp-483"}`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    Project(ProjectId),
    Row(RowId),
    List(ListId),
    Group(GroupId),
    Seat(SeatId),
    Claim(RowId),
    Order(OrderId),
    Ask(AskId),
    Run(RunKey),
    Machine(MachineName),
    Lease(LeaseName),
    User(UserName),
    Credential(TokenId),
    Workspace(SharedName),
    Member { workspace: SharedName, user: UserName },
    /// A knowledge document (wsp-661): its stream is the knowledge log, in
    /// this one event table and under these principals (kl4, kl5). The text
    /// form is `doc:<scope>/<id>` ([`Subject::doc_text`]).
    Doc { scope: KnowledgeScope, id: DocId },
    /// A scope's knowledge repo, the [`KnowledgeRepo`](crate::KnowledgeRepo)
    /// keyed by its scope: what `knowledge.repo.set` and `knowledge.moved` are about.
    KnowledgeRepo(KnowledgeScope),
}

impl Subject {
    /// The text form of [`Subject::Doc`]: `doc:<scope>/<id>`. Total: every
    /// scope and id has one, and [`Subject::from_doc_text`] reads it back to
    /// the same two. The id is written as it is; in the scope, which ends at
    /// the first `/`, a `%` is written `%25` and a `/` is written `%2F`, so a
    /// group's name may hold either. Only a group's name can.
    pub fn doc_text(scope: &KnowledgeScope, id: &DocId) -> String {
        let mut out = String::from("doc:");
        for c in scope.to_string().chars() {
            match c {
                '%' => out.push_str("%25"),
                '/' => out.push_str("%2F"),
                c => out.push(c),
            }
        }
        out.push('/');
        out.push_str(&id.0);
        out
    }

    /// Reads [`Subject::doc_text`]'s form back into a [`Subject::Doc`]; `None`
    /// for a text no `doc_text` writes.
    pub fn from_doc_text(text: &str) -> Option<Subject> {
        let (scope, id) = text.strip_prefix("doc:")?.split_once('/')?;
        let mut plain = String::new();
        let mut rest = scope;
        while let Some(at) = rest.find('%') {
            plain.push_str(&rest[..at]);
            let tail = &rest[at..];
            let (c, t) = match tail.strip_prefix("%25") {
                Some(t) => ('%', t),
                None => ('/', tail.strip_prefix("%2F")?),
            };
            plain.push(c);
            rest = t;
        }
        plain.push_str(rest);
        let scope = plain.parse().ok()?;
        Some(Subject::Doc { scope, id: DocId(id.to_string()) })
    }
}

/// The kinds of event the machines write (section 3), by their wire names.
/// A kind this build does not know, from a newer writer, reads as `Unknown`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EventKind {
    // Rows (3.3).
    #[serde(rename = "row.added")]
    RowAdded,
    #[serde(rename = "row.edited")]
    RowEdited,
    #[serde(rename = "row.claimed")]
    RowClaimed,
    #[serde(rename = "row.reviewed")]
    RowReviewed,
    #[serde(rename = "row.blocked")]
    RowBlocked,
    #[serde(rename = "row.unblocked")]
    RowUnblocked,
    #[serde(rename = "row.parked")]
    RowParked,
    #[serde(rename = "row.sent_back")]
    RowSentBack,
    #[serde(rename = "row.landed")]
    RowLanded,
    // Lists and groups (3.4).
    #[serde(rename = "list.started")]
    ListStarted,
    #[serde(rename = "list.finished")]
    ListFinished,
    #[serde(rename = "group.running")]
    GroupRunning,
    #[serde(rename = "group.barrier")]
    GroupBarrier,
    #[serde(rename = "group.passed")]
    GroupPassed,
    #[serde(rename = "group.held")]
    GroupHeld,
    #[serde(rename = "group.released")]
    GroupReleased,
    // Seats (3.2).
    #[serde(rename = "seat.requested")]
    SeatRequested,
    #[serde(rename = "seat.spawning")]
    SeatSpawning,
    #[serde(rename = "seat.started")]
    SeatStarted,
    #[serde(rename = "seat.working")]
    SeatWorking,
    #[serde(rename = "seat.idle")]
    SeatIdle,
    #[serde(rename = "seat.ending")]
    SeatEnding,
    #[serde(rename = "seat.gone")]
    SeatGone,
    #[serde(rename = "seat.lost")]
    SeatLost,
    #[serde(rename = "seat.returned")]
    SeatReturned,
    // Orders (3.1).
    #[serde(rename = "order.queued")]
    OrderQueued,
    #[serde(rename = "order.typed")]
    OrderTyped,
    #[serde(rename = "order.delivered")]
    OrderDelivered,
    #[serde(rename = "order.refused")]
    OrderRefused,
    #[serde(rename = "order.acknowledged")]
    OrderAcknowledged,
    #[serde(rename = "order.done")]
    OrderDone,
    #[serde(rename = "order.cancelled")]
    OrderCancelled,
    #[serde(rename = "order.failed")]
    OrderFailed,
    // Asks, notes and flags.
    #[serde(rename = "ask.raised")]
    AskRaised,
    #[serde(rename = "ask.answered")]
    AskAnswered,
    #[serde(rename = "ask.acked")]
    AskAcked,
    // An ask's legs (docs/personal-agents.md): queued for the person, shown to
    // them, withdrawn by its sender, expired past its `deliver: by`. Subject
    // the ask, payload `null`. A reader that does not know one reads `Unknown`.
    #[serde(rename = "ask.queued")]
    AskQueued,
    #[serde(rename = "ask.shown")]
    AskShown,
    #[serde(rename = "ask.withdrawn")]
    AskWithdrawn,
    #[serde(rename = "ask.expired")]
    AskExpired,
    // Claims and leases (2.2).
    #[serde(rename = "claim.taken")]
    ClaimTaken,
    #[serde(rename = "claim.released")]
    ClaimReleased,
    #[serde(rename = "lease.taken")]
    LeaseTaken,
    #[serde(rename = "lease.released")]
    LeaseReleased,
    // Runs.
    #[serde(rename = "run.started")]
    RunStarted,
    #[serde(rename = "run.finished")]
    RunFinished,
    // Machines.
    #[serde(rename = "machine.set")]
    MachineSet,
    #[serde(rename = "machine.beat")]
    MachineBeat,
    // The hub's identity (multiplayer v1).
    #[serde(rename = "hub.user.added")]
    HubUserAdded,
    #[serde(rename = "hub.user.revoked")]
    HubUserRevoked,
    #[serde(rename = "hub.token.issued")]
    HubTokenIssued,
    #[serde(rename = "hub.token.revoked")]
    HubTokenRevoked,
    #[serde(rename = "hub.workspace.added")]
    HubWorkspaceAdded,
    #[serde(rename = "hub.member.set")]
    HubMemberSet,
    // The hub's refs (wsp-460): a subject's head moved in a workspace. The
    // subject is the one moved, the workspace the event's, the payload
    // `{"workspace", "subject", "to"}`.
    #[serde(rename = "ref.moved")]
    RefMoved,
    // The hub's refs: a subject was retired in a workspace (`refs.retire`), so
    // it has no head there any more and never will. The subject is the one
    // retired, the workspace the event's, the payload `{"workspace",
    // "subject", "from", "successor"?}`: `from` the head it had, `successor`
    // the subject it continues as, where there is one. A reader that does not
    // know the kind reads it as `Unknown`.
    #[serde(rename = "ref.retired")]
    RefRetired,
    // The hub's identity: an admin set or cleared an active user's admin flag
    // (`hub.user.admin`). The subject is the user, the workspace private, the
    // principal the admin who set it, the payload `{"admin"}`: what the flag
    // is now. A reader that does not know the kind reads it as `Unknown`.
    #[serde(rename = "hub.user.admin_set")]
    HubUserAdminSet,
    // The hub's leases (wsp-466): a shared row's lease ran past its TTL and the
    // hub released it. The subject is the lease, the workspace the row's, the
    // payload `{"workspace", "row", "holder", "token"}`.
    #[serde(rename = "lease.expired")]
    LeaseExpired,
    // The hub's 1:1 messages (wsp-983): a message moved to another leg
    // (`msg.leg`, or the hub's own expiry sweep), written once into the feed
    // of each end, the sender's user and the recipient's. The subject is the
    // user whose feed it is in, the workspace private, the principal the one
    // the hub stamped for the move, the payload `{"id", "leg"}`: the hub's id
    // for the message and the leg it is at now (the contract's `Leg`). A
    // reader that does not know the kind reads it as `Unknown`.
    #[serde(rename = "msg.leg")]
    MsgLeg,
    // The hub's safeguards (wsp-995). A reader that does not know one reads
    // it as `Unknown`.
    //
    // A user reported a message they received (`msg.report`), written into
    // the feed of each active hub admin. The subject is the admin whose feed
    // it is in, the workspace private, the principal the reporter as the hub
    // stamped them, the payload `{"report", "message"}`: the hub's ids for the
    // report and for the message.
    #[serde(rename = "msg.reported")]
    MsgReported,
    // An admin stopped or restarted a user's sends (`hub.user.messaging`).
    // The subject is the user, the workspace private, the principal the
    // admin, the payload `{"suspended", "until"?}`: what it is now.
    #[serde(rename = "hub.user.messaging_set")]
    HubUserMessagingSet,
    // An admin dropped a user's undelivered messages (`hub.messages.purge`).
    // The subject is the user who sent them, the workspace private, the
    // principal the admin, the payload `{"purged"}`: how many were dropped.
    #[serde(rename = "hub.messages.purged")]
    HubMessagesPurged,
    // The agent's mandate (wsp-646), on the person's own wsp and nowhere
    // else. A reader that does not know one reads it as `Unknown`.
    //
    // The person set their mandate (`mandate.set`). The subject is the user
    // whose it is, the workspace private, the principal the person, the
    // payload the `AgentMandate` as stored, with its new `rev`.
    #[serde(rename = "mandate.set")]
    MandateSet,
    // The person set or cleared a share mark (`share.mark`). The subject is
    // the record marked, the workspace private, the principal the person, the
    // payload `{"on"}`: whether it carries the mark now.
    #[serde(rename = "share.marked")]
    ShareMarked,
    // The agent seat was refused `outside_mandate` (wsp-649). The subject is
    // the user whose agent it is, the workspace private, the principal
    // `agent:<user>`, the payload `{"verb", "why"}`: what it tried, and the
    // refusal's `why`.
    #[serde(rename = "mandate.refused")]
    MandateRefused,
    // A scope's knowledge repo (wsp-661). The documents stay files in git
    // (2.5, option C); the store holds only where a scope's repo is and the
    // commit it is at. A reader that does not know one reads it as `Unknown`.
    //
    // The repo of a scope was set (`knowledge.repo.set`). The subject is
    // `KnowledgeRepo(scope)`, the payload the `KnowledgeRepo` as it is now.
    #[serde(rename = "knowledge.repo.set")]
    KnowledgeRepoSet,
    // A scope's repo moved to a new commit (`knowledge.moved`). The subject is
    // `KnowledgeRepo(scope)`, the payload `{"head"}`: the commit it is at now.
    #[serde(rename = "knowledge.moved")]
    KnowledgeMoved,
    // Text (2.5).
    #[serde(rename = "text.set")]
    TextSet,
    // The mirror (step 1 alone, wsp-070): what the mirror domain decides
    // `mirror` into. `put` carries the whole [`Entity`](crate::Entity) under its
    // subject; `gone` carries `null`.
    #[serde(rename = "mirror.put")]
    MirrorPut,
    #[serde(rename = "mirror.gone")]
    MirrorGone,
    /// A kind this build does not know, from a newer writer.
    #[serde(rename = "unknown")]
    #[serde(other)]
    Unknown,
}
