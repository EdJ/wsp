//! Every command, event kind, entity state and refusal round-trips through
//! serde, table-driven. Each table's coverage is held by an exhaustive match
//! (`ordinal`), so a new variant does not compile until it has an arm; give it
//! the next ordinal, bump the table's count, and add its frame to the table.
//! Then a trivial type implements the whole trait family and a `Domain`, which
//! shows the family can be implemented, and as `dyn` (object-safe).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::time::Duration;

use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use wsp_store_contract::*;

fn trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(v: &T) -> Value {
    let text = serde_json::to_string(v).unwrap();
    let back: T = serde_json::from_str(&text).unwrap();
    assert_eq!(&back, v, "{text}");
    serde_json::from_str(&text).unwrap()
}

/// Checks a table: every frame round-trips, its wire name is the ordinal's,
/// and every ordinal below `count` is in the table.
fn table<T: Serialize + DeserializeOwned + PartialEq + Debug>(
    frames: &[T],
    count: usize,
    ordinal: fn(&T) -> (usize, &'static str),
    name: fn(&Value) -> String,
) {
    let mut seen = BTreeSet::new();
    for f in frames {
        let (n, wire) = ordinal(f);
        assert!(
            n < count,
            "{f:?}: ordinal {n} is not below the count {count}; bump it"
        );
        assert_eq!(name(&trip(f)), wire, "{f:?}");
        seen.insert(n);
    }
    let missing: Vec<usize> = (0..count).filter(|n| !seen.contains(n)).collect();
    assert!(
        missing.is_empty(),
        "ordinals with no frame in the table: {missing:?}"
    );
}

fn as_str(v: &Value) -> String {
    v.as_str().unwrap().to_string()
}

fn row() -> RowId {
    RowId("wsp-046".into())
}
fn seat() -> SeatId {
    SeatId("cpd-336".into())
}
fn list() -> ListId {
    ListId("s0-state-core".into())
}
fn fence() -> Fence {
    Fence {
        lease: LeaseName("claim:wsp-046".into()),
        token: Token(7),
    }
}
fn ed() -> Principal {
    Principal::Person("ed".into())
}

const COMMANDS: usize = 40;

fn command(c: &Command) -> (usize, &'static str) {
    match c {
        Command::RowAdd { .. } => (0, "row.add"),
        Command::RowEdit { .. } => (1, "row.edit"),
        Command::RowClaim { .. } => (2, "row.claim"),
        Command::RowReview { .. } => (3, "row.review"),
        Command::RowBlock { .. } => (4, "row.block"),
        Command::RowPark { .. } => (5, "row.park"),
        Command::RowLand { .. } => (6, "row.land"),
        Command::ListGo { .. } => (7, "list.go"),
        Command::ListHold { .. } => (8, "list.hold"),
        Command::ListRelease { .. } => (9, "list.release"),
        Command::SeatSpawn { .. } => (10, "seat.spawn"),
        Command::SeatEnd { .. } => (11, "seat.end"),
        Command::SeatDespawn { .. } => (12, "seat.despawn"),
        Command::OrderSend { .. } => (13, "order.send"),
        Command::OrderCancel { .. } => (14, "order.cancel"),
        Command::AskRaise { .. } => (15, "ask.raise"),
        Command::AskAnswer { .. } => (16, "ask.answer"),
        Command::AskAck { .. } => (17, "ask.ack"),
        Command::MachineSet { .. } => (18, "machine.set"),
        Command::Mirror { .. } => (19, "mirror"),
        Command::OrderDeliver { .. } => (20, "order.deliver"),
        Command::OrderDelivered { .. } => (21, "order.delivered"),
        Command::OrderAcked { .. } => (22, "order.acked"),
        Command::OrderRefused { .. } => (23, "order.refused"),
        Command::OrderDone { .. } => (24, "order.done"),
        Command::HubUserAdd { .. } => (25, "hub.user.add"),
        Command::HubUserRevoke { .. } => (26, "hub.user.revoke"),
        Command::HubTokenIssue { .. } => (27, "hub.token.issue"),
        Command::HubTokenRevoke { .. } => (28, "hub.token.revoke"),
        Command::HubWorkspaceAdd { .. } => (29, "hub.workspace.add"),
        Command::HubMemberSet { .. } => (30, "hub.member.set"),
        Command::HubUserAdmin { .. } => (31, "hub.user.admin"),
        Command::AskQueue { .. } => (32, "ask.queue"),
        Command::AskShown { .. } => (33, "ask.shown"),
        Command::AskWithdraw { .. } => (34, "ask.withdraw"),
        Command::AskExpire { .. } => (35, "ask.expire"),
        Command::MandateSet { .. } => (36, "mandate.set"),
        Command::ShareMark { .. } => (37, "share.mark"),
        Command::KnowledgeRepoSet { .. } => (38, "knowledge.repo.set"),
        Command::KnowledgeMoved { .. } => (39, "knowledge.moved"),
    }
}

fn commands() -> Vec<Command> {
    vec![
        Command::RowAdd {
            project: ProjectId("wsp".into()),
            title: "S0".into(),
            fields: BTreeMap::from([("tier".into(), "opus".into())]),
        },
        Command::RowEdit {
            row: row(),
            title: None,
            fields: BTreeMap::from([("tier".into(), None)]),
        },
        Command::RowClaim {
            row: row(),
            seat: seat(),
            fence: fence(),
        },
        Command::RowReview {
            row: row(),
            commit: "84f81bc".into(),
            fence: fence(),
        },
        Command::RowBlock {
            row: row(),
            block: Block::On {
                reason: "waits".into(),
            },
        },
        Command::RowPark { row: row() },
        Command::RowLand {
            row: row(),
            verdict: Verdict::Holds {
                commit: "84f81bc".into(),
            },
            fence: fence(),
        },
        Command::ListGo { list: list() },
        Command::ListHold {
            list: list(),
            group: Some(2),
            reason: "look".into(),
        },
        Command::ListRelease {
            list: list(),
            group: 2,
            to: ReleaseTo::Barrier,
        },
        Command::SeatSpawn {
            row: Some(row()),
            attempt: 1,
            machine: None,
            kind: "claude".into(),
            model: Some("opus".into()),
        },
        Command::SeatEnd {
            seat: seat(),
            fence: Some(fence()),
        },
        Command::SeatDespawn {
            seat: seat(),
            lost: true,
        },
        Command::OrderSend {
            to: seat(),
            text: "go".into(),
            first: true,
        },
        Command::OrderCancel {
            order: OrderId("ord-1".into()),
        },
        Command::AskRaise {
            kind: AskKind::Flag,
            to: Some(ed()),
            about: Some(Subject::Row(row())),
            text: "?".into(),
            deliver: Deliver::WhenActive,
            re: None,
        },
        Command::AskAnswer {
            ask: AskId("m-1".into()),
            text: "yes".into(),
        },
        Command::AskAck {
            ask: AskId("m-1".into()),
        },
        Command::MachineSet {
            name: MachineName("mac".into()),
            transport: Some(Transport::Tcp {
                addr: "mac:7070".into(),
            }),
            facts: BTreeMap::new(),
        },
        Command::Mirror {
            put: entities(),
            gone: vec![Subject::Seat(seat()), Subject::Claim(row())],
        },
        Command::OrderDeliver {
            order: OrderId("ord-1".into()),
            fence: Fence {
                lease: LeaseName::deliver(&seat()),
                token: Token(3),
            },
        },
        Command::OrderDelivered {
            order: OrderId("ord-1".into()),
        },
        Command::OrderAcked {
            order: OrderId("ord-1".into()),
            turn_began: At(2_000),
        },
        Command::OrderRefused {
            order: OrderId("ord-1".into()),
            why: "busy".into(),
            counts: false,
        },
        Command::OrderDone {
            order: OrderId("ord-1".into()),
        },
        Command::HubUserAdd {
            name: UserName("ann".into()),
            admin: true,
        },
        Command::HubUserRevoke {
            name: UserName("ann".into()),
        },
        Command::HubTokenIssue {
            id: TokenId("t-1".into()),
            user: UserName("ann".into()),
            hash: "ab".repeat(32),
        },
        Command::HubTokenRevoke {
            id: TokenId("t-1".into()),
        },
        Command::HubWorkspaceAdd {
            name: SharedName("acme".into()),
        },
        Command::HubMemberSet {
            workspace: SharedName("acme".into()),
            user: UserName("ann".into()),
            member: true,
        },
        Command::HubUserAdmin {
            name: UserName("bo".into()),
            admin: true,
        },
        Command::HubUserAdmin {
            name: UserName("bo".into()),
            admin: false,
        },
        Command::AskQueue {
            ask: AskId("m-2".into()),
        },
        Command::AskShown {
            ask: AskId("m-2".into()),
        },
        Command::AskWithdraw {
            ask: AskId("m-2".into()),
        },
        Command::AskExpire {
            ask: AskId("m-2".into()),
        },
        Command::AskRaise {
            kind: AskKind::Tell,
            to: Some(Principal::Agent(UserName("ed".into()))),
            about: None,
            text: "the API moved to 7488".into(),
            deliver: Deliver::By(At(5_000)),
            re: Some(AskId("m-1".into())),
        },
        Command::MandateSet {
            mandate: full_mandate(),
            seen: Rev("3".into()),
        },
        Command::MandateSet {
            mandate: AgentMandate::empty(UserName("ed".into())),
            seen: Rev::default(),
        },
        Command::ShareMark {
            subject: Subject::Row(row()),
            on: true,
        },
        Command::ShareMark {
            subject: Subject::Row(row()),
            on: false,
        },
        Command::KnowledgeRepoSet {
            scope: KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("acme".into()))),
            root: "/srv/knowledge/acme".into(),
        },
        Command::KnowledgeMoved {
            scope: KnowledgeScope::Org,
            head: "ab".repeat(20),
        },
    ]
}

