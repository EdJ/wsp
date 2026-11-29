//! The agent's rule (wsp-647): what `agent:<user>` may do and read under its
//! mandate. One table of every command the contract has, each allowed or
//! refused with its exact `why`, under the empty mandate and under a full one;
//! a second table of every read case.

use std::collections::{BTreeMap, BTreeSet};
use wsp_machines::mandate::{self, line, may_do, may_read, Line, OutsideMandate, Record};
use wsp_store_contract::*;

fn user(n: &str) -> UserName {
    UserName(n.into())
}

fn ed() -> UserName {
    user("ed")
}

fn agent_ed() -> Principal {
    Principal::Agent(ed())
}

/// A mandate with every field set: both topics, kinds to agree to, urgent
/// senders, quiet hours, and answering while active.
fn full() -> AgentMandate {
    AgentMandate {
        user: ed(),
        rev: Rev("7".into()),
        may_share: MayShare { topics: BTreeSet::from([ShareTopic::Availability, ShareTopic::WorkingOn]) },
        may_agree: BTreeSet::from([ProposalKind("information".into()), ProposalKind("schedule".into())]),
        urgent: Urgent {
            from: BTreeSet::from([Sender::User(user("bo"))]),
            kinds: BTreeSet::from([AskKind::Ask, AskKind::Tell]),
            per_hour: 3,
        },
        quiet: Quiet {
            hours: vec![QuietHours { from: 1320, to: 420, zone: "Europe/Copenhagen".into() }],
            until: Some(At(9_000)),
        },
        answer_while_active: true,
    }
}

