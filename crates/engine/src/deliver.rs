//! The delivery worker (docs/state-core.md section 7's step 2, wsp-122): a
//! daemon thread, under `WSP_ORDERS=store` alone, that types each queued order
//! into its seat once, through the orders machine.
//!
//! **Woken, not paced.** The tick does not drive it and waits on none of it.
//! It sleeps in `wait_for` on the store's head and makes a pass each time the
//! head moves (an `order.queued`, a seat the fold mirrored `idle`). The wait's
//! bound is only for what no event announces: a stop, a lease run out, and a
//! typed order whose ask went unanswered coming due again.
//!
//! **A pass**, per seat the state holds:
//! - A seat with an order `typed` (a delivery asked and never answered: the
//!   host's wait ran out, or the worker that asked died) has it asked again
//!   under the same id, once `deliver:<seat>` can be taken: at once for an
//!   order this worker never asked (the last holder's lease must run out
//!   first), else [`AGAIN`] after this worker last asked it. The manager
//!   answers an id at most once, so the seat gets it once.
//! - Otherwise its oldest `queued` order, when the mirror reads the seat
//!   `idle` (or `started`, for a `first` order): `take("deliver:<seat>",
//!   wsp:<instance>, 60 s)`, `order.deliver` fenced with the token, the ask
//!   ([`Ask`]: `Place::deliver_order` under the order's id), and the answer.
//!
//! **The answers** ([`Answer::of`]):
//!
//! | the place said | applied |
//! |---|---|
//! | `Acked` (or `Started`) | `order.delivered`, `order.acked` |
//! | `Unconfirmed` (or `NotTaken`: it arrived) | `order.delivered` |
//! | `NoSeat`, `Failed`, `Unsupported`, `Unsubmitted` | `order.refused` (counts) |
//! | `NotReady` (busy) | `order.refused { counts: false }` |
//! | `Unreachable` (the manager did not take the ask, or dropped it) | `order.refused { counts: false }`, the reason as its `why` (wsp-1084) |
//! | `Backend` (the host's "still pending") | nothing: the order stays `typed` |
//!
//! The not-counted refusals put the order back to `queued` with the reason, so
//! a `wsp tell` that is waiting on it ends its wait ([`crate::orders::answered_or_held`])
//! instead of sitting out its 30 s, and the order is asked again at the seat's
//! next idle or [`AGAIN`] on.
//!
//! **A queued order that is never asked** (wsp-1065). The fold's reading of a
//! seat can say `working` for a seat the place reads idle (a turn's end the
//! mirror never heard), and then no pass asks the order and nothing is
//! written: a person's four tells to a verifier sat 77 min that way. So a
//! seat's oldest queued order that has gone [`STALL`] without an ask is said
//! in `cycle.log` with what holds it, and then:
//! - the mirror reads the seat `working`: the place is asked anyway, once per
//!   [`STALL`]. Its own reading decides: it types an idle seat, and answers
//!   busy for a busy one (no attempt).
//! - the mirror reads the seat as none the machine delivers to (absent,
//!   `gone`, `lost`, `ending`, `started` for an order that is not the first,
//!   `requested`, `spawning`) and [`GIVE_UP`] has passed: the order is
//!   cancelled, which every reader of the order takes as a failure
//!   ([`crate::orders::said`]), with the reason in `cycle.log` and as a note
//!   on the row the seat is bound to, so whoever reads that row's item knows
//!   the tell never arrived.
//!
//! Then `release`. **Keys**: `order:<id>:delivered` and `order:<id>:acked`,
//! the keys group 5's fold applies the manager's same answers under, so an
//! answer both hear applies once (the machine also takes a repeat answer as an
//! empty decision). A refusal is `order:<id>:refused:<token>`: an order can be
//! refused more than once (busy, then a counted refusal per attempt), and each
//! is under its own lease's token. `order.deliver` is
//! `order:<id>:deliver:<token>`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wsp_server::SharedStore;
use wsp_store_contract::{
    At, Command, Fence, IdempotencyKey, LeaseName, Order, OrderId, OrderState, Principal, SeatId, SeatState, State, Token,
};

use crate::place::{Delivery, Refusal as Said};
use crate::store::Store;

/// How long a `deliver:<seat>` lease is taken for.
pub const LEASE: Duration = Duration::from_secs(60);

/// How long after this worker asked a typed order and heard nothing it asks
/// again (the host's own wait is 30 s at most).
pub const AGAIN: Duration = Duration::from_secs(30);

/// How long a seat's oldest queued order may go without an ask before the
/// worker says why, and, for a seat the mirror reads `working`, asks anyway.
pub const STALL: Duration = Duration::from_secs(180);

/// How long a queued order for a seat the machine cannot deliver to may wait
/// before it is cancelled with its reason.
pub const GIVE_UP: Duration = Duration::from_secs(900);

/// What `cycle.log` says of an order found still `typed` past its lease
/// (`wsp-1181`), after `deliver: <order> to <seat> `. Not reworded without
/// `docs/measures/s2-fortnight.metrics.json`, which pins `wait-tell-left-typed` to it.
pub const TELL_LEFT_TYPED: &str = "tell left typed past its lease";

/// The longest wait on the head: the stop is heard, and a lease left by a
/// dead holder is taken, within it.
const WAIT: Duration = Duration::from_secs(5);

/// The delivery itself: `Place::deliver_order(seat, order, text)`.
pub type Ask = dyn Fn(&SeatId, &OrderId, &str) -> crate::place::Result<Delivery> + Send + Sync;

/// Said where an order is given up on: the seat, and the words for its row.
pub type Flag = dyn Fn(&SeatId, &str) + Send;

/// What the place's answer comes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Acked,
    Unconfirmed,
    Refused { why: String, counts: bool },
    /// No answer yet: asked again under the same id.
    Pending(String),
}