/// `LeaseName::deliver` names `deliver:<seat>` (2.1), on the wire as the bare string.
#[test]
fn the_deliver_lease_is_named_deliver_and_the_seat() {
    let name = LeaseName::deliver(&seat());
    assert_eq!(name, LeaseName("deliver:cpd-336".into()));
    assert_eq!(trip(&name), json!("deliver:cpd-336"));
}

/// `FENCED_VERBS` is exactly the verbs whose `args` carry a `fence` (wsp-065):
/// `commands()` holds every variant (the table above), so a fenced verb added
/// later fails here until the table lists it, and a listed verb that lost its
/// fence fails too.
#[test]
fn fenced_verbs_are_exactly_the_commands_carrying_a_fence() {
    let mut carrying = BTreeSet::new();
    for c in commands() {
        let v = serde_json::to_value(&c).unwrap();
        if v["args"].get("fence").is_some() {
            carrying.insert(as_str(&v["verb"]));
        }
    }
    let listed: BTreeSet<String> = FENCED_VERBS.iter().map(|v| v.to_string()).collect();
    assert_eq!(carrying, listed);
    assert_eq!(STORE_INSTANCE, "store");
}

#[test]
fn every_command_round_trips_under_its_verb() {
    table(&commands(), COMMANDS, command, |v| as_str(&v["verb"]));
    // The other halves of the commands' arguments.
    trip(&Block::Off);
    trip(&Verdict::Blocks {
        reason: "red".into(),
    });
    trip(&ReleaseTo::Running);
    trip(&Applied {
        events: vec![EventId(1), EventId(2)],
    });
}

const EVENT_KINDS: usize = 71;

fn event_kind(k: &EventKind) -> (usize, &'static str) {
    use EventKind::*;
    match k {
        RowAdded => (0, "row.added"),
        RowEdited => (1, "row.edited"),
        RowClaimed => (2, "row.claimed"),
        RowReviewed => (3, "row.reviewed"),
        RowBlocked => (4, "row.blocked"),
        RowUnblocked => (5, "row.unblocked"),
        RowParked => (6, "row.parked"),
        RowSentBack => (7, "row.sent_back"),
        RowLanded => (8, "row.landed"),
        ListStarted => (9, "list.started"),
        ListFinished => (10, "list.finished"),
        GroupRunning => (11, "group.running"),
        GroupBarrier => (12, "group.barrier"),
        GroupPassed => (13, "group.passed"),
        GroupHeld => (14, "group.held"),
        GroupReleased => (15, "group.released"),
        SeatRequested => (16, "seat.requested"),
        SeatSpawning => (17, "seat.spawning"),
        SeatStarted => (18, "seat.started"),
        SeatWorking => (19, "seat.working"),
        SeatIdle => (20, "seat.idle"),
        SeatEnding => (21, "seat.ending"),
        SeatGone => (22, "seat.gone"),
        SeatLost => (23, "seat.lost"),
        SeatReturned => (24, "seat.returned"),
        OrderQueued => (25, "order.queued"),
        OrderTyped => (26, "order.typed"),
        OrderDelivered => (27, "order.delivered"),
        OrderRefused => (28, "order.refused"),
        OrderAcknowledged => (29, "order.acknowledged"),
        OrderDone => (30, "order.done"),
        OrderCancelled => (31, "order.cancelled"),
        OrderFailed => (32, "order.failed"),
        AskRaised => (33, "ask.raised"),
        AskAnswered => (34, "ask.answered"),
        AskAcked => (35, "ask.acked"),
        ClaimTaken => (36, "claim.taken"),
        ClaimReleased => (37, "claim.released"),
        LeaseTaken => (38, "lease.taken"),
        LeaseReleased => (39, "lease.released"),
        RunStarted => (40, "run.started"),
        RunFinished => (41, "run.finished"),
        MachineSet => (42, "machine.set"),
        MachineBeat => (43, "machine.beat"),
        TextSet => (44, "text.set"),
        MirrorPut => (45, "mirror.put"),
        MirrorGone => (46, "mirror.gone"),
        Unknown => (47, "unknown"),
        HubUserAdded => (48, "hub.user.added"),
        HubUserRevoked => (49, "hub.user.revoked"),
        HubTokenIssued => (50, "hub.token.issued"),
        HubTokenRevoked => (51, "hub.token.revoked"),
        HubWorkspaceAdded => (52, "hub.workspace.added"),
        HubMemberSet => (53, "hub.member.set"),
        RefMoved => (54, "ref.moved"),
        LeaseExpired => (55, "lease.expired"),
        RefRetired => (56, "ref.retired"),
        HubUserAdminSet => (57, "hub.user.admin_set"),
        AskQueued => (58, "ask.queued"),
        AskShown => (59, "ask.shown"),
        AskWithdrawn => (60, "ask.withdrawn"),
        AskExpired => (61, "ask.expired"),
        MsgLeg => (62, "msg.leg"),
        MsgReported => (63, "msg.reported"),
        HubUserMessagingSet => (64, "hub.user.messaging_set"),
        HubMessagesPurged => (65, "hub.messages.purged"),
        MandateSet => (66, "mandate.set"),
        ShareMarked => (67, "share.marked"),
        MandateRefused => (68, "mandate.refused"),
        KnowledgeRepoSet => (69, "knowledge.repo.set"),
        KnowledgeMoved => (70, "knowledge.moved"),
    }
}

#[test]
fn every_event_kind_round_trips_under_its_name() {
    use EventKind::*;
    let kinds = [
        RowAdded,
        RowEdited,
        RowClaimed,
        RowReviewed,
        RowBlocked,
        RowUnblocked,
        RowParked,
        RowSentBack,
        RowLanded,
        ListStarted,
        ListFinished,
        GroupRunning,
        GroupBarrier,
        GroupPassed,
        GroupHeld,
        GroupReleased,
        SeatRequested,
        SeatSpawning,
        SeatStarted,
        SeatWorking,
        SeatIdle,
        SeatEnding,
        SeatGone,
        SeatLost,
        SeatReturned,
        OrderQueued,
        OrderTyped,
        OrderDelivered,
        OrderRefused,
        OrderAcknowledged,
        OrderDone,
        OrderCancelled,
        OrderFailed,
        AskRaised,
        AskAnswered,
        AskAcked,
        ClaimTaken,
        ClaimReleased,
        LeaseTaken,
        LeaseReleased,
        RunStarted,
        RunFinished,
        MachineSet,
        MachineBeat,
        TextSet,
        MirrorPut,
        MirrorGone,
        Unknown,
        HubUserAdded,
        HubUserRevoked,
        HubTokenIssued,
        HubTokenRevoked,
        HubWorkspaceAdded,
        HubMemberSet,
        RefMoved,
        LeaseExpired,
        RefRetired,
        HubUserAdminSet,
        AskQueued,
        AskShown,
        AskWithdrawn,
        AskExpired,
        MsgLeg,
        MsgReported,
        HubUserMessagingSet,
        HubMessagesPurged,
        MandateSet,
        ShareMarked,
        MandateRefused,
        KnowledgeRepoSet,
        KnowledgeMoved,
    ];
    table(&kinds, EVENT_KINDS, event_kind, as_str);
    // A newer writer's kind reads as Unknown.
    let k: EventKind = serde_json::from_value(json!("seat.teleported")).unwrap();
    assert_eq!(k, Unknown);
}