fn mandates() -> [(&'static str, AgentMandate); 2] {
    [("empty", AgentMandate::empty(ed())), ("full", full())]
}

fn row() -> RowId {
    RowId("wsp-1".into())
}

fn fence(lease: &str) -> Fence {
    Fence { lease: LeaseName(lease.into()), token: Token(1) }
}

fn ask(id: &str) -> AskId {
    AskId(id.into())
}

fn order() -> OrderId {
    OrderId("cpd-1-o1".into())
}

/// Ed's wsp knows `m-mine`, sent by his agent, and `m-eds`, sent by Ed.
fn sender_of(id: &AskId) -> Option<Principal> {
    match id.0.as_str() {
        "m-mine" => Some(agent_ed()),
        "m-eds" => Some(Principal::Person("ed".into())),
        _ => None,
    }
}

const COMMANDS: usize = 40;

/// Each command's place in the table below. Exhaustive, so a verb the
/// contract gains does not compile here until the table has a line for it.
fn index(c: &Command) -> usize {
    match c {
        Command::RowAdd { .. } => 0,
        Command::RowEdit { .. } => 1,
        Command::RowClaim { .. } => 2,
        Command::RowReview { .. } => 3,
        Command::RowBlock { .. } => 4,
        Command::RowPark { .. } => 5,
        Command::RowLand { .. } => 6,
        Command::ListGo { .. } => 7,
        Command::ListHold { .. } => 8,
        Command::ListRelease { .. } => 9,
        Command::SeatSpawn { .. } => 10,
        Command::SeatEnd { .. } => 11,
        Command::SeatDespawn { .. } => 12,
        Command::OrderSend { .. } => 13,
        Command::OrderCancel { .. } => 14,
        Command::AskRaise { .. } => 15,
        Command::AskAnswer { .. } => 16,
        Command::AskAck { .. } => 17,
        Command::MachineSet { .. } => 18,
        Command::Mirror { .. } => 19,
        Command::OrderDeliver { .. } => 20,
        Command::OrderDelivered { .. } => 21,
        Command::OrderAcked { .. } => 22,
        Command::OrderRefused { .. } => 23,
        Command::OrderDone { .. } => 24,
        Command::HubUserAdd { .. } => 25,
        Command::HubUserRevoke { .. } => 26,
        Command::HubTokenIssue { .. } => 27,
        Command::HubTokenRevoke { .. } => 28,
        Command::HubWorkspaceAdd { .. } => 29,
        Command::HubMemberSet { .. } => 30,
        Command::HubUserAdmin { .. } => 31,
        Command::AskQueue { .. } => 32,
        Command::AskShown { .. } => 33,
        Command::AskWithdraw { .. } => 34,
        Command::AskExpire { .. } => 35,
        Command::MandateSet { .. } => 36,
        Command::ShareMark { .. } => 37,
        Command::KnowledgeRepoSet { .. } => 38,
        Command::KnowledgeMoved { .. } => 39,
    }
}

/// The refusal of a verb with no line.
fn no_line(verb: &str) -> String {
    format!(
        "an agent may raise, answer, queue and withdraw its asks, and {verb} has no line in the mandate's rule: \
         it stays its person's"
    )
}

const PERSONS: &str = "that stays its person's";

/// Every command of the contract, and what the rule says to `agent:ed`: `None`
/// is allowed, `Some(why)` refused with exactly that `why`.
fn table() -> Vec<(Command, Option<String>)> {
    let named = |what: &str| Some(format!("an agent may not {what}: {PERSONS}"));
    let hub = named("change the hub's users, tokens, workspaces or members");
    let list = named("drive a list");
    let ws = || SharedName("acme".into());
    vec![
        (
            Command::RowAdd { project: ProjectId("wsp".into()), title: "t".into(), fields: BTreeMap::new() },
            named("add a row"),
        ),
        (Command::RowEdit { row: row(), title: Some("t".into()), fields: BTreeMap::new() }, named("edit a row")),
        (
            Command::RowClaim { row: row(), seat: SeatId("cpd-1".into()), fence: fence("claim:wsp-1") },
            named("claim a row"),
        ),
        (
            Command::RowReview { row: row(), commit: "abc".into(), fence: fence("claim:wsp-1") },
            named("put a row up for review"),
        ),
        (Command::RowBlock { row: row(), block: Block::Off }, Some(no_line("row.block"))),
        (Command::RowPark { row: row() }, Some(no_line("row.park"))),
        (
            Command::RowLand {
                row: row(),
                verdict: Verdict::Holds { commit: "abc".into() },
                fence: fence("verify:wsp-1"),
            },
            named("land a row"),
        ),
        (Command::ListGo { list: ListId("pa2".into()) }, list.clone()),
        (Command::ListHold { list: ListId("pa2".into()), group: None, reason: "r".into() }, list.clone()),
        (Command::ListRelease { list: ListId("pa2".into()), group: 1, to: ReleaseTo::Running }, list),
        (
            Command::SeatSpawn { row: None, attempt: 0, machine: None, kind: "agent".into(), model: None },
            named("start a seat"),
        ),
        (Command::SeatEnd { seat: SeatId("cpd-1".into()), fence: None }, Some(no_line("seat.end"))),
        (Command::SeatDespawn { seat: SeatId("cpd-1".into()), lost: false }, Some(no_line("seat.despawn"))),
        (
            Command::OrderSend { to: SeatId("cpd-1".into()), text: "go".into(), first: false },
            Some(no_line("order.send")),
        ),
        (Command::OrderCancel { order: order() }, Some(no_line("order.cancel"))),
        (
            Command::AskRaise {
                kind: AskKind::Tell,
                to: Some(Principal::Agent(user("bo"))),
                about: None,
                text: "hi".into(),
                deliver: Deliver::Urgent,
                re: None,
            },
            None,
        ),
        (Command::AskAnswer { ask: ask("m-bos"), text: "yes".into() }, None),
        (Command::AskAck { ask: ask("m-bos") }, Some(no_line("ask.ack"))),
        (
            Command::MachineSet { name: MachineName("box".into()), transport: None, facts: BTreeMap::new() },
            Some(no_line("machine.set")),
        ),
        (Command::Mirror { put: vec![], gone: vec![] }, Some(no_line("mirror"))),
        (Command::OrderDeliver { order: order(), fence: fence("deliver:cpd-1") }, Some(no_line("order.deliver"))),
        (Command::OrderDelivered { order: order() }, Some(no_line("order.delivered"))),
        (Command::OrderAcked { order: order(), turn_began: At(1) }, Some(no_line("order.acked"))),
        (Command::OrderRefused { order: order(), why: "busy".into(), counts: false }, Some(no_line("order.refused"))),
        (Command::OrderDone { order: order() }, Some(no_line("order.done"))),
        (Command::HubUserAdd { name: user("bo"), admin: false }, hub.clone()),
        (Command::HubUserRevoke { name: user("bo") }, hub.clone()),
        (Command::HubTokenIssue { id: TokenId("t-1".into()), user: ed(), hash: "00".into() }, hub.clone()),
        (Command::HubTokenRevoke { id: TokenId("t-1".into()) }, hub.clone()),
        (Command::HubWorkspaceAdd { name: ws() }, hub.clone()),
        (Command::HubMemberSet { workspace: ws(), user: ed(), member: true }, hub.clone()),
        (Command::HubUserAdmin { name: ed(), admin: true }, hub),
        (Command::AskQueue { ask: ask("m-bos") }, None),
        (Command::AskShown { ask: ask("m-bos") }, Some(no_line("ask.shown"))),
        (Command::AskWithdraw { ask: ask("m-mine") }, None),
        (Command::AskExpire { ask: ask("m-bos") }, Some(no_line("ask.expire"))),
        (
            Command::MandateSet { mandate: full(), seen: Rev("7".into()) },
            Some("an agent may not set its mandate: only its person does".into()),
        ),
        (
            Command::ShareMark { subject: Subject::Row(row()), on: true },
            Some("an agent may not mark a record shareable: only its person does".into()),
        ),
        (
            Command::KnowledgeRepoSet {
                scope: KnowledgeScope::Workspace(WorkspaceId::Shared(ws())),
                root: "/k".into(),
            },
            Some(no_line("knowledge.repo.set")),
        ),
        (
            Command::KnowledgeMoved { scope: KnowledgeScope::Org, head: "abc".into() },
            Some(no_line("knowledge.moved")),
        ),
    ]
}

#[test]
fn every_command_is_allowed_or_refused_by_name_under_the_empty_and_a_full_mandate() {
    let table = table();
    let mut seen = [false; COMMANDS];
    for (cmd, _) in &table {
        let i = index(cmd);
        assert!(!seen[i], "{cmd:?} is in the table twice");
        seen[i] = true;
    }
    assert!(seen.iter().all(|s| *s), "the table misses a command: {seen:?}");

    for (label, m) in mandates() {
        for (cmd, want) in &table {
            let got = may_do(&ed(), &m, sender_of, cmd).map_err(|o| o.why);
            let want = match want {
                None => Ok(()),
                Some(why) => Err(why.clone()),
            };
            assert_eq!(got, want, "under the {label} mandate: {cmd:?}");
        }
    }
}

#[test]
fn an_agent_withdraws_only_its_own_messages() {
    for (label, m) in mandates() {
        let withdraw = |id: &str| may_do(&ed(), &m, sender_of, &Command::AskWithdraw { ask: ask(id) });
        assert_eq!(withdraw("m-mine"), Ok(()), "{label}");
        assert_eq!(
            withdraw("m-eds").unwrap_err().why,
            "an agent may withdraw only a message it sent: m-eds is from person:ed",
            "{label}"
        );
        assert_eq!(
            withdraw("m-gone").unwrap_err().why,
            "an agent may withdraw only a message it sent: this wsp has no message m-gone from agent:ed",
            "{label}"
        );
    }
}

#[test]
fn a_verb_with_no_line_is_refused() {
    // A verb the contract may gain later (pa3's filing, pa4's vote) has no line
    // until the row that builds it adds one.
    for verb in ["note.file", "proposal.answer", "ask.file", "row.something"] {
        assert_eq!(line(verb), None, "{verb}");
    }
    // The families' lines cover their verbs; another family's do not leak.
    assert!(matches!(line("list.anything"), Some(Line::Refused(_))));
    assert!(matches!(line("hub.workspace.rules"), Some(Line::Refused(_))));
    assert_eq!(line("ask.raise"), Some(Line::Allowed));
    assert_eq!(line("ask.withdraw"), Some(Line::OwnMessage));
    // Every line names a verb or a family, and is listed once.
    let keys: BTreeSet<&str> = mandate::LINES.iter().map(|(k, _)| *k).collect();
    assert_eq!(keys.len(), mandate::LINES.len());
    // And the contract's own verbs with no line are refused (above): order.send's why.
    let refused = may_do(
        &ed(),
        &full(),
        sender_of,
        &Command::OrderSend { to: SeatId("cpd-1".into()), text: "go".into(), first: false },
    );
    assert_eq!(refused, Err(OutsideMandate { why: no_line("order.send") }));
}

#[test]
fn another_persons_agent_is_refused_everything() {
    let bo = user("bo");
    let why = "agent:bo is not ed's agent, and this is ed's mandate";
    for (label, m) in mandates() {
        for (cmd, _) in table() {
            assert_eq!(may_do(&bo, &m, sender_of, &cmd).unwrap_err().why, why, "{label}: {cmd:?}");
        }
        assert_eq!(may_read(&bo, &m, &Record::Mandate).unwrap_err().why, why, "{label}");
    }
}

#[test]
fn the_refusal_is_the_contracts_outside_mandate() {
    let o = OutsideMandate { why: "w".into() };
    assert_eq!(Refusal::from(o.clone()), Refusal::OutsideMandate { why: "w".into() });
    assert_eq!(o.to_string(), "outside the mandate: w");
}

fn shared(name: &str, member: bool) -> Record {
    Record::Shared { workspace: SharedName(name.into()), subject: Subject::Row(RowId("wsp-2".into())), member }
}

fn msg(id: &str, from: Principal, to: Option<Principal>, marked: bool) -> Record {
    Record::Ask { id: ask(id), from, to, marked }
}

fn private_row(marked: bool) -> Record {
    Record::Private { subject: Subject::Row(row()), marked }
}

const PRIVATE_ROW: &str = "row wsp-1 is private to ed and not marked shareable";

/// Each read case, and what the rule says under the empty and the full
/// mandate: `None` readable, `Some(why)` refused with exactly that `why`.
#[allow(clippy::type_complexity)]
fn reads() -> Vec<(&'static str, Record, Option<&'static str>, Option<&'static str>)> {
    let ed_p = || Principal::Person("ed".into());
    let bo_a = || Principal::Agent(user("bo"));
    vec![
        ("a shared workspace ed is a member of", shared("acme", true), None, None),
        (
            "a shared workspace ed is not a member of",
            shared("other", false),
            Some("row wsp-2 is in shared:other, and ed is not a member of it"),
            Some("row wsp-2 is in shared:other, and ed is not a member of it"),
        ),
        ("its inbox: a message to the agent", msg("m-1", bo_a(), Some(agent_ed()), false), None, None),
        ("its queue: a message it queued for ed", msg("m-2", bo_a(), Some(agent_ed()), false), None, None),
        ("a message it sent", msg("m-3", agent_ed(), Some(bo_a()), false), None, None),
        ("its note", msg("n-1", agent_ed(), None, false), None, None),
        (
            "ed's own note",
            msg("n-2", ed_p(), None, false),
            Some("ask n-2 is private to ed and not marked shareable"),
            Some("ask n-2 is private to ed and not marked shareable"),
        ),
        (
            "a message to ed himself",
            msg("m-4", bo_a(), Some(ed_p()), false),
            Some("ask m-4 is private to ed and not marked shareable"),
            Some("ask m-4 is private to ed and not marked shareable"),
        ),
        ("ed's note with a share mark", msg("n-3", ed_p(), None, true), None, None),
        ("the mandate", Record::Mandate, None, None),
        ("a private row with a share mark", private_row(true), None, None),
        ("a private row with no mark", private_row(false), Some(PRIVATE_ROW), Some(PRIVATE_ROW)),
        (
            "a private seat",
            Record::Private { subject: Subject::Seat(SeatId("cpd-1".into())), marked: false },
            Some("seat cpd-1 is private to ed and not marked shareable"),
            Some("seat cpd-1 is private to ed and not marked shareable"),
        ),
        (
            "the topic availability",
            Record::Topic(ShareTopic::Availability),
            Some("the topic availability is not turned on in ed's mandate"),
            None,
        ),
        (
            "the topic working_on",
            Record::Topic(ShareTopic::WorkingOn),
            Some("the topic working_on is not turned on in ed's mandate"),
            None,
        ),
        (
            "a topic this build does not know",
            Record::Topic(ShareTopic::Unknown),
            Some("the topic unknown is not turned on in ed's mandate"),
            Some("the topic unknown is not turned on in ed's mandate"),
        ),
    ]
}

#[test]
fn every_read_case_is_readable_or_refused_by_name() {
    for (case, record, empty, full_) in reads() {
        for (label, m, want) in [("empty", AgentMandate::empty(ed()), empty), ("full", full(), full_)] {
            let got = may_read(&ed(), &m, &record).map_err(|o| o.why);
            assert_eq!(got, want.map_or(Ok(()), |w| Err(w.to_string())), "{case}, under the {label} mandate");
        }
    }
}

#[test]
fn an_unknown_topic_listed_in_a_mandate_still_shares_nothing() {
    let mut m = AgentMandate::empty(ed());
    m.may_share.topics.insert(ShareTopic::Unknown);
    assert!(may_read(&ed(), &m, &Record::Topic(ShareTopic::Unknown)).is_err());
}