impl Answer {
    pub fn of(seat: &SeatId, said: crate::place::Result<Delivery>) -> Answer {
        match said {
            Ok(Delivery::Acked | Delivery::Started) => Answer::Acked,
            Ok(Delivery::Unconfirmed) | Err(Said::NotTaken) => Answer::Unconfirmed,
            Err(Said::NotReady(s)) => Answer::Refused { why: format!("{} is {}", seat.0, s.as_str()), counts: false },
            Err(e @ (Said::NoSeat(_) | Said::Failed(_) | Said::Unsupported(_) | Said::Unsubmitted(_))) => {
                Answer::Refused { why: e.to_string(), counts: true }
            }
            // The ask was not taken, or the connection it went on dropped: not
            // an attempt, and the order says why while it waits for another.
            Err(e @ Said::Unreachable(_)) => Answer::Refused { why: e.to_string(), counts: false },
            Err(e @ Said::Backend(_)) => Answer::Pending(e.to_string()),
        }
    }
}

/// The worker's state between passes: who it is, how it asks, and which typed
/// orders it asked when.
pub struct Worker {
    db: SharedStore,
    by: Principal,
    ask: Box<Ask>,
    lease: Duration,
    again: Duration,
    asked: HashMap<OrderId, Instant>,
    /// Seats whose place said busy (`NotReady`), and when: not asked again
    /// until the mirror has read them other than idle since, or [`AGAIN`]
    /// has passed. Without it a busy refusal, an event, wakes the worker to
    /// ask the same busy seat again at once.
    busy: HashMap<SeatId, Instant>,
    log: Box<dyn Fn(&str) + Send>,
    /// Said where a queued order is given up on: the seat, and the words for
    /// whoever reads the row it is bound to.
    flag: Box<Flag>,
    stall: Duration,
    give_up: Duration,
    /// Each seat's oldest queued order not yet asked, and what has been done
    /// for it while it waited.
    waiting: HashMap<OrderId, Waiting>,
}

/// A queued order's wait (see the module doc's "never asked").
struct Waiting {
    since: Instant,
    /// What holds it was said in `cycle.log`.
    said: bool,
    /// The place was asked past the mirror, and when.
    forced: Option<Instant>,
}

/// The `n` of an order id `<seat>-o<n>` (the machine's), for oldest-first;
/// any other id sorts after them by its words.
fn age(id: &OrderId) -> (u64, String) {
    let n = id.0.rsplit_once("-o").and_then(|(_, n)| n.parse().ok()).unwrap_or(u64::MAX);
    (n, id.0.clone())
}

fn now_at() -> At {
    At(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0))
}

impl Worker {
    /// A worker applying as `wsp:<instance>`, asking through `ask`.
    pub fn new(db: SharedStore, instance: &str, ask: Box<Ask>) -> Worker {
        Worker {
            db,
            by: Principal::Wsp(instance.to_string()),
            ask,
            lease: LEASE,
            again: AGAIN,
            asked: HashMap::new(),
            busy: HashMap::new(),
            log: Box::new(|_| {}),
            flag: Box::new(|_, _| {}),
            stall: STALL,
            give_up: GIVE_UP,
            waiting: HashMap::new(),
        }
    }

    /// Where an order given up on is said to whoever reads its seat's row.
    pub fn flagging(mut self, flag: impl Fn(&SeatId, &str) + Send + 'static) -> Worker {
        self.flag = Box::new(flag);
        self
    }

    /// How long a queued order waits unasked before it is said and forced,
    /// and before it is given up on (tests shorten both).
    pub fn stalling(mut self, stall: Duration, give_up: Duration) -> Worker {
        self.stall = stall;
        self.give_up = give_up;
        self
    }

    /// Where a refused write or a failed store is said.
    pub fn logging(mut self, log: impl Fn(&str) + Send + 'static) -> Worker {
        self.log = Box::new(log);
        self
    }

    /// The lease's ttl and the re-ask interval (tests shorten both).
    pub fn timed(mut self, lease: Duration, again: Duration) -> Worker {
        self.lease = lease;
        self.again = again;
        self
    }

    /// The orders a pass would take now, one per seat: the typed order to ask
    /// again, else the oldest queued order of a seat that is ready for it.
    pub fn due(&self, state: &State) -> Vec<Order> {
        let mut by_seat: HashMap<&SeatId, Vec<&Order>> = HashMap::new();
        for o in state.orders.values() {
            by_seat.entry(&o.to).or_default().push(o);
        }
        let mut due = Vec::new();
        for (seat, mut orders) in by_seat {
            orders.sort_by_key(|o| age(&o.id));
            if let Some(typed) = orders.iter().find(|o| o.state == OrderState::Typed) {
                let recent = self.asked.get(&typed.id).is_some_and(|at| at.elapsed() < self.again);
                if !recent {
                    due.push((*typed).clone());
                }
                continue;
            }
            let Some(s) = state.seats.get(seat) else { continue };
            if self.busy.get(seat).is_some_and(|at| at.elapsed() < self.again) {
                continue;
            }
            let ready = |o: &Order| s.state == SeatState::Idle || (o.first && s.state == SeatState::Started);
            if let Some(q) = orders.iter().find(|o| o.state == OrderState::Queued && ready(o)) {
                due.push((*q).clone());
            }
        }
        due.sort_by_key(|o| age(&o.id));
        due
    }

    /// One pass: every due order delivered or asked again. The orders asked.
    pub fn pass(&mut self) -> Vec<OrderId> {
        let state = match self.db.snapshot() {
            Ok((s, _)) => s,
            Err(e) => {
                (self.log)(&format!("deliver: the store did not answer a snapshot: {e:?}"));
                return Vec::new();
            }
        };
        // Forget what is no longer typed, against this pass's own read, and a
        // busy seat the mirror has since read as anything but idle: its next
        // idle is a new one.
        self.asked.retain(|id, _| state.orders.get(id).is_some_and(|o| o.state == OrderState::Typed));
        self.busy.retain(|seat, _| state.seats.get(seat).is_some_and(|s| s.state == SeatState::Idle));
        let mut asked = Vec::new();
        for o in self.due(&state) {
            if self.deliver(&o) {
                asked.push(o.id);
            }
        }
        asked.extend(self.stalled(&state));
        asked
    }