/// One ordinal space over every entity state enum, so one table covers them all.
#[derive(Debug, PartialEq)]
enum AnyState {
    Row(RowState),
    List(ListState),
    Seat(SeatState),
    Order(OrderState),
    AskKind(AskKind),
    Ask(AskState),
    RunKind(RunKind),
    Run(RunState),
    Verdict(RunVerdict),
    Leg(Leg),
}

fn entity_state(s: &AnyState) -> (usize, &'static str) {
    use AnyState as A;
    match s {
        A::Row(r) => match r {
            RowState::Todo => (0, "todo"),
            RowState::Doing => (1, "doing"),
            RowState::Review => (2, "review"),
            RowState::SentBack => (3, "sent_back"),
            RowState::Blocked => (4, "blocked"),
            RowState::Parked => (5, "parked"),
            RowState::Done => (6, "done"),
        },
        A::List(l) => match l {
            ListState::Planned => (7, "planned"),
            ListState::Running => (8, "running"),
            ListState::Pending => (9, "pending"),
            ListState::Barrier => (10, "barrier"),
            ListState::Held => (11, "held"),
            ListState::Passed => (12, "passed"),
            ListState::Finished => (13, "finished"),
        },
        A::Seat(s) => match s {
            SeatState::Requested => (14, "requested"),
            SeatState::Spawning => (15, "spawning"),
            SeatState::Started => (16, "started"),
            SeatState::Working => (17, "working"),
            SeatState::Idle => (18, "idle"),
            SeatState::Ending => (19, "ending"),
            SeatState::Gone => (20, "gone"),
            SeatState::Lost => (21, "lost"),
        },
        A::Order(o) => match o {
            OrderState::Queued => (22, "queued"),
            OrderState::Typed => (23, "typed"),
            OrderState::Delivered => (24, "delivered"),
            OrderState::Acknowledged => (25, "acknowledged"),
            OrderState::Done => (26, "done"),
            OrderState::Cancelled => (27, "cancelled"),
            OrderState::Failed => (28, "failed"),
        },
        A::AskKind(k) => match k {
            AskKind::Ask => (29, "ask"),
            AskKind::Note => (30, "note"),
            AskKind::Flag => (31, "flag"),
            AskKind::Tell => (43, "tell"),
        },
        A::Ask(a) => match a {
            AskState::Raised => (32, "raised"),
            AskState::Acked => (33, "acked"),
            AskState::Answered => (34, "answered"),
        },
        A::RunKind(k) => match k {
            RunKind::Check => (35, "check"),
            RunKind::Verification => (36, "verification"),
            RunKind::Barrier => (37, "barrier"),
        },
        A::Run(r) => match r {
            RunState::Running => (38, "running"),
            RunState::Finished => (39, "finished"),
            RunState::Abandoned => (40, "abandoned"),
        },
        A::Verdict(v) => match v {
            RunVerdict::Pass => (41, "pass"),
            RunVerdict::Fail => (42, "fail"),
        },
        A::Leg(l) => match l {
            Leg::Delivered => (44, "delivered"),
            Leg::Queued => (45, "queued"),
            Leg::Shown => (46, "shown"),
            Leg::Answered => (47, "answered"),
            Leg::Withdrawn => (48, "withdrawn"),
            Leg::Expired => (49, "expired"),
        },
    }
}

const ENTITY_STATES: usize = 50;

/// Round-trips each state through its own type (`"running"` is a list's and a
/// run's), then checks the table's coverage.
#[test]
fn every_entity_state_round_trips_under_its_name() {
    use AnyState as A;
    let mut all = vec![];
    all.extend(
        [
            RowState::Todo,
            RowState::Doing,
            RowState::Review,
            RowState::SentBack,
            RowState::Blocked,
            RowState::Parked,
            RowState::Done,
        ]
        .map(A::Row),
    );
    all.extend(
        [
            ListState::Planned,
            ListState::Running,
            ListState::Pending,
            ListState::Barrier,
            ListState::Held,
            ListState::Passed,
            ListState::Finished,
        ]
        .map(A::List),
    );
    all.extend(
        [
            SeatState::Requested,
            SeatState::Spawning,
            SeatState::Started,
            SeatState::Working,
            SeatState::Idle,
            SeatState::Ending,
            SeatState::Gone,
            SeatState::Lost,
        ]
        .map(A::Seat),
    );
    all.extend(
        [
            OrderState::Queued,
            OrderState::Typed,
            OrderState::Delivered,
            OrderState::Acknowledged,
            OrderState::Done,
            OrderState::Cancelled,
            OrderState::Failed,
        ]
        .map(A::Order),
    );
    all.extend([AskKind::Ask, AskKind::Note, AskKind::Flag, AskKind::Tell].map(A::AskKind));
    all.extend([AskState::Raised, AskState::Acked, AskState::Answered].map(A::Ask));
    all.extend([RunKind::Check, RunKind::Verification, RunKind::Barrier].map(A::RunKind));
    all.extend([RunState::Running, RunState::Finished, RunState::Abandoned].map(A::Run));
    all.extend([RunVerdict::Pass, RunVerdict::Fail].map(A::Verdict));
    all.extend(
        [
            Leg::Delivered,
            Leg::Queued,
            Leg::Shown,
            Leg::Answered,
            Leg::Withdrawn,
            Leg::Expired,
        ]
        .map(A::Leg),
    );
    let mut seen = BTreeSet::new();
    for s in &all {
        let (n, wire) = entity_state(s);
        assert!(n < ENTITY_STATES, "{s:?}: bump ENTITY_STATES");
        let v = match s {
            A::Row(x) => trip(x),
            A::List(x) => trip(x),
            A::Seat(x) => trip(x),
            A::Order(x) => trip(x),
            A::AskKind(x) => trip(x),
            A::Ask(x) => trip(x),
            A::RunKind(x) => trip(x),
            A::Run(x) => trip(x),
            A::Verdict(x) => trip(x),
            A::Leg(x) => trip(x),
        };
        assert_eq!(as_str(&v), wire, "{s:?}");
        seen.insert(n);
    }
    assert_eq!(
        seen.len(),
        ENTITY_STATES,
        "a state has no frame in the table"
    );
}

const REFUSALS: usize = 10;

fn refusal(r: &Refusal) -> (usize, &'static str) {
    match r {
        Refusal::Stale { .. } => (0, "stale"),
        Refusal::TooOld { .. } => (1, "too_old"),
        Refusal::Conflict { .. } => (2, "conflict"),
        Refusal::Held { .. } => (3, "held"),
        Refusal::NotFound { .. } => (4, "not_found"),
        Refusal::Illegal { .. } => (5, "illegal"),
        Refusal::Forbidden { .. } => (6, "forbidden"),
        Refusal::Invalid { .. } => (7, "invalid"),
        Refusal::Unknown => (8, "unknown"),
        Refusal::OutsideMandate { .. } => (9, "outside_mandate"),
    }
}

#[test]
fn every_refusal_round_trips_under_its_code() {
    let all = [
        Refusal::Stale {
            lease: fence().lease,
            current: Token(8),
        },
        Refusal::TooOld {
            oldest: EventId(100),
        },
        Refusal::Conflict {
            current: Rev("r2".into()),
        },
        Refusal::Held {
            lease: LeaseName("tick".into()),
            holder: Principal::Wsp("main".into()),
        },
        Refusal::NotFound {
            subject: Subject::Seat(seat()),
        },
        Refusal::Illegal {
            subject: Subject::Row(row()),
            state: "done".into(),
            verb: "row.claim".into(),
        },
        Refusal::Forbidden {
            by: Principal::Seat(seat()),
        },
        Refusal::Invalid {
            reason: "no seat".into(),
        },
        Refusal::Unknown,
        Refusal::OutsideMandate {
            why: "private to ed and not marked shareable".into(),
        },
    ];
    table(&all, REFUSALS, refusal, |v| as_str(&v["code"]));
    assert_eq!(
        trip(&all[9]),
        json!({"code": "outside_mandate", "why": "private to ed and not marked shareable"})
    );
    let r: Refusal = serde_json::from_value(json!({"code": "rate_limited", "after": 3})).unwrap();
    assert_eq!(r, Refusal::Unknown, "a newer peer's code reads as Unknown");
    trip(&Error::Refused(Refusal::TooOld { oldest: EventId(1) }));
    trip(&Error::Backend {
        reason: "disk".into(),
    });
}

