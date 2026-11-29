//! The hub's wire, held to today's byte for byte: every frame this crate
//! writes is the line the state core's `wsp-api` wrote for it while the hub's
//! frames were part of it, frozen in `tests/golden` (see [`golden`]), and
//! decodes to the value it started from.
//!
//! The tables are table-driven as `wsp-api`'s `tests/round_trip.rs` is: each
//! table's coverage is held by an exhaustive match (the `*_ordinal`s), so a
//! variant added to this crate does not compile until it has an arm and a
//! frame. Optional fields are written both present and absent.
//!
//! Then: the verb tables are the variants and a subset of today's; the state
//! core's verbs a hub does not serve decode as `Call::Unknown` keeping their
//! id; older peers' frames decode; the text form of a principal; the pinned
//! spelling.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};
use wsp_api as api;
use wsp_hub_protocol as p;
use wsp_hub_protocol::{
    AgentTurn, AgentUsage, Answer, ApiToken, Blob, Call, Code, Failure, Frame, Hello, HubMessage, HubReports, IdentityCommand, IdsAlloc, LeaseHold,
    LeaseRelease, LeaseTake, Limit, Login, LoginDone, LoginPrompt, Move, MsgBlocks, MsgBox, MsgLeg, MsgList, MsgPeer, MsgReport, MsgSend, NoArgs, Outcome,
    RateLimited, RefMove, RefRetire, Refused, Reply, Report, ReqId, Request, SyncCall, Verb, Welcome,
};
use wsp_objects::{ObjectId, Refs, WorkspaceId};
use wsp_store_contract::{
    AskKind, At, Credential, Deliver, Leg, Event, EventId, EventKind, Feed, IdempotencyKey, IdentityState, Lease, LeaseName, MachineName,
    Principal, Refusal, Rev, RowId, SeatId, SharedName, SharedWorkspace, State, Subject, Subscribe, Token, TokenId,
    User, UserName,
};

// ---------------------------------------------------------------- the harness

/// One frame on the wire: this crate's line is the bytes the state core's
/// `wsp-api` wrote for the same frame when the hub's frames were still part of
/// it ([`golden`]), one line, and this crate decodes it to the frame it
/// started from and writes it again the same. Returns the line's JSON.
fn wire(f: &Frame) -> Value {
    let ours = serde_json::to_string(f).unwrap();
    golden(&ours);
    assert!(!ours.contains('\n'), "a frame is one line: {ours}");
    let read_here: Frame = serde_json::from_str(&ours).unwrap();
    assert_eq!(&read_here, f, "this crate reads its own line: {ours}");
    assert_eq!(serde_json::to_string(&read_here).unwrap(), ours, "written again the same");
    serde_json::from_str(&ours).unwrap()
}

/// The bytes frozen: each test's frames, in the order it writes them, are the
/// lines of `tests/golden/<test>.jsonl`. The files were written with
/// `WSP_WIRE_BLESS=1` while `wsp-api` still had the hub's frames, and every
/// line was then held, byte for byte, to what `wsp-api` wrote for the frame
/// (the login frames, which this repository's `wsp-api` never had, to the
/// hub repository's bytes): the proof outlived the frames' removal from
/// `wsp-api`.
fn golden(line: &str) {
    use std::cell::RefCell;
    use std::io::Write;
    thread_local! {
        static AT: RefCell<(String, usize, Option<Vec<String>>)> = const { RefCell::new((String::new(), 0, None)) };
    }
    let test = std::thread::current().name().unwrap_or("main").replace("::", "-");
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{test}.jsonl"));
    let bless = std::env::var("WSP_WIRE_BLESS").is_ok_and(|v| v == "1");
    AT.with(|at| {
        let mut at = at.borrow_mut();
        if at.0 != test {
            *at = (test.clone(), 0, None);
        }
        let i = at.1;
        at.1 += 1;
        if bless {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let mut f = std::fs::OpenOptions::new().create(true).write(true).append(i > 0).truncate(i == 0).open(&file).unwrap();
            writeln!(f, "{line}").unwrap();
            return;
        }
        let lines = at.2.get_or_insert_with(|| {
            std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e} (WSP_WIRE_BLESS=1 writes it)", file.display())).lines().map(str::to_string).collect()
        });
        assert_eq!(lines.get(i).map(String::as_str), Some(line), "{}:{}: today's frozen bytes", file.display(), i + 1);
    });
}

