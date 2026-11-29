//! wsp-879: the hub's inbox reaches the person's agent seat, once, and
//! survives a reseat (docs/personal-agents.md, "Phase 1 on the hub").
//!
//! One real `wsp-hub` (`wsp_spoke::testhub`: `WSP_HUB_BIN` or `WSP_HUB_IMAGE`;
//! with neither the test is skipped, and `WSP_HUB_REQUIRED=1` makes that a
//! failure; `wsp check` runs a step with every `WSP_*` variable unset, so the
//! row's check line names the hub itself) and two users' spokes in this
//! process. Jesper sends to `agent:ed`; Ed's sync worker takes Ed's messages
//! and hands each through `cmd_message::receive`, as the daemon does. The
//! agent seat is fake: its pane is alive where this test says so (an installed
//! `Seats`), and what is typed into it is kept by the hand, under the order's
//! key, which is the hub's id.
//!
//! The hub's wire types are the spoke's alone (tests/layering.rs), so this
//! file reaches them only through `wsp_spoke::hub_sync`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use wsp_engine::address::Book;
use wsp_engine::place::State;
use wsp_engine::store::Store;
use wsp_spoke::hub_sync::{hub_tell, Worker};
use wsp_spoke::testhub::{Setup, TestHub};
use wsp_store::agent_seat;
use wsp_store_contract::{AskKind, Deliver, Leg, Principal, SeatId};

/// The panes the fake backend has an agent in.
static ALIVE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The backend: a pane in [`ALIVE`] is idle at its prompt, any other is gone.
struct Panes;

impl wsp_engine::cycle::Seats for Panes {
    fn state(&self, seat: &str) -> Option<State> {
        Some(match ALIVE.lock().unwrap().iter().any(|p| p == seat) {
            true => State::Idle,
            false => State::Gone,
        })
    }
}

static PANES: Panes = Panes;

fn alive(panes: &[&str]) {
    *ALIVE.lock().unwrap() = panes.iter().map(|p| p.to_string()).collect();
}

/// What the agent seat was typed: the seat, the dressed text, from whom, the key.
type Typed = RefCell<Vec<(String, String, Principal, String)>>;

/// The orders machine's hand, faked: one order per key, as `deliver:<seat>`
/// keeps one; what it was given is kept in `typed`.
fn hand_into(typed: &Typed) -> impl Fn(&SeatId, &str, &Principal, &str) -> Result<String, String> + '_ {
    move |seat, text, from, key| {
        typed.borrow_mut().push((seat.0.clone(), text.to_string(), from.clone(), key.to_string()));
        Ok(format!("o-{}", typed.borrow().len()))
    }
}

/// A spoke's store under `dir`, with `pane` as its primary.
fn spoke(dir: &Path, pane: &str) -> Store {
    let store = Store::at(dir.join("wsp"), dir.join("state"));
    store.ensure_dirs().unwrap();
    wsp_engine::cmd_message::tests_govern(&store, "primary", pane);
    store
}

/// What the hub says of the messages `user` sent, by id: the leg each is at
/// and the agent's line on why.
fn sent_box(w: &World, user: &str) -> BTreeMap<String, (Leg, Option<String>)> {
    let mut client = w.hub.client(&w.tokens[user]);
    let boxes = wsp_spoke::hub_sync::list_boxes(&w.stores[user], &mut client).expect("msg.list");
    // Sent first, then received.
    boxes.into_iter().next().expect("the sent box").1.into_iter().map(|m| (m.id.clone(), (m.leg, m.why.clone()))).collect()
}

struct World {
    hub: TestHub,
    tokens: BTreeMap<String, String>,
    stores: BTreeMap<&'static str, Store>,
    homes: BTreeMap<&'static str, PathBuf>,
    dir: PathBuf,
}

impl World {
    fn new(name: &str, env: &wsp_engine::util::Isolated) -> Option<World> {
        let hub = TestHub::start(Setup::default())?;
        let tokens = hub.seed_members(&["mp"], &["ed", "jesper"]);
        let dir = env.home().parent().unwrap().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        let (mut stores, mut homes) = (BTreeMap::new(), BTreeMap::new());
        for (user, pane) in [("ed", "cpd-e1"), ("jesper", "cpd-j1")] {
            stores.insert(user, spoke(&dir.join(user), pane));
            let home = dir.join(user).join("home");
            hub.login(&home, user, &tokens[user]);
            homes.insert(user, home);
        }
        Some(World { hub, tokens, stores, homes, dir })
    }