fn state() -> State {
    let group = GroupId { list: list(), n: 2 };
    let mut s = State::default();
    s.rows.insert(
        row(),
        Row {
            workspace: Default::default(),
            id: row(),
            project: ProjectId("wsp".into()),
            title: "S0".into(),
            state: RowState::Blocked,
            before_block: Some(RowState::Doing),
            seat: Some(seat()),
            group: Some(group.clone()),
            commit: None,
            fields: BTreeMap::new(),
        },
    );
    s.lists.insert(
        list(),
        List {
            workspace: Default::default(),
            id: list(),
            state: ListState::Running,
            groups: vec![Group {
                id: group,
                state: ListState::Barrier,
                members: vec![row()],
                attempt: 1,
                fields: BTreeMap::from([("stop".into(), "after".into())]),
            }],
            fields: BTreeMap::from([("caption".into(), "S0".into())]),
        },
    );
    s.seats.insert(
        seat(),
        Seat {
            id: seat(),
            machine: MachineName("mac".into()),
            kind: "claude".into(),
            model: Some("opus".into()),
            state: SeatState::Lost,
            before_lost: Some(SeatState::Working),
            row: Some(row()),
            attempt: 1,
            pid: Some(4242),
            fields: BTreeMap::from([
                ("role".into(), "governor".into()),
                ("governs".into(), "wsp-046".into()),
            ]),
        },
    );
    s.claims.insert(
        row(),
        Claim {
            row: row(),
            seat: seat(),
            token: Token(7),
            expires: At(1_000),
        },
    );
    s.orders.insert(
        OrderId("ord-1".into()),
        Order {
            workspace: Default::default(),
            id: OrderId("ord-1".into()),
            from: ed(),
            to: seat(),
            text: "go".into(),
            state: OrderState::Typed,
            attempts: 1,
            first: true,
            why: Some("busy".into()),
        },
    );
    s.asks.insert(
        AskId("m-1".into()),
        Ask {
            workspace: Default::default(),
            id: AskId("m-1".into()),
            kind: AskKind::Ask,
            from: Principal::Seat(seat()),
            to: Some(ed()),
            about: Some(Subject::Run(RunKey {
                row: row(),
                attempt: 1,
                kind: RunKind::Check,
            })),
            text: "?".into(),
            state: AskState::Answered,
            answer: Some("yes".into()),
            deliver: Default::default(),
            leg: Default::default(),
            answered_by: None,
            re: None,
            corrects: None,
            fields: BTreeMap::from([("person".into(), "yes".into())]),
        },
    );
    s.asks.insert(
        AskId("m-2".into()),
        Ask {
            workspace: Default::default(),
            id: AskId("m-2".into()),
            kind: AskKind::Tell,
            from: Principal::Agent(UserName("ann".into())),
            to: Some(Principal::Agent(UserName("ed".into()))),
            about: None,
            text: "the API moved to 7488".into(),
            state: AskState::Answered,
            answer: Some("noted".into()),
            deliver: Deliver::By(At(5_000)),
            leg: Leg::Answered,
            answered_by: Some(Principal::Agent(UserName("ed".into()))),
            re: Some(AskId("m-1".into())),
            corrects: Some(AskId("m-0".into())),
            fields: BTreeMap::new(),
        },
    );
    s.runs.push(Run {
        key: RunKey {
            row: row(),
            attempt: 1,
            kind: RunKind::Verification,
        },
        state: RunState::Finished,
        verdict: Some(RunVerdict::Pass),
        log: Some("verdicts/wsp-046".into()),
    });
    s.machines.insert(
        MachineName("mac".into()),
        Machine {
            name: MachineName("mac".into()),
            transport: Transport::Local,
            beat: Some(At(900)),
            facts: BTreeMap::from([("load".into(), "4".into())]),
        },
    );
    s.leases.insert(
        LeaseName("tick".into()),
        Lease {
            name: LeaseName("tick".into()),
            holder: Principal::Wsp("main".into()),
            token: Token(3),
            expires: At(2_000),
        },
    );
    s.knowledge.insert(
        KnowledgeScope::Org,
        KnowledgeRepo {
            scope: KnowledgeScope::Org,
            root: "/srv/knowledge/org".into(),
            head: Some("ab".repeat(20)),
        },
    );
    s
}

const ENTITIES: usize = 7;

fn entity(e: &Entity) -> (usize, &'static str) {
    match e {
        Entity::Row(_) => (0, "row"),
        Entity::List(_) => (1, "list"),
        Entity::Seat(_) => (2, "seat"),
        Entity::Claim(_) => (3, "claim"),
        Entity::Order(_) => (4, "order"),
        Entity::Ask(_) => (5, "ask"),
        Entity::Machine(_) => (6, "machine"),
    }
}

/// One of every entity `mirror` puts, taken from `state()`.
fn entities() -> Vec<Entity> {
    let s = state();
    let mut out = vec![];
    out.extend(s.rows.into_values().map(Entity::Row));
    out.extend(s.lists.into_values().map(Entity::List));
    out.extend(s.seats.into_values().map(Entity::Seat));
    out.extend(s.claims.into_values().map(Entity::Claim));
    out.extend(s.orders.into_values().map(Entity::Order));
    out.extend(s.asks.into_values().map(Entity::Ask));
    out.extend(s.machines.into_values().map(Entity::Machine));
    out
}

/// Each entity round-trips under its tag, in serde's derived form (`{"seat": {...}}`).
#[test]
fn every_entity_round_trips_under_its_tag() {
    table(&entities(), ENTITIES, entity, |v| {
        let o = v.as_object().unwrap();
        assert_eq!(o.len(), 1, "{v}");
        o.keys().next().unwrap().clone()
    });
    // `mirror`'s arguments default, so `{}` is a mirror of nothing.
    let none: Command = serde_json::from_value(json!({"verb": "mirror", "args": {}})).unwrap();
    assert_eq!(none, Command::Mirror { put: vec![], gone: vec![] });
    // A mirror event: the entity under its subject, and `null` for a gone one.
    let put = trip(&Draft {
        workspace: Default::default(),
        kind: EventKind::MirrorPut,
        subject: Subject::Seat(seat()),
        payload: serde_json::to_value(&entities()[2]).unwrap(),
    });
    assert_eq!(put["payload"]["seat"]["fields"]["role"], "governor");
    trip(&Draft {
        workspace: Default::default(),
        kind: EventKind::MirrorGone,
        subject: Subject::Seat(seat()),
        payload: Value::Null,
    });
}

/// Frames written before wsp-070 (a `Seat`, `List`, `Group` or `Ask` with no
/// `fields`) still decode, with no fields.
#[test]
fn frames_from_before_the_fields_maps_still_decode() {
    let seat: Seat = serde_json::from_value(json!({
        "id": "cpd-336", "machine": "mac", "kind": "claude", "model": null,
        "state": "idle", "before_lost": null, "row": "wsp-046", "attempt": 1, "pid": 4242
    }))
    .unwrap();
    assert!(seat.fields.is_empty());
    assert_eq!(seat.state, SeatState::Idle);
    let list: List = serde_json::from_value(json!({
        "id": "s0-state-core", "state": "running",
        "groups": [{"id": {"list": "s0-state-core", "n": 1}, "state": "running", "members": ["wsp-046"], "attempt": 0}]
    }))
    .unwrap();
    assert!(list.fields.is_empty() && list.groups[0].fields.is_empty());
    let ask: Ask = serde_json::from_value(json!({
        "id": "m-1", "kind": "note", "from": {"person": "ed"}, "text": "hi", "state": "raised"
    }))
    .unwrap();
    assert!(ask.fields.is_empty());
}

