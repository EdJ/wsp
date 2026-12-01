//! wsp-990: two personal agents answering each other cannot loop, and an
//! agent at its daily cap queues for its person instead of answering.
//!
//! Two users' spokes in this process, Jesper's and Ed's, each with its agent
//! seat recorded and alive (an installed `Seats`). The hub between them is a
//! fake add-on: it routes a send to the other spoke through
//! `cmd_message::receive`, as the sync worker does, moves legs, writes each
//! leg onto the other end's record as the feed would, and counts each user's
//! agent usage for the day with the caps the test gives it. The spoke's side
//! of `agent.usage` is wsp-996's, and the count across one person's two
//! machines is proved in wsp-881's gate, so no real hub is needed here and
//! the test never skips.
//!
//! Each agent is set to always reply: whatever is typed into its seat, it
//! answers with `cmd_message::agent_turn`, the guarded reply `wsp reply` runs
//! in the agent seat, and its keep-alive then reports the turn
//! (`SharedWork::agent_usage`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use wsp_engine::addon::{AgentUsage, Incoming, Outgoing, SharedWork};
use wsp_engine::cmd_message::{self, HubFacts, Turned, HOP_LIMIT};
use wsp_engine::place::State;
use wsp_engine::store::Store;
use wsp_store::agent_seat;
use wsp_store_contract::{Leg, Principal, SeatId, UserName};

/// Each user's agent seat.
const PANES: &[(&str, &str)] = &[("ed", "cpd-ae"), ("jesper", "cpd-aj")];

/// What one agent turn is said to cost.
const TURN_SPEND: u64 = 40_000;

/// The backend: both agent seats are idle at their prompts.
struct Alive;

impl wsp_engine::cycle::Seats for Alive {
    fn state(&self, seat: &str) -> Option<State> {
        Some(match PANES.iter().any(|(_, p)| *p == seat) {
            true => State::Idle,
            false => State::Gone,
        })
    }
}

static ALIVE: Alive = Alive;

fn pane_of(user: &str) -> &'static str {
    PANES.iter().find(|(u, _)| *u == user).map(|(_, p)| *p).expect("a user with a seat")
}

/// A spoke's store under `dir`.
fn spoke(dir: &Path) -> Store {
    let store = Store::at(dir.join("wsp"), dir.join("state"));
    store.ensure_dirs().unwrap();
    store
}

/// The hub, faked, between the spokes under `dir/<user>`.
struct Hub {
    dir: PathBuf,
    caps: (Option<u64>, Option<u64>),
    next: Mutex<u32>,
    messages: Mutex<BTreeMap<String, Incoming>>,
    /// Typed into an agent seat and not yet taken a turn on: (user, id).
    typed: Mutex<Vec<(String, String)>>,
    /// Each user's agent turns and spend today.
    usage: Mutex<BTreeMap<String, (u64, u64)>>,
}

impl Hub {
    fn new(dir: PathBuf, caps: (Option<u64>, Option<u64>)) -> Hub {
        Hub { dir, caps, next: Mutex::new(0), messages: Mutex::default(), typed: Mutex::default(), usage: Mutex::default() }
    }

    fn store(&self, user: &str) -> Store {
        spoke(&self.dir.join(user))
    }

    /// The user a spoke's store is: its directory's name.
    fn user_of(&self, store: &Store) -> String {
        let dir = store.state.parent().expect("under the user's dir");
        dir.file_name().unwrap().to_string_lossy().into_owned()
    }

    fn other(&self, user: &str) -> String {
        PANES.iter().map(|(u, _)| u.to_string()).find(|u| u != user).unwrap()
    }

    fn take_typed(&self) -> Option<(String, String)> {
        let mut typed = self.typed.lock().unwrap();
        (!typed.is_empty()).then(|| typed.remove(0))
    }
}

impl SharedWork for Hub {
    fn active(&self, _: &Store) -> bool {
        true
    }

    fn send(&self, store: &Store, msg: Outgoing) -> Result<(String, String), String> {
        let from = self.user_of(store);
        let Some(to_user) = msg.to.strip_prefix("agent:").map(str::to_string) else {
            return Err(format!("the fake hub routes agent: addresses only, not {}", msg.to));
        };
        let id = {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            format!("h-{n}")
        };
        let m = Incoming {
            id: id.clone(),
            to: msg.to.clone(),
            user: to_user.clone(),
            from_user: from.clone(),
            from: msg.from.clone(),
            seat: msg.seat.clone(),
            text: msg.text.clone(),
            re: msg.re.clone(),
            by: Some(match msg.as_agent {
                true => Principal::Agent(UserName(from.clone())),
                false => Principal::Person(from.clone()),
            }),
            kind: msg.kind,
            deliver: msg.deliver,
            leg: Leg::Delivered,
            answered_by: None,
            why: None,
            corrects: msg.corrects.clone(),
        };
        self.messages.lock().unwrap().insert(id.clone(), m.clone());
        // The receiving spoke takes it at once, as its sync worker would.
        let hand = |seat: &SeatId, _: &str, _: &Principal, key: &str| -> Result<String, String> {
            assert_eq!(seat.0, pane_of(&to_user), "typed into the agent seat");
            self.typed.lock().unwrap().push((to_user.clone(), id.clone()));
            Ok(format!("o-{key}"))
        };
        cmd_message::receive(&self.store(&to_user), &m, &hand)?;
        Ok((id, to_user))
    }