    /// What holds `o`, a seat's oldest queued order, in words.
    fn held_by(&self, state: &State, o: &Order) -> String {
        let seat = &o.to;
        let Some(s) = state.seats.get(seat) else { return format!("the store holds no seat {}", seat.0) };
        if let Some(l) = state.leases.get(&LeaseName::deliver(seat)) {
            return format!("{} holds the delivery lease of {}", match &l.holder {
                Principal::Wsp(w) => format!("wsp:{w}"),
                other => format!("{other:?}"),
            }, seat.0);
        }
        if self.busy.get(seat).is_some_and(|at| at.elapsed() < self.again) {
            return format!("the place read {} busy at the last ask", seat.0);
        }
        format!("the fold reads {} {:?}", seat.0, s.state).to_lowercase()
    }

    /// The seats' oldest queued orders that have gone [`STALL`] without an ask:
    /// said, then asked past the mirror, or given up on (the module doc's
    /// "never asked"). The orders asked.
    fn stalled(&mut self, state: &State) -> Vec<OrderId> {
        let mut oldest: HashMap<&SeatId, &Order> = HashMap::new();
        let mut typed: Vec<&SeatId> = Vec::new();
        for o in state.orders.values() {
            match o.state {
                OrderState::Typed => typed.push(&o.to),
                OrderState::Queued if oldest.get(&o.to).is_none_or(|have| age(&o.id) < age(&have.id)) => {
                    oldest.insert(&o.to, o);
                }
                _ => {}
            }
        }
        let mut oldest: Vec<&Order> = oldest.into_values().filter(|o| !typed.contains(&&o.to)).collect();
        oldest.sort_by_key(|o| age(&o.id));
        self.waiting.retain(|id, _| oldest.iter().any(|o| &o.id == id));
        let mut asked = Vec::new();
        for o in oldest {
            let w = self.waiting.entry(o.id.clone()).or_insert_with(|| Waiting { since: Instant::now(), said: false, forced: None });
            let waited = w.since.elapsed();
            if waited < self.stall {
                continue;
            }
            let (said, forced) = (w.said, w.forced);
            let held = self.held_by(state, o);
            if !said {
                (self.log)(&format!("deliver: {} to {} queued {}s and never asked: {held}", o.id.0, o.to.0, waited.as_secs()));
                if let Some(w) = self.waiting.get_mut(&o.id) {
                    w.said = true;
                }
            }
            match state.seats.get(&o.to).map(|s| s.state) {
                Some(SeatState::Working) => {
                    let due = forced.is_none_or(|at| at.elapsed() >= self.stall)
                        && !self.busy.get(&o.to).is_some_and(|at| at.elapsed() < self.again);
                    if due {
                        (self.log)(&format!("deliver: {} to {}: the fold has read it working for {}s; asking the place anyway", o.id.0, o.to.0, waited.as_secs()));
                        if let Some(w) = self.waiting.get_mut(&o.id) {
                            w.forced = Some(Instant::now());
                        }
                        if self.deliver(o) {
                            asked.push(o.id.clone());
                        }
                    }
                }
                Some(SeatState::Idle) => {}
                Some(SeatState::Started) if o.first => {}
                _ if waited >= self.give_up => self.give_up_on(o, &held, waited),
                _ => {}
            }
        }
        asked
    }

    /// `o` is cancelled for good, and the reason said where it can be read.
    fn give_up_on(&mut self, o: &Order, held: &str, waited: Duration) {
        let why = format!("{held}, so {} was never typed in {} min", o.id.0, waited.as_secs() / 60);
        if !self.apply(Command::OrderCancel { order: o.id.clone() }, format!("order:{}:given-up", o.id.0)) {
            return;
        }
        (self.log)(&format!("deliver: {} to {} cancelled: {why}", o.id.0, o.to.0));
        let text = format!(
            "A tell to {} never arrived: order {} ({}) was cancelled after {} min queued. {why}.",
            o.to.0,
            o.id.0,
            o.text.lines().next().unwrap_or_default().chars().take(80).collect::<String>(),
            waited.as_secs() / 60
        );
        (self.flag)(&o.to, &text);
        self.waiting.remove(&o.id);
    }

    fn apply(&self, cmd: Command, key: String) -> bool {
        match self.db.apply(cmd, IdempotencyKey(key.clone()), self.by.clone()) {
            Ok(_) => true,
            Err(e) => {
                (self.log)(&format!("deliver: {key} not applied: {e:?}"));
                false
            }
        }
    }

    /// `o` under `deliver:<seat>`: typed (if it was queued), asked, answered,
    /// released. Whether it was asked.
    fn deliver(&mut self, o: &Order) -> bool {
        let lease = LeaseName::deliver(&o.to);
        let token = match self.db.take(&lease, &self.by, self.lease) {
            Ok(Some(t)) => t,
            Ok(None) => return false,
            Err(e) => {
                (self.log)(&format!("deliver: {} not taken: {e:?}", lease.0));
                return false;
            }
        };
        let asked = self.deliver_under(o, &lease, token);
        if let Err(e) = wsp_store_contract::Leases::release(&*self.db, &lease, token) {
            (self.log)(&format!("deliver: {} not released: {e:?}", lease.0));
        }
        asked
    }