/// An `order.send` frame and an `Order` written before wsp-117 (no `first`, no
/// `why`) still decode: not the first order, and no refusal's words.
#[test]
fn orders_from_before_first_and_why_still_decode() {
    let send: Command = serde_json::from_value(json!({
        "verb": "order.send", "args": {"to": "cpd-336", "text": "go"}
    }))
    .unwrap();
    assert_eq!(
        send,
        Command::OrderSend {
            to: seat(),
            text: "go".into(),
            first: false,
        }
    );
    let order: Order = serde_json::from_value(json!({
        "id": "ord-1", "from": {"person": "ed"}, "to": "cpd-336", "text": "go",
        "state": "queued", "attempts": 0
    }))
    .unwrap();
    assert!(!order.first);
    assert_eq!(order.why, None);
    assert_eq!(order.state, OrderState::Queued);
}

#[test]
fn the_whole_state_events_and_feed_round_trip() {
    let s = state();
    trip(&s);
    let principals = [
        ed(),
        Principal::Seat(seat()),
        Principal::Manager(MachineName("mac".into())),
        Principal::Executor(MachineName("i5".into())),
        Principal::Wsp("main".into()),
    ];
    for p in &principals {
        trip(p);
    }
    let subjects = [
        Subject::Project(ProjectId("wsp".into())),
        Subject::Row(row()),
        Subject::List(list()),
        Subject::Group(GroupId { list: list(), n: 1 }),
        Subject::Seat(seat()),
        Subject::Claim(row()),
        Subject::Order(OrderId("ord-1".into())),
        Subject::Ask(AskId("m-1".into())),
        Subject::Run(RunKey {
            row: row(),
            attempt: 0,
            kind: RunKind::Barrier,
        }),
        Subject::Machine(MachineName("mac".into())),
        Subject::Lease(LeaseName("tick".into())),
        Subject::User(UserName("ann".into())),
        Subject::Credential(TokenId("t-1".into())),
        Subject::Workspace(SharedName("acme".into())),
        Subject::Member {
            workspace: SharedName("acme".into()),
            user: UserName("ann".into()),
        },
        Subject::Doc {
            scope: KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("acme".into()))),
            id: DocId("deploys".into()),
        },
        Subject::KnowledgeRepo(KnowledgeScope::Workspace(WorkspaceId::Private)),
    ];
    for sub in &subjects {
        trip(sub);
    }
    assert_eq!(trip(&subjects[11]), json!({"user": "ann"}));
    assert_eq!(trip(&subjects[12]), json!({"credential": "t-1"}));
    assert_eq!(trip(&subjects[13]), json!({"workspace": "acme"}));
    assert_eq!(trip(&subjects[14]), json!({"member": {"workspace": "acme", "user": "ann"}}));
    assert_eq!(trip(&subjects[15]), json!({"doc": {"scope": "shared:acme", "id": "deploys"}}));
    assert_eq!(trip(&subjects[16]), json!({"knowledge_repo": "private"}));
    let e = Event {
        workspace: Default::default(),
        id: EventId(12),
        at: At(5),
        principal: Principal::Executor(MachineName("mac".into())),
        kind: EventKind::OrderAcknowledged,
        subject: Subject::Order(OrderId("ord-1".into())),
        payload: json!({"turn": 3}),
    };
    let v = trip(&e);
    assert_eq!(v["kind"], "order.acknowledged");
    trip(&Draft {
        workspace: Default::default(),
        kind: EventKind::SeatStarted,
        subject: Subject::Seat(seat()),
        payload: Value::Null,
    });
    trip(&Feed::State {
        state: s,
        at: EventId(12),
    });
    trip(&Feed::Event(e));
    trip(&Feed::Beat {
        beat: EventId(12),
        at: At(6),
    });
    trip(&Subscribe {
        from: Some(EventId(12)),
    });
    let absent: Subscribe = serde_json::from_value(json!({})).unwrap();
    assert_eq!(absent.from, None);
    trip(&RowFilter {
        project: None,
        states: vec![RowState::Todo],
        list: Some(list()),
        seat: None,
        heads: true,
        after: None,
        limit: None,
    });
    trip(&RowFilter {
        after: Some(RowId("wsp-9".into())),
        limit: Some(200),
        ..Default::default()
    });
    trip(&ListFilter { heads: true });
    trip(&Reading {
        json: "{}".into(),
        at: At(7),
    });
    // `lists` read `NoArgs` before its filter: absent and `null` still read.
    for v in [json!(null), json!({}), json!({"newer": 1})] {
        assert_eq!(serde_json::from_value::<ListFilter>(v).unwrap(), ListFilter::default());
    }
    assert_eq!(serde_json::to_value(RowFilter::default()).unwrap(), json!({"project": null, "states": [], "list": null, "seat": null}));
    trip(&SeatFilter {
        machine: Some(MachineName("mac".into())),
        states: vec![SeatState::Idle],
        row: None,
    });
}

/// The trivial implementation: answers every read from one `State`, refuses
/// every write. Enough to show the family can be implemented, not a backend.
struct Nothing {
    state: RefCell<State>,
}

fn no<T>() -> Result<T> {
    Err(Error::Refused(Refusal::Invalid {
        reason: "read-only".into(),
    }))
}

impl Reads for Nothing {
    fn row(&self, id: &RowId) -> Result<Option<Row>> {
        Ok(self.state.borrow().rows.get(id).cloned())
    }
    fn rows(&self, _: &RowFilter) -> Result<Vec<Row>> {
        Ok(self.state.borrow().rows.values().cloned().collect())
    }
    fn seat(&self, id: &SeatId) -> Result<Option<Seat>> {
        Ok(self.state.borrow().seats.get(id).cloned())
    }
    fn seats(&self, _: &SeatFilter) -> Result<Vec<Seat>> {
        Ok(self.state.borrow().seats.values().cloned().collect())
    }
    fn list(&self, id: &ListId) -> Result<Option<List>> {
        Ok(self.state.borrow().lists.get(id).cloned())
    }
    fn orders_for(&self, _: &SeatId, _: &[OrderState]) -> Result<Vec<Order>> {
        Ok(vec![])
    }
    fn claim(&self, row: &RowId) -> Result<Option<Claim>> {
        Ok(self.state.borrow().claims.get(row).cloned())
    }
    fn lease(&self, name: &LeaseName) -> Result<Option<Lease>> {
        Ok(self.state.borrow().leases.get(name).cloned())
    }
    fn machine(&self, name: &MachineName) -> Result<Option<Machine>> {
        Ok(self.state.borrow().machines.get(name).cloned())
    }
    fn snapshot(&self) -> Result<(State, EventId)> {
        Ok((self.state.borrow().clone(), EventId(0)))
    }
    fn wip_snapshot(&self) -> Result<(State, EventId)> {
        self.snapshot()
    }
}

impl Events for Nothing {
    fn events_after(&self, _: EventId, _: usize) -> Result<Vec<Event>> {
        Ok(vec![])
    }
    fn head(&self) -> Result<EventId> {
        Ok(EventId(0))
    }
    fn wait_for(&self, _: EventId, _: Duration) -> Result<EventId> {
        Ok(EventId(0))
    }
}

impl Commands for Nothing {
    fn apply(&self, _: Command, _: IdempotencyKey, _: Principal) -> Result<Applied> {
        no()
    }
}

impl Leases for Nothing {
    fn take(&self, _: &LeaseName, _: &Principal, _: Duration) -> Result<Option<Token>> {
        Ok(None)
    }
    fn renew(&self, _: &LeaseName, _: Token, _: Duration) -> Result<bool> {
        Ok(false)
    }
    fn release(&self, _: &LeaseName, _: Token) -> Result<()> {
        Ok(())
    }
}

impl Claims for Nothing {
    fn claim(&self, _: &RowId, _: &SeatId, _: Duration, _: Option<&Fence>) -> Result<Token> {
        no()
    }
    fn release(&self, _: &RowId, _: Token) -> Result<()> {
        Ok(())
    }
}

impl Readings for Nothing {}
impl Texts for Nothing {
    fn text(&self, _: &RowId, _: &str) -> Result<(String, Rev)> {
        Ok((String::new(), Rev("0".into())))
    }
    fn set_text(&self, _: &RowId, _: &str, _: String, expect: Rev) -> Result<Rev> {
        Err(Error::Refused(Refusal::Conflict { current: expect }))
    }
}

/// A domain that refuses every command and ignores every event.
struct Inert;

