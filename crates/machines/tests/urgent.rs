//! wsp-650: which urgent messages a mandate lets interrupt its person, and the
//! per-sender limit's edge against a clock.

use std::collections::BTreeSet;
use wsp_machines::mandate::{urgent_allowed, UrgentDecision, URGENT_WINDOW_MS};
use wsp_store_contract::*;

fn user(n: &str) -> UserName {
    UserName(n.into())
}

/// Ed's mandate: Bo by user, `agent:al` by principal, asks only, 2 an hour.
fn eds() -> AgentMandate {
    let mut m = AgentMandate::empty(user("ed"));
    m.urgent = Urgent {
        from: BTreeSet::from([Sender::User(user("bo")), Sender::Principal(Principal::Agent(user("al")))]),
        kinds: BTreeSet::from([AskKind::Ask]),
        per_hour: 2,
    };
    m
}

const NOT_LISTED: &str = "not on Ed's urgent list";
const OVER: &str = "over Ed's limit for you this hour";

fn down(why: &str) -> UrgentDecision {
    UrgentDecision::Downgraded { why: why.into() }
}

const NOW: At = At(10 * URGENT_WINDOW_MS);

#[test]
fn a_sender_listed_by_user_is_allowed_as_their_person_and_as_their_agent() {
    let m = eds();
    assert_eq!(urgent_allowed(&m, &Principal::Person("bo".into()), AskKind::Ask, &[], NOW), UrgentDecision::Allowed);
    assert_eq!(urgent_allowed(&m, &Principal::Agent(user("bo")), AskKind::Ask, &[], NOW), UrgentDecision::Allowed);
    // A seat of Bo's is neither of them.
    assert_eq!(urgent_allowed(&m, &Principal::Seat(SeatId("cpd-1@bo".into())), AskKind::Ask, &[], NOW), down(NOT_LISTED));
}

#[test]
fn a_sender_listed_by_principal_is_allowed_as_that_principal_only() {
    let m = eds();
    assert_eq!(urgent_allowed(&m, &Principal::Agent(user("al")), AskKind::Ask, &[], NOW), UrgentDecision::Allowed);
    assert_eq!(urgent_allowed(&m, &Principal::Person("al".into()), AskKind::Ask, &[], NOW), down(NOT_LISTED));
}

#[test]
fn an_unlisted_sender_and_an_unlisted_kind_are_downgraded_with_the_same_line() {
    let m = eds();
    assert_eq!(urgent_allowed(&m, &Principal::Person("zed".into()), AskKind::Ask, &[], NOW), down(NOT_LISTED));
    assert_eq!(urgent_allowed(&m, &Principal::Person("bo".into()), AskKind::Tell, &[], NOW), down(NOT_LISTED));
}

#[test]
fn the_empty_mandate_downgrades_every_urgent_message() {
    let m = AgentMandate::empty(user("ed"));
    for p in [Principal::Person("bo".into()), Principal::Agent(user("al")), Principal::Person("ed".into())] {
        assert_eq!(urgent_allowed(&m, &p, AskKind::Ask, &[], NOW), down(NOT_LISTED));
    }
}

#[test]
fn the_limit_counts_the_hour_before_now_and_one_an_hour_old_has_left_it() {
    let m = eds();
    let bo = Principal::Person("bo".into());
    let ago = |ms: u64| At(NOW.0 - ms);
    // One in the hour: under the limit of 2.
    assert_eq!(urgent_allowed(&m, &bo, AskKind::Ask, &[ago(1_000)], NOW), UrgentDecision::Allowed);
    // Two in the hour, the older a millisecond inside it: at the limit.
    assert_eq!(urgent_allowed(&m, &bo, AskKind::Ask, &[ago(URGENT_WINDOW_MS - 1), ago(1_000)], NOW), down(OVER));
    // The older exactly an hour ago: it has left the hour.
    assert_eq!(urgent_allowed(&m, &bo, AskKind::Ask, &[ago(URGENT_WINDOW_MS), ago(1_000)], NOW), UrgentDecision::Allowed);
    // A clock a millisecond on moves the edge with it.
    let later = At(NOW.0 + 1);
    assert_eq!(urgent_allowed(&m, &bo, AskKind::Ask, &[ago(URGENT_WINDOW_MS - 1), ago(1_000)], later), UrgentDecision::Allowed);
    // per_hour 0 is none: a listed sender is over it at once.
    let mut none = eds();
    none.urgent.per_hour = 0;
    assert_eq!(urgent_allowed(&none, &bo, AskKind::Ask, &[], NOW), down(OVER));
}