    fn deliver_under(&mut self, o: &Order, lease: &LeaseName, token: Token) -> bool {
        let id = &o.id;
        if o.state == OrderState::Queued {
            let fence = Fence { lease: lease.clone(), token };
            if !self.apply(Command::OrderDeliver { order: id.clone(), fence }, format!("order:{}:deliver:{}", id.0, token.0)) {
                return false;
            }
        }
        // **A wait-loop stall** (`wsp-1181`): an order found still `typed`, its
        // lease run out or its ask gone unanswered past [`AGAIN`], is asked again
        // under the same id. One line per re-ask, with the stable phrase
        // [`TELL_LEFT_TYPED`] that `s2-fortnight.metrics.json` pins
        // `wait-tell-left-typed` to.
        if o.state == OrderState::Typed {
            (self.log)(&format!("deliver: {} to {} {TELL_LEFT_TYPED} — asked again under the same id", id.0, o.to.0));
        }
        let said = (self.ask)(&o.to, id, &o.text);
        match Answer::of(&o.to, said) {
            Answer::Acked => {
                self.apply(Command::OrderDelivered { order: id.clone() }, format!("order:{}:delivered", id.0));
                self.apply(Command::OrderAcked { order: id.clone(), turn_began: now_at() }, format!("order:{}:acked", id.0));
            }
            Answer::Unconfirmed => {
                self.apply(Command::OrderDelivered { order: id.clone() }, format!("order:{}:delivered", id.0));
            }
            Answer::Refused { why, counts } => {
                if !counts {
                    self.busy.insert(o.to.clone(), Instant::now());
                }
                // Said when it counts, when the order was already said to wait,
                // and when the reason is a new one (a tell's first refusal).
                if counts || self.waiting.get(id).is_some_and(|w| w.said) || o.why.as_deref() != Some(why.as_str()) {
                    (self.log)(&format!("deliver: {} to {} refused{}: {why}", id.0, o.to.0, if counts { " (counts)" } else { "" }));
                }
                self.apply(Command::OrderRefused { order: id.clone(), why, counts }, format!("order:{}:refused:{}", id.0, token.0));
            }
            Answer::Pending(why) => {
                (self.log)(&format!("deliver: {} to {} not answered yet ({why}); asked again under the same id", id.0, o.to.0));
                self.asked.insert(id.clone(), Instant::now());
            }
        }
        true
    }

    /// How long the next wait on the head may be: [`WAIT`], or less when a
    /// typed order this worker asked comes due sooner.
    pub fn next_wait(&self) -> Duration {
        let soonest = self.asked.values().chain(self.busy.values()).map(|at| self.again.saturating_sub(at.elapsed())).min();
        soonest.map_or(WAIT, |d| d.min(WAIT)).max(Duration::from_millis(10))
    }

    /// Passes until `stop`: one at once, then one each time the head moves.
    pub fn run(mut self, stop: &AtomicBool) {
        while !stop.load(Ordering::SeqCst) {
            // The head before the pass: what the pass writes, and anything
            // written meanwhile, wakes the next wait at once.
            let head = match self.db.head() {
                Ok(h) => h,
                Err(e) => {
                    (self.log)(&format!("deliver: the store did not answer its head: {e:?}"));
                    std::thread::sleep(WAIT);
                    continue;
                }
            };
            self.pass();
            if stop.load(Ordering::SeqCst) {
                break;
            }
            if let Err(e) = self.db.wait_for(head, self.next_wait()) {
                (self.log)(&format!("deliver: wait_for failed: {e:?}"));
                std::thread::sleep(WAIT);
            }
        }
    }
}

/// The daemon's ask: compound under `WSP_HOST`'s host (the manager's, under
/// the store mode), `deliver_order` under the order's id. Not insisting: the
/// place's own reading of a busy seat is `NotReady`, which is no attempt.
fn place_ask() -> Box<Ask> {
    Box::new(|seat: &SeatId, order: &OrderId, text: &str| {
        let place = crate::place_compound::Compound::chosen(env!("CARGO_PKG_VERSION"))
            .map_err(|e| Said::Unreachable(e.to_string()))?;
        crate::place::Place::deliver_order(&place, &crate::place::Seat::new(&seat.0), &order.0, text)
    })
}

/// A note about the row `seat` is bound to, from wsp: the row whose item a
/// person reads for the seat. The row, or `None` where the seat is bound to none.
pub fn flag_row(store: &Store, seat: &SeatId, text: &str) -> Option<String> {
    use crate::message::{self, About, Kind, Message, Party};
    let row = store.bindings().get(&seat.0)?.get("task_id")?.as_str().filter(|r| !r.is_empty())?.to_string();
    let m = Message::new(Party::wsp(), Kind::Note, text).about(About::Task(row.clone()));
    let _ = message::raise(store, &m);
    Some(row)
}

/// Start the worker beside the daemon's server, under [`crate::orders::Mode::Store`]
/// alone; `None`, and nothing started, otherwise.
pub fn start(store: &Store, db: SharedStore) -> Option<(JoinHandle<()>, Arc<AtomicBool>)> {
    if crate::orders::mode() != crate::orders::Mode::Store {
        return None;
    }
    start_with(store, db, place_ask())
}