impl Domain for Inert {
    fn decide(
        &self,
        _: &State,
        cmd: &Command,
        _: &Principal,
    ) -> std::result::Result<Vec<Draft>, Refusal> {
        Err(Refusal::Invalid {
            reason: format!("{cmd:?}"),
        })
    }
    fn evolve(&self, state: State, _: &Event) -> State {
        state
    }
}

#[test]
fn a_trivial_type_implements_the_family_and_as_dyn() {
    let n = Nothing {
        state: RefCell::new(state()),
    };
    let store: &dyn Store = &n;
    assert_eq!(store.row(&row()).unwrap().unwrap().state, RowState::Blocked);
    assert_eq!(store.head().unwrap(), EventId(0));
    assert!(store
        .apply(
            Command::RowPark { row: row() },
            IdempotencyKey("k".into()),
            ed()
        )
        .is_err());
    assert!(Reads::claim(store, &row()).unwrap().is_some());
    Leases::release(store, &LeaseName("tick".into()), Token(3)).unwrap();
    let domain: &dyn Domain = &Inert;
    assert!(domain
        .decide(&state(), &Command::ListGo { list: list() }, &ed())
        .is_err());
    assert_eq!(
        domain.evolve(
            State::default(),
            &Event {
                workspace: Default::default(),
                id: EventId(1),
                at: At(1),
                principal: ed(),
                kind: EventKind::Unknown,
                subject: Subject::Row(row()),
                payload: Value::Null,
            }
        ),
        State::default()
    );
}

#[test]
fn a_split_state_absorbs_back_to_itself_and_each_piece_keeps_to_its_budget() {
    // wsp-702: the pieces of a snapshot too large for one line.
    let mut big = state();
    let base = big.rows[&row()].clone();
    for i in 0..200 {
        let id = RowId(format!("wsp-{i:03}"));
        big.rows.insert(id.clone(), Row { id, ..base.clone() });
    }
    let run = big.runs[0].clone();
    big.runs = (0..20).map(|_| run.clone()).collect();
    let whole = serde_json::to_vec(&big).unwrap().len();
    assert_eq!(big.json_len(), whole, "json_len counts what to_vec writes");
    let one_row = serde_json::to_vec(&base).unwrap().len();
    let budget = one_row * 10;
    let pieces = big.clone().split(budget);
    assert!(pieces.len() > 20, "{} pieces of {whole} B at {budget}", pieces.len());
    for p in &pieces {
        // A piece's JSON is its entities plus the empty collections around them.
        let n = serde_json::to_vec(p).unwrap().len();
        assert!(n <= budget + 200, "a piece of {n} B over a budget of {budget}");
    }
    let mut back = State::default();
    for p in pieces {
        back.absorb(p);
    }
    assert_eq!(back, big, "absorbed in order, the pieces are the state, runs in their order");
    // Small enough, one piece and itself; empty, one empty piece.
    assert_eq!(state().split(usize::MAX), vec![state()]);
    assert_eq!(State::default().split(10), vec![State::default()]);
    // An entity over the budget is a piece alone.
    assert!(big.clone().split(1).iter().all(|p| p.rows.len() + p.runs.len() + p.lists.len() + p.seats.len()
        + p.claims.len() + p.orders.len() + p.asks.len() + p.machines.len() + p.leases.len() + p.knowledge.len() == 1));
}

/// The hub's identity (wsp-158): both entities round-trip in their wire form,
/// a field a frame leaves out takes its default, and the token is not in them.
#[test]
fn the_hub_entities_round_trip_in_their_wire_form() {
    let user = User {
        name: UserName("ann".into()),
        state: IdentityState::Active,
        admin: true,
    };
    assert_eq!(
        trip(&user),
        json!({"name": "ann", "state": "active", "admin": true})
    );
    let revoked = User {
        state: IdentityState::Revoked,
        ..user
    };
    assert_eq!(trip(&revoked)["state"], "revoked");
    let cred = Credential {
        id: TokenId("t-1".into()),
        user: UserName("ann".into()),
        hash: "ab".repeat(32),
        state: IdentityState::Revoked,
        issued: At(1_000),
        revoked: Some(At(2_000)),
    };
    assert_eq!(
        trip(&cred),
        json!({
            "id": "t-1", "user": "ann", "hash": "ab".repeat(32),
            "state": "revoked", "issued": 1000, "revoked": 2000
        })
    );
    // A frame without `revoked` or `admin` decodes to their defaults.
    let c: Credential = serde_json::from_value(
        json!({"id": "t-1", "user": "ann", "hash": "00", "state": "active", "issued": 1}),
    )
    .unwrap();
    assert_eq!(c.revoked, None);
    let u: User = serde_json::from_value(json!({"name": "bob", "state": "active"})).unwrap();
    assert!(!u.admin);
    // The commands carry the hash and no token.
    let issue = serde_json::to_value(&commands()[27]).unwrap();
    assert_eq!(issue["verb"], "hub.token.issue");
    assert_eq!(
        issue["args"],
        json!({"id": "t-1", "user": "ann", "hash": "ab".repeat(32)})
    );
}

/// The text forms of `UserName` and `TokenId` are total: any string, the empty
/// one and ones with separators and non-ASCII included, is one, and it is its
/// own text on the wire.
#[test]
fn the_text_forms_of_user_names_and_token_ids_are_total() {
    for text in ["", "ann", "a b", "person:ed", "a/b:c", "ünï😀", "\"\n\"", "0"] {
        assert_eq!(trip(&UserName(text.into())), json!(text));
        assert_eq!(trip(&TokenId(text.into())), json!(text));
        assert_eq!(
            serde_json::from_value::<UserName>(json!(text)).unwrap(),
            UserName(text.into())
        );
        assert_eq!(
            serde_json::from_value::<TokenId>(json!(text)).unwrap(),
            TokenId(text.into())
        );
    }
}

// ------------------------------------------------------------ workspaces (wsp-168)

fn acme() -> WorkspaceId {
    WorkspaceId::Shared(SharedName("acme".into()))
}

/// `private` and `shared:<name>` are the text forms, on the wire as a bare string.
#[test]
fn a_workspace_id_is_private_or_shared_by_its_text() {
    assert_eq!(trip(&WorkspaceId::Private), json!("private"));
    assert_eq!(trip(&acme()), json!("shared:acme"));
    assert_eq!(WorkspaceId::default(), WorkspaceId::Private);
    assert_eq!("shared:acme".parse(), Ok(acme()));
    assert_eq!(acme().to_string(), "shared:acme");
    assert_eq!(trip(&SharedName("acme".into())), json!("acme"));
    // A name may hold a colon: only the first `shared:` is the prefix.
    assert_eq!(trip(&WorkspaceId::Shared(SharedName("a:b".into()))), json!("shared:a:b"));
    for bad in ["", "shared", "group:acme", "Private"] {
        assert!(serde_json::from_value::<WorkspaceId>(json!(bad)).is_err(), "{bad}");
    }
}

#[test]
fn the_new_entities_round_trip() {
    assert_eq!(trip(&SharedWorkspace { name: SharedName("acme".into()) }), json!({"name": "acme"}));
    assert_eq!(
        trip(&Member { workspace: SharedName("acme".into()), user: UserName("ann".into()) }),
        json!({"workspace": "acme", "user": "ann"})
    );
}