    fn leg(&self, store: &Store, id: &str, leg: Leg, text: Option<&str>) -> Result<Incoming, String> {
        let who = self.user_of(store);
        let m = {
            let mut all = self.messages.lock().unwrap();
            let m = all.get_mut(id).ok_or_else(|| format!("no message {id}"))?;
            m.leg = leg;
            match leg {
                Leg::Queued => m.why = text.map(str::to_string),
                Leg::Answered => m.answered_by = Some(Principal::Agent(UserName(who.clone()))),
                _ => {}
            }
            m.clone()
        };
        // The move reaches the other end's record through its feed.
        cmd_message::note_leg(&self.store(&self.other(&who)), &m).map_err(|e| e.to_string())?;
        Ok(m)
    }

    fn agent_usage(&self, store: &Store, turns: u64, spend_micros: u64) -> Result<AgentUsage, String> {
        let mut all = self.usage.lock().unwrap();
        let u = all.entry(self.user_of(store)).or_default();
        u.0 += turns;
        u.1 += spend_micros;
        Ok(AgentUsage { since: 0, turns: u.0, spend_micros: u.1, max_turns: self.caps.0, max_spend: self.caps.1 })
    }
}

/// Both spokes, each with its agent seat recorded, and the fake hub scoped on
/// this thread.
fn world(name: &str, caps: (Option<u64>, Option<u64>)) -> (wsp_engine::util::Isolated, Arc<Hub>, wsp_engine::addon::Scoped) {
    let env = wsp_engine::util::isolated(name);
    wsp_engine::cycle::install_tests::install(&ALIVE);
    let dir = env.home().parent().unwrap().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    let hub = Arc::new(Hub::new(dir, caps));
    for (user, pane) in PANES {
        agent_seat::seat(&hub.store(user), pane);
    }
    let scoped = wsp_engine::addon::scoped(hub.clone());
    (env, hub, scoped)
}

/// `from`, as the person, tells `agent:<to>`: the hub's id.
fn person_tells(hub: &Hub, from: &str, to: &str, text: &str) -> String {
    let store = hub.store(from);
    let msg = Outgoing::tell(format!("agent:{to}"), format!("primary:{from}"), None, text.into(), None);
    let (id, user) = hub.send(&store, msg.clone()).expect("the hub takes it");
    cmd_message::note_sent(&store, &id, &user, &msg).unwrap();
    id
}

/// Every agent always replies to what is typed into its seat, and its
/// keep-alive reports the turn: each turn, in order, as (user, id, what it did).
fn always_reply(hub: &Hub) -> Vec<(String, String, Turned)> {
    let mut turns = Vec::new();
    while let Some((user, id)) = hub.take_typed() {
        assert!(turns.len() < 4 * HOP_LIMIT, "the agents are still answering each other after {} turns: {turns:?}", turns.len());
        let store = hub.store(&user);
        let rec = cmd_message::received(&store, &id).expect("a record of what was typed");
        let did = cmd_message::agent_turn(&store, &id, &rec, "sounds good, and you?", &format!("agent:{user}"), Some(pane_of(&user).into()))
            .unwrap_or_else(|e| panic!("{user}'s agent on {id}: {e}"));
        hub.agent_usage(&store, 1, TURN_SPEND).unwrap();
        turns.push((user, id, did));
    }
    turns
}

/// The messages queued for `user` on their own wsp, with the agent's line why.
fn queued_for(hub: &Hub, user: &str) -> Vec<(String, String)> {
    cmd_message::hub_box(&hub.store(user), cmd_message::HubBox::Received)
        .into_iter()
        .filter(|(_, r)| cmd_message::waits_on_reading(r))
        .map(|(id, r)| (id, HubFacts::of(&r).why.unwrap_or_default()))
        .collect()
}