/// Checks a table: every frame is today's bytes, its wire name is the
/// ordinal's, and every ordinal below `count` has a frame.
fn table(frames: &[Frame], count: usize, ordinal: fn(&Frame) -> (usize, &'static str), name: fn(&Value) -> String) {
    let mut seen = BTreeSet::new();
    for f in frames {
        let (n, wire_name) = ordinal(f);
        assert!(n < count, "{f:?}: ordinal {n} is not below {count}; bump it");
        assert_eq!(name(&wire(f)), wire_name, "{f:?}");
        seen.insert(n);
    }
    let missing: Vec<usize> = (0..count).filter(|n| !seen.contains(n)).collect();
    assert!(missing.is_empty(), "ordinals with no frame: {missing:?}");
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

// ---------------------------------------------------------------- fixtures

fn ann() -> Principal {
    Principal::Person("ann".into())
}
fn row() -> RowId {
    RowId("wsp-071".into())
}
fn ws() -> WorkspaceId {
    WorkspaceId("shared:team".into())
}
fn an_id(n: u8) -> ObjectId {
    ObjectId::of(&[n])
}
fn a_blob() -> Blob {
    Blob { id: ObjectId::of(b"{}"), bytes: b"{}".to_vec() }
}
fn odd_blob() -> Blob {
    // Bytes that need every kind of base64 padding, and a byte past ASCII.
    Blob { id: an_id(9), bytes: vec![0, 255, 7, 128] }
}
fn refs() -> Refs {
    let mut refs = Refs::new(ws());
    refs.set(Subject::Row(row()), an_id(1));
    refs.set(Subject::Lease(LeaseName("row:wsp-071".into())), an_id(2));
    refs
}

/// Refs with a retired subject beside a head.
fn retired_refs() -> Refs {
    let mut refs = refs();
    refs.retired.insert(Subject::Row(RowId("inbox-001".into())), Some(Subject::Row(row())));
    refs.retired.insert(Subject::Row(RowId("inbox-002".into())), None);
    refs
}

/// The hub's state as `state` and a snapshot carry it: users, token records,
/// shared workspaces, members and leases.
fn a_state() -> State {
    let mut st = State::default();
    let team = SharedName("team".into());
    for (name, admin, live) in [("ann", true, true), ("bo", false, false)] {
        let user = UserName(name.into());
        let state = if live { IdentityState::Active } else { IdentityState::Revoked };
        st.users.insert(user.clone(), User { name: user.clone(), state, admin });
        let id = TokenId(format!("t-{name}"));
        st.credentials.insert(
            id.clone(),
            Credential {
                id,
                user: user.clone(),
                hash: "ab".repeat(32),
                state,
                issued: At(1_763_400_000_000),
                revoked: (!live).then_some(At(1_763_400_100_000)),
            },
        );
    }
    st.workspaces.insert(team.clone(), SharedWorkspace { name: team.clone() });
    st.members.insert(team, BTreeSet::from([UserName("ann".into())]));
    let lease = LeaseName(r#"hubrow:["shared:team","wsp-071"]"#.into());
    st.leases.insert(lease.clone(), Lease { name: lease, holder: ann(), token: Token(4), expires: At(1_800_000_000_000) });
    st
}

/// The events the hub's stream carries.
fn events() -> Vec<Event> {
    let shared = |n: &str| wsp_store_contract::WorkspaceId::Shared(SharedName(n.into()));
    let e = |id: u64, kind, subject, payload: Value, workspace| Event {
        id: EventId(id),
        at: At(1_763_400_000_000 + id),
        principal: ann(),
        kind,
        subject,
        workspace,
        payload,
    };
    vec![
        e(
            401,
            EventKind::RefMoved,
            Subject::Row(row()),
            json!({ "workspace": "shared:team", "subject": { "row": "wsp-071" }, "to": an_id(1) }),
            shared("team"),
        ),
        e(
            402,
            EventKind::LeaseExpired,
            Subject::Lease(LeaseName("row:wsp-071".into())),
            json!({ "workspace": "shared:team", "row": "wsp-071", "holder": { "person": "ann" }, "token": 4 }),
            shared("team"),
        ),
        e(403, EventKind::OrderQueued, Subject::User(UserName("bo".into())), json!({ "user": "bo", "id": "hm-1" }), shared("team")),
        e(404, EventKind::HubTokenRevoked, Subject::Credential(TokenId("t-bo".into())), Value::Null, Default::default()),
        e(
            405,
            EventKind::HubMemberSet,
            Subject::Member { workspace: SharedName("team".into()), user: UserName("bo".into()) },
            json!({ "member": true }),
            Default::default(),
        ),
    ]
}

fn request(id: u64, call: Call) -> Frame {
    let key = matches!(call, Call::Command(_)).then(|| IdempotencyKey(format!("k-{id}")));
    Frame::Request(Request { v: p::PROTOCOL, id: ReqId(id), key, by: ann(), call })
}
fn ok(id: u64, answer: Answer, events: Vec<u64>) -> Frame {
    Frame::Reply(Reply { id: ReqId(id), outcome: Outcome::Ok(answer), events: events.into_iter().map(EventId).collect() })
}
fn err(id: u64, code: Code, refusal: Option<Refusal>) -> Frame {
    Frame::Reply(Reply {
        id: ReqId(id),
        outcome: Outcome::Err(Failure { code, text: format!("{code:?}"), refusal, rate_limited: None }),
        events: vec![],
    })
}

// ---------------------------------------------------------------- frames

const FRAMES: usize = 9;

fn frame_ordinal(f: &Frame) -> (usize, &'static str) {
    match f {
        Frame::Hello(_) => (0, "hello"),
        Frame::Welcome(_) => (1, "welcome"),
        Frame::Refused(_) => (2, "refused"),
        Frame::Request(_) => (3, "request"),
        Frame::Reply(_) => (4, "reply"),
        Frame::Feed(_) => (5, "feed"),
        Frame::Login(_) => (6, "login"),
        Frame::LoginPrompt(_) => (7, "login_prompt"),
        Frame::LoginDone(_) => (8, "login_done"),
    }
}

fn frames() -> Vec<Frame> {
    vec![
        Frame::Hello(Hello { token: ApiToken("s3cret".into()), by: ann(), client: "wsp 0.1.0".into(), protocol: p::PROTOCOL, machine: None }),
        Frame::Hello(Hello {
            token: ApiToken("t".into()),
            by: Principal::Wsp("start-check".into()),
            client: "with \"quotes\" and a\nnewline".into(),
            protocol: 2,
            machine: None,
        }),
        Frame::Welcome(Welcome { server: "wsp-hub".into(), protocol: p::PROTOCOL, head: EventId(411), by: Some(ann()), machine: None, admin: None }),
        Frame::Welcome(Welcome { server: "wsp-hub".into(), protocol: p::PROTOCOL, head: EventId(0), by: None, machine: None, admin: None }),
        Frame::Refused(Refused { code: Code::Unauthorised, text: "the token is revoked".into() }),
        Frame::Refused(Refused { code: Code::Malformed, text: String::new() }),
        request(1, Call::Verb(Verb::Whoami(NoArgs {}))),
        ok(1, Answer::Subscribed, vec![]),
        Frame::Feed(Feed::Beat { beat: EventId(411), at: At(1_763_400_000_000) }),
        Frame::Login(Login { method: p::LOGIN_GITHUB.into(), client: "wsp 0.1.0".into(), protocol: p::PROTOCOL }),
        Frame::LoginPrompt(LoginPrompt { url: "https://github.com/login/device".into(), code: "ABCD-1234".into(), expires_secs: 900 }),
        Frame::LoginDone(LoginDone { user: "ann".into(), token: ApiToken("t".into()) }),
    ]
}

#[test]
fn every_frame_type_is_todays_bytes() {
    table(&frames(), FRAMES, frame_ordinal, |v| s(&v["type"]));
}

// ---------------------------------------------------------------- verbs

const VERBS: usize = 7;
const COMMANDS: usize = 9;
const SYNCS: usize = 21;
const CALLS: usize = VERBS + COMMANDS + SYNCS + 1;

fn verb_ordinal(v: &Verb) -> (usize, &'static str) {
    match v {
        Verb::State(_) => (0, "state"),
        Verb::Events { .. } => (1, "events"),
        Verb::Subscribe(_) => (2, "subscribe"),
        Verb::Whoami(_) => (3, "whoami"),
        Verb::HubInfo(_) => (4, "hub.info"),
        Verb::HubReports(_) => (5, "hub.reports"),
        Verb::HubStats(_) => (6, "hub.stats"),
    }
}

fn command_ordinal(c: &IdentityCommand) -> (usize, &'static str) {
    match c {
        IdentityCommand::HubUserAdd { .. } => (0, "hub.user.add"),
        IdentityCommand::HubUserRevoke { .. } => (1, "hub.user.revoke"),
        IdentityCommand::HubTokenIssue { .. } => (2, "hub.token.issue"),
        IdentityCommand::HubTokenRevoke { .. } => (3, "hub.token.revoke"),
        IdentityCommand::HubWorkspaceAdd { .. } => (4, "hub.workspace.add"),
        IdentityCommand::HubMemberSet { .. } => (5, "hub.member.set"),
        IdentityCommand::HubUserAdmin { .. } => (6, "hub.user.admin"),
        IdentityCommand::HubUserMessaging { .. } => (7, "hub.user.messaging"),
        IdentityCommand::HubMessagesPurge { .. } => (8, "hub.messages.purge"),
    }
}

fn sync_ordinal(c: &SyncCall) -> (usize, &'static str) {
    match c {
        SyncCall::Heads { .. } => (0, "sync.heads"),
        SyncCall::Have { .. } => (1, "sync.have"),
        SyncCall::Put { .. } => (2, "sync.put"),
        SyncCall::Get { .. } => (3, "sync.get"),
        SyncCall::Move(_) => (4, "refs.move"),
        SyncCall::Alloc(_) => (5, "ids.alloc"),
        SyncCall::LeaseTake(_) => (6, "lease.take"),
        SyncCall::LeaseRenew(_) => (7, "lease.renew"),
        SyncCall::LeaseRelease(_) => (8, "lease.release"),
        SyncCall::MsgSend(_) => (9, "msg.send"),
        SyncCall::MsgTake(_) => (10, "msg.take"),
        SyncCall::MsgAck { .. } => (11, "msg.ack"),
        SyncCall::Retire(_) => (12, "refs.retire"),
        SyncCall::MsgLeg(_) => (13, "msg.leg"),
        SyncCall::MsgList(_) => (14, "msg.list"),
        SyncCall::MsgBlock(_) => (15, "msg.block"),
        SyncCall::MsgMute(_) => (16, "msg.mute"),
        SyncCall::MsgBlocks(_) => (17, "msg.blocks"),
        SyncCall::MsgReport(_) => (18, "msg.report"),
        SyncCall::AgentUsage(_) => (19, "agent.usage"),
        SyncCall::AgentUsageRead(_) => (20, "agent.usage.read"),
    }
}

fn call_of(f: &Frame) -> &Call {
    match f {
        Frame::Request(r) => &r.call,
        f => panic!("not a request: {f:?}"),
    }
}

fn call_ordinal(f: &Frame) -> (usize, &'static str) {
    match call_of(f) {
        Call::Verb(v) => verb_ordinal(v),
        Call::Command(c) => {
            let (n, name) = command_ordinal(c);
            (VERBS + n, name)
        }
        Call::Sync(c) => {
            let (n, name) = sync_ordinal(c);
            (VERBS + COMMANDS + n, name)
        }
        Call::Unknown { .. } => (VERBS + COMMANDS + SYNCS, "seat.teleport"),
    }
}

fn requests() -> Vec<Frame> {
    let verbs = vec![
        Verb::State(NoArgs {}),
        Verb::Events { from: EventId(400), limit: Some(50) },
        // A subscriber's keep-alive.
        Verb::Events { from: EventId(400), limit: Some(0) },
        Verb::Events { from: EventId(0), limit: None },
        Verb::Subscribe(Subscribe { from: Some(EventId(400)) }),
        Verb::Subscribe(Subscribe { from: None }),
        Verb::Whoami(NoArgs {}),
    ];
    let commands = vec![
        IdentityCommand::HubUserAdd { name: UserName("ann".into()), admin: true },
        IdentityCommand::HubUserAdd { name: UserName("bo".into()), admin: false },
        IdentityCommand::HubUserRevoke { name: UserName("bo".into()) },
        IdentityCommand::HubTokenIssue { id: TokenId("t-1".into()), user: UserName("ann".into()), hash: "ab".repeat(32) },
        IdentityCommand::HubTokenRevoke { id: TokenId("t-1".into()) },
        IdentityCommand::HubWorkspaceAdd { name: SharedName("team".into()) },
        IdentityCommand::HubMemberSet { workspace: SharedName("team".into()), user: UserName("bo".into()), member: true },
        IdentityCommand::HubMemberSet { workspace: SharedName("team".into()), user: UserName("bo".into()), member: false },
    ];
    let syncs = vec![
        SyncCall::Heads { workspace: ws() },
        SyncCall::Have { ids: vec![an_id(1), an_id(2)] },
        SyncCall::Have { ids: vec![] },
        SyncCall::Put { objects: vec![a_blob(), odd_blob()] },
        SyncCall::Get { ids: vec![an_id(1)] },
        SyncCall::Move(RefMove { workspace: ws(), subject: Subject::Row(row()), from: None, to: an_id(1) }),
        SyncCall::Move(RefMove {
            workspace: ws(),
            subject: Subject::Lease(LeaseName("row:wsp-071".into())),
            from: Some(an_id(1)),
            to: an_id(2),
        }),
        SyncCall::Alloc(IdsAlloc { workspace: ws(), project: "wsp".into(), n: 3, past: Some(184) }),
        SyncCall::Alloc(IdsAlloc { workspace: ws(), project: "wsp".into(), n: 1, past: None }),
        SyncCall::LeaseTake(LeaseTake { workspace: ws(), row: row() }),
        SyncCall::LeaseRenew(LeaseHold { row: row(), token: Token(3) }),
        SyncCall::LeaseRelease(LeaseRelease::own(RowId("drive:wsp-list".into()), Token(3))),
        SyncCall::MsgSend(MsgSend::tell(
            "seat:wsp-071".into(),
            "seat:wsp-470".into(),
            Some("%3".into()),
            "is it landed?".into(),
            Some("hm-1".into()),
        )),
        SyncCall::MsgSend(MsgSend::tell("primary:bo".into(), "person".into(), None, "hi".into(), None)),
        SyncCall::MsgTake(NoArgs {}),
        SyncCall::MsgAck { ids: vec!["hm-1".into(), "hm-2".into()] },
    ];
    let mut out: Vec<Call> = vec![];
    out.extend(verbs.into_iter().map(Call::Verb));
    out.extend(commands.into_iter().map(Call::Command));
    out.extend(syncs.into_iter().map(Call::Sync));
    out.push(Call::Unknown { verb: "seat.teleport".into(), args: json!({ "seat": "cpd-1", "to": "moon" }) });
    // `refs.retire` (the hub's 19317ac), after the frames frozen before it, so their ids and bytes stay.
    out.push(Call::Sync(SyncCall::Retire(RefRetire {
        workspace: ws(),
        subject: Subject::Row(RowId("inbox-001".into())),
        from: an_id(1),
        successor: Some(Subject::Row(row())),
    })));
    out.push(Call::Sync(SyncCall::Retire(RefRetire { workspace: ws(), subject: Subject::Row(row()), from: an_id(2), successor: None })));
    // The hub's b5c19f9 additions, after the frames frozen before them: `hub.info`,
    // `hub.user.admin`, and an admin's `lease.release`.
    out.push(Call::Verb(Verb::HubInfo(NoArgs {})));
    out.push(Call::Command(IdentityCommand::HubUserAdmin { name: UserName("bo".into()), admin: true }));
    out.push(Call::Sync(SyncCall::LeaseRelease(LeaseRelease { row: row(), token: Token(7), workspace: Some(ws()), admin: true })));
    // wsp-983's 1:1 message record, after the frames frozen before it: `msg.send`
    // to `agent:<user>` with its additive fields, `msg.leg` and `msg.list`.
    out.extend(msg_requests().into_iter().map(Call::Sync));
    // wsp-995's safeguards, after the frames frozen before them.
    out.extend(safeguard_requests());
    // `hub.stats`, after the frames frozen before it.
    out.push(Call::Verb(Verb::HubStats(NoArgs {})));
    // wsp-1073's correction, after the frames frozen before it: a `msg.send` that
    // corrects an earlier message, to the same recipient, as the agent.
    out.push(Call::Sync(SyncCall::MsgSend(a_correction())));
    out.into_iter().enumerate().map(|(i, c)| request(i as u64 + 1, c)).collect()
}

/// wsp-983's requests: a `msg.send` saying each additive field, and
/// `msg.leg` and `msg.list` with their optional fields present and absent.
fn msg_requests() -> Vec<SyncCall> {
    vec![
        SyncCall::MsgSend(MsgSend {
            as_agent: true,
            kind: AskKind::Ask,
            deliver: Deliver::By(At(1_800_000_600_000)),
            ..MsgSend::tell("agent:bo".into(), "agent".into(), Some("%7".into()), "ship friday?".into(), Some("hm-0".into()))
        }),
        SyncCall::MsgSend(MsgSend { deliver: Deliver::Urgent, ..MsgSend::tell("agent:bo".into(), "person".into(), None, "the port moved".into(), None) }),
        SyncCall::MsgSend(MsgSend {
            kind: AskKind::Note,
            deliver: Deliver::AgentOnly,
            ..MsgSend::tell("agent:bo".into(), "person".into(), None, "api on 7488".into(), None)
        }),
        SyncCall::MsgLeg(MsgLeg { id: "hm-1".into(), leg: Leg::Queued, as_agent: true, text: Some("needs your yes".into()) }),
        SyncCall::MsgLeg(MsgLeg { id: "hm-1".into(), leg: Leg::Shown, as_agent: false, text: None }),
        SyncCall::MsgList(MsgList { mailbox: MsgBox::Sent, leg: Some(Leg::Answered), after: Some("hm-1".into()) }),
        SyncCall::MsgList(MsgList { mailbox: MsgBox::Received, leg: None, after: None }),
    ]
}

/// wsp-1073: ann's agent corrects `hm-1`, which it sent to `agent:bo`.
fn a_correction() -> MsgSend {
    MsgSend {
        as_agent: true,
        corrects: Some("hm-1".into()),
        ..MsgSend::tell("agent:bo".into(), "agent".into(), None, "friday, not thursday".into(), None)
    }
}

/// wsp-1073: the correction as the hub keeps it, on either end's copy.
fn a_correcting_message() -> HubMessage {
    HubMessage { id: "hm-2".into(), text: "friday, not thursday".into(), corrects: Some("hm-1".into()), ..an_agent_message(Leg::Delivered) }
}

/// wsp-995's requests: block, mute and their read, a report, an agent's
/// usage and its read, an admin's reports, messaging suspend and purge, with
/// their optional fields present and absent.
fn safeguard_requests() -> Vec<Call> {
    let bo = || UserName("bo".into());
    vec![
        Call::Sync(SyncCall::MsgBlock(MsgPeer { user: bo(), on: true })),
        Call::Sync(SyncCall::MsgBlock(MsgPeer { user: bo(), on: false })),
        Call::Sync(SyncCall::MsgMute(MsgPeer { user: bo(), on: true })),
        Call::Sync(SyncCall::MsgBlocks(NoArgs {})),
        Call::Sync(SyncCall::MsgReport(MsgReport { id: "hm-1".into(), why: "keeps asking after I said no".into() })),
        Call::Sync(SyncCall::AgentUsage(AgentTurn { turns: 1, spend_micros: 41_250 })),
        Call::Sync(SyncCall::AgentUsageRead(NoArgs {})),
        Call::Verb(Verb::HubReports(HubReports { after: None })),
        Call::Verb(Verb::HubReports(HubReports { after: Some("hr-3".into()) })),
        Call::Command(IdentityCommand::HubUserMessaging { user: bo(), suspended: true, until: Some(At(1_800_086_400_000)) }),
        Call::Command(IdentityCommand::HubUserMessaging { user: bo(), suspended: true, until: None }),
        Call::Command(IdentityCommand::HubUserMessaging { user: bo(), suspended: false, until: None }),
        Call::Command(IdentityCommand::HubMessagesPurge { user: bo() }),
    ]
}

#[test]
fn every_request_verb_is_todays_bytes() {
    table(&requests(), CALLS, call_ordinal, |v| s(&v["verb"]));
}

/// The tables of names are the variants, in order, and each is the part of
/// today's table a hub serves: the sync verbs whole, and of the state core's
/// reads and commands only those a hub answers.
#[test]
fn the_verb_tables_are_the_variants_and_todays() {
    let (mut reads, mut commands, mut syncs) = (vec![], vec![], vec![]);
    for f in requests() {
        match call_of(&f) {
            Call::Verb(v) => reads.push(verb_ordinal(v).1),
            Call::Command(c) => {
                assert_eq!(c.verb(), command_ordinal(c).1);
                commands.push(c.verb());
            }
            Call::Sync(c) => {
                assert_eq!(c.verb(), sync_ordinal(c).1);
                syncs.push(c.verb());
            }
            Call::Unknown { verb, .. } => {
                for table in [p::READ_VERBS, p::COMMAND_VERBS, p::SYNC_VERBS, api::READ_VERBS, api::COMMAND_VERBS] {
                    assert!(!table.contains(&verb.as_str()), "{verb}");
                }
            }
        }
    }
    // Each name once, in the order first met: the b5c19f9 frames come after the ones frozen before.
    let once = |v: &mut Vec<&str>| {
        let mut seen = BTreeSet::new();
        v.retain(|n| seen.insert(*n));
    };
    once(&mut reads);
    once(&mut commands);
    once(&mut syncs);
    assert_eq!(reads, p::READ_VERBS);
    assert_eq!(commands, p::COMMAND_VERBS);
    assert_eq!(syncs, p::SYNC_VERBS);
    assert_eq!((p::READ_VERBS.len(), p::COMMAND_VERBS.len(), p::SYNC_VERBS.len()), (VERBS, COMMANDS, SYNCS));
    // Of the reads and commands, all but the hub's own later additions are the state
    // core's: `hub.info`, and wsp-995's `hub.reports`, `hub.user.messaging` and
    // `hub.messages.purge`, and `hub.stats`, which the state core's API never had (its
    // table names `hub.user.admin`, the other later one).
    let hubs_own = ["hub.info", "hub.reports", "hub.user.messaging", "hub.messages.purge", "hub.stats"];
    assert!(p::READ_VERBS.iter().filter(|v| !hubs_own.contains(v)).all(|v| api::READ_VERBS.contains(v)));
    assert!(p::COMMAND_VERBS.iter().filter(|v| !hubs_own.contains(v)).all(|v| api::COMMAND_VERBS.contains(v)));
    assert!(hubs_own.iter().all(|v| !api::READ_VERBS.contains(v) && !api::COMMAND_VERBS.contains(v)));
    // The state core's API has no sync verb: they are the hub's alone, spelled as the hub serves them.
    assert!(p::SYNC_VERBS.iter().all(|v| !api::READ_VERBS.contains(v) && !api::COMMAND_VERBS.contains(v)));
    assert_eq!(
        p::SYNC_VERBS,
        [
            "sync.heads", "sync.have", "sync.put", "sync.get", "refs.move", "ids.alloc", "lease.take", "lease.renew", "lease.release", "msg.send", "msg.take", "msg.ack",
            "refs.retire", "msg.leg", "msg.list", "msg.block", "msg.mute", "msg.blocks", "msg.report", "agent.usage", "agent.usage.read"
        ]
    );
}

// ---------------------------------------------------------------- replies

const ANSWERS: usize = 24;

fn answer_ordinal(f: &Frame) -> (usize, &'static str) {
    let Frame::Reply(Reply { outcome: Outcome::Ok(a), .. }) = f else { panic!("not an ok reply: {f:?}") };
    match a {
        Answer::State { .. } => (0, "state"),
        Answer::Events { .. } => (1, "events"),
        Answer::Subscribed => (2, "subscribed"),
        Answer::Applied => (3, "applied"),
        Answer::Whoami { .. } => (4, "whoami"),
        Answer::Heads(_) => (5, "heads"),
        Answer::Missing(_) => (6, "missing"),
        Answer::Stored { .. } => (7, "stored"),
        Answer::Objects(_) => (8, "objects"),
        Answer::Move(_) => (9, "move"),
        Answer::Ids(_) => (10, "ids"),
        Answer::Lease { .. } => (11, "lease"),
        Answer::Released => (12, "released"),
        Answer::Queued { .. } => (13, "queued"),
        Answer::Messages(_) => (14, "messages"),
        Answer::Acked { .. } => (15, "acked"),
        Answer::Retired { .. } => (16, "retired"),
        Answer::Info(_) => (17, "info"),
        Answer::Message(_) => (18, "message"),
        Answer::Blocks(_) => (19, "blocks"),
        Answer::Reported(_) => (20, "reported"),
        Answer::Reports(_) => (21, "reports"),
        Answer::Usage(_) => (22, "usage"),
        Answer::Stats(_) => (23, "stats"),
    }
}

/// The name an `ok` is tagged by: a unit answer is a bare string.
fn ok_name(v: &Value) -> String {
    match &v["ok"] {
        Value::String(name) => name.clone(),
        Value::Object(m) if m.len() == 1 => m.keys().next().unwrap().clone(),
        other => panic!("ok is not one tagged answer: {other}"),
    }
}

fn a_message(seat: Option<&str>, re: Option<&str>) -> HubMessage {
    HubMessage {
        id: "hm-1".into(),
        to: "seat:wsp-071".into(),
        user: "bo".into(),
        from_user: "ann".into(),
        from: "seat:wsp-470".into(),
        seat: seat.map(str::to_string),
        text: "is it landed?".into(),
        re: re.map(str::to_string),
        at: At(1_800_000_000_000),
        by: None,
        kind: AskKind::Tell,
        deliver: Deliver::WhenActive,
        leg: Leg::Delivered,
        answered_by: None,
        why: None,
        muted: false,
        corrects: None,
    }
}

/// A 1:1 message to `agent:bo` with every field wsp-983 added said.
fn an_agent_message(leg: Leg) -> HubMessage {
    HubMessage {
        to: "agent:bo".into(),
        from: "agent".into(),
        by: Some(Principal::Agent(UserName("ann".into()))),
        kind: AskKind::Ask,
        deliver: Deliver::By(At(1_800_000_600_000)),
        leg,
        answered_by: (leg == Leg::Answered).then(|| Principal::Person("bo".into())),
        why: Some("needs your yes".into()),
        ..a_message(Some("%7"), None)
    }
}

fn answers() -> Vec<Frame> {
    vec![
        ok(1, Answer::State { state: a_state(), at: EventId(411), lease_machines: BTreeMap::new() }, vec![]),
        ok(2, Answer::State { state: State::default(), at: EventId(0), lease_machines: BTreeMap::new() }, vec![]),
        ok(3, Answer::Events { events: events(), head: EventId(411), through: EventId(405) }, vec![]),
        // The keep-alive's answer: no event.
        ok(4, Answer::Events { events: vec![], head: EventId(411), through: EventId(400) }, vec![]),
        ok(5, Answer::Subscribed, vec![]),
        ok(6, Answer::Applied, vec![412, 413]),
        ok(7, Answer::Applied, vec![]),
        ok(8, Answer::Whoami { by: ann(), server: "wsp-hub".into(), admin: None }, vec![]),
        ok(9, Answer::Heads(refs()), vec![]),
        ok(10, Answer::Heads(Refs::new(ws())), vec![]),
        ok(11, Answer::Missing(vec![an_id(2)]), vec![]),
        ok(12, Answer::Stored { stored: 1 }, vec![]),
        ok(13, Answer::Objects(vec![a_blob(), odd_blob()]), vec![]),
        ok(14, Answer::Move(Move::Moved { head: an_id(2) }), vec![]),
        ok(15, Answer::Move(Move::Stale { head: Some(an_id(1)) }), vec![]),
        ok(16, Answer::Move(Move::Stale { head: None }), vec![]),
        ok(17, Answer::Ids(vec!["wsp-185".into(), "wsp-186".into()]), vec![]),
        ok(18, Answer::Ids(vec![]), vec![]),
        ok(19, Answer::Lease { token: Token(4), expires: At(1_800_000_000_000) }, vec![]),
        ok(20, Answer::Released, vec![]),
        ok(21, Answer::Queued { id: "hm-1".into(), user: "bo".into() }, vec![]),
        ok(22, Answer::Messages(vec![a_message(Some("%3"), Some("hm-0")), a_message(None, None)]), vec![]),
        ok(23, Answer::Messages(vec![]), vec![]),
        ok(24, Answer::Acked { acked: 1 }, vec![]),
        ok(25, Answer::Heads(retired_refs()), vec![]),
        ok(26, Answer::Retired { subject: Subject::Row(RowId("inbox-001".into())), successor: Some(Subject::Row(row())) }, vec![]),
        ok(27, Answer::Retired { subject: Subject::Row(row()), successor: None }, vec![]),
        // The hub's b5c19f9 additions: a lease's machine in `state`, `whoami`'s `admin`, `hub.info`.
        ok(
            28,
            Answer::State {
                state: a_state(),
                at: EventId(411),
                lease_machines: [(LeaseName("hubrow:[\"shared:team\",\"wsp-071\"]".into()), p::Machine { id: "m-1".into(), name: "box-a".into() })].into(),
            },
            vec![],
        ),
        ok(29, Answer::Whoami { by: ann(), server: "wsp-hub".into(), admin: Some(true) }, vec![]),
        ok(
            30,
            Answer::Info(older_info()),
            vec![],
        ),
        // wsp-983: `msg.leg`'s answer, and `msg.list`'s (`messages`) with the record's fields.
        ok(31, Answer::Message(an_agent_message(Leg::Answered)), vec![414, 415]),
        ok(32, Answer::Message(HubMessage { by: Some(ann()), leg: Leg::Shown, ..a_message(None, None) }), vec![416]),
        ok(33, Answer::Messages(vec![an_agent_message(Leg::Queued), an_agent_message(Leg::Withdrawn), an_agent_message(Leg::Expired)]), vec![]),
        // wsp-995's safeguards: block and mute, a report and the reports, an agent's usage,
        // `hub.info` with the new quotas, and a muted message.
        ok(34, Answer::Blocks(MsgBlocks { blocked: vec![UserName("bo".into())], muted: vec![UserName("cy".into()), UserName("di".into())] }), vec![]),
        ok(35, Answer::Blocks(MsgBlocks::default()), vec![]),
        ok(36, Answer::Reported(a_report()), vec![417]),
        ok(37, Answer::Reports(vec![a_report(), Report { id: "hr-2".into(), message: a_message(None, None), ..a_report() }]), vec![]),
        ok(38, Answer::Reports(vec![]), vec![]),
        ok(
            39,
            Answer::Usage(AgentUsage {
                since: At(1_800_057_600_000),
                turns: 12,
                spend_micros: 1_250_000,
                max_agent_turns_day: Some(200),
                max_agent_spend_day: Some(5_000_000),
            }),
            vec![],
        ),
        ok(40, Answer::Usage(AgentUsage { since: At(1_800_057_600_000), turns: 0, spend_micros: 0, max_agent_turns_day: None, max_agent_spend_day: None }), vec![]),
        ok(41, Answer::Info(p::HubInfo { quotas: safeguard_quotas(), ..older_info() }), vec![]),
        ok(42, Answer::Messages(vec![HubMessage { muted: true, ..an_agent_message(Leg::Delivered) }]), vec![]),
        // `hub.stats`: with peers, minutes, refusals, a disk and a sweep, and a hub just started that can tell no disk.
        ok(43, Answer::Stats(a_hub_stats()), vec![]),
        ok(44, Answer::Stats(a_fresh_hub_stats()), vec![]),
        // wsp-1073: a correcting message, as `msg.leg` answers it and beside the one it corrects in `msg.list`.
        ok(45, Answer::Message(a_correcting_message()), vec![]),
        ok(46, Answer::Messages(vec![an_agent_message(Leg::Delivered), a_correcting_message()]), vec![]),
    ]
}

/// `hub.stats` as the contract's example has it, its series cut to three minutes.
fn a_hub_stats() -> p::HubStats {
    p::HubStats {
        now: "2026-11-29T10:15:30Z".into(),
        started_at: "2026-11-27T08:00:00Z".into(),
        connections: p::StatsConnections {
            total: 3,
            max: 256,
            max_per_peer: 16,
            peers: vec![
                p::PeerConnections { principal: "alice".into(), machine: Some("box-a".into()), count: 2 },
                p::PeerConnections { principal: "bob".into(), machine: None, count: 1 },
            ],
        },
        requests: p::StatsRequests {
            last_hour: 1240,
            per_minute: vec![
                p::MinuteCount { at: "2026-11-29T10:13:00Z".into(), count: 12 },
                p::MinuteCount { at: "2026-11-29T10:14:00Z".into(), count: 0 },
                p::MinuteCount { at: "2026-11-29T10:15:00Z".into(), count: 3 },
            ],
        },
        refusals: p::StatsRefusals {
            last_hour: 7,
            by_code: vec![p::CodeCount { code: Code::Forbidden, count: 5 }, p::CodeCount { code: Code::Conflict, count: 2 }],
        },
        database: p::StatsDatabase { bytes: 52_428_800, disk_bytes: Some(40_000_000_000), disk_free_bytes: Some(31_000_000_000) },
        sweep: Some(p::StatsSweep { at: "2026-11-29T10:15:00Z".into(), leases_ended: 0, events_dropped: 12 }),
    }
}

/// `hub.stats` of a hub just started: nothing counted, no sweep yet, no disk it can tell.
fn a_fresh_hub_stats() -> p::HubStats {
    p::HubStats {
        now: "2026-11-29T10:15:30Z".into(),
        started_at: "2026-11-29T10:15:29Z".into(),
        connections: p::StatsConnections { total: 1, max: 512, max_per_peer: 64, peers: vec![] },
        requests: p::StatsRequests { last_hour: 0, per_minute: vec![] },
        refusals: p::StatsRefusals { last_hour: 0, by_code: vec![] },
        database: p::StatsDatabase { bytes: 4096, disk_bytes: None, disk_free_bytes: None },
        sweep: None,
    }
}

/// The `hub.info` frozen before wsp-995, whose quotas say none of the new ones.
fn older_info() -> p::HubInfo {
    p::HubInfo {
        version: "0.1.0".into(),
        protocol: 1,
        server: "wsp-hub".into(),
        quotas: p::HubQuotas {
            max_object_bytes: 1,
            max_objects_per_put: 2,
            max_workspace_bytes: 3,
            max_message_bytes: 4,
            max_queue: 5,
            max_login_tokens: 6,
            max_refs_per_workspace: 7,
            max_id_advance: 8,
            max_per_sender_hour: None,
            max_per_sender_day: None,
            max_queue_share: None,
            max_agent_turns_day: None,
            max_agent_spend_day: None,
        },
        event_days: 90,
        lease_secs: 600,
        sweep_secs: 30,
        max_connections: 256,
        max_connections_per_peer: 16,
        login: Some(p::HubLogin { method: "github".into(), token_days: 30 }),
        usage: vec![p::WorkspaceUsage { workspace: ws(), bytes: 1024, refs: 3 }],
    }
}

/// [`older_info`]'s quotas with every quota wsp-995 added said.
fn safeguard_quotas() -> p::HubQuotas {
    p::HubQuotas {
        max_per_sender_hour: Some(20),
        max_per_sender_day: Some(100),
        max_queue_share: Some(10),
        max_agent_turns_day: Some(200),
        max_agent_spend_day: Some(5_000_000),
        ..older_info().quotas
    }
}

/// A report of a message to `agent:ann`, kept with its envelope.
fn a_report() -> Report {
    Report {
        id: "hr-1".into(),
        reporter: UserName("ann".into()),
        why: "keeps asking after I said no".into(),
        at: At(1_800_000_900_000),
        message: HubMessage { to: "agent:ann".into(), user: "ann".into(), from_user: "bo".into(), by: Some(Principal::Person("bo".into())), ..an_agent_message(Leg::Withdrawn) },
    }
}

#[test]
fn every_answer_is_todays_bytes() {
    table(&answers(), ANSWERS, answer_ordinal, ok_name);
}

/// wsp-1073: `corrects` round-trips on `msg.send` and on the message record,
/// and is left out when absent, so a send or a message that says none is the
/// bytes it was and one written before it reads as correcting nothing.
#[test]
fn corrects_is_carried_and_left_out_when_absent() {
    let send = a_correction();
    let line = serde_json::to_string(&send).unwrap();
    assert!(line.contains(r#""corrects":"hm-1""#), "{line}");
    assert_eq!(serde_json::from_str::<MsgSend>(&line).unwrap(), send);
    let plain = MsgSend { corrects: None, ..send };
    let line = serde_json::to_string(&plain).unwrap();
    assert!(!line.contains("corrects"), "{line}");
    assert_eq!(serde_json::from_str::<MsgSend>(&line).unwrap(), plain);

    let msg = a_correcting_message();
    let line = serde_json::to_string(&msg).unwrap();
    assert!(line.contains(r#""corrects":"hm-1""#), "{line}");
    assert_eq!(serde_json::from_str::<HubMessage>(&line).unwrap(), msg);
    let plain = HubMessage { corrects: None, ..msg };
    let line = serde_json::to_string(&plain).unwrap();
    assert!(!line.contains("corrects"), "{line}");
    assert_eq!(serde_json::from_str::<HubMessage>(&line).unwrap(), plain);
}

// ---------------------------------------------------------------- codes

const CODES: usize = 17;

fn code_ordinal(c: Code) -> (usize, &'static str) {
    match c {
        Code::Stale => (0, "stale"),
        Code::TooOld => (1, "too_old"),
        Code::Conflict => (2, "conflict"),
        Code::Held => (3, "held"),
        Code::NotFound => (4, "not_found"),
        Code::Illegal => (5, "illegal"),
        Code::Forbidden => (6, "forbidden"),
        Code::Invalid => (7, "invalid"),
        Code::Malformed => (8, "malformed"),
        Code::Unauthorised => (9, "unauthorised"),
        Code::Protocol => (10, "protocol"),
        Code::Unsupported => (11, "unsupported"),
        Code::Backend => (12, "backend"),
        Code::Fenced => (13, "fenced"),
        Code::TooLarge => (14, "too_large"),
        Code::Unknown => (15, "unknown"),
        Code::RateLimited => (16, "rate_limited"),
    }
}

fn code_of(f: &Frame) -> Code {
    match f {
        Frame::Reply(Reply { outcome: Outcome::Err(e), .. }) => e.code,
        Frame::Refused(r) => r.code,
        f => panic!("no code: {f:?}"),
    }
}

fn code_name(v: &Value) -> String {
    s(if v["type"] == "refused" { &v["code"] } else { &v["err"]["code"] })
}

/// One error of every code, as the hub sends them: the contract's eight with
/// the refusal whole and without, and the codes a hello or a login is
/// refused with also as `refused`.
fn errors() -> Vec<Frame> {
    let lease = LeaseName("row:wsp-071".into());
    vec![
        err(1, Code::Stale, Some(Refusal::Stale { lease: lease.clone(), current: Token(4) })),
        err(2, Code::TooOld, Some(Refusal::TooOld { oldest: EventId(100) })),
        err(3, Code::Conflict, Some(Refusal::Conflict { current: Rev("r9".into()) })),
        err(4, Code::Held, Some(Refusal::Held { lease: lease.clone(), holder: Principal::Person("bo".into()) })),
        err(5, Code::NotFound, Some(Refusal::NotFound { subject: Subject::Lease(lease) })),
        // A `get` that serves nothing: not_found with no refusal.
        err(6, Code::NotFound, None),
        err(
            7,
            Code::Illegal,
            Some(Refusal::Illegal {
                subject: Subject::User(UserName("bo".into())),
                state: "revoked".into(),
                verb: "hub.token.issue".into(),
            }),
        ),
        err(8, Code::Forbidden, Some(Refusal::Forbidden { by: ann() })),
        // A message verb's forbidden carries none.
        err(9, Code::Forbidden, None),
        err(10, Code::Invalid, Some(Refusal::Invalid { reason: "no key".into() })),
        err(11, Code::Invalid, None),
        err(12, Code::Malformed, None),
        Frame::Refused(Refused { code: Code::Malformed, text: "the first frame must be hello".into() }),
        err(13, Code::Unauthorised, None),
        Frame::Refused(Refused { code: Code::Unauthorised, text: String::new() }),
        err(14, Code::Protocol, None),
        Frame::Refused(Refused { code: Code::Protocol, text: "this server speaks protocol 1, not 2".into() }),
        err(15, Code::Unsupported, None),
        Frame::Refused(Refused { code: Code::Unsupported, text: "this hub has no login".into() }),
        err(16, Code::Backend, None),
        Frame::Refused(Refused { code: Code::Backend, text: "8 logins are running".into() }),
        err(17, Code::Fenced, None),
        err(18, Code::TooLarge, None),
        err(19, Code::Unknown, None),
        Frame::Refused(Refused { code: Code::Forbidden, text: "ann is not on this hub's list".into() }),
        // wsp-995: a send past each per-sender limit, and one past a limit this build does not know.
        rate_limited(20, 1_740, Limit::PerSenderHour, 20),
        rate_limited(21, 43_200, Limit::PerSenderDay, 100),
        rate_limited(22, 0, Limit::QueueShare, 10),
        rate_limited(23, 60, Limit::Unknown, 3),
    ]
}

fn rate_limited(id: u64, retry_after: u64, limit: Limit, max: u64) -> Frame {
    Frame::Reply(Reply {
        id: ReqId(id),
        outcome: Outcome::Err(Failure {
            code: Code::RateLimited,
            text: format!("past {max} to bo; try again in {retry_after}s"),
            refusal: None,
            rate_limited: Some(RateLimited { retry_after, limit, max }),
        }),
        events: vec![],
    })
}

#[test]
fn every_error_code_is_todays_bytes() {
    table(&errors(), CODES, |f| code_ordinal(code_of(f)), code_name);
}

/// The first eight codes are spelled as the contract's refusal codes.
#[test]
fn the_contract_codes_are_its_refusals_codes() {
    for f in errors() {
        let Frame::Reply(Reply { outcome: Outcome::Err(Failure { code, refusal: Some(r), .. }), .. }) = &f else {
            continue;
        };
        let tag = serde_json::to_value(r).unwrap()["code"].clone();
        assert_eq!(tag, json!(code_ordinal(*code).1), "{f:?}");
        assert_eq!(serde_json::from_value::<Code>(tag).unwrap(), *code);
    }
}

// ---------------------------------------------------------------- feed

const FEEDS: usize = 6;

fn feed_ordinal(f: &Frame) -> (usize, &'static str) {
    let Frame::Feed(feed) = f else { panic!("not a feed frame: {f:?}") };
    match feed {
        Feed::State { .. } => (0, "state"),
        Feed::Event(_) => (1, "event"),
        Feed::Beat { .. } => (2, "beat"),
        Feed::Part { .. } => (3, "part"),
        Feed::Resync { .. } => (4, "resync"),
        Feed::Gone { .. } => (5, "gone"),
    }
}

fn feeds() -> Vec<Frame> {
    let mut out = vec![
        Frame::Feed(Feed::State { state: a_state(), at: EventId(411) }),
        Frame::Feed(Feed::Beat { beat: EventId(412), at: At(1_763_400_010_000) }),
        Frame::Feed(Feed::Part { part: a_state(), at: EventId(411) }),
        Frame::Feed(Feed::Resync { state: a_state(), at: EventId(413) }),
        Frame::Feed(Feed::Gone { subject: Subject::Row(row()), at: EventId(414) }),
    ];
    out.extend(events().into_iter().map(|e| Frame::Feed(Feed::Event(e))));
    // wsp-983: a message moved to another leg, in the feed of each end.
    for user in ["ann", "bo"] {
        out.push(Frame::Feed(Feed::Event(Event {
            id: EventId(415),
            at: At(1_763_400_000_415),
            principal: Principal::Person("bo".into()),
            kind: EventKind::MsgLeg,
            subject: Subject::User(UserName(user.into())),
            workspace: Default::default(),
            payload: json!({ "id": "hm-1", "leg": "shown" }),
        })));
    }
    out
}

#[test]
fn every_feed_frame_is_todays_bytes() {
    table(&feeds(), FEEDS, feed_ordinal, |v| {
        let mut keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        keys.retain(|k| *k != "type");
        assert_eq!(keys.len(), 1, "{v}");
        keys[0].clone()
    });
}

// ---------------------------------------------------------------- what a hub does not serve

fn decode(line: &str) -> Frame {
    serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"))
}

fn unknown(line: &str) -> (u64, String, Value) {
    match decode(line) {
        Frame::Request(Request { id, call: Call::Unknown { verb, args }, .. }) => (id.0, verb, args),
        other => panic!("{line} decoded as {other:?}, not an unknown verb"),
    }
}

/// Every read verb and command of today's state core that a hub does not
/// serve decodes here as `Call::Unknown`, keeping its id and its `args`, so
/// the hub can answer it; so does a hub verb whose `args` do not fit.
#[test]
fn the_state_cores_other_verbs_are_unknown_here_and_keep_their_id() {
    let mut n = 0;
    for verb in api::READ_VERBS.iter().chain(api::COMMAND_VERBS).filter(|v| !p::READ_VERBS.contains(v) && !p::COMMAND_VERBS.contains(v)) {
        n += 1;
        let line = format!(r#"{{"type":"request","v":1,"id":{n},"by":"person:ann","verb":"{verb}","args":{{"row":"wsp-1"}}}}"#);
        assert_eq!(unknown(&line), (n, verb.to_string(), json!({ "row": "wsp-1" })), "{verb}");
    }
    // `hub.info` is the hub's alone: not in the state core's reads.
    let shared = |ours: &[&str], theirs: &[&str]| ours.iter().filter(|v| theirs.contains(v)).count();
    assert_eq!(n as usize, api::READ_VERBS.len() - shared(p::READ_VERBS, api::READ_VERBS) + api::COMMAND_VERBS.len() - shared(p::COMMAND_VERBS, api::COMMAND_VERBS));

    // Frames today's wsp-api writes for two of them, whole.
    let rows = api::Frame::Request(api::Request {
        v: 1,
        id: api::ReqId(70),
        key: None,
        by: ann(),
        call: api::Call::Verb(api::Verb::Rows(wsp_store_contract::RowFilter { limit: Some(5), ..Default::default() })),
    });
    let line = serde_json::to_string(&rows).unwrap();
    let (id, verb, args) = unknown(&line);
    assert_eq!((id, verb.as_str()), (70, "rows"));
    assert_eq!(args, serde_json::to_value(&serde_json::from_str::<Value>(&line).unwrap()["args"]).unwrap());
    let add = api::Frame::Request(api::Request {
        v: 1,
        id: api::ReqId(71),
        key: Some(IdempotencyKey("k".into())),
        by: ann(),
        call: api::Call::Command(wsp_store_contract::Command::OrderSend { to: SeatId("cpd-1".into()), text: "go".into(), first: false }),
    });
    assert_eq!(unknown(&serde_json::to_string(&add).unwrap()).1, "order.send");

    // A verb of this crate whose args do not fit: unknown too, its id kept.
    for (line, verb) in [
        (r#"{"type":"request","v":1,"id":80,"by":"person:ann","verb":"events","args":{}}"#, "events"),
        (r#"{"type":"request","v":1,"id":81,"by":"person:ann","verb":"lease.take","args":{"row":"wsp-1"}}"#, "lease.take"),
        (r#"{"type":"request","v":1,"id":82,"by":"person:ann","verb":"hub.user.add","args":{}}"#, "hub.user.add"),
    ] {
        let (id, got, _) = unknown(line);
        assert_eq!(got, verb);
        assert!(id >= 80);
    }
}

/// An answer only the state core gives is no answer here: a hub never sends
/// one, since it never takes the verb.
#[test]
fn the_state_cores_other_answers_do_not_decode_here() {
    for answer in [api::Answer::Rows(vec![]), api::Answer::Wip { state: State::default(), at: EventId(1), parts: None }, api::Answer::Throttle(json!({}))] {
        let line = serde_json::to_string(&api::Frame::Reply(api::Reply { id: api::ReqId(1), outcome: api::Outcome::Ok(answer), events: vec![] })).unwrap();
        assert!(serde_json::from_str::<Frame>(&line).is_err(), "{line}");
    }
}

// ---------------------------------------------------------------- other peers

/// A verb with no arguments reads `args` left out, `null` or `{}` (with
/// fields a newer peer added), here as today; and it is written `{}`.
#[test]
fn a_verb_without_arguments_decodes_either_way() {
    for args in [r#""#, r#","args":null"#, r#","args":{}"#, r#","args":{"newer":1}"#] {
        for (verb, want) in [("state", Call::Verb(Verb::State(NoArgs {}))), ("whoami", Call::Verb(Verb::Whoami(NoArgs {}))), ("msg.take", Call::Sync(SyncCall::MsgTake(NoArgs {})))] {
            let line = format!(r#"{{"type":"request","v":1,"id":3,"by":"person:ann","verb":"{verb}"{args}}}"#);
            assert_eq!(call_of(&decode(&line)), &want, "{line}");
            // Written `{}`, as `wsp-api` writes a verb with none (`state`, `whoami`; `msg.take` was
            // one of its verbs too, until the hub's verbs left it).
            let written = serde_json::to_string(&decode(&line)).unwrap();
            assert_eq!(written, format!(r#"{{"type":"request","v":1,"id":3,"by":"person:ann","verb":"{verb}","args":{{}}}}"#), "{line}");
            if verb != "msg.take" {
                let today: api::Frame = serde_json::from_str(&line).unwrap();
                assert_eq!(serde_json::to_string(&today).unwrap(), written, "{line}");
            }
        }
    }
    let line = r#"{"type":"request","v":1,"id":3,"by":"person:ann","verb":"subscribe","args":{}}"#;
    assert_eq!(call_of(&decode(line)), &Call::Verb(Verb::Subscribe(Subscribe { from: None })));
}

/// Fields an older peer leaves out, and codes a newer one adds.
#[test]
fn peers_of_other_versions_decode() {
    let welcome = decode(r#"{"type":"welcome","server":"wsp-hub","protocol":1,"head":4}"#);
    assert_eq!(welcome, Frame::Welcome(Welcome { server: "wsp-hub".into(), protocol: 1, head: EventId(4), by: None, machine: None, admin: None }));
    let refused = decode(r#"{"type":"refused","code":"unauthorised"}"#);
    assert_eq!(refused, Frame::Refused(Refused { code: Code::Unauthorised, text: String::new() }));
    let newer = decode(r#"{"type":"refused","code":"quota","text":"x"}"#);
    assert_eq!(code_of(&newer), Code::Unknown);
    let events = decode(r#"{"type":"reply","id":2,"ok":{"events":{"events":[],"head":9}}}"#);
    assert_eq!(events, ok(2, Answer::Events { events: vec![], head: EventId(9), through: EventId(0) }, vec![]));
    let failure = decode(r#"{"type":"reply","id":2,"err":{"code":"fenced"}}"#);
    assert_eq!(failure, Frame::Reply(Reply { id: ReqId(2), outcome: Outcome::Err(Failure::new(Code::Fenced, "")), events: vec![] }));
}

/// A `msg.send` and a message written before wsp-983 (the frozen lines
/// above) read as a tell, delivered when active, at leg `delivered`, sent
/// not as the agent and stamped by nobody the line names; and a send or a
/// message that says none of the new fields is written as those bytes still.
#[test]
fn a_message_from_before_the_record_is_a_delivered_tell() {
    let send = decode(r#"{"type":"request","v":1,"id":28,"by":"person:ann","verb":"msg.send","args":{"to":"primary:bo","from":"person","text":"hi"}}"#);
    let Call::Sync(SyncCall::MsgSend(m)) = call_of(&send) else { panic!("{send:?}") };
    assert!(!m.as_agent);
    assert_eq!((m.kind, m.deliver), (AskKind::Tell, Deliver::WhenActive));
    assert_eq!(m, &MsgSend::tell("primary:bo".into(), "person".into(), None, "hi".into(), None));
    let take = decode(
        r#"{"type":"reply","id":22,"ok":{"messages":[{"id":"hm-1","to":"seat:wsp-071","user":"bo","from_user":"ann","from":"seat:wsp-470","text":"is it landed?","at":1800000000000}]},"events":[]}"#,
    );
    let Frame::Reply(Reply { outcome: Outcome::Ok(Answer::Messages(ms)), .. }) = &take else { panic!("{take:?}") };
    let m = &ms[0];
    assert_eq!((m.kind, m.deliver, m.leg), (AskKind::Tell, Deliver::WhenActive, Leg::Delivered));
    assert_eq!((&m.by, &m.answered_by, &m.why), (&None, &None, &None));
    assert_eq!(m, &a_message(None, None));
}

/// The record's spelling, pinned: `agent:<user>` as an address, `as_agent`,
/// the stamped `by` and `answered_by` in the text form, `kind`, `deliver`,
/// `leg`, `why`; `msg.leg`, `msg.list` with its `box`, `message`, and the
/// `msg.leg` event.
#[test]
fn the_message_record_spelling_is_pinned() {
    let lines = [
        (
            request(1, Call::Sync(msg_requests().remove(0))),
            r#"{"type":"request","v":1,"id":1,"by":"person:ann","verb":"msg.send","args":{"to":"agent:bo","from":"agent","seat":"%7","text":"ship friday?","re":"hm-0","as_agent":true,"kind":"ask","deliver":{"by":1800000600000}}}"#,
        ),
        (
            request(2, Call::Sync(SyncCall::MsgLeg(MsgLeg { id: "hm-1".into(), leg: Leg::Answered, as_agent: false, text: Some("yes".into()) }))),
            r#"{"type":"request","v":1,"id":2,"by":"person:ann","verb":"msg.leg","args":{"id":"hm-1","leg":"answered","text":"yes"}}"#,
        ),
        (
            request(3, Call::Sync(SyncCall::MsgList(MsgList { mailbox: MsgBox::Received, leg: Some(Leg::Queued), after: Some("hm-4".into()) }))),
            r#"{"type":"request","v":1,"id":3,"by":"person:ann","verb":"msg.list","args":{"box":"received","leg":"queued","after":"hm-4"}}"#,
        ),
        (
            ok(2, Answer::Message(an_agent_message(Leg::Answered)), vec![]),
            r#"{"type":"reply","id":2,"ok":{"message":{"id":"hm-1","to":"agent:bo","user":"bo","from_user":"ann","from":"agent","seat":"%7","text":"is it landed?","at":1800000000000,"by":"agent:ann","kind":"ask","deliver":{"by":1800000600000},"leg":"answered","answered_by":"person:bo","why":"needs your yes"}},"events":[]}"#,
        ),
    ];
    for (frame, line) in lines {
        assert_eq!(serde_json::to_string(&frame).unwrap(), line);
        assert_eq!(decode(line), frame);
    }
    let event = serde_json::to_value(EventKind::MsgLeg).unwrap();
    assert_eq!(event, json!("msg.leg"));
    // A sync verb this build does not know still keeps its id.
    let (id, verb, _) = unknown(r#"{"type":"request","v":1,"id":7,"by":"person:ann","verb":"msg.forward","args":{"id":"hm-1"}}"#);
    assert_eq!((id, verb.as_str()), (7, "msg.forward"));
}

/// An older hub's `hub.info` (the frozen line, from before wsp-995) decodes
/// with every new quota absent, which reads as the hub does not say; and an
/// older hub's usage answer and a failure say no cap and no limit.
#[test]
fn an_older_hub_info_says_none_of_the_new_quotas() {
    let line = r#"{"type":"reply","id":30,"ok":{"info":{"version":"0.1.0","protocol":1,"server":"wsp-hub","quotas":{"max_object_bytes":1,"max_objects_per_put":2,"max_workspace_bytes":3,"max_message_bytes":4,"max_queue":5,"max_login_tokens":6,"max_refs_per_workspace":7,"max_id_advance":8},"event_days":90,"lease_secs":600,"sweep_secs":30,"max_connections":256,"max_connections_per_peer":16,"login":{"method":"github","token_days":30},"usage":[{"workspace":"shared:team","bytes":1024,"refs":3}]}},"events":[]}"#;
    let Frame::Reply(Reply { outcome: Outcome::Ok(Answer::Info(info)), .. }) = decode(line) else { panic!("{line}") };
    let q = &info.quotas;
    assert_eq!((q.max_per_sender_hour, q.max_per_sender_day, q.max_queue_share), (None, None, None));
    assert_eq!((q.max_agent_turns_day, q.max_agent_spend_day), (None, None));
    assert_eq!(info, older_info());
    // Written again, it is the same bytes: a quota not said is left out.
    assert_eq!(serde_json::to_string(&decode(line)).unwrap(), line);
    // A hub that says them writes each beside the first eight.
    let v = serde_json::to_value(safeguard_quotas()).unwrap();
    for (k, n) in [("max_per_sender_hour", 20), ("max_per_sender_day", 100), ("max_queue_share", 10), ("max_agent_turns_day", 200), ("max_agent_spend_day", 5_000_000)] {
        assert_eq!(v[k], json!(n), "{k}");
    }
    let usage = decode(r#"{"type":"reply","id":4,"ok":{"usage":{"since":1800057600000,"turns":3,"spend_micros":9}},"events":[]}"#);
    let Frame::Reply(Reply { outcome: Outcome::Ok(Answer::Usage(u)), .. }) = usage else { panic!() };
    assert_eq!((u.max_agent_turns_day, u.max_agent_spend_day), (None, None));
    let blocks = decode(r#"{"type":"reply","id":5,"ok":{"blocks":{}},"events":[]}"#);
    assert_eq!(blocks, ok(5, Answer::Blocks(MsgBlocks::default()), vec![]));
}

/// The safeguards' spelling, pinned: `msg.block`/`msg.mute` with `user` and
/// `on`, `msg.blocks`, `msg.report` with `id` and `why`, `agent.usage` with
/// `turns` and `spend_micros`, `agent.usage.read`, `hub.reports`,
/// `hub.user.messaging` with `suspended` and `until`, `hub.messages.purge`;
/// the answers `blocks`, `reported`, `reports` and `usage`; a message's
/// `muted`; `rate_limited` with `retry_after`, `limit` and `max`; and the
/// event kinds.
#[test]
fn the_safeguard_spelling_is_pinned() {
    let bo = || UserName("bo".into());
    let lines = [
        (request(1, Call::Sync(SyncCall::MsgBlock(MsgPeer { user: bo(), on: true }))), r#"{"type":"request","v":1,"id":1,"by":"person:ann","verb":"msg.block","args":{"user":"bo","on":true}}"#),
        (request(2, Call::Sync(SyncCall::MsgMute(MsgPeer { user: bo(), on: false }))), r#"{"type":"request","v":1,"id":2,"by":"person:ann","verb":"msg.mute","args":{"user":"bo","on":false}}"#),
        (request(3, Call::Sync(SyncCall::MsgBlocks(NoArgs {}))), r#"{"type":"request","v":1,"id":3,"by":"person:ann","verb":"msg.blocks","args":{}}"#),
        (
            request(4, Call::Sync(SyncCall::MsgReport(MsgReport { id: "hm-1".into(), why: "spam".into() }))),
            r#"{"type":"request","v":1,"id":4,"by":"person:ann","verb":"msg.report","args":{"id":"hm-1","why":"spam"}}"#,
        ),
        (
            request(5, Call::Sync(SyncCall::AgentUsage(AgentTurn { turns: 1, spend_micros: 41_250 }))),
            r#"{"type":"request","v":1,"id":5,"by":"person:ann","verb":"agent.usage","args":{"turns":1,"spend_micros":41250}}"#,
        ),
        (request(6, Call::Sync(SyncCall::AgentUsageRead(NoArgs {}))), r#"{"type":"request","v":1,"id":6,"by":"person:ann","verb":"agent.usage.read","args":{}}"#),
        (request(7, Call::Verb(Verb::HubReports(HubReports { after: Some("hr-3".into()) }))), r#"{"type":"request","v":1,"id":7,"by":"person:ann","verb":"hub.reports","args":{"after":"hr-3"}}"#),
        (
            request(8, Call::Command(IdentityCommand::HubUserMessaging { user: bo(), suspended: true, until: Some(At(1_800_086_400_000)) })),
            r#"{"type":"request","v":1,"id":8,"key":"k-8","by":"person:ann","verb":"hub.user.messaging","args":{"user":"bo","suspended":true,"until":1800086400000}}"#,
        ),
        (
            request(9, Call::Command(IdentityCommand::HubUserMessaging { user: bo(), suspended: false, until: None })),
            r#"{"type":"request","v":1,"id":9,"key":"k-9","by":"person:ann","verb":"hub.user.messaging","args":{"user":"bo","suspended":false}}"#,
        ),
        (
            request(10, Call::Command(IdentityCommand::HubMessagesPurge { user: bo() })),
            r#"{"type":"request","v":1,"id":10,"key":"k-10","by":"person:ann","verb":"hub.messages.purge","args":{"user":"bo"}}"#,
        ),
        (
            ok(1, Answer::Blocks(MsgBlocks { blocked: vec![bo()], muted: vec![] }), vec![]),
            r#"{"type":"reply","id":1,"ok":{"blocks":{"blocked":["bo"],"muted":[]}},"events":[]}"#,
        ),
        (
            ok(4, Answer::Reported(Report { message: a_message(None, None), ..a_report() }), vec![417]),
            r#"{"type":"reply","id":4,"ok":{"reported":{"id":"hr-1","reporter":"ann","why":"keeps asking after I said no","at":1800000900000,"message":{"id":"hm-1","to":"seat:wsp-071","user":"bo","from_user":"ann","from":"seat:wsp-470","text":"is it landed?","at":1800000000000}}},"events":[417]}"#,
        ),
        (ok(7, Answer::Reports(vec![]), vec![]), r#"{"type":"reply","id":7,"ok":{"reports":[]},"events":[]}"#),
        (
            ok(5, Answer::Usage(AgentUsage { since: At(1_800_057_600_000), turns: 3, spend_micros: 9, max_agent_turns_day: Some(200), max_agent_spend_day: None }), vec![]),
            r#"{"type":"reply","id":5,"ok":{"usage":{"since":1800057600000,"turns":3,"spend_micros":9,"max_agent_turns_day":200}},"events":[]}"#,
        ),
        (
            ok(2, Answer::Messages(vec![HubMessage { muted: true, ..a_message(None, None) }]), vec![]),
            r#"{"type":"reply","id":2,"ok":{"messages":[{"id":"hm-1","to":"seat:wsp-071","user":"bo","from_user":"ann","from":"seat:wsp-470","text":"is it landed?","at":1800000000000,"muted":true}]},"events":[]}"#,
        ),
        (
            rate_limited(3, 1_740, Limit::PerSenderHour, 20),
            r#"{"type":"reply","id":3,"err":{"code":"rate_limited","text":"past 20 to bo; try again in 1740s","rate_limited":{"retry_after":1740,"limit":"per_sender_hour","max":20}},"events":[]}"#,
        ),
    ];
    for (frame, line) in lines {
        assert_eq!(serde_json::to_string(&frame).unwrap(), line);
        assert_eq!(decode(line), frame);
    }
    for (limit, name) in [(Limit::PerSenderHour, "per_sender_hour"), (Limit::PerSenderDay, "per_sender_day"), (Limit::QueueShare, "queue_share")] {
        assert_eq!(serde_json::to_value(limit).unwrap(), json!(name));
    }
    // A limit a newer hub adds reads as unknown.
    assert_eq!(serde_json::from_value::<Limit>(json!("per_sender_week")).unwrap(), Limit::Unknown);
    for (kind, name) in [(EventKind::MsgReported, "msg.reported"), (EventKind::HubUserMessagingSet, "hub.user.messaging_set"), (EventKind::HubMessagesPurged, "hub.messages.purged")] {
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(name));
    }
}

/// The safeguards' verbs without arguments read `args` left out, `null` or
/// `{}` (with fields a newer peer added), as `msg.take` does, and so does
/// `hub.reports`, whose only field is optional.
#[test]
fn the_safeguard_reads_decode_without_arguments() {
    for args in [r#""#, r#","args":null"#, r#","args":{}"#, r#","args":{"newer":1}"#] {
        for (verb, want) in [("msg.blocks", Call::Sync(SyncCall::MsgBlocks(NoArgs {}))), ("agent.usage.read", Call::Sync(SyncCall::AgentUsageRead(NoArgs {})))] {
            let line = format!(r#"{{"type":"request","v":1,"id":3,"by":"person:ann","verb":"{verb}"{args}}}"#);
            assert_eq!(call_of(&decode(&line)), &want, "{line}");
        }
    }
    for args in [r#""#, r#","args":null"#, r#","args":{}"#, r#","args":{"newer":1}"#] {
        let line = format!(r#"{{"type":"request","v":1,"id":3,"by":"person:ann","verb":"hub.reports"{args}}}"#);
        assert_eq!(call_of(&decode(&line)), &Call::Verb(Verb::HubReports(HubReports::default())), "{line}");
    }
}

/// `hub.stats` is the contract's shape: its example decodes, and is written
/// again key for key; what may be unknown is `null`, never left out; and a
/// hub older than it answers it as any verb it does not know.
#[test]
fn hub_stats_is_the_contracts_shape() {
    let example = json!({
        "now": "2026-11-29T10:15:30Z",
        "started_at": "2026-11-27T08:00:00Z",
        "connections": {
            "total": 3, "max": 256, "max_per_peer": 16,
            "peers": [{ "principal": "alice", "machine": "box-a", "count": 2 }, { "principal": "bob", "machine": null, "count": 1 }]
        },
        "requests": { "last_hour": 1240, "per_minute": [{ "at": "2026-11-29T09:46:00Z", "count": 12 }] },
        "refusals": { "last_hour": 7, "by_code": [{ "code": "forbidden", "count": 5 }, { "code": "conflict", "count": 2 }] },
        "database": { "bytes": 52_428_800u64, "disk_bytes": 40_000_000_000u64, "disk_free_bytes": 31_000_000_000u64 },
        "sweep": { "at": "2026-11-29T10:15:00Z", "leases_ended": 0, "events_dropped": 12 }
    });
    let stats: p::HubStats = serde_json::from_value(example.clone()).unwrap();
    assert_eq!(serde_json::to_value(&stats).unwrap(), example);
    let fresh = serde_json::to_value(a_fresh_hub_stats()).unwrap();
    assert_eq!((fresh["sweep"].clone(), fresh["database"]["disk_bytes"].clone(), fresh["database"]["disk_free_bytes"].clone()), (Value::Null, Value::Null, Value::Null));
    assert_eq!(fresh["refusals"]["by_code"], json!([]));
    let line = r#"{"type":"request","v":1,"id":9,"by":"person:root","verb":"hub.stats","args":{}}"#;
    assert_eq!(call_of(&decode(line)), &Call::Verb(Verb::HubStats(NoArgs {})));
    let older = decode(r#"{"type":"reply","id":9,"err":{"code":"unsupported","text":"hub.stats is no verb this hub serves"}}"#);
    assert_eq!(older, Frame::Reply(Reply { id: ReqId(9), outcome: Outcome::Err(Failure::new(Code::Unsupported, "hub.stats is no verb this hub serves")), events: vec![] }));
}

/// `refs.retire`, its answer and `sync.heads`' `retired`, spelled as the hub
/// repository's own test pins them (its 19317ac), byte for byte.
#[test]
fn the_retire_spelling_is_the_hubs() {
    let retire = request(
        12,
        Call::Sync(SyncCall::Retire(RefRetire {
            workspace: ws(),
            subject: Subject::Row(RowId("inbox-001".into())),
            from: an_id(1),
            successor: Some(Subject::Row(RowId("pp-007".into()))),
        })),
    );
    assert_eq!(
        serde_json::to_string(&retire).unwrap(),
        format!(
            r#"{{"type":"request","v":1,"id":12,"by":"person:ann","verb":"refs.retire","args":{{"workspace":"shared:team","subject":{{"row":"inbox-001"}},"from":"{}","successor":{{"row":"pp-007"}}}}}}"#,
            an_id(1)
        )
    );
    let gone = ok(12, Answer::Retired { subject: Subject::Row(RowId("inbox-001".into())), successor: None }, vec![413]);
    assert_eq!(serde_json::to_string(&gone).unwrap(), r#"{"type":"reply","id":12,"ok":{"retired":{"subject":{"row":"inbox-001"}}},"events":[413]}"#);
    let mut heads = Refs::new(ws());
    heads.retired.insert(Subject::Row(RowId("inbox-001".into())), Some(Subject::Row(RowId("pp-007".into()))));
    assert_eq!(
        serde_json::to_string(&ok(13, Answer::Heads(heads), vec![])).unwrap(),
        r#"{"type":"reply","id":13,"ok":{"heads":{"workspace":"shared:team","heads":[],"retired":[{"subject":{"row":"inbox-001"},"successor":{"row":"pp-007"}}]}},"events":[]}"#
    );
}

/// The machine a hello names and the welcome names back (the hub's
/// `b5e529a`): additive fields, absent when there is none, so every frame
/// above is the frozen bytes still. The lines are the hub repository's own
/// test's, byte for byte, so the two ends agree on them.
#[test]
fn the_machine_is_an_additive_field_of_hello_and_welcome() {
    let m = p::Machine { id: "m-7f3a".into(), name: "ann-laptop".into() };
    let hello = |machine| Frame::Hello(Hello { token: ApiToken("t".into()), by: ann(), client: "wsp 0.1.0".into(), protocol: p::PROTOCOL, machine });
    let line = r#"{"type":"hello","token":"t","by":"person:ann","client":"wsp 0.1.0","protocol":1,"machine":{"id":"m-7f3a","name":"ann-laptop"}}"#;
    assert_eq!(serde_json::to_string(&hello(Some(m.clone()))).unwrap(), line);
    assert_eq!(decode(line), hello(Some(m.clone())));
    assert_eq!(serde_json::to_string(&hello(None)).unwrap(), r#"{"type":"hello","token":"t","by":"person:ann","client":"wsp 0.1.0","protocol":1}"#);

    let welcome = |machine| Frame::Welcome(Welcome { server: "wsp-hub".into(), protocol: p::PROTOCOL, head: EventId(4), by: Some(ann()), machine, admin: None });
    let line = r#"{"type":"welcome","server":"wsp-hub","protocol":1,"head":4,"by":"person:ann","machine":{"id":"m-7f3a","name":"ann-laptop"}}"#;
    assert_eq!(serde_json::to_string(&welcome(Some(m.clone()))).unwrap(), line);
    assert_eq!(decode(line), welcome(Some(m)));

    // A machine with no name is named by its id.
    match decode(r#"{"type":"hello","token":"t","by":"person:ann","client":"c","protocol":1,"machine":{"id":"m-7f3a"}}"#) {
        Frame::Hello(Hello { machine: Some(m), .. }) => assert_eq!((m.name.as_str(), m.label()), ("", "m-7f3a")),
        other => panic!("{other:?}"),
    }
    assert_eq!(p::MAX_MACHINE, 256);
}

/// Whether the welcomed user is a hub admin: an additive field of the
/// welcome, `true` or `false` from a hub that says, absent from one older
/// than it (and in every frame above), which reads as not said. The lines
/// are the hub repository's own test's, byte for byte.
#[test]
fn admin_is_an_additive_field_of_welcome() {
    let welcome = |admin| Frame::Welcome(Welcome { server: "wsp-hub".into(), protocol: p::PROTOCOL, head: EventId(4), by: Some(ann()), machine: None, admin });
    for (admin, line) in [
        (Some(true), r#"{"type":"welcome","server":"wsp-hub","protocol":1,"head":4,"by":"person:ann","admin":true}"#),
        (Some(false), r#"{"type":"welcome","server":"wsp-hub","protocol":1,"head":4,"by":"person:ann","admin":false}"#),
    ] {
        assert_eq!(serde_json::to_string(&welcome(admin)).unwrap(), line);
        assert_eq!(decode(line), welcome(admin));
    }
    let older = r#"{"type":"welcome","server":"wsp-hub","protocol":1,"head":4,"by":"person:ann"}"#;
    assert_eq!(serde_json::to_string(&welcome(None)).unwrap(), older);
    assert_eq!(decode(older), welcome(None), "an older hub's welcome: not said");
    let both = r#"{"type":"welcome","server":"wsp-hub","protocol":1,"head":4,"by":"person:ann","machine":{"id":"m-7f3a","name":"ann-laptop"},"admin":false}"#;
    match decode(both) {
        Frame::Welcome(w) => assert_eq!((w.machine.map(|m| m.id), w.admin), (Some("m-7f3a".to_string()), Some(false))),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_token_is_not_printed() {
    assert_eq!(format!("{:?}", ApiToken("s3cret".into())), "ApiToken(..)");
    let done = format!("{:?}", LoginDone { user: "ann".into(), token: ApiToken("s3cret".into()) });
    assert!(!done.contains("s3cret") && done.contains("ann"), "{done}");
}

// ---------------------------------------------------------------- principal

#[test]
fn every_principal_kind_is_todays_text_form() {
    let every = [
        (Principal::Person("ann".into()), "person:ann"),
        (Principal::Seat(SeatId("cpd-3698".into())), "seat:cpd-3698"),
        (Principal::Manager(MachineName("box".into())), "manager:box"),
        (Principal::Executor(MachineName("box".into())), "executor:box"),
        (Principal::Wsp("wsp-hub".into()), "wsp:wsp-hub"),
        (Principal::Person("a:b".into()), "person:a:b"),
        (Principal::Agent(wsp_store_contract::UserName("ann".into())), "agent:ann"),
    ];
    for (who, text) in &every {
        assert_eq!(p::principal::text(who), *text);
        assert_eq!(api::principal::text(who), *text);
        assert_eq!(&p::principal::parse(text).unwrap(), who);
    }
    for kind in p::principal::KINDS {
        assert!(every.iter().any(|(_, t)| t.starts_with(&format!("{kind}:"))), "{kind}");
    }
    assert_eq!(p::principal::KINDS, api::principal::KINDS);
    for bad in ["", "ann", "person:", "robot:x", ":ann"] {
        assert!(p::principal::parse(bad).is_err(), "{bad}");
        assert!(api::principal::parse(bad).is_err(), "{bad}: today's refuses it too");
    }
}

// ---------------------------------------------------------------- spelling

/// The wire spelling, pinned: a rename in the types is a protocol change.
#[test]
fn wire_spelling_is_pinned() {
    let take = request(9, Call::Sync(SyncCall::LeaseTake(LeaseTake { workspace: ws(), row: row() })));
    assert_eq!(
        serde_json::to_string(&take).unwrap(),
        r#"{"type":"request","v":1,"id":9,"by":"person:ann","verb":"lease.take","args":{"workspace":"shared:team","row":"wsp-071"}}"#
    );
    let add = request(10, Call::Command(IdentityCommand::HubUserAdd { name: UserName("bo".into()), admin: false }));
    assert_eq!(
        serde_json::to_string(&add).unwrap(),
        r#"{"type":"request","v":1,"id":10,"key":"k-10","by":"person:ann","verb":"hub.user.add","args":{"name":"bo","admin":false}}"#
    );
    let lease = ok(9, Answer::Lease { token: Token(4), expires: At(5) }, vec![]);
    assert_eq!(serde_json::to_string(&lease).unwrap(), r#"{"type":"reply","id":9,"ok":{"lease":{"token":4,"expires":5}},"events":[]}"#);
    let stale = ok(9, Answer::Move(Move::Stale { head: None }), vec![]);
    assert_eq!(serde_json::to_string(&stale).unwrap(), r#"{"type":"reply","id":9,"ok":{"move":{"stale":{"head":null}}},"events":[]}"#);
    let put = request(11, Call::Sync(SyncCall::Put { objects: vec![odd_blob()] }));
    let v = serde_json::to_value(&put).unwrap();
    assert_eq!(v["args"]["objects"][0]["bytes"], json!("AP8HgA=="));
    assert_eq!(v["args"]["objects"][0]["id"], json!(format!("sha256:{}", an_id(9).hex())));
    let done = Frame::LoginDone(LoginDone { user: "ann".into(), token: ApiToken("t".into()) });
    assert_eq!(serde_json::to_string(&done).unwrap(), r#"{"type":"login_done","user":"ann","token":"t"}"#);
    let mut keys: BTreeMap<&str, ()> = BTreeMap::new();
    for f in frames() {
        keys.insert(frame_ordinal(&f).1, ());
    }
    assert_eq!(keys.len(), FRAMES);
}

/// The constants a spoke and a hub both read are today's.
#[test]
fn the_constants_are_todays() {
    assert_eq!(p::PROTOCOL, api::PROTOCOL);
    assert_eq!(p::MAX_LINE, api::MAX_LINE);
    assert_eq!(p::MAX_EVENTS, api::MAX_EVENTS);
    assert_eq!(p::MAX_EVENTS_BYTES, api::MAX_EVENTS_BYTES);
    // The hub's own constants, held to the values `wsp-api` had for them.
    assert_eq!(p::MAX_IDS, 1000);
    // This repo's `wsp-api` has no `MAX_PAST` (the hub repo's copy added it with
    // the check that refuses a higher `past`): held to the hub repo's value.
    assert_eq!(p::MAX_PAST, 1_000_000_000);
    assert_eq!(p::FENCE_TOKEN, "token");
    // This repo's `wsp-api` has no login: `LOGIN_GITHUB` is held to its spelling.
    assert_eq!(p::LOGIN_GITHUB, "github");
    assert_eq!((p::BEAT_SECS, p::MISSED_BEATS), (api::BEAT_SECS, api::MISSED_BEATS));
    let every: Vec<u8> = (0..=255).collect();
    // RFC 4648's standard alphabet, padded: what `wsp-api`'s encoder wrote (and Python's `base64.b64encode`).
    assert_eq!(p::sync::base64::encode(&every), "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygpKissLS4vMDEyMzQ1Njc4OTo7PD0+P0BBQkNERUZHSElKS0xNTk9QUVJTVFVWV1hZWltcXV5fYGFiY2RlZmdoaWprbG1ub3BxcnN0dXZ3eHl6e3x9fn+AgYKDhIWGh4iJiouMjY6PkJGSk5SVlpeYmZqbnJ2en6ChoqOkpaanqKmqq6ytrq+wsbKztLW2t7i5uru8vb6/wMHCw8TFxsfIycrLzM3Oz9DR0tPU1dbX2Nna29zd3t/g4eLj5OXm5+jp6uvs7e7v8PHy8/T19vf4+fr7/P3+/w==");
}