/// Each stamped entity and event: with the field it reads back as written, and
/// without it reads `Private` (and a private one is written without it, so what
/// is stored today is unchanged).
#[test]
fn a_record_or_event_with_a_workspace_round_trips_and_without_one_reads_private() {
    let st = state();
    let mut row = st.rows[&row()].clone();
    let mut list = st.lists[&list()].clone();
    let mut order = st.orders[&OrderId("ord-1".into())].clone();
    let mut ask = st.asks[&AskId("m-1".into())].clone();
    let mut event = Event {
        id: EventId(1),
        at: At(1),
        principal: ed(),
        kind: EventKind::RowAdded,
        subject: Subject::Row(RowId("r-1".into())),
        workspace: WorkspaceId::Private,
        payload: Value::Null,
    };
    let mut draft = Draft {
        kind: EventKind::RowAdded,
        subject: Subject::Row(RowId("r-1".into())),
        workspace: WorkspaceId::Private,
        payload: Value::Null,
    };

    // Private: no field written, and the frame reads back private.
    for v in [trip(&row), trip(&list), trip(&order), trip(&ask), trip(&event), trip(&draft)] {
        assert!(v.get("workspace").is_none(), "{v}");
    }
    // Shared: the field is the text form, and it reads back.
    row.workspace = acme();
    list.workspace = acme();
    order.workspace = acme();
    ask.workspace = acme();
    event.workspace = acme();
    draft.workspace = acme();
    for v in [trip(&row), trip(&list), trip(&order), trip(&ask), trip(&event), trip(&draft)] {
        assert_eq!(v["workspace"], "shared:acme", "{v}");
    }
    // Without the field, and with an explicit `private`, they read private.
    let strip = |mut v: Value| {
        v.as_object_mut().unwrap().remove("workspace");
        v
    };
    let explicit = |mut v: Value| {
        v["workspace"] = json!("private");
        v
    };
    for make in [strip, explicit] {
        let r: Row = serde_json::from_value(make(serde_json::to_value(&row).unwrap())).unwrap();
        let l: List = serde_json::from_value(make(serde_json::to_value(&list).unwrap())).unwrap();
        let o: Order = serde_json::from_value(make(serde_json::to_value(&order).unwrap())).unwrap();
        let a: Ask = serde_json::from_value(make(serde_json::to_value(&ask).unwrap())).unwrap();
        let e: Event = serde_json::from_value(make(serde_json::to_value(&event).unwrap())).unwrap();
        let d: Draft = serde_json::from_value(make(serde_json::to_value(&draft).unwrap())).unwrap();
        assert_eq!(
            [r.workspace, l.workspace, o.workspace, a.workspace, e.workspace, d.workspace],
            std::array::from_fn::<_, 6, _>(|_| WorkspaceId::Private)
        );
    }
    // A frame written before workspaces existed, whole.
    let old: Row = serde_json::from_value(json!({
        "id": "wsp-1", "project": "wsp", "title": "t", "state": "todo"
    }))
    .unwrap();
    assert_eq!(old.workspace, WorkspaceId::Private);
}

/// `agent:<person>` is one more principal (docs/personal-agents.md), in
/// serde's derived form like the others.
#[test]
fn an_agent_is_a_principal_named_by_its_person() {
    let agent = Principal::Agent(UserName("ed".into()));
    assert_eq!(trip(&agent), json!({"agent": "ed"}));
}

/// Every way an ask is handed to its person round-trips, held exhaustive: a
/// delivery added later fails to compile here until it has a frame.
#[test]
fn every_delivery_round_trips() {
    fn wire(d: &Deliver) -> Value {
        match d {
            Deliver::WhenActive => json!("when_active"),
            Deliver::Urgent => json!("urgent"),
            Deliver::AgentOnly => json!("agent_only"),
            Deliver::By(At(ms)) => json!({ "by": ms }),
        }
    }
    for d in [Deliver::WhenActive, Deliver::Urgent, Deliver::AgentOnly, Deliver::By(At(5_000))] {
        assert_eq!(trip(&d), wire(&d), "{d:?}");
    }
    assert_eq!(Deliver::default(), Deliver::WhenActive);
    assert_eq!(Leg::default(), Leg::Delivered);
}

/// An `Ask` and an `ask.raise` written before the two legs (wsp-872) decode
/// with `deliver: when_active`, the first leg, no answerer and no thread, and
/// are written again with none of the new fields, so their bytes are kept. The
/// same holds of `corrects` (wsp-646).
#[test]
fn asks_from_before_the_legs_still_decode_and_keep_their_bytes() {
    let old = json!({
        "id": "m-1", "kind": "ask", "from": {"seat": "cpd-336"}, "to": {"person": "ed"},
        "about": null, "text": "?", "state": "acked", "answer": null, "fields": {}
    });
    let ask: Ask = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(ask.deliver, Deliver::WhenActive);
    assert_eq!(ask.leg, Leg::Delivered);
    assert_eq!((ask.answered_by.clone(), ask.re.clone()), (None, None));
    assert_eq!(ask.corrects, None, "an ask from before `corrects` corrects nothing");
    assert_eq!(ask.state, AskState::Acked);
    assert_eq!(serde_json::to_value(&ask).unwrap(), old);

    let old = json!({"verb": "ask.raise", "args": {"kind": "flag", "to": null, "about": null, "text": "?"}});
    let raise: Command = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(
        raise,
        Command::AskRaise {
            kind: AskKind::Flag,
            to: None,
            about: None,
            text: "?".into(),
            deliver: Deliver::WhenActive,
            re: None,
        }
    );
    assert_eq!(serde_json::to_value(&raise).unwrap(), old);
}

// ---------------------------------------------------------------- the agent's mandate (wsp-646)

/// A mandate with every field set: two topics, two kinds, a user and a
/// principal who may interrupt, quiet hours past midnight and a
/// do-not-disturb.
fn full_mandate() -> AgentMandate {
    AgentMandate {
        user: UserName("ed".into()),
        rev: Rev("3".into()),
        may_share: MayShare {
            topics: BTreeSet::from([ShareTopic::Availability, ShareTopic::WorkingOn]),
        },
        may_agree: BTreeSet::from([ProposalKind("information".into()), ProposalKind("schedule".into())]),
        urgent: Urgent {
            from: BTreeSet::from([
                Sender::User(UserName("bo".into())),
                Sender::Principal(Principal::Agent(UserName("ann".into()))),
            ]),
            kinds: BTreeSet::from([AskKind::Ask, AskKind::Flag]),
            per_hour: 2,
        },
        quiet: Quiet {
            hours: vec![QuietHours { from: 1320, to: 420, zone: "Europe/Copenhagen".into() }],
            until: Some(At(9_000)),
        },
        answer_while_active: true,
    }
}

/// The mandate and each of its parts round-trip under their wire names; the
/// whole frame is pinned, so a renamed field fails here.
#[test]
fn the_agent_mandate_round_trips_in_its_wire_form() {
    assert_eq!(
        trip(&full_mandate()),
        json!({
            "user": "ed",
            "rev": "3",
            "may_share": {"topics": ["availability", "working_on"]},
            "may_agree": ["information", "schedule"],
            "urgent": {
                "from": [{"principal": {"agent": "ann"}}, {"user": "bo"}],
                "kinds": ["ask", "flag"],
                "per_hour": 2
            },
            "quiet": {
                "hours": [{"from": 1320, "to": 420, "zone": "Europe/Copenhagen"}],
                "until": 9000
            },
            "answer_while_active": true
        })
    );
    // Each part alone.
    let m = full_mandate();
    trip(&m.may_share);
    trip(&m.urgent);
    trip(&m.quiet);
    trip(&m.quiet.hours[0]);
    assert_eq!(trip(&ProposalKind("schedule".into())), json!("schedule"));
    assert_eq!(trip(&Sender::User(UserName("bo".into()))), json!({"user": "bo"}));
    assert_eq!(trip(&Sender::Principal(ed())), json!({"principal": {"person": "ed"}}));
    // The commands that carry them.
    assert_eq!(
        trip(&Command::ShareMark { subject: Subject::Row(row()), on: true }),
        json!({"verb": "share.mark", "args": {"subject": {"row": "wsp-046"}, "on": true}})
    );
    let set = trip(&Command::MandateSet { mandate: full_mandate(), seen: Rev("2".into()) });
    assert_eq!((as_str(&set["verb"]), &set["args"]["seen"]), ("mandate.set".to_string(), &json!("2")));
    assert_eq!(set["args"]["mandate"], serde_json::to_value(full_mandate()).unwrap());
}

/// Every topic round-trips under its name, held exhaustive: a topic added
/// later fails to compile here until it has a frame. One this build does not
/// know reads as `Unknown`, as an event kind does.
#[test]
fn every_share_topic_round_trips_under_its_name() {
    fn wire(t: &ShareTopic) -> &'static str {
        match t {
            ShareTopic::Availability => "availability",
            ShareTopic::WorkingOn => "working_on",
            ShareTopic::Unknown => "unknown",
        }
    }
    for t in [ShareTopic::Availability, ShareTopic::WorkingOn, ShareTopic::Unknown] {
        assert_eq!(trip(&t), json!(wire(&t)), "{t:?}");
    }
    let newer: MayShare = serde_json::from_value(json!({"topics": ["availability", "calendar"]})).unwrap();
    assert_eq!(newer.topics, BTreeSet::from([ShareTopic::Availability, ShareTopic::Unknown]));
}