/// [`start`] with the ask given, whatever the mode.
pub fn start_with(store: &Store, db: SharedStore, ask: Box<Ask>) -> Option<(JoinHandle<()>, Arc<AtomicBool>)> {
    let (root, state) = (store.root.clone(), store.state.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::Builder::new()
        .name("wsp-deliver".into())
        .spawn(move || {
            // The store is opened on the thread: its caches are this thread's.
            let (root, state) = (root, state);
            let (r, st) = (root.clone(), state.clone());
            let log = move |line: &str| wsp_store::store::log_line(&Store::at(root.clone(), state.clone()), line);
            let flagging = move |seat: &SeatId, text: &str| {
                flag_row(&Store::at(r.clone(), st.clone()), seat, text);
            };
            Worker::new(db, wsp_server::INSTANCE, ask).logging(log).flagging(flagging).run(&flag)
        })
        .ok()?;
    Some((thread, stop))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orders::tests::{db, ed, seat};
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    use wsp_store_contract::{EventId, EventKind, Refusal, Subject};

    /// A seat's supervisor as far as delivery goes: answers an id at most once
    /// (an id asked again gets the first answer back, and is typed once), and
    /// answers what the test scripted for the next new id, `Acked` when nothing is.
    #[derive(Clone, Default)]
    struct Sup {
        typed: Arc<Mutex<Vec<(String, String)>>>,
        answered: Arc<Mutex<HashMap<String, crate::place::Result<Delivery>>>>,
        next: Arc<Mutex<Vec<crate::place::Result<Delivery>>>>,
        asks: Arc<Mutex<Vec<String>>>,
    }

    impl Sup {
        fn ask(&self) -> Box<Ask> {
            let sup = self.clone();
            Box::new(move |_seat, order, text| {
                sup.asks.lock().unwrap().push(order.0.clone());
                let next = {
                    let mut n = sup.next.lock().unwrap();
                    if n.is_empty() { Ok(Delivery::Acked) } else { n.remove(0) }
                };
                // An unanswered ask, or a refusal before typing, keeps no answer.
                let types = matches!(next, Ok(_)) || matches!(next, Err(Said::Failed(_)));
                if let Some(first) = sup.answered.lock().unwrap().get(&order.0) {
                    return first.clone();
                }
                if types {
                    sup.typed.lock().unwrap().push((order.0.clone(), text.to_string()));
                    sup.answered.lock().unwrap().insert(order.0.clone(), next.clone());
                }
                next
            })
        }
        fn script(&self, answers: Vec<crate::place::Result<Delivery>>) {
            *self.next.lock().unwrap() = answers;
        }
        fn typed(&self) -> Vec<(String, String)> {
            self.typed.lock().unwrap().clone()
        }
    }

    fn send(db: &SharedStore, to: &str, text: &str, first: bool) -> OrderId {
        let cmd = Command::OrderSend { to: SeatId(to.into()), text: text.into(), first };
        crate::orders::send_in(db, cmd, &ed()).unwrap()
    }

    fn order(db: &SharedStore, id: &OrderId) -> Order {
        db.snapshot().unwrap().0.orders[id].clone()
    }

    /// The `order.*` kinds written for `id`, in order.
    fn kinds(db: &SharedStore, id: &OrderId) -> Vec<EventKind> {
        db.events_after(EventId(0), 10_000)
            .unwrap()
            .into_iter()
            .filter(|e| e.subject == Subject::Order(id.clone()))
            .map(|e| e.kind)
            .collect()
    }

    /// An acked delivery: queued → typed → delivered → acknowledged, asked
    /// under the order's own id, typed once; the lease is given back.
    #[test]
    fn an_idle_seats_order_is_typed_once_under_its_id_and_acknowledged() {
        let env = crate::util::isolated("deliver-acked");
        let db = db(&env.state().join("db"), wsp_server::Mode::Owned);
        seat(&db, "cpd-1", SeatState::Idle);
        let sup = Sup::default();
        let mut w = Worker::new(db.clone(), "wsp", sup.ask());
        let id = send(&db, "cpd-1", "do the thing", false);
        assert_eq!(w.pass(), vec![id.clone()]);
        assert_eq!(
            kinds(&db, &id),
            [EventKind::OrderQueued, EventKind::OrderTyped, EventKind::OrderDelivered, EventKind::OrderAcknowledged]
        );
        assert_eq!(sup.typed(), [(id.0.clone(), "do the thing".to_string())]);
        assert!(db.lease(&LeaseName::deliver(&SeatId("cpd-1".into()))).unwrap().is_none(), "released");
        assert!(w.pass().is_empty(), "nothing is asked twice");
        assert_eq!(sup.typed().len(), 1);
    }

    /// A working seat's order waits, queued; an idle one's answers map to the
    /// machine's commands: unconfirmed is delivered, and a first order goes
    /// to a `started` seat too.
    #[test]
    fn a_working_seat_waits_and_a_first_order_goes_to_a_started_seat() {
        let env = crate::util::isolated("deliver-ready");
        let db = db(&env.state().join("db"), wsp_server::Mode::Owned);
        seat(&db, "cpd-w", SeatState::Working);
        seat(&db, "cpd-s", SeatState::Started);
        let sup = Sup::default();
        let mut w = Worker::new(db.clone(), "wsp", sup.ask());
        let busy = send(&db, "cpd-w", "later", false);
        let not_first = send(&db, "cpd-s", "not yet", false);
        let first = send(&db, "cpd-s", "your work", true);
        sup.script(vec![Ok(Delivery::Unconfirmed)]);
        assert_eq!(w.pass(), vec![first.clone()]);
        assert_eq!(order(&db, &first).state, OrderState::Delivered);
        assert_eq!(order(&db, &busy).state, OrderState::Queued);
        assert_eq!(order(&db, &not_first).state, OrderState::Queued);
        assert!(sup.asks.lock().unwrap().iter().all(|a| *a == first.0));
    }

    /// Busy (`NotReady`) is no attempt: queued again, attempts unchanged, and
    /// delivered once the seat reads idle. Three counted refusals are `failed`.
    #[test]
    fn a_busy_refusal_counts_nothing_and_three_counted_refusals_fail_the_order() {
        let env = crate::util::isolated("deliver-refused");
        let db = db(&env.state().join("db"), wsp_server::Mode::Owned);
        seat(&db, "cpd-1", SeatState::Idle);
        let sup = Sup::default();
        let mut w = Worker::new(db.clone(), "wsp", sup.ask());
        let id = send(&db, "cpd-1", "go", false);
        sup.script(vec![Err(Said::NotReady(crate::place::State::Working)), Err(Said::NotReady(crate::place::State::Working))]);
        w.pass();
        let o = order(&db, &id);
        assert_eq!((o.state, o.attempts), (OrderState::Queued, 0));
        assert!(w.pass().is_empty(), "a busy seat is not asked again until it moves");
        seat(&db, "cpd-1", SeatState::Working);
        assert!(w.pass().is_empty(), "a seat the mirror reads working is not asked");
        seat(&db, "cpd-1", SeatState::Idle);
        w.pass();
        let o = order(&db, &id);
        assert_eq!((o.state, o.attempts), (OrderState::Queued, 0), "a second busy refusal is applied too, and counts nothing");
        seat(&db, "cpd-1", SeatState::Working);
        w.pass();
        seat(&db, "cpd-1", SeatState::Idle);
        w.pass();
        assert_eq!(order(&db, &id).state, OrderState::Acknowledged);
        assert_eq!(sup.typed().len(), 1);

        // A seat whose supervisor refuses: each refusal is an attempt, under its own key.
        seat(&db, "cpd-2", SeatState::Idle);
        let doomed = send(&db, "cpd-2", "never", false);
        for n in 1..=3u32 {
            sup.script(vec![Err(Said::Unsupported("deliver under an order id"))]);
            w.pass();
            let o = order(&db, &doomed);
            let want = if n < 3 { OrderState::Queued } else { OrderState::Failed };
            assert_eq!((o.state, o.attempts), (want, n), "after refusal {n}");
        }
        assert!(w.pass().is_empty(), "a failed order is not asked again");
    }

    /// The worker dies between `order.deliver` and the answer: its lease runs
    /// out, the next worker takes it with a higher token, asks again under the
    /// same id, and the seat gets the order once. A write under the stale
    /// token is refused `stale`.
    #[test]
    fn a_worker_killed_mid_delivery_is_followed_by_one_that_asks_again_under_the_same_id() {
        let env = crate::util::isolated("deliver-killed");
        let db = db(&env.state().join("db"), wsp_server::Mode::Owned);
        seat(&db, "cpd-1", SeatState::Idle);
        let sup = Sup::default();
        let lease = LeaseName::deliver(&SeatId("cpd-1".into()));
        let id = send(&db, "cpd-1", "go", false);
        let by = Principal::Wsp("wsp".into());

        // The first worker: taken, typed, asked (the sup types it), and killed
        // before the answer is applied or the lease released.
        let ttl = Duration::from_millis(300);
        let old = db.take(&lease, &by, ttl).unwrap().expect("free");
        let fence = Fence { lease: lease.clone(), token: old };
        db.apply(Command::OrderDeliver { order: id.clone(), fence: fence.clone() }, IdempotencyKey("k1".into()), by.clone())
            .unwrap();
        let _lost = (sup.ask())(&SeatId("cpd-1".into()), &id, "go");
        assert_eq!(order(&db, &id).state, OrderState::Typed);

        // The next worker: nothing while the dead one's lease stands.
        let mut w = Worker::new(db.clone(), "wsp", sup.ask()).timed(ttl, Duration::from_secs(60));
        assert!(w.pass().is_empty(), "the lease is still held");
        std::thread::sleep(ttl + Duration::from_millis(100));
        assert_eq!(w.pass(), vec![id.clone()]);
        assert_eq!(order(&db, &id).state, OrderState::Acknowledged);
        assert_eq!(sup.typed(), [(id.0.clone(), "go".to_string())], "typed once");
        assert_eq!(sup.asks.lock().unwrap().iter().filter(|a| **a == id.0).count(), 2, "asked again under the same id");
        let taken: BTreeSet<u64> = db
            .events_after(EventId(0), 10_000)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == EventKind::LeaseTaken && e.subject == Subject::Lease(lease.clone()))
            .filter_map(|e| e.payload.get("token").and_then(|t| t.as_u64()))
            .collect();
        assert_eq!(taken.iter().copied().collect::<Vec<_>>(), [old.0, old.0 + 1], "taken again with a higher token");

        // A write under the dead worker's token, on a fresh order, is stale.
        let next = send(&db, "cpd-1", "again", false);
        let now = db.take(&lease, &by, LEASE).unwrap().expect("free once released");
        let stale = db.apply(Command::OrderDeliver { order: next.clone(), fence }, IdempotencyKey("k2".into()), by.clone());
        assert!(
            matches!(stale, Err(wsp_store_contract::Error::Refused(Refusal::Stale { current, .. })) if current == now),
            "{stale:?}"
        );
        assert_eq!(order(&db, &next).state, OrderState::Queued);
    }

    /// An ask with no answer leaves the order typed; it is asked again under
    /// the same id once due, not on every wake.
    #[test]
    fn an_unanswered_ask_stays_typed_and_is_asked_again_when_due() {
        let env = crate::util::isolated("deliver-pending");
        let db = db(&env.state().join("db"), wsp_server::Mode::Owned);
        seat(&db, "cpd-1", SeatState::Idle);
        let sup = Sup::default();
        let again = Duration::from_millis(200);
        let w = Worker::new(db.clone(), "wsp", sup.ask()).timed(LEASE, again);
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let l = lines.clone();
        let mut w = w.logging(move |line| l.lock().unwrap().push(line.to_string()));
        let stalled = || lines.lock().unwrap().iter().filter(|l| l.contains("tell left typed past its lease —")).count();
        let id = send(&db, "cpd-1", "go", false);
        sup.script(vec![Err(Said::Backend("cpd-1: delivery still pending after 30s".into()))]);
        assert_eq!(w.pass(), vec![id.clone()]);
        assert_eq!(order(&db, &id).state, OrderState::Typed);
        assert_eq!(stalled(), 0, "the first ask is not a stall");
        assert!(w.pass().is_empty(), "not due yet");
        assert!(w.next_wait() <= again);
        std::thread::sleep(again);
        assert_eq!(w.pass(), vec![id.clone()]);
        // wsp-1181: found still typed past its lease, it is one line in cycle.log.
        assert_eq!(stalled(), 1, "{:?}", lines.lock().unwrap());
        assert!(lines.lock().unwrap().iter().any(|l| l.starts_with(&format!("deliver: {} to cpd-1 tell left typed", id.0))));
        assert_eq!(order(&db, &id).state, OrderState::Acknowledged);
        assert_eq!(kinds(&db, &id).iter().filter(|k| **k == EventKind::OrderTyped).count(), 1);
    }

    /// A worker whose lines and flags a test reads.
    type Seen = (Arc<Mutex<Vec<String>>>, Arc<Mutex<Vec<(String, String)>>>);

    fn watched(w: Worker) -> (Worker, Seen) {
        let (lines, flags) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let (l, f) = (lines.clone(), flags.clone());
        let w = w
            .logging(move |line| l.lock().unwrap().push(line.to_string()))
            .flagging(move |seat, text| f.lock().unwrap().push((seat.0.clone(), text.to_string())));
        (w, (lines, flags))
    }

    /// wsp-1065: the fold reads a seat `working` that the place reads idle (a
    /// turn's end it never heard), so no pass asks its queued order and
    /// nothing is written. Past the stall the worker says why, asks the place
    /// anyway, and the order is typed; a seat the place reads busy stays
    /// queued, with no attempt counted.
    #[test]
    fn an_order_queued_for_a_seat_the_fold_reads_working_is_said_then_asked_past_it() {
        let env = crate::util::isolated("deliver-stale");
        let db = db(&env.state().join("db"), wsp_server::Mode::Owned);
        seat(&db, "cpd-1", SeatState::Working);
        let sup = Sup::default();
        let stall = Duration::from_millis(150);
        let (mut w, (lines, flags)) = watched(Worker::new(db.clone(), "wsp", sup.ask()).stalling(stall, Duration::from_secs(3600)));
        let id = send(&db, "cpd-1", "close your exit", false);
        assert!(w.pass().is_empty(), "inside the stall the mirror's word stands");
        assert!(lines.lock().unwrap().is_empty());
        std::thread::sleep(stall + Duration::from_millis(50));
        assert_eq!(w.pass(), vec![id.clone()], "past it the place is asked");
        assert_eq!(order(&db, &id).state, OrderState::Acknowledged);
        assert_eq!(sup.typed(), [(id.0.clone(), "close your exit".to_string())]);
        let said = lines.lock().unwrap().join("\n");
        assert!(said.contains(&format!("{} to cpd-1 queued", id.0)) && said.contains("the fold reads cpd-1 working"), "{said}");
        assert!(flags.lock().unwrap().is_empty(), "a delivered order flags nobody");

        // A seat the place does read busy: asked once per stall, no attempt, said why.
        seat(&db, "cpd-2", SeatState::Working);
        let held = send(&db, "cpd-2", "later", false);
        sup.script(vec![Err(Said::NotReady(crate::place::State::Blocked))]);
        assert!(w.pass().is_empty());
        std::thread::sleep(stall + Duration::from_millis(50));
        assert_eq!(w.pass(), vec![held.clone()]);
        let o = order(&db, &held);
        assert_eq!((o.state, o.attempts), (OrderState::Queued, 0), "busy is no attempt");
        assert!(w.pass().is_empty(), "not asked again inside the stall");
        let said = lines.lock().unwrap().join("\n");
        assert!(said.contains(&format!("{} to cpd-2 refused: cpd-2 is blocked", held.0)), "{said}");
    }

    /// wsp-1065: a queued order for a seat the machine cannot deliver to is,
    /// past the give-up, cancelled: said in `cycle.log` with the reason, flagged
    /// for the seat's row, and read by every sender as a failure.
    #[test]
    fn an_order_queued_for_a_seat_that_cannot_be_delivered_to_is_cancelled_with_its_reason() {
        let env = crate::util::isolated("deliver-giveup");
        let db = db(&env.state().join("db"), wsp_server::Mode::Owned);
        seat(&db, "cpd-1", SeatState::Lost);
        let sup = Sup::default();
        let (stall, give_up) = (Duration::from_millis(100), Duration::from_millis(300));
        let (mut w, (lines, flags)) = watched(Worker::new(db.clone(), "wsp", sup.ask()).stalling(stall, give_up));
        let id = send(&db, "cpd-1", "SPOKE_LINE is not an item", false);
        assert!(w.pass().is_empty());
        std::thread::sleep(stall + Duration::from_millis(50));
        assert!(w.pass().is_empty());
        assert_eq!(order(&db, &id).state, OrderState::Queued, "said, not yet given up on");
        assert!(lines.lock().unwrap().join("\n").contains("the fold reads cpd-1 lost"));
        std::thread::sleep(give_up);
        assert!(w.pass().is_empty());
        let o = order(&db, &id);
        assert_eq!(o.state, OrderState::Cancelled);
        assert!(crate::orders::said(&o).is_some_and(|s| s.is_err()), "a sender reads it as a failure");
        assert!(sup.asks.lock().unwrap().is_empty(), "the place was never asked: nothing could have been typed");
        let said = lines.lock().unwrap().join("\n");
        assert!(said.contains(&format!("deliver: {} to cpd-1 cancelled: the fold reads cpd-1 lost", id.0)), "{said}");
        let flags = flags.lock().unwrap().clone();
        assert_eq!(flags.len(), 1, "{flags:?}");
        assert!(flags[0].0 == "cpd-1" && flags[0].1.contains(&id.0) && flags[0].1.contains("never arrived"), "{flags:?}");
        assert!(w.pass().is_empty(), "said once");
        assert_eq!(lines.lock().unwrap().iter().filter(|l| l.contains("cancelled")).count(), 1);
    }

    /// The flag is a note about the row the seat is bound to, and none for a
    /// seat bound to no row.
    #[test]
    fn a_given_up_order_is_a_note_on_the_row_its_seat_is_bound_to() {
        let env = crate::util::isolated("deliver-flag");
        let store = Store::open();
        store.set_binding("cpd-9", serde_json::json!({ "task_id": "wsp-991", "pane_id": "cpd-9" }));
        let row = flag_row(&store, &SeatId("cpd-9".into()), "A tell to cpd-9 never arrived: order cpd-9-o2 was cancelled.");
        assert_eq!(row.as_deref(), Some("wsp-991"));
        let raised = wsp_store::message::raised(&store);
        assert!(raised.iter().any(|m| m.text.contains("cpd-9-o2 was cancelled")), "{}", raised.len());
        assert_eq!(flag_row(&store, &SeatId("cpd-8".into()), "x"), None);
        drop(env);
    }

    /// The thread: woken by the send, no tick; the answer is heard in
    /// process within 2 s, and a subscriber of the log reads the four states.
    #[test]
    fn the_thread_delivers_a_send_within_two_seconds_without_a_tick() {
        let env = crate::util::isolated("deliver-thread");
        let store = Store::open();
        let db = db(&env.state().join("db"), wsp_server::Mode::Owned);
        seat(&db, "cpd-1", SeatState::Idle);
        let sup = Sup::default();
        let (thread, stop) = start_with(&store, db.clone(), sup.ask()).expect("started");
        // Let the first pass find nothing and the thread settle into its wait.
        std::thread::sleep(Duration::from_millis(100));
        let sent = Instant::now();
        let id = send(&db, "cpd-1", "go", false);
        let o = crate::orders::answer_in(&db, &id, Duration::from_secs(2)).unwrap().expect("acknowledged within 2s");
        assert_eq!(o.state, OrderState::Acknowledged);
        assert!(sent.elapsed() < Duration::from_secs(2));
        assert_eq!(
            kinds(&db, &id),
            [EventKind::OrderQueued, EventKind::OrderTyped, EventKind::OrderDelivered, EventKind::OrderAcknowledged]
        );
        stop.store(true, Ordering::SeqCst);
        thread.join().unwrap();
    }

    /// wsp-1084: the manager drops the ask for a seat the fold reads idle (a
    /// stale mirror) and the seat is in fact working. A tell waits on its
    /// order, and it is back within 5 s (it sat out its 30 s before) with the
    /// order queued and the reason on it and in `cycle.log`; once the seat is
    /// read working and then idle again the order is asked again, under the
    /// same id, and typed.
    #[test]
    fn a_tell_whose_ask_the_manager_drops_returns_queued_with_the_reason_and_is_typed_at_the_next_idle() {
        let env = crate::util::isolated("deliver-dropped");
        let store = Store::open();
        let db = db(&env.state().join("db"), wsp_server::Mode::Owned);
        seat(&db, "cpd-1", SeatState::Idle);
        let sup = Sup::default();
        let dropped = "the manager at 127.0.0.1:7487 is up and closed the connection before it answered (Closed); asked again under the same id";
        sup.script(vec![Err(Said::Unreachable(dropped.into()))]);
        let (thread, stop) = start_with(&store, db.clone(), sup.ask()).expect("started");
        std::thread::sleep(Duration::from_millis(100));

        let sent = Instant::now();
        let id = send(&db, "cpd-1", "go", false);
        let o = crate::orders::answer_or_held_in(&db, &id, crate::orders::TELL_WAIT).unwrap().expect("held, not waited out");
        assert!(sent.elapsed() < Duration::from_secs(5), "returned after {:?}", sent.elapsed());
        assert_eq!((o.state, o.attempts), (OrderState::Queued, 0), "queued, and no attempt counted");
        assert!(o.why.as_deref().is_some_and(|w| w.contains("closed the connection before it answered")), "{:?}", o.why);
        assert!(crate::orders::said(&o).is_none(), "the tell reads it as left for the daemon");
        assert!(sup.typed().is_empty(), "nothing was typed");
        let log = std::fs::read_to_string(store.state.join("cycle.log")).unwrap_or_default();
        assert!(log.contains(&format!("deliver: {} to cpd-1 refused: ", id.0)) && log.contains("closed the connection before it answered"), "{log}");
        assert!(!log.contains("wsp install --daemon"), "{log}");

        // The seat goes working and idle again: the next idle asks it again.
        seat(&db, "cpd-1", SeatState::Working);
        std::thread::sleep(Duration::from_millis(200));
        seat(&db, "cpd-1", SeatState::Idle);
        let o = crate::orders::answer_in(&db, &id, Duration::from_secs(5)).unwrap().expect("typed at the next idle");
        assert_eq!(o.state, OrderState::Acknowledged);
        assert_eq!(sup.typed(), [(id.0.clone(), "go".to_string())]);
        assert_eq!(sup.asks.lock().unwrap().iter().filter(|a| **a == id.0).count(), 2, "asked again under the same id");
        stop.store(true, Ordering::SeqCst);
        thread.join().unwrap();
    }

    /// Without `WSP_ORDERS=store` under the manager, no worker starts.
    #[test]
    fn no_worker_starts_unless_the_mode_is_store() {
        let env = crate::util::isolated("deliver-files");
        let store = Store::open();
        let db = db(&env.state().join("db"), wsp_server::Mode::Mirrored);
        std::env::remove_var(crate::orders::ENV);
        assert!(start(&store, db.clone()).is_none());
        std::env::set_var(crate::orders::ENV, "store");
        assert!(start(&store, db.clone()).is_none(), "store needs WSP_HOST=manager");
        std::env::remove_var(crate::orders::ENV);
    }

    #[test]
    fn the_place_answers_map_to_the_machines_commands() {
        let s = SeatId("cpd-1".into());
        assert_eq!(Answer::of(&s, Ok(Delivery::Acked)), Answer::Acked);
        assert_eq!(Answer::of(&s, Ok(Delivery::Unconfirmed)), Answer::Unconfirmed);
        assert!(matches!(Answer::of(&s, Err(Said::NoSeat(crate::place::Seat::new("cpd-1")))), Answer::Refused { counts: true, .. }));
        assert!(matches!(Answer::of(&s, Err(Said::Failed("x".into()))), Answer::Refused { counts: true, .. }));
        assert!(matches!(
            Answer::of(&s, Err(Said::NotReady(crate::place::State::Working))),
            Answer::Refused { counts: false, .. }
        ));
        assert!(matches!(Answer::of(&s, Err(Said::Unreachable("x".into()))), Answer::Refused { counts: false, .. }));
        assert!(matches!(Answer::of(&s, Err(Said::Backend("x".into()))), Answer::Pending(_)));
    }
}