    /// Jesper's tell to `to`, through the hub: the hub's id.
    fn tell(&self, to: &str, text: &str) -> String {
        let book = Book { login: Some("jesper".into()), ..Book::read(&self.stores["jesper"]) };
        let sent = hub_tell(&self.stores["jesper"], &self.homes["jesper"], &book, to, text, None, "primary:jesper", None);
        let (id, user, routed) = sent.expect("another user's agent: through the hub").expect("the hub takes it");
        assert_eq!((user.as_str(), routed.as_str()), ("ed", "agent:ed"));
        id
    }

    /// Jesper's ask to Ed's agent, handed over as `deliver` says: the hub's id.
    fn ask(&self, text: &str, deliver: Deliver) -> String {
        let mut out = wsp_engine::addon::Outgoing::tell("agent:ed".into(), "primary:jesper".into(), None, text.into(), None);
        out.kind = AskKind::Ask;
        out.deliver = deliver;
        let send = wsp_spoke::hub_sync::msg_send(out);
        let (id, user) = self.hub.client(&self.tokens["jesper"]).msg_send(send).expect("the hub takes it");
        assert_eq!(user, "ed");
        id
    }

    fn ed(&self) -> &Store {
        &self.stores["ed"]
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_tell_to_agent_ed_is_typed_into_eds_agent_seat_once_with_its_sender_even_after_a_lost_ack() {
    let env = wsp_engine::util::isolated("pa-delivery-once");
    wsp_engine::cycle::install_tests::install(&PANES);
    let _addon = wsp_engine::addon::scoped(Arc::new(wsp_spoke::spoke::Spoke::new()));
    let Some(w) = World::new("pa-delivery-once", &env) else { return };
    agent_seat::seat(w.ed(), "cpd-a1");
    alive(&["cpd-a1", "cpd-e1"]);

    let first = w.tell("agent:ed", "lunch on thursday?");
    let typed: Typed = RefCell::new(Vec::new());
    let mut worker = Worker::new(w.homes["ed"].clone());
    assert_eq!(worker.take_messages(w.ed(), &hand_into(&typed)).unwrap(), 1);
    {
        let typed = typed.borrow();
        assert_eq!(typed.len(), 1, "{typed:?}");
        let (seat, text, from, key) = &typed[0];
        assert_eq!(seat, "cpd-a1", "Ed's agent seat, not his primary");
        assert_eq!(*from, Principal::Person("jesper".into()), "from Jesper, as the hub stamped it");
        assert!(text.contains("jesper") && text.contains("lunch on thursday?"), "the sender and the words: {text}");
        assert_eq!(*key, format!("hub:{first}"), "the order's key is the hub's id");
    }
    assert_eq!(worker.take_messages(w.ed(), &hand_into(&typed)).unwrap(), 0, "a second turn types nothing");

    // A lost ack: the message is told here and never acknowledged, so the hub
    // hands it over again, and it is acknowledged and not typed a second time.
    let second = w.tell("agent:ed", "and bring the plans");
    let mail = w.hub.client(&w.tokens["ed"]).msg_take().expect("msg.take");
    assert_eq!(mail.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![second.clone()]);
    let incoming = wsp_spoke::hub_sync::incoming(&mail[0]);
    assert!(wsp_engine::cmd_message::receive(w.ed(), &incoming, &hand_into(&typed)).unwrap(), "told once");
    assert_eq!(typed.borrow().len(), 2);
    assert_eq!(worker.take_messages(w.ed(), &hand_into(&typed)).unwrap(), 0, "taken again: not told again");
    assert_eq!(typed.borrow().len(), 2, "nothing typed twice: {:?}", typed.borrow());
    assert!(w.hub.client(&w.tokens["ed"]).msg_take().unwrap().is_empty(), "and acknowledged this time");
    assert_eq!(typed.borrow()[1].3, format!("hub:{second}"));
}

#[test]
fn a_tell_raised_while_ed_has_no_agent_seat_is_typed_once_the_seat_is_reseated() {
    let env = wsp_engine::util::isolated("pa-delivery-reseat");
    wsp_engine::cycle::install_tests::install(&PANES);
    let _addon = wsp_engine::addon::scoped(Arc::new(wsp_spoke::spoke::Spoke::new()));
    let Some(w) = World::new("pa-delivery-reseat", &env) else { return };
    alive(&["cpd-e1"]);
    let typed: Typed = RefCell::new(Vec::new());
    let mut worker = Worker::new(w.homes["ed"].clone());

    // No agent seat at all: refused here, kept queued on the hub.
    let first = w.tell("agent:ed", "first");
    assert_eq!(worker.take_messages(w.ed(), &hand_into(&typed)).unwrap(), 0);
    // A seat recorded whose agent has ended: refused the same way.
    agent_seat::seat(w.ed(), "cpd-a1");
    let second = w.tell("@ed", "second");
    assert_eq!(worker.take_messages(w.ed(), &hand_into(&typed)).unwrap(), 0);
    assert!(typed.borrow().is_empty(), "nothing typed into an ended seat or the primary: {:?}", typed.borrow());
    assert!(wsp_engine::cmd_message::received(w.ed(), &first).is_none(), "not told here");

    // The keep-alive reseats it: everything still queued, oldest first.
    agent_seat::seat(w.ed(), "cpd-a2");
    alive(&["cpd-e1", "cpd-a2"]);
    assert_eq!(worker.take_messages(w.ed(), &hand_into(&typed)).unwrap(), 2);
    let keys: Vec<(String, String)> = typed.borrow().iter().map(|t| (t.0.clone(), t.3.clone())).collect();
    assert_eq!(keys, vec![("cpd-a2".into(), format!("hub:{first}")), ("cpd-a2".into(), format!("hub:{second}"))]);
    assert_eq!(worker.take_messages(w.ed(), &hand_into(&typed)).unwrap(), 0, "once");
}

#[test]
fn an_unanswered_ask_is_queued_for_ed_on_the_hub_at_the_bound_and_an_agent_only_one_never_is() {
    let env = wsp_engine::util::isolated("pa-delivery-bound");
    wsp_engine::cycle::install_tests::install(&PANES);
    let _addon = wsp_engine::addon::scoped(Arc::new(wsp_spoke::spoke::Spoke::new()));
    let Some(w) = World::new("pa-delivery-bound", &env) else { return };
    // Ed's wsp is the one this process speaks for: its login, its agent.
    std::env::set_var("WSP_HUB_HOME", &w.homes["ed"]);
    agent_seat::update_setting(w.ed(), |s| {
        s.enabled = true;
        s.ask_after = Some(600);
    })
    .unwrap();
    agent_seat::seat(w.ed(), "cpd-a1");
    alive(&["cpd-a1", "cpd-e1"]);

    let ask = w.ask("can we move the review to friday?", Deliver::WhenActive);
    let filed = w.ask("for your notes: the venue changed", Deliver::AgentOnly);
    let tell = w.tell("agent:ed", "fyi");
    let typed: Typed = RefCell::new(Vec::new());
    assert_eq!(Worker::new(w.homes["ed"].clone()).take_messages(w.ed(), &hand_into(&typed)).unwrap(), 3);
    let at = |id: &str| wsp_engine::cmd_message::received(w.ed(), id).and_then(|r| r["at"].as_i64()).expect("told here");
    let latest = [&ask, &filed, &tell].iter().map(|id| at(id)).max().unwrap();

    // Short of the bound nothing moves.
    assert!(wsp_engine::repair::queue_unanswered_asks(w.ed(), at(&ask) + 599).is_empty());
    assert!(sent_box(&w, "jesper").values().all(|(leg, _)| *leg == Leg::Delivered));

    // At the bound the ask is queued for Ed, by Ed's own login; the
    // agent-only ask and the tell are left in the agent's inbox.
    assert_eq!(wsp_engine::repair::queue_unanswered_asks(w.ed(), latest + 600), vec![ask.clone()]);
    let on_hub = sent_box(&w, "jesper");
    assert_eq!(on_hub[&ask].0, Leg::Queued, "{:?}", on_hub[&ask]);
    assert!(on_hub[&ask].1.as_deref().is_some_and(|w| w.contains("600s")), "{:?}", on_hub[&ask].1);
    assert_eq!(on_hub[&filed].0, Leg::Delivered, "agent_only is never queued for the person");
    assert_eq!(on_hub[&tell].0, Leg::Delivered, "a tell is not an ask");
    let here = wsp_engine::cmd_message::received(w.ed(), &ask).unwrap();
    assert_eq!(here["leg"], "queued", "the record here follows: {here}");

    // A later pass moves nothing again.
    assert!(wsp_engine::repair::queue_unanswered_asks(w.ed(), latest + 6000).is_empty());
    std::env::remove_var("WSP_HUB_HOME");
}