/// A person with no mandate has the empty one: it shares nothing private,
/// agrees to nothing, is interrupted by nobody, has no quiet time and does
/// not answer while its person is active. A record that names only its user
/// (or a part written as `{}`) decodes as the same, so a field added later
/// reads as its default.
#[test]
fn an_absent_mandate_reads_as_the_empty_default() {
    let user = UserName("ed".into());
    let empty = AgentMandate::empty(user.clone());
    assert_eq!(empty.user, user);
    assert_eq!(empty.rev, Rev::default());
    assert_eq!(empty.rev, Rev(String::new()), "the revision of what was never set");
    assert!(empty.may_share.topics.is_empty(), "shares nothing private");
    assert!(empty.may_agree.is_empty(), "agrees to nothing");
    assert!(empty.urgent.from.is_empty() && empty.urgent.kinds.is_empty(), "interrupted by nobody");
    assert_eq!(empty.urgent.per_hour, 0);
    assert_eq!(empty.quiet, Quiet { hours: vec![], until: None });
    assert!(!empty.answer_while_active);

    // What a store finds when nothing was written, and what it reads it as.
    let absent: Option<AgentMandate> = serde_json::from_value(json!(null)).unwrap();
    assert_eq!(absent.unwrap_or_else(|| AgentMandate::empty(user.clone())), empty);
    // The user alone, or parts with nothing in them, are the empty mandate too.
    let bare: AgentMandate = serde_json::from_value(json!({"user": "ed"})).unwrap();
    assert_eq!(bare, empty);
    let hollow: AgentMandate =
        serde_json::from_value(json!({"user": "ed", "may_share": {}, "urgent": {}, "quiet": {}})).unwrap();
    assert_eq!(hollow, empty);
    // And it is written whole, every field at its default.
    assert_eq!(
        trip(&empty),
        json!({
            "user": "ed",
            "rev": "",
            "may_share": {"topics": []},
            "may_agree": [],
            "urgent": {"from": [], "kinds": [], "per_hour": 0},
            "quiet": {"hours": [], "until": null},
            "answer_while_active": false
        })
    );
}

/// `Ask.corrects` (the store's copy of the hub's `corrects`) round-trips, and
/// is written only when the ask corrects one.
#[test]
fn an_ask_that_corrects_another_carries_it() {
    let ask: Ask = serde_json::from_value(json!({
        "id": "m-2", "kind": "tell", "from": {"agent": "ed"}, "to": {"agent": "bo"},
        "text": "7489, not 7488", "state": "raised", "corrects": "m-1"
    }))
    .unwrap();
    assert_eq!(ask.corrects, Some(AskId("m-1".into())));
    assert_eq!(trip(&ask)["corrects"], json!("m-1"));
    let plain = Ask { corrects: None, ..ask };
    assert!(trip(&plain).get("corrects").is_none(), "none is written without the field");
}

// ------------------------------------------------------------ knowledge (wsp-661)

fn scopes() -> Vec<KnowledgeScope> {
    let mut out = vec![KnowledgeScope::Workspace(WorkspaceId::Private), KnowledgeScope::Org];
    for name in ["acme", "", "a:b", "a/b", "%", "%2F", "a%25/b%2Fc", "shared:x", "ünï😀", "/"] {
        out.push(KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName(name.into()))));
    }
    out
}

/// A scope is `private`, `shared:<name>` or `org` by its text, on the wire as
/// a bare string, as wsp-knowledge's `Scope` writes it (wsp-660).
#[test]
fn a_knowledge_scope_is_private_shared_or_org_by_its_text() {
    assert_eq!(trip(&KnowledgeScope::Workspace(WorkspaceId::Private)), json!("private"));
    assert_eq!(trip(&KnowledgeScope::Org), json!("org"));
    assert_eq!(trip(&KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("acme".into())))), json!("shared:acme"));
    for s in scopes() {
        assert_eq!(s.to_string().parse::<KnowledgeScope>(), Ok(s.clone()));
        assert_eq!(trip(&s), json!(s.to_string()));
        // A workspace's scope is written as the workspace is.
        if let KnowledgeScope::Workspace(w) = &s {
            assert_eq!(trip(&s), trip(w));
        }
    }
    // A shared workspace named `org` is no org: only the bare word is.
    let named_org = KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("org".into())));
    assert_eq!(trip(&named_org), json!("shared:org"));
    for bad in ["", "shared", "group:acme", "Org", "private:ed"] {
        assert!(serde_json::from_value::<KnowledgeScope>(json!(bad)).is_err(), "{bad}");
    }
}

/// A document's id is any string and its version a bare number, each its own
/// text on the wire.
#[test]
fn doc_ids_and_versions_round_trip_bare() {
    for text in ["", "deploys", "a/b", "doc:x/y", "ünï😀", "%2F"] {
        assert_eq!(trip(&DocId(text.into())), json!(text));
    }
    assert_eq!(trip(&DocVersion(3)), json!(3));
    assert_eq!(trip(&DocVersion::default()), json!(0));
}

/// `Subject::Doc`'s text form is total: every scope and id has one, it starts
/// `doc:`, and it reads back to the same subject. A scope's `/` and `%` are
/// escaped, so the first `/` ends the scope whatever the id holds.
#[test]
fn a_doc_subjects_text_form_is_total() {
    let ids = ["", "deploys", "a/b", "/", "doc:x/y", "%2F", "ünï😀", "a b"];
    for scope in scopes() {
        for id in ids {
            let id = DocId(id.into());
            let text = Subject::doc_text(&scope, &id);
            assert!(text.starts_with("doc:"), "{text}");
            assert_eq!(
                Subject::from_doc_text(&text),
                Some(Subject::Doc { scope: scope.clone(), id: id.clone() }),
                "{text}"
            );
        }
    }
    let acme = KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("acme".into())));
    assert_eq!(Subject::doc_text(&acme, &DocId("deploys".into())), "doc:shared:acme/deploys");
    assert_eq!(Subject::doc_text(&KnowledgeScope::Org, &DocId("x".into())), "doc:org/x");
    let odd = KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("a/b%".into())));
    assert_eq!(Subject::doc_text(&odd, &DocId("c/d".into())), "doc:shared:a%2Fb%25/c/d");
    for bad in ["", "doc:", "doc:org", "row:wsp-1", "doc:group:x/y", "doc:shared:a%2/y", "doc:shared:%zz/y"] {
        assert_eq!(Subject::from_doc_text(bad), None, "{bad}");
    }
}

/// A scope's repo in its wire form: no `head` before the first move, and a
/// frame without one decodes. A state without the map decodes to an empty one
/// and writes none, so a state from before it keeps its bytes.
#[test]
fn a_knowledge_repo_round_trips_in_its_wire_form() {
    let repo = KnowledgeRepo {
        scope: KnowledgeScope::Workspace(WorkspaceId::Shared(SharedName("acme".into()))),
        root: "/srv/knowledge/acme".into(),
        head: None,
    };
    assert_eq!(trip(&repo), json!({"scope": "shared:acme", "root": "/srv/knowledge/acme"}));
    let moved = KnowledgeRepo { head: Some("ab".repeat(20)), ..repo };
    assert_eq!(
        trip(&moved),
        json!({"scope": "shared:acme", "root": "/srv/knowledge/acme", "head": "ab".repeat(20)})
    );
    let mut s = State::default();
    assert!(trip(&s).get("knowledge").is_none());
    s.knowledge.insert(moved.scope.clone(), moved.clone());
    assert_eq!(trip(&s)["knowledge"], json!({"shared:acme": trip(&moved)}));
    let old: State = serde_json::from_value(json!({})).unwrap();
    assert!(old.knowledge.is_empty());
}

/// The two commands in their wire form: neither is fenced.
#[test]
fn the_knowledge_commands_round_trip_in_their_wire_form() {
    let set = Command::KnowledgeRepoSet { scope: KnowledgeScope::Workspace(WorkspaceId::Private), root: "/k".into() };
    assert_eq!(
        trip(&set),
        json!({"verb": "knowledge.repo.set", "args": {"scope": "private", "root": "/k"}})
    );
    let moved = Command::KnowledgeMoved { scope: KnowledgeScope::Org, head: "c0ffee".into() };
    assert_eq!(
        trip(&moved),
        json!({"verb": "knowledge.moved", "args": {"scope": "org", "head": "c0ffee"}})
    );
    assert!(!FENCED_VERBS.contains(&"knowledge.repo.set"));
    assert!(!FENCED_VERBS.contains(&"knowledge.moved"));
}