#[test]
fn two_agents_set_to_always_reply_stop_at_the_hop_limit_and_queue_for_both_people() {
    let (_env, hub, _scoped) = world("pa-loop-hops", (None, None));
    let first = person_tells(&hub, "jesper", "ed", "lunch on thursday?");
    let turns = always_reply(&hub);

    // Hops 1 to 4 are sent, alternating; the fifth is refused.
    let said: Vec<(&str, Option<usize>)> = turns
        .iter()
        .map(|(u, _, t)| {
            (
                u.as_str(),
                match t {
                    Turned::Told { hop, .. } => Some(*hop),
                    Turned::Queued { .. } => None,
                    other => panic!("a tell is answered with a tell: {other:?}"),
                },
            )
        })
        .collect();
    assert_eq!(said, vec![("ed", Some(1)), ("jesper", Some(2)), ("ed", Some(3)), ("jesper", Some(4)), ("ed", None)], "{turns:?}");
    assert!(matches!(&turns[3].2, Turned::Told { last: true, .. }), "hop 4 is the last: {turns:?}");
    assert_eq!(hub.messages.lock().unwrap().len(), 1 + HOP_LIMIT, "Jesper's tell and four agent replies, no more");
    assert_eq!(turns[0].1, first);

    // Both people are asked: Ed for the fifth hop his agent may not send, and
    // Jesper for the message his agent answered with the last one.
    let ed = queued_for(&hub, "ed");
    assert_eq!(ed, vec![(turns[4].1.clone(), cmd_message::hops_why(HOP_LIMIT))], "Ed: {ed:?}");
    let jesper = queued_for(&hub, "jesper");
    assert_eq!(jesper, vec![(turns[3].1.clone(), cmd_message::last_hop_why())], "Jesper: {jesper:?}");
    // And the hub says so of each, which each sender reads on its own record.
    for (id, _) in ed.iter().chain(&jesper) {
        assert_eq!(hub.messages.lock().unwrap()[id].leg, Leg::Queued, "{id}");
    }
    let sent_by_jesper = cmd_message::sent(&hub.store("jesper"), &turns[4].1).expect("Jesper's agent sent it");
    assert_eq!(HubFacts::of(&sent_by_jesper).leg, Leg::Queued, "Jesper's side reads that Ed's agent queued it");

    // A person speaking in the thread starts the count again.
    let store = hub.store("ed");
    let msg = Outgoing::tell("agent:jesper".into(), "primary:ed".into(), None, "I'll take it from here: thursday works".into(), Some(turns[4].1.clone()));
    let (id, user) = hub.send(&store, msg.clone()).unwrap();
    cmd_message::note_sent(&store, &id, &user, &msg).unwrap();
    let more = always_reply(&hub);
    assert_eq!(more.len(), 5, "four hops again after the person, then queued: {more:?}");
    assert!(matches!(more[4].2, Turned::Queued { .. }), "{more:?}");
}

#[test]
fn an_agent_at_its_daily_turn_cap_queues_for_its_person_instead_of_answering() {
    let (_env, hub, _scoped) = world("pa-loop-cap", (Some(3), None));
    // Separate threads from Jesper himself, so no hop limit is near.
    let ids: Vec<String> = (1..=5).map(|n| person_tells(&hub, "jesper", "ed", &format!("question {n}"))).collect();
    // Ed's agent answers; Jesper's agent replies once to each, which counts
    // against Jesper's own cap, not Ed's.
    let turns = always_reply(&hub);
    let ed: Vec<&Turned> = turns.iter().filter(|(u, id, _)| u == "ed" && ids.contains(id)).map(|(_, _, t)| t).collect();
    assert_eq!(ed.len(), 5, "{turns:?}");
    assert!(ed[..3].iter().all(|t| matches!(t, Turned::Told { .. })), "three turns under the cap: {ed:?}");
    for t in &ed[3..] {
        let Turned::Queued { why } = t else { panic!("at the cap Ed's agent queues: {ed:?}") };
        assert!(why.contains("daily cap of 3 turns is reached"), "{why}");
    }
    // The two past the cap wait on Ed, and so does every reply Jesper's agent
    // sent after it: nothing Ed's agent was typed past the cap is answered.
    let queued: Vec<String> = queued_for(&hub, "ed").into_iter().map(|(id, _)| id).collect();
    assert!(ids[3..].iter().all(|id| queued.contains(id)), "{queued:?}");
    let refused: Vec<&String> = turns.iter().filter(|(u, _, t)| u == "ed" && matches!(t, Turned::Queued { .. })).map(|(_, id, _)| id).collect();
    assert_eq!(queued.len(), refused.len(), "each refused turn is queued for Ed: {queued:?} {refused:?}");
    let eds = turns.iter().filter(|(u, _, _)| u == "ed").count() as u64;
    let usage = cmd_message::usage_today(&hub.store("ed"));
    assert_eq!((usage.turns, usage.max_turns), (eds, Some(3)), "every turn is counted, the refused ones too");
    assert!(cmd_message::over_cap(&usage).is_some());
    assert!(turns.iter().filter(|(u, _, _)| u == "ed").skip(3).all(|(_, _, t)| matches!(t, Turned::Queued { .. })), "{turns:?}");
}

#[test]
fn an_agent_at_its_daily_spend_cap_queues_for_its_person_instead_of_answering() {
    let (_env, hub, _scoped) = world("pa-loop-spend", (None, Some(2 * TURN_SPEND)));
    let ids: Vec<String> = (1..=3).map(|n| person_tells(&hub, "jesper", "ed", &format!("question {n}"))).collect();
    let turns = always_reply(&hub);
    let last = turns.iter().filter(|(u, id, _)| u == "ed" && ids.contains(id)).last().unwrap();
    let Turned::Queued { why } = &last.2 else { panic!("past the spend cap: {turns:?}") };
    assert!(why.contains("daily spend cap of $0.08"), "{why}");
}
