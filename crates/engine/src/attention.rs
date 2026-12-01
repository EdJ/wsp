//! The unattended pass: the level set derived on the daemon's tick, and the
//! two edges of it that leave the process.
//!
//! `robustness-088`'s complaint in one line: **nothing notices a stopped agent
//! unless somebody runs a command.** `doctor`, `wip`, `overlap`, the panel and
//! `wsp watch` all state the fact correctly and all five of them state it to
//! whoever is looking. `cmd_agent::quiet_note`'s `State::Blocked` arm is the
//! sharpest instance — *"stopped on a prompt only a person can answer"*, and it
//! deliberately skips the hour on the ground that the repair is one keystroke —
//! and on 2026-08-19 the one event in a whole session that genuinely required
//! Ed was exactly that, with nothing raising a hand, because the agent was
//! blocked before it could raise one.
//!
//! The daemon is the only long-lived process wsp has. It is therefore the only
//! thing that can look when nobody asked.
//!
//! # What this is not, which is where the task was blocked
//!
//! It **raises no flag and writes no message**, with one exception: a run's row
//! at review that nothing will verify and that has no seat left, which is put to
//! the person ([`flag_unready`], `wsp-980`). Raising one was the open question —
//! *"raising a flag is a store mutation on a timer, and that is a different
//! kind of thing to review"* — and `wsp-095` answered it by distinguishing a
//! level from an edge. A stopped agent is a [`crate::message::Shape::Signal`]:
//! derived, true-now, self-clearing, and never stored, because *a queued level
//! is a fact that has stopped being true sitting on a panel*, which is this
//! task's own stated fear. So [`crate::message::raise`] refuses one and so does
//! `Store::save_message`, and nothing here tries.
//!
//! Which disposes of all four questions the task could not answer:
//!
//! - *What clears it?* The predicate going false. There is nothing to clear.
//! - *What stops it re-raising every fifteen minutes?* It never re-raises,
//!   because it never arrives. [`Ledger`] emits on change and never on state.
//! - *Does it go to a governor that has itself stopped?* [`addressee`] walks
//!   [`crate::governors::seat_for`], which terminates at *everyone*, so a signal
//!   about *work* is delivered to this pass's sink whatever state the seat it
//!   names is in — the address is a label on a line in `events.jsonl`, not a
//!   process that has to be alive to receive it.
//!
//!   **The second half of that answer used to read *and a stopped seat is a
//!   subject of the same predicate, so it raises its own hand*. That is false,
//!   and it is false three times over** — worklist-037, driven on a fake backend
//!   with a seated pane running no turn. A custodian holds no task, so it has
//!   no binding: [`Poll::sample`]'s (c) skips it on `task_id.is_empty()`, its
//!   `doing` is `false`, and [`cmd_govern::needs_a_person`]'s `!seat` excludes
//!   it explicitly. `wsp watch --now` in that state printed *nothing is up* and
//!   `wsp doctor` printed *no problems* while the pane that was supposed to be
//!   sequencing the run sat there.
//!
//!   The cause was structural rather than a missing arm: **every [`Kind`] in
//!   this vocabulary took a task as its subject** — `Signal::subject` said so,
//!   [`cmd_watch::in_scope`] tests a `Task`, and the address is walked from a
//!   map keyed by task id. A fact whose subject was a *seat* had nowhere to
//!   sit.
//!
//!   **[`cmd_watch::Kind::SeatStalled`] is that fact, and this pass is its only
//!   reader** — worklist-041. The subject is the seat's scope and the address
//!   is [`crate::governors::seat_above`], the routing walk started one step past the
//!   seat it is about, because that seat is what failed. It is derived in
//!   [`cmd_watch::stalled_seats`] and not here, for the reason every other
//!   predicate is: the census, the store sweep and the routing have to be one
//!   reading, and a second backend probe a tick later is how a pane comes to be
//!   in one listing and not the other. What is this pass's alone is that only a
//!   reader with **no boundary** produces it, and [`cmd_watch::Scope::machine`]
//!   is unreachable from argv — so the one agent that cannot report a stalled
//!   seat is never the one asked.
//!
//!   worklist-037 specified the predicate as `stopped && standing > 0 && seat`
//!   and **that turned out to be false**: driven against the live store, it
//!   fires on every healthy seat on this machine, because most of what stands
//!   on a seat is `review` and a seat cannot take `review` down. What replaced
//!   it is that a seat owes a *run* rather than a count, and that the run has
//!   to be **unattended** — the one stoppage with no agent to be its subject,
//!   which is what keeps this from doubling every other level in the table.
//!   Argued on [`cmd_watch::stalled_seats`].
//! - *Is an hour right unattended?* Not asked here. The pass reads
//!   [`cmd_watch::Poll`], which measures how long a level has actually held
//!   rather than guessing from a proxy.
//!
//! # One computation, and this is its second caller
//!
//! Every predicate is [`cmd_watch::Poll`]'s, unchanged and not re-derived. That
//! is the whole discipline of `robustness-083`'s lesson — `agent_status ==
//! "idle"` was written out four times in four censuses and three of them were
//! wrong — and of `wsp watch`'s own: four hand-built monitors re-derived
//! `needs_a_person` while standing in front of the field that already carried
//! it. A daemon pass that computed its own conjunction would be the fifth.
//!
//! What is new here is only what a *subscription* cannot supply:
//!
//! 1. **A scope nobody asked for.** [`cmd_watch::Scope::machine`] — every task
//!    on the box, because the pass is not answering for anybody.
//! 2. **An address per signal rather than per run.** A watch is one seat asking
//!    about its own scope, so `to` is a constant. Here every signal is routed
//!    on its own subject, and most of them are addressed somewhere different.
//! 3. **A ledger that survives the process.** See [`load`].
//!
//! # The sink, and its honest limit
//!
//! `events.jsonl` and `~/wsp/hooks/on-attention-raised`. `wsp-095` Part 5 is
//! right that the hook costs nothing to reuse and is the escape to anything
//! louder — *a desktop notification is already an executable file* — and it is
//! worth being plain that **wsp ships no hook**, so on a machine with an empty
//! `hooks/` this pass writes a line to a log and reaches nobody. `hooks/`
//! carries a sample that works on this machine; making it executable is the
//! whole installation, and it is deliberately a person's decision, because what
//! is allowed to interrupt Ed at 3am is not wsp's call to make.
//!
//! The one thing this must never become is a push into a working agent. That is
//! Part 5's hard refusal — `agent.prompt` to a working agent *queues*, which is
//! `robustness-093`'s mechanism with seven recorded instances — and nothing
//! here has an agent's pane in its hand at all.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::watch_levels::{Edge, Emit, Kind, Ledger, Scope, Signal, Source};
use crate::store::Store;
use crate::util;

/// How often the pass runs, in seconds.
///
/// Sixty, and it is `wsp watch`'s interval rather than the daemon's twenty for
/// a reason that is arithmetic and not taste. A tick is one store sweep and
/// three backend calls; the daemon's own 20s tick is a debounce for backend events,
/// which is a different job at a different price, and riding on it would have
/// tripled this one for news that moves in minutes.
///
/// The arithmetic, because a cost claim in this tree is measured rather than
/// asserted. 2026-08-19, this machine, the live store: 453 task files, four
/// agent panes, twenty level reads timed as a batch — **51ms wall and 47ms of
/// CPU each**, process start included and below the timer's resolution. At
/// sixty seconds that is 0.08% of one core; at twenty it would be 0.25%.
///
/// The number that would move it is the store sweep, not backend: `Poll::sample`
/// reads every task file, which is what the panel and `sync` already do on
/// their own timers. If that ever stops being free it stops being free for all
/// three at once, and the fix belongs in `Store::tasks` rather than here.
///
/// Nothing else is tuned to it. Every threshold below is a duration against a
/// clock, so the interval changes how soon news arrives and changes nothing
/// about what counts as news.
const EVERY: i64 = 60;

/// How long a level must hold before it is said, for the levels that flap.
///
/// `wsp watch`'s five minutes, and the same argument: an agent between turns is
/// stopped for seconds and a turn in flight is not stopped at all, so five
/// minutes of genuinely no turn on a task that is still `doing` is not a gap
/// between turns. [`Signal::at_once`] carries the exception, and the reading
/// that earns it is backend's `blocked` — a modal holding the keyboard, where
/// waiting five minutes to mention it would be waiting five minutes to say a
/// word.
const SETTLE: i64 = 5 * 60;

/// Where the ledger lives in the watch register.
///
/// A key and not a pane id, because there is one of these per store and it is
/// not in a pane. It sorts to the front of `wsp watch --status`, which is where
/// a person wants the machine's own reading.
pub const KEY: &str = "daemon";

/// The event kind an edge is logged and hooked under.
///
/// Three words for three edges. `attention-moved` is deliberately not a
/// `-cleared` with a field on it: a hook is `~/wsp/hooks/on-<kind>`, so the
/// kind **is** the routing, and folding a move into `cleared` would hand every
/// existing hook a hand-lowered event for a hand that is still up. A machine
/// with no `on-attention-moved` hook hears nothing about a move, which is the
/// silence it already had, and the one with a hook opts into a fact it did not
/// have before — see [`Edge::Left`].
fn event_kind(edge: Edge) -> &'static str {
    match edge {
        Edge::Up => "attention-raised",
        Edge::Down => "attention-cleared",
        Edge::Left => "attention-moved",
    }
}

/// Read back what the last pass was holding.
///
/// **The ledger is on disk because the process is not durable and the levels
/// are.** The daemon `exec`s itself whenever an install lands underneath it
/// (`daemon::reload`), and backend restarts it on its own restart. An in-memory
/// ledger would be empty on the far side of both, so every level standing at
/// that moment would be primed away — or, worse, announced again as new. Ed
/// installs several times a day; a pass that re-announced the machine's whole
/// standing set on each one is the panel-full-of-flags failure delivered by
/// phone.
///
/// [`Ledger::of_json`]'s own note is what makes this work at all: the whole
/// signal is stored and not just its timing, so a level that has *gone* while
/// the daemon was down is still there to be compared against and its clearing
/// is still reported.
///
/// The second half of the answer is [`cmd_watch::resume`], and it is the same
/// sentence taken one step further: the file this reads is routinely the
/// previous binary's, so what it holds may be keyed by rules this build does
/// not use. The flag it comes back with is *may this be diffed against*, and it
/// is false for both of the reasons a diff would lie — there is no ledger, or
/// there is one and another build wrote it.
fn load(store: &Store) -> Option<(Ledger, bool)> {
    let rec = store.watches().get(KEY).cloned()?;
    rec.get("ledger").is_some().then(|| crate::watch_levels::resume(&rec))
}

/// Write the ledger back, with the fact that a reporter ticked.
///
/// `pid` is the daemon's own and is not zero, which is the difference between
/// this and `wsp watch --once`'s pull ledger: there **is** a process that
/// claimed to keep reporting, so `wsp doctor` may say when it stopped.
/// `daemon::health` reports a daemon that is *gone*; this reports one that is
/// alive and has stopped ticking, which is the wedged case and the one nothing
/// else in the tree could state — a hook that blocks is enough to cause it,
/// because `Store::run_hook` waits for its child.
fn save(store: &Store, ledger: &Ledger, ticks: u64) {
    store.set_watch(
        KEY,
        json!({
            "scope": Scope::machine().name,
            "seated": false,
            // What makes `doctor` offer the right repair. A stalled watch is
            // forgotten with `wsp watch --forget`; a stalled daemon is not, and
            // advice that does not work is worse than none.
            "daemon": true,
            "pid": std::process::id(),
            "host": util::hostname(),
            "tick": util::now_iso(),
            "every": EVERY,
            "ticks": ticks,
            "standing": ledger.standing(),
            "watching": Kind::every().iter().map(|k| k.word()).collect::<Vec<_>>(),
            // Whose key rules the ledger below is written by. See
            // [`cmd_watch::resume`] for what reads it and what it cost not to
            // have it.
            "build": crate::base::stamp::build_stamp(),
            "ledger": ledger.json(),
        }),
    );
}

/// The pass's state between ticks, which is only when it last ran.
///
/// The ledger itself deliberately is **not** held here. It is read from the
/// store and written back on every tick, so the daemon and anything else
/// reading the register see one answer, and so an `exec` in the middle of the
/// loop loses nothing. One file write a minute against a file the panel already
/// polls is not a cost worth holding state to avoid.
pub struct Pass {
    /// `None` until it has run once. An `Option` and not a zero, because a
    /// sentinel that means *never* only reads as never against a real clock —
    /// the first version was `0` and was correct for the daemon and wrong for
    /// every test that supplies its own time, which is the wrong way round.
    last: Option<i64>,
    ticks: u64,
}

impl Pass {
    pub fn new() -> Pass {
        Pass { last: None, ticks: 0 }
    }

    /// Whether it is time. Asked by the daemon's loop rather than slept on,
    /// because the loop belongs to the sync and this is a passenger on it.
    ///
    /// A fresh pass is due at once: a daemon started by hand is normally
    /// started because something is already wrong, and there is nothing to
    /// announce on the first tick anyway — see the priming in [`tick`].
    pub fn due(&self, at: i64) -> bool {
        self.last.is_none_or(|last| at - last >= EVERY)
    }
}

/// One tick: read the levels, diff them, deliver the edges.
///
/// The source is a parameter and not built here, which is the whole of what
/// makes this testable without a backend. [`cmd_watch::Source`] already asks for
/// a level set rather than for news, so a fake answers it in three lines and
/// the settle rule, the addressing and the emission are all driven without a
/// socket. `wsp verify` runs on a machine where backend may not be up at all.
pub fn tick(store: &Store, pass: &mut Pass, source: &mut dyn Source, at: i64) -> Vec<Emit> {
    pass.last = Some(at);
    // A store that is not there reads as a machine with no work on it, so every
    // level would clear at once and the whole standing set would arrive as news
    // saying it was over. `wsp watch` ends its run for this; the daemon has
    // other jobs, so it skips the pass and keeps its ledger, and the first tick
    // with a store to read carries on where it left off.
    if !store.exists() {
        return Vec::new();
    }
    pass.ticks += 1;
    let mut now = source.sample();
    let unready = unready(store);
    now.extend(unready.iter().cloned());
    now.extend(handed(store));
    let (mut ledger, known) = load(store).unwrap_or_default();
    // **A seat that is gone says nothing** (`wsp-649`). Read neither as a level
    // nor held across a tick that could not see: see [`orphaned`].
    let claims = store.claims();
    let gone = |s: &Signal| orphaned(store, &claims, s);
    now.retain(|s| !gone(s));
    ledger.drop_where(&gone);
    // A row's own `blocked` has the key of its [`unready`] level, and neither
    // may take the other's age: [`flag_unready`] names a wait by it.
    ledger.drop_where(&|s| s.kind == Kind::Blocked && s.detail.starts_with(UNREADY) != unready.iter().any(|u| u.subject == s.subject));
    // Priming on the first pass ever, for `Ledger::prime`'s reason: a
    // subscription is to changes from now, and a daemon started on a machine
    // with six standing stalls must not announce six things that have been true
    // for hours. `prime` lets `blind` through and only `blind`, because a
    // reader that cannot see the agents from its first tick must say so or
    // everything it goes on not to say is meaningless.
    //
    // And priming on the first pass after an install, which is the same
    // statement about a different discontinuity: `daemon::reload` `exec`s
    // within a tick of a build landing on our path, and what the new image
    // inherits is a file the old one keyed. See [`cmd_watch::resume`] — a diff
    // across that boundary reports one clearing that never happened and one
    // raising for a level that never went down, per standing hand, and the
    // whole of what makes this affordable is that `prime` keeps what it
    // recognises.
    let emits = match known {
        true => ledger.advance(&now, &source.routing(), at, SETTLE),
        false => ledger.prime(&now, at),
    };
    // The ledger is written **before** anything is delivered, and that order is
    // a choice about which failure to have. A hook is somebody's executable: it
    // may block, and `Store::run_hook` waits for its child. Writing first means
    // a hook that dies takes its one notification with it; writing after would
    // mean a hook that dies gets the same notification again on every tick
    // until it stops dying. At-most-once for an interruption, and the fact
    // itself is never lost — it is a level, so it is still standing in the
    // register and in `wsp wip`, `doctor` and the panel.
    save(store, &ledger, pass.ticks);
    deliver(store, &emits);
    flag_unready(store, &ledger, &unready);
    // The third audience, the one that spends tokens, is the caller's: the
    // daemon hands these edges to `wake`, which decides which are worth
    // re-invoking a governor for. `wake` is a seat, above this pass, so the
    // pass returns the edges and does not reach up to it (wsp-439).
    emits
}

/// Put each edge on the event log, where a hook may see it.
///
/// Separate from the diff so that what is *derived* and what is *sent* are two
/// readable halves — and because the second is the half with a side effect on
/// somebody's phone.
fn deliver(store: &Store, emits: &[Emit]) {
    if emits.is_empty() {
        return;
    }
    let stamp = util::now_iso();
    for e in emits {
        // **[`Emit::to`], and this line used to take the routing walk itself.**
        // That is `worklist-039`'s daemon half. Addressing per signal is the
        // one thing a subscription cannot do — `wsp watch` asks one scope's
        // question and every answer is that scope's, while the pass asks the
        // machine's and every answer goes somewhere different — but the walk
        // was taken *here*, a tick after the reading, against a routing that
        // moves in between. So a level going up and the same level coming down
        // were addressed by two different readings and reached two different
        // seats, and a hook can filter on nothing but `to`. Driven, and the
        // pair of log lines it produced is in
        // [`crate::cmd_watch::Signal::to`].
        //
        // The address is now taken once, with the predicate, and the ledger
        // remembers it; what arrives here is who this particular line is for.
        let mut v = payload(&e.signal, e.edge, &e.to, &stamp, e.held);
        // **An ask escalated past `primary:<user>` is that user's** (`wsp-418`):
        // shown under them, `for <user>`, so Needs you says whose it is.
        if let Some(user) = for_user(store, &e.signal) {
            v["for"] = json!(user);
            if let Some(text) = v["text"].as_str() {
                v["text"] = json!(format!("for {user} · {text}"));
            }
        }
        store.log_event(event_kind(e.edge), v);
    }
}

/// The user a level's record is `for: person:<user>` — a question escalated past
/// that user's primary (`wsp-418`), or a hub message their agent queued for
/// them ([`handed`]) — if it is one.
fn for_user(store: &Store, signal: &Signal) -> Option<String> {
    let record = signal.record.as_deref()?;
    match store.message(record) {
        Some(m) => m.for_person.then_some(m.person).flatten(),
        None => crate::cmd_message::agent_user(&crate::cmd_message::received(store, record)?),
    }
}

/// One edge, as `wsp-095` Part 4's envelope plus the two things an envelope has
/// no room for.
///
/// [`Signal::envelope`] is the shared shape and is asked rather than copied, so
/// what a hook receives and what `wsp watch --json` prints are one document. It
/// carries `shape: "signal"` — [`crate::message::Shape::Signal`] — which is the
/// word that tells a reader this is a level and not something anybody wrote:
/// there is no id to answer, no state to close and nobody to reply to, and a
/// consumer that treats it as a notification would be waiting for a disposition
/// that can never come.
///
/// `held` is the addition. A stall reported after settling has been true for
/// five minutes and one cleared after nine hours was ignored for nine hours,
/// and those are different pieces of news; the envelope has no field for it
/// because a level does not know its own age, only a diff does.
fn payload(signal: &Signal, edge: Edge, to: &str, at: &str, held: i64) -> Value {
    let mut v = signal.envelope(edge, to, at);
    if let Some(o) = v.as_object_mut() {
        o.insert("held".into(), json!(held));
        // Said rather than left to the reader's arithmetic, because the reader
        // is a shell script deciding whether to make a noise and `duration_human`
        // is not something it has.
        o.insert("held_human".into(), json!(util::duration_human(held)));
    }
    v
}

/// The kinds that say something about a *seat*, whose detail opens with the
/// seat's id (`cpd-5529 · no turn running …`): what its going leaves standing.
fn about_a_seat(kind: Kind) -> bool {
    matches!(kind, Kind::NeedsAPerson | Kind::AgentGone)
}

/// The seat a seat-shaped level names, off the front of its detail.
fn seat_named(s: &Signal) -> Option<&str> {
    s.detail.split_once(" · ").map(|(seat, _)| seat).filter(|seat| !seat.is_empty() && !seat.contains(' '))
}

/// Whether a needs-a-person level is about a seat that has gone (`wsp-649`):
/// its row holds no claim, and the seat has no supervisor behind it.
///
/// **Why this is the pass's to say and not only despawn's.** A level of a kind
/// that could not be read this tick is held rather than cleared
/// ([`Kind::needs_backend`]), so one raised about a seat that was ended while
/// backend was unreadable stood in the ledger for ever, and woke the governor on
/// every spool flush. A seat id with a `:` is backend's, and what the pass cannot
/// see it does not judge; only a compound seat, whose supervisor is a record and
/// a pid on this machine, is called gone from here.
fn orphaned(store: &Store, claims: &BTreeMap<String, Value>, s: &Signal) -> bool {
    if s.kind != Kind::NeedsAPerson || claims.contains_key(&s.subject) {
        return false;
    }
    match seat_named(s) {
        Some(seat) if !seat.contains(':') => !crate::place_compound::supervised(store, seat),
        _ => false,
    }
}

/// Drop every level `matches` from the ledger and from every seat's wake spool,
/// and say which. Nothing is cleared or announced: the thing the level was about
/// has gone, and an edge for it would be one more line for the same absence.
fn drop_levels(store: &Store, matches: &dyn Fn(&Signal) -> bool) -> Vec<String> {
    let mut dropped = Vec::new();
    let register = store.watches();
    for key in register.keys() {
        let is_ledger = key == KEY;
        if !is_ledger && !key.starts_with("wake:") {
            continue;
        }
        let hit = |rec: &Value| -> bool {
            let of = |v: &Value| Signal::of_json(v).is_some_and(|s| matches(&s));
            match is_ledger {
                true => rec.get("ledger").and_then(Value::as_object).is_some_and(|l| l.values().any(of)),
                false => rec.get("spool").and_then(Value::as_array).is_some_and(|a| a.iter().filter_map(|e| e.get("signal")).any(of)),
            }
        };
        // Looked at before the record is taken for change: `update_watch` writes
        // a record it was handed absent, and a register with nothing of ours in
        // it should be left exactly as it was.
        if !register.get(key).is_some_and(hit) {
            continue;
        }
        store.update_watch(key, |rec| {
            let of = |v: &Value| Signal::of_json(v).is_some_and(|s| matches(&s));
            let Some(o) = rec.as_object_mut() else { return };
            if is_ledger {
                if let Some(l) = o.get_mut("ledger").and_then(Value::as_object_mut) {
                    let keys: Vec<String> = l.iter().filter(|(_, v)| of(v)).map(|(k, _)| k.clone()).collect();
                    for k in keys {
                        l.remove(&k);
                        dropped.push(format!("{KEY}/ledger/{k}"));
                    }
                    let standing = l.len();
                    o.insert("standing".into(), json!(standing));
                }
            } else if let Some(a) = o.get_mut("spool").and_then(Value::as_array_mut) {
                let before = a.len();
                a.retain(|e| !e.get("signal").is_some_and(of));
                if a.len() != before {
                    dropped.push(format!("{key}/spool ({} held)", before - a.len()));
                }
            }
        });
    }
    dropped
}

/// A seat, or a row's hold on one, has ended (`wsp-649`): drop what the pass was
/// saying about it. Called by `despawn`, a list's cancel and a row's park.
///
/// With a `seat`, the levels about it: its own subject, and its row's where the
/// detail names it — a second seat on the same row keeps its own. Without one,
/// every seat-shaped level on `row`.
pub fn seat_gone(store: &Store, row: Option<&str>, seat: Option<&str>) -> Vec<String> {
    drop_levels(store, &|s| {
        about_a_seat(s.kind)
            && (seat.is_some_and(|x| s.subject == x)
                || row.is_some_and(|r| s.subject == r && seat.is_none_or(|x| seat_named(s) == Some(x))))
    })
}

/// The seats a row is held by: those bound to it, and its claim's agent's.
pub fn seats_of_row(store: &Store, row: &str) -> Vec<String> {
    let mut seats = store.panes_for_task(row);
    let agents = store.agents_held();
    let held = store.claims().get(row).and_then(|c| c.get("agent_id")?.as_str().map(str::to_string));
    seats.extend(held.and_then(|a| agents.get(&a)?.get("seat")?.as_str().map(str::to_string)));
    seats.sort();
    seats.dedup();
    seats
}

/// A row has been let go of without a despawn — parked, or put back by a list's
/// cancel (`wsp-649`): what the pass says about it stops, and the agent record
/// of each of `seats` that is no longer standing gets its end. A seat still
/// running keeps its record, which is the identity its mandate hangs on.
pub fn row_let_go(store: &Store, row: &str, seats: &[String]) {
    for seat in seats.iter().filter(|s| !seat_stands(s)) {
        store.end_agents_in(seat);
    }
    seat_gone(store, Some(row), None);
}

/// Whether `seat` is still standing, as `cmd_spawn::seat_is_live` asks it: a far
/// seat is taken to be, a local one is looked for in the backends' census. Here
/// and not asked of `cmd_spawn`, which is a layer above the rows that call this.
fn seat_stands(seat: &str) -> bool {
    crate::place::local_backends()
            .iter()
            .any(|b| b.census().is_ok_and(|c| c.seats().any(|s| s.seat.as_str() == seat)))
}

/// `wsp watch --forget daemon/ledger/<key>`: let go of one standing level by the
/// key `wsp doctor` printed. `None` when the key is not a ledger key at all.
pub fn forget_level(store: &Store, key: &str) -> Option<Vec<String>> {
    let want = key.strip_prefix(KEY)?.strip_prefix("/ledger/")?.to_string();
    Some(drop_levels(store, &|s| s.key() == want))
}

/// Levels standing for a seat that has gone, with the command that clears each,
/// for `wsp doctor`.
pub fn orphans(store: &Store) -> Vec<(String, String)> {
    let Some((ledger, _)) = load(store) else { return Vec::new() };
    let claims = store.claims();
    ledger
        .told()
        .filter(|s| orphaned(store, &claims, s))
        .map(|s| {
            let key = format!("{KEY}/ledger/{}", s.key());
            (key.clone(), format!(
                "the ledger still holds `{}` for {} — {}, which has no supervisor and whose row holds no claim, so it keeps waking whoever it is addressed to. `wsp watch --forget {key}` clears it",
                s.key(), s.subject, seat_named(s).unwrap_or("its seat")
            ))
        })
        .collect()
}

/// Whether the pass has anywhere to deliver to, for `wsp doctor`.
///
/// **A delivery path with nothing at the end of it is the failure this file
/// exists to remove, wearing the shape of the fix.** The pass can run
/// perfectly, derive the right level, write the right line, and reach nobody —
/// and every surface would report healthy, which is exactly the note-shaped
/// silence `robustness-083` cost a night to. So the one thing wsp can honestly
/// say about its own sink, it says.
///
/// A note and never a problem, and only once the pass has actually registered.
/// A person who reads the panel and wants nothing buzzing at them has a
/// correctly configured machine, and a check that called that broken would be
/// the false alarm that teaches people to skip this section.
///
/// The executable bit is part of the question because `Store::run_hook` tests
/// `is_file` and then spawns: a hook that is present and not executable fails
/// silently, one `chmod` away from working, with nothing anywhere saying so.
pub fn health(store: &Store, notes: &mut Vec<String>) {
    if store.watches().get(KEY).is_none() {
        return;
    }
    let hook = store.root.join("hooks").join("on-attention-raised");
    let runnable = std::fs::metadata(&hook).is_ok_and(|m| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            m.is_file() && m.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            m.is_file()
        }
    });
    if runnable {
        return;
    }
    let why = match hook.is_file() {
        true => format!("{} is not executable (`chmod +x`)", util::contract(&hook)),
        false => format!("there is no {}", util::contract(&hook)),
    };
    notes.push(format!(
        "the daemon derives attention signals and {why}, so nothing it notices reaches \
         anybody unattended. Whatever is there is handed the event as JSON on stdin — \
         `hooks/on-attention-raised.sample` in the wsp tree is a working one, and \
         `wsp watch` is the same facts with a person in front of them"
    ));
}

/// Stand the pass down, so nothing reads its last tick as a reporter that died.
///
/// Called where the daemon ends on purpose — and it **keeps the ledger** and
/// drops only the claim to be reporting. Clearing the record outright was the
/// first version and it was wrong in the one case it exists for: this runs when
/// another daemon has taken the store, so the successor would find no ledger,
/// [`tick`] would prime, and every level standing at the moment of the hand-over
/// would be swallowed silently and for ever. Handing over is precisely when
/// continuity matters most.
///
/// `pid: 0` is the same statement `wsp watch --once` makes — a ledger, not a
/// reporter — so `cmd_watch::health` stops expecting ticks from it without
/// anything having to remember to forget it.
///
/// Not called on the reload path. An `exec` is the same daemon continuing, and
/// it is still reporting.
pub fn stand_down(store: &Store) {
    let Some(mut rec) = store.watches().get(KEY).cloned() else { return };
    if let Some(o) = rec.as_object_mut() {
        o.insert("pid".into(), json!(0));
    }
    store.set_watch(KEY, rec);
}

// ── A row at review that nothing will verify (wsp-980) ──────────────────────

/// The start of the id of the person's item about such a row.
const UNREADY_ITEM: &str = "m-unready-";

/// How the detail of such a row's level starts, which no other level's does.
const UNREADY: &str = "at review and not recorded ready";

/// A level for each row a running list verifies that sits at `review`, ahead of
/// the trunk, with no ready line for its tip: no verifier is ever started on it,
/// so it waits until somebody is told what records it.
///
/// [`Kind::Blocked`] and not [`Kind::Review`], which a run's governor is not
/// woken for. Settling, because a verifier's land moves the tip for a moment.
/// Not a row that lands by merge, nor a hold owing its land, which the run
/// retries itself.
fn unready(store: &Store) -> Vec<Signal> {
    use crate::worklist::{Landing, Reading};
    let running = crate::worklist::Running::read(store);
    let mut repos = None;
    let mut out = Vec::new();
    for t in store.tasks_shared().iter() {
        if t.status() != crate::model::Status::Review
            || !running.of(&t.id).is_some_and(|p| p.run)
            || crate::lands::by_merge(store, &t.id)
            || crate::verification::land_owed(t).is_some()
        {
            continue;
        }
        let repos = repos.get_or_insert_with(|| crate::worklist::Repos::new(store));
        let s = crate::worklist::member(store, repos, &t.id, Reading::Landed);
        if s.ready || !matches!(s.landing, Some(Landing::Ahead { .. })) {
            continue;
        }
        let index = crate::resolve::Index::new(store.projects());
        let to = crate::governors::seat_for(
            &store.governors(),
            &index,
            running.list_for(t),
            t.project.as_deref(),
            store.allocated_to(&t.id).as_deref(),
        )
        .map_or_else(|| crate::watch_levels::EVERYONE.to_string(), |seat| seat.scope);
        let detail = format!("{UNREADY}, so no verifier starts · {}", records_ready(&t.id));
        out.push(Signal::new(Kind::Blocked, &t.id, &detail).to(&to).settling());
    }
    out
}

/// The commands that record a row ready.
fn records_ready(id: &str) -> String {
    format!("`wsp submit {id}` from its seat, or `wsp review {id} \"…\"` in its tree")
}

/// The person's item for an [`unready`] row with no seat left, neither its own
/// nor a governor's: a level addressed to everyone reaches only a hook. Raised
/// once the level has been said, and acknowledged when the row stops being
/// unready.
///
/// Once per wait: the id carries when the level went up, so a row that stays
/// unready keeps an item the person dismissed, and one that left and came back,
/// with or without a ready line between, is raised again.
fn flag_unready(store: &Store, ledger: &Ledger, unready: &[Signal]) {
    use crate::message::{self, About, Message, Party};
    let over: Vec<String> = store
        .messages_shared()
        .values()
        .filter(|m| m.id.starts_with(UNREADY_ITEM) && m.needs_attention())
        .filter(|m| !unready.iter().any(|s| m.about.task() == Some(s.subject.as_str())))
        .map(|m| m.id.clone())
        .collect();
    for id in over {
        let _ = message::acknowledge(store, &id, &Party::wsp());
    }
    let levels = ledger.json();
    for s in unready {
        let level = &levels[s.key()];
        let Some(since) = level["since"].as_i64() else { continue };
        // The second half of the last test: a ledger that was lost starts every
        // age again, and an item still open is the one to keep.
        if s.to != crate::watch_levels::EVERYONE
            || level["told"] != true
            || !store.panes_for_task(&s.subject).is_empty()
            || store.messages_shared().values().any(|m| {
                m.id.starts_with(UNREADY_ITEM) && m.needs_attention() && m.about.task() == Some(s.subject.as_str())
            })
        {
            continue;
        }
        let text = format!(
            "{id}: {UNREADY}, so no verifier starts\n\n\
             No seat is left to record it. Run {fix}.",
            id = s.subject,
            fix = records_ready(&s.subject),
        );
        let mut m = Message::new(Party::wsp(), crate::message::Kind::Note, &text).about(About::Task(s.subject.clone()));
        // The shape of a message id: it ends in a `p…` segment.
        m.id = format!("{UNREADY_ITEM}{}-p{since}", s.subject);
        let _ = message::raise(store, &m);
    }
}

// ── Needs you: a message handed to the person (wsp-880) ─────────────────────

/// A level for each message queued for the person and not yet read, so a person
/// away from the panel learns of it (`wsp-1034`): [`Kind::Unanswered`] for an
/// ask, [`Kind::Flag`] for anything that takes no answer. Up while the leg is
/// `queued`, so it is said once and lowered when the message is read, answered
/// or withdrawn. Addressed to [`crate::watch_levels::EVERYONE`], the hook's
/// audience: no seat is woken for what is the person's.
///
/// The line names the sender and the verb that reads it, and none of the
/// message's own words: they are another person's, and a hook is a shell script
/// that may put its line on a lock screen.
fn handed(store: &Store) -> Vec<Signal> {
    use crate::cmd_message::{hub_box, is_muted, record_sender, waits_on_reading, HubBox, HubFacts};
    use wsp_store_contract::AskKind;
    hub_box(store, HubBox::Received)
        .iter()
        .filter(|(_, rec)| waits_on_reading(rec) && !is_muted(rec))
        .map(|(id, rec)| {
            let (kind, says) = match HubFacts::of(rec).kind {
                AskKind::Ask => (Kind::Unanswered, "asks you something"),
                _ => (Kind::Flag, "sent you a message"),
            };
            let sender = crate::sender::line(&record_sender(rec));
            Signal::new(kind, id, &format!("{sender} {says} · `wsp ask {id}` reads it")).of(id)
        })
        .collect()
}

/// What the agent seat queued for its person (`wsp ask queue`), as Needs you
/// on the person's own wsp lists it: each message received here to
/// `agent:<user>` at leg `queued` (not yet read) or `shown` (read, not yet
/// answered), oldest first, and one of those its sender then withdrew, until
/// the person has seen it so. Only the receiving end's inbox holds one, so it
/// is in this user's Needs you and nobody else's: the sender's wsp keeps it
/// in its sent box, and a seat's `wsp pending` lists the agent's inbox.
///
/// Each entry: `id` (the hub's), `for` (`person:<user>`), `from` (the hub's
/// stamp, `person:jesper` or `agent:jesper`), `sender` (wsp-992's sender line,
/// `Jesper's agent (agent:jesper)`), `kind`, `leg`, `why` (the agent's line),
/// `text`, `at`, and the verbs: `reply` answers it as the person, `shown` is
/// what the app runs once it has drawn it in focus.
pub fn needs_you(store: &Store) -> Vec<Value> {
    use crate::cmd_message::{agent_user, hub_box, waits_at, HubBox};
    use wsp_store_contract::Leg;
    let mut out: Vec<(i64, String, Value)> = Vec::new();
    for (id, rec) in hub_box(store, HubBox::Received) {
        if agent_user(&rec).is_none() || !waits_at(&rec, &[Leg::Queued, Leg::Shown]) || crate::cmd_message::is_muted(&rec) {
            continue;
        }
        let at = rec.get("at").and_then(|a| a.as_i64()).unwrap_or(0);
        let entry = needs_you_entry(&id, &rec);
        out.push((at, id, entry));
    }
    out.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    out.into_iter().map(|(_, _, e)| e).collect()
}

/// One entry of [`needs_you`]: the received record `rec` of the hub's message `id`.
pub fn needs_you_entry(id: &str, rec: &Value) -> Value {
    use crate::cmd_message::{agent_user, record_sender, HubFacts};
    let f = HubFacts::of(rec);
    let from = record_sender(rec);
    let at = rec.get("at").and_then(|a| a.as_i64()).unwrap_or(0);
    json!({
        "id": id, "for": format!("person:{}", agent_user(rec).unwrap_or_default()),
        "from": crate::sender::id(&from), "sender": crate::sender::line(&from),
        "kind": serde_json::to_value(f.kind).unwrap_or_default(), "leg": serde_json::to_value(f.leg).unwrap_or_default(),
        "why": f.why, "text": rec.get("text").and_then(|t| t.as_str()).unwrap_or_default(), "at": util::iso_at(at),
        "reply": (f.leg != wsp_store_contract::Leg::Withdrawn).then(|| format!("wsp reply {id} -")), "shown": format!("wsp ask shown {id}"),
    })
}

/// The line Needs you shows for one of [`needs_you`]'s entries: who it is
/// from (the sender line), the agent's line on why, and the verb.
pub fn needs_you_line(entry: &Value) -> String {
    let s = |k: &str| entry[k].as_str().unwrap_or_default().to_string();
    let verb = match s("kind").as_str() {
        "ask" => "asks",
        _ => "says",
    };
    let why = match entry["why"].as_str() {
        Some(w) => format!(" · your agent: {}", crate::cmd_message::quoted(w)),
        None => String::new(),
    };
    let then = match s("leg").as_str() {
        "withdrawn" => "withdrawn by its sender".to_string(),
        _ => format!("`{}` answers it as you", s("reply")),
    };
    format!("{} {verb} {}{why} · {then}", s("sender"), crate::cmd_message::quoted(s("text").trim_end()))
}

/// The fields an entry of [`needs_you`] carries on its ask in the local API
/// (the mirror's `hub:<id>`), as an open question for the person carries
/// them ([`crate::classify`]): `attention` = `needs-you`, `attention_text`
/// ([`needs_you_line`]), and `action`, **Reply** (`wsp reply <id> <sentence>`).
pub fn needs_you_fields(entry: &Value) -> Vec<(&'static str, String)> {
    use crate::classify::{Action, Attention, Button, Kind as Attn, Sentence};
    let args = vec![entry["id"].as_str().unwrap_or_default().to_string()];
    let reply = Button {
        label: "Reply".into(),
        verb: "reply".into(),
        args: args.clone(),
        sentence: Sentence::Needed,
        prefix: None,
        stdin: None,
        each: Vec::new(),
        confirm: false,
        then: Vec::new(),
    };
    let action = Action { verb: "reply".into(), args, sentence: Sentence::Needed, buttons: vec![reply], items: Vec::new(), open: 0 };
    let action = (entry["leg"] != "withdrawn").then_some(action);
    Attention { kind: Attn::NeedsYou, text: needs_you_line(entry), waiting_on: Vec::new(), due: None, action }.fields()
}

#[cfg(test)]
mod tests {
    use super::*;
    // The level addressed to nobody in particular, under its own name rather
    // than a re-export out here that nothing outside these tests reads.
    use crate::watch_levels::EVERYONE;
    use crate::model::{Group, Task, Worklist, WorklistStatus};

    /// A source that answers with whatever the test is holding.
    ///
    /// A dozen lines, and that is the argument for [`Source`] asking for a
    /// level set rather than for news: the settle rule, the addressing, the
    /// ledger's survival and the hook are all driven here without a backend
    /// socket, on a machine where `wsp verify` may be running with no backend at
    /// all.
    ///
    /// **It addresses what it answers with, out of the store, exactly as
    /// [`Poll`] does.** That is not decoration: the address is now read *with*
    /// the level rather than worked out where the level is sent, so a fake that
    /// left it blank would be a fake that is wrong about the one behaviour half
    /// of these tests are about — `fake.rs`'s own warning, that a fake encoding
    /// a false belief makes tests green on a lie, arriving inside this file.
    struct Fake<'a>(&'a Store, Vec<Signal>);

    impl Source for Fake<'_> {
        fn sample(&mut self) -> Vec<Signal> {
            let index = crate::resolve::Index::new(self.0.projects());
            let governors = self.0.governors();
            let lists = crate::worklist::Running::read(self.0);
            self.1
                .iter()
                .map(|s| match self.0.task(&s.subject) {
                    Some(t) => s.clone().to(&crate::governors::seat_for(&governors, &index, lists.list_for(&t), t.project.as_deref(), self.0.allocated_to(&t.id).as_deref())
                        .map(|s| s.scope)
                        .unwrap_or_else(|| EVERYONE.to_string())),
                    None => s.clone(),
                })
                .collect()
        }

        /// The pass reads [`Scope::machine`], so nothing is ever out of scope
        /// and a move arrives as the address changing under a standing level.
        fn routing(&self) -> crate::watch_levels::Routing {
            crate::watch_levels::Routing::Machine
        }
    }

    fn store(tag: &str) -> (util::Isolated, Store) {
        let env = util::isolated(&format!("attention-{tag}"));
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        (env, store)
    }

    fn task(store: &Store, id: &str, project: Option<&str>) {
        let mut t = Task::new("a task", id);
        t.project = project.map(str::to_string);
        store.save_task(&t).unwrap();
    }

    fn stall(subject: &str) -> Signal {
        Signal::new(Kind::NeedsAPerson, subject, "w1:p1 · no turn running")
    }

    /// **`wsp-418`: an ask escalated past `primary:<user>` is shown under that
    /// user** — the level's line says `for ed`, and the event carries who.
    #[test]
    fn an_ask_escalated_past_a_primary_is_shown_for_its_user() {
        let (_env, store) = store("for-user");
        task(&store, "e-1", None);
        let mut q = crate::message::Message::question(
            crate::message::Party::seat("primary:ed"),
            crate::message::Kind::Note,
            "which way?",
            crate::message::Waiting::new("w1:p1", "e-1"),
        )
        .about(crate::message::About::Task("e-1".into()));
        q.for_person = true;
        q.person = Some("ed".into());
        crate::message::raise(&store, &q).unwrap();
        let mut sig = Signal::new(Kind::Unanswered, "e-1", "w1:p1 waiting · which way?");
        sig.record = Some(q.id.clone());
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![sig, stall("e-1")]), 60);

        let sent = store.events_of("attention-raised");
        let line = sent.iter().find(|v| v["signal"] == "unanswered").expect("the ask is raised");
        assert_eq!(line["for"], "ed", "under its user");
        assert!(line["text"].as_str().unwrap().starts_with("for ed · "), "{}", line["text"]);
        let other = sent.iter().find(|v| v["signal"] != "unanswered").expect("a stall");
        assert!(other.get("for").is_none(), "a level that is nobody's in particular is not shown for anyone");
    }

    /// Every `attention-*` line in the log, oldest first.
    fn delivered(store: &Store) -> Vec<Value> {
        let mut out = store.events_of("attention-raised");
        out.extend(store.events_of("attention-cleared"));
        out
    }

    /// **The thing the task is about.** Nobody ran a command; the pass ran on a
    /// timer and the fact left the process.
    #[test]
    fn a_stall_nobody_asked_about_reaches_the_event_log() {
        let (_env, store) = store("reaches");
        task(&store, "a-1", None);
        let mut pass = Pass::new();

        // Primed on a quiet machine, so the first tick has nothing to say.
        assert!(tick(&store, &mut pass, &mut Fake(&store, vec![]), 0).is_empty());

        let mut src = Fake(&store, vec![stall("a-1")]);
        let out = tick(&store, &mut pass, &mut src, 60);
        assert_eq!(out.len(), 1, "the stall is news");
        let sent = delivered(&store);
        assert_eq!(sent.len(), 1, "and it was written where a hook can see it");
        assert_eq!(sent[0]["about"], "a-1");
        assert_eq!(sent[0]["shape"], "signal", "a level, so nothing is owed back");
        assert_eq!(sent[0]["edge"], "up");
    }

    /// Emit on change, never on state — the question this task blocked on, as
    /// an assertion. *"What stops it re-raising every fifteen minutes?"* It
    /// never raises at all; it is a level that is either up or down.
    #[test]
    fn a_level_that_stays_up_is_delivered_once_and_never_again() {
        let (_env, store) = store("once");
        task(&store, "a-1", None);
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);

        let mut src = Fake(&store, vec![stall("a-1")]);
        assert_eq!(tick(&store, &mut pass, &mut src, 60).len(), 1);
        for t in 2..20 {
            assert!(tick(&store, &mut pass, &mut src, t * 60).is_empty(), "tick {t} said it again");
        }
        assert_eq!(delivered(&store).len(), 1, "one hook call for one fact");
    }

    /// The predicate going false is the only thing that clears it, and the
    /// clearing is itself news: *do not go and prod that agent.*
    #[test]
    fn the_predicate_going_false_is_what_lowers_it() {
        let (_env, store) = store("clears");
        task(&store, "a-1", None);
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![stall("a-1")]), 60);

        let out = tick(&store, &mut pass, &mut Fake(&store, vec![]), 120);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].edge, Edge::Down);
        let sent = store.events_of("attention-cleared");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["held"], 60, "and it says how long it was up");
    }

    /// **An install must not re-announce the machine.** The daemon `exec`s
    /// itself whenever one lands, so the in-memory half of this is gone several
    /// times a day; a ledger that did not survive would put every standing
    /// stall on somebody's phone on each one.
    #[test]
    fn a_daemon_that_restarts_does_not_announce_what_it_already_said() {
        let (_env, store) = store("restart");
        task(&store, "a-1", None);
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        assert_eq!(tick(&store, &mut pass, &mut Fake(&store, vec![stall("a-1")]), 60).len(), 1);

        // The exec: a new process, a new `Pass`, the same store.
        let mut after = Pass::new();
        assert!(
            tick(&store, &mut after, &mut Fake(&store, vec![stall("a-1")]), 120).is_empty(),
            "the same stall arrived twice"
        );
        // And the far side still knows enough to report it clearing, which is
        // the case a ledger holding only timings would have lost.
        assert_eq!(tick(&store, &mut after, &mut Fake(&store, vec![]), 180).len(), 1);
    }

    /// Say the ledger on disk was written by some other build, which is what
    /// every ledger the daemon reads after an install is.
    fn written_by_another_build(store: &Store) {
        let mut rec = store.watches().get(KEY).cloned().expect("there is a ledger to restamp");
        rec.as_object_mut().unwrap().insert("build".into(), json!("another-build"));
        store.set_watch(KEY, rec);
    }

    /// The ledger remembers by id, so a renumbering has to reach it.
    ///
    /// Nothing here is emitted twice, and that is the whole assertion. Left
    /// behind, the ledger's copy of the old id makes the next tick read one
    /// standing level as two events — a fall under the name that has gone and
    /// a rise under the one that replaced it — so a person is interrupted
    /// again about a task they were already told about, and the falling half
    /// is addressed to everybody because nothing answers to its subject.
    ///
    /// Asserted through [`Store::state_files_with_ids`] rather than beside it:
    /// a test keeping its own copy of a hand-kept list is the same mistake with
    /// a green tick over it.
    #[test]
    fn a_level_standing_when_its_task_is_renumbered_is_not_reported_all_over_again() {
        assert!(
            Store::state_files_with_ids().contains(&"watches.json"),
            "the attention ledger is keyed by task id and lives in this file",
        );

        let (_env, store) = store("renumbered");
        task(&store, "t-260815-014", Some("worklist"));
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![stall("t-260815-014")]), 60);
        assert_eq!(store.events_of("attention-raised").len(), 1, "told once, as it should be");

        let map = std::collections::BTreeMap::from([(
            "t-260815-014".to_string(),
            "worklist-002".to_string(),
        )]);
        store.rename_tasks(&map).unwrap();

        // The source computes its subjects from the store, so after the rename
        // it says the same thing under the new name.
        let emits = tick(&store, &mut pass, &mut Fake(&store, vec![stall("worklist-002")]), 120);
        assert!(
            emits.is_empty(),
            "the same level under its new name is not a change: {emits:?}",
        );
        assert_eq!(store.events_of("attention-raised").len(), 1, "and nobody is told twice");
        assert!(
            store.events_of("attention-cleared").is_empty(),
            "least of all that the work stopped needing them",
        );
    }

    /// A signal is derived, so it is **never a record**. `wsp-095`'s answer to
    /// this task's own stated fear: a queued level is a fact that has stopped
    /// being true sitting on a panel.
    #[test]
    fn nothing_the_pass_derives_is_ever_stored_as_a_message_or_a_flag() {
        let (_env, store) = store("nostore");
        task(&store, "a-1", None);
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![stall("a-1")]), 60);

        assert!(store.messages().is_empty(), "a level is not a message");
        assert!(store.flags().is_empty(), "and it is not a hand somebody raised");
    }

    /// Addressed per signal by the walk a raised hand uses, so a governor is
    /// told about its own scope and nobody is told about everything.
    #[test]
    fn a_signal_is_addressed_to_the_seat_that_answers_for_its_subject() {
        let (_env, store) = store("address");
        task(&store, "a-1", Some("robustness"));
        task(&store, "b-1", None);
        store.set_governor(
            "robustness",
            json!({ "workspace": "w9", "pane": "w9:p1", "host": util::hostname() }),
        );
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![stall("a-1"), stall("b-1")]), 60);

        let sent = store.events_of("attention-raised");
        let to = |about: &str| {
            sent.iter()
                .find(|v| v["about"] == about)
                .map(|v| v["to"].as_str().unwrap_or_default().to_string())
                .expect("delivered")
        };
        assert_eq!(to("a-1"), "robustness", "the seat that governs it");
        assert_eq!(to("b-1"), EVERYONE, "and no seat above it means a person, not nowhere");
    }

    /// **`worklist-039`, driven through the pass that actually reaches a
    /// phone.**
    ///
    /// A hook is `~/wsp/hooks/on-<kind>` handed one line, and the only thing it
    /// can filter on is `to`. So the fact that matters is not whether each edge
    /// is correct on its own — both were — but whether the *pair* reaches one
    /// seat. On 2026-08-20, against a fake backend with one flag and one worklist
    /// finishing under it, the log read
    ///
    ///     attention-raised   to=phase-four  flag demo-001  held=0
    ///     attention-cleared  to=demo        flag demo-001  held=181
    ///
    /// — a seat told a hand went up and never told it came down, and a seat
    /// told a hand came down that it had never been told went up. Neither could
    /// tell from what it held.
    ///
    /// Asserted as a balance rather than as three expected lines, because the
    /// failure is a property of the set and any single line looks right.
    #[test]
    fn a_seat_is_never_told_a_level_cleared_that_it_was_not_told_was_raised() {
        let (_env, store) = store("routing");
        task(&store, "a-1", Some("robustness"));
        store.set_governor(
            "robustness",
            json!({ "workspace": "w9", "pane": "w9:p1", "host": util::hostname() }),
        );
        store.set_governor("tonight", json!({ "workspace": "w3", "pane": "w3:p1", "host": util::hostname() }));
        let mut w = Worklist::new("tonight", "tonight");
        w.set_status(WorklistStatus::Running);
        w.set_groups(&[Group { members: vec!["a-1".into()], ..Default::default() }]);
        store.save_worklist(&w).unwrap();

        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![stall("a-1")]), 60);
        assert_eq!(store.events_of("attention-raised")[0]["to"], "tonight");

        // The list finishes, so the same task now answers to the project chain.
        // Nothing about the level changed and nothing left the pass's scope:
        // `Scope::machine` has no boundary.
        w.set_status(WorklistStatus::Done);
        store.save_worklist(&w).unwrap();
        tick(&store, &mut pass, &mut Fake(&store, vec![stall("a-1")]), 120);

        // And now it clears, wherever it is.
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 180);

        let seats = |kind: &str| {
            store
                .events_of(kind)
                .iter()
                .map(|v| v["to"].as_str().unwrap_or_default().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(seats("attention-cleared"), vec!["robustness".to_string()]);
        assert_eq!(
            seats("attention-raised"),
            vec!["tonight".to_string(), "robustness".to_string()],
            "the seat that gains a standing level is told about it, in the words it would have had anyway"
        );
        let moved = store.events_of("attention-moved");
        assert_eq!(moved.len(), 1, "and the seat that lost it is told once, and not that it cleared");
        assert_eq!(moved[0]["to"], "tonight");
        assert_eq!(moved[0]["moved_to"], "robustness", "which is the only thing it can act on");
        assert_eq!(moved[0]["held"], 60, "and how long the hand had been up while it was theirs");
    }

    /// `attention-moved` is its own hook kind and not a `cleared` with a field
    /// on it. A hook is found by name, so folding a move into the clearing
    /// would hand every hook that exists today a hand-lowered event for a hand
    /// that is still up — which is the fault, delivered by the fix.
    #[test]
    fn a_move_is_a_hook_of_its_own_rather_than_a_clearing_with_a_field_on_it() {
        assert_eq!(event_kind(Edge::Up), "attention-raised");
        assert_eq!(event_kind(Edge::Down), "attention-cleared");
        assert_eq!(event_kind(Edge::Left), "attention-moved");
    }

    /// The routing rule a worklist adds, on the surface that runs unattended.
    ///
    /// `worklist-005`: a member of tonight's run is answered for by whoever is
    /// running it, not by whoever governs the project it happens to live in.
    /// Asserted here because the live check of it on 2026-08-19 could not
    /// exercise it — the running list had no seat, so the flag fell through to
    /// the project chain, correctly and without testing anything.
    #[test]
    fn a_member_of_a_running_worklist_is_answered_for_by_the_list() {
        let (_env, store) = store("worklist");
        task(&store, "a-1", Some("robustness"));
        store.set_governor(
            "robustness",
            json!({ "workspace": "w9", "pane": "w9:p1", "host": util::hostname() }),
        );
        store.set_governor(
            "tonight",
            json!({ "workspace": "w3", "pane": "w3:p1", "host": util::hostname() }),
        );
        let mut w = Worklist::new("tonight", "tonight");
        w.set_status(WorklistStatus::Running);
        w.set_groups(&[Group { members: vec!["a-1".into()], ..Default::default() }]);
        store.save_worklist(&w).unwrap();

        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![stall("a-1")]), 60);
        assert_eq!(store.events_of("attention-raised")[0]["to"], "tonight");
    }

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// `a-1` at review in a running list, its tree one commit ahead of the
    /// trunk with no ready line and no seat. The tree.
    fn unready_row(env: &util::Isolated, store: &Store) -> std::path::PathBuf {
        let repo = env.path("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::testkit::repo(&repo);
        git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        let tree = repo.join(".worktrees").join("a-1");
        git(&repo, &["worktree", "add", "--quiet", "-b", "a-1", &tree.display().to_string()]);
        git(&tree, &["commit", "--quiet", "--allow-empty", "-m", "work"]);
        let mut p = crate::model::Project::new("wsp");
        p.roots = vec![repo.display().to_string()];
        store.save_project(&p).unwrap();
        task(&store, "a-1", Some("wsp"));
        let mut t = store.find_task("a-1").unwrap();
        t.status_raw = "review".into();
        store.save_task(&t).unwrap();
        let mut w = Worklist::new("tonight", "tonight");
        w.set_status(WorklistStatus::Running);
        w.set_groups(&[Group { members: vec!["a-1".into()], agent: "claude".into(), ..Default::default() }]);
        store.save_worklist(&w).unwrap();
        tree
    }

    /// The person's open items about unready rows.
    fn unready_items(store: &Store) -> Vec<crate::message::Message> {
        crate::message::raised(store).into_iter().filter(|m| m.id.starts_with(UNREADY_ITEM)).collect()
    }

    /// **`wsp-980`: a run's row at review with no ready line is never silent.**
    /// Its governor is told the commands; with no seat left at all, the person
    /// is; and the item goes once the row is recorded ready.
    #[test]
    fn a_row_at_review_not_recorded_ready_is_raised_with_its_fix() {
        let (env, store) = store("unready");
        // Primed on a quiet machine, so what appears afterwards is news.
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        let tree = unready_row(&env, &store);
        let items = || unready_items(&store);
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 60);
        assert!(items().is_empty(), "not while it settles");
        let out = tick(&store, &mut pass, &mut Fake(&store, vec![]), 60 + SETTLE);
        let said = &out.iter().find(|e| e.signal.subject == "a-1").expect("raised").signal;
        assert!(said.detail.contains("`wsp submit a-1`") && said.detail.contains("`wsp review a-1"), "{}", said.detail);
        assert_eq!(items().len(), 1, "no seat is left, so it is the person's");
        assert!(items()[0].text.contains("`wsp review a-1"), "{}", items()[0].text);

        // A governor takes the seat: the level is theirs.
        store.set_governor("tonight", json!({ "workspace": "w3", "pane": "w3:p1", "host": util::hostname() }));
        assert_eq!(unready(&store)[0].to, "tonight");

        let tip = git(&tree, &["rev-parse", "HEAD"]);
        let mut t = store.find_task("a-1").unwrap();
        t.log(&format!("{} {tip} on a-1", crate::repair::READY));
        store.save_task(&t).unwrap();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), SETTLE + 120);
        assert!(unready(&store).is_empty(), "recorded ready: a verifier is owed");
        assert!(items().is_empty(), "and the person's item is gone");
    }

    /// **`wsp-980`: wsp closing the item does not use up the row's one raise.**
    /// A row that leaves and comes back with no ready line has an item again; one
    /// the person dismissed stays dismissed only while the row never left.
    #[test]
    fn a_row_unready_again_without_a_ready_line_is_raised_again() {
        let (env, store) = store("unready-again");
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        unready_row(&env, &store);
        let mut at = 0;
        let mut after = |secs: i64, said: Vec<Signal>| {
            at += secs;
            tick(&store, &mut pass, &mut Fake(&store, said), at);
            unready_items(&store)
        };
        let status = |word: &str| {
            let mut t = store.find_task("a-1").unwrap();
            t.status_raw = word.into();
            store.save_task(&t).unwrap();
        };
        after(60, vec![]);
        assert_eq!(after(SETTLE, vec![]).len(), 1);

        // `blocked` is also a level of the source's, under the same key.
        for (word, said) in [("doing", vec![]), ("blocked", vec![Signal::new(Kind::Blocked, "a-1", "asks")])] {
            status(word);
            assert!(after(60, said).is_empty(), "{word}: wsp closes its item");
            status("review");
            assert!(after(60, vec![]).is_empty(), "{word}: it settles again");
            assert_eq!(after(SETTLE, vec![]).len(), 1, "{word}: and is raised again");
        }

        let id = unready_items(&store)[0].id.clone();
        crate::message::acknowledge(&store, &id, &crate::message::Party::wsp()).unwrap();
        assert!(after(SETTLE, vec![]).is_empty(), "dismissed, and the row never left");
        status("doing");
        after(60, vec![]);
        status("review");
        after(60, vec![]);
        assert_eq!(after(SETTLE, vec![]).len(), 1, "a new wait");
    }

    /// **The sink, driven rather than described.** `wsp-095` Part 5 says the
    /// hook is the escape to anything louder because a desktop notification is
    /// already an executable file. This is that claim executed: a script in
    /// `hooks/`, a tick, and the payload on its stdin.
    #[test]
    fn the_hook_is_run_with_the_signal_on_its_stdin() {
        let (env, store) = store("hook");
        task(&store, "a-1", None);
        let landed = env.path("landed");
        let hook = env.home().join("hooks/on-attention-raised");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        wsp_testkit::script(&hook, &format!("#!/bin/sh\ncat > {}\n", landed.display()));

        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![stall("a-1")]), 60);

        let got = std::fs::read_to_string(&landed).expect("the hook ran");
        let v: Value = serde_json::from_str(&got).expect("and was handed JSON");
        assert_eq!(v["kind"], "attention-raised");
        assert_eq!(v["data"]["about"], "a-1");
        assert_eq!(v["data"]["to"], EVERYONE);
    }

    /// The loud reading, carried all the way to the sink.
    ///
    /// This is the whole reason the task exists: `quiet_note`'s `State::Blocked`
    /// arm is the one signal wsp computes that genuinely needs a person, it
    /// deliberately skips every threshold, and until now nothing carried it
    /// anywhere. A hook reads `kind` to decide whether to make a noise, so the
    /// promotion has to survive the envelope.
    #[test]
    fn a_modal_holding_the_keyboard_arrives_as_direction_and_not_as_a_note() {
        let (_env, store) = store("loud");
        task(&store, "a-1", None);
        let blocked = Signal::new(
            Kind::NeedsAPerson,
            "a-1",
            "w1:p1 · stopped on a prompt only a person can answer",
        )
        .loud();
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![blocked]), 60);

        let sent = store.events_of("attention-raised");
        assert_eq!(sent[0]["kind"], "direction", "the only kind that may reach a person at once");
        assert_eq!(sent[0]["shape"], "signal");
    }

    /// The daemon's ledger is a reporter's, not a pull caller's, so `doctor`
    /// may say when it stopped — and it is marked, so `doctor` offers the
    /// repair that works.
    #[test]
    fn the_pass_registers_as_something_that_can_be_reported_as_having_stopped() {
        let (_env, store) = store("register");
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);

        let rec = store.watches().get(KEY).cloned().expect("registered");
        assert_eq!(rec["daemon"], true);
        assert_eq!(rec["pid"], std::process::id(), "a process claimed to keep looking");

        stand_down(&store);
        let after = store.watches().get(KEY).cloned().expect("the ledger stays");
        assert_eq!(after["pid"], 0, "a clean exit takes the claim back");
        assert!(after.get("ledger").is_some());
    }

    /// **A hand-over must not swallow the machine.** Standing down used to clear
    /// the record, so the daemon taking over found no ledger, primed, and lost
    /// every level that was standing at that moment — silently, and for ever,
    /// which is the exact failure this file was written to remove.
    #[test]
    fn handing_the_store_to_another_daemon_carries_the_ledger_across() {
        let (_env, store) = store("handover");
        task(&store, "a-1", None);
        let mut pass = Pass::new();
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 0);
        tick(&store, &mut pass, &mut Fake(&store, vec![stall("a-1")]), 60);
        stand_down(&store);

        // The successor. It knows the stall was already said, and it still
        // knows enough to report it clearing.
        let mut next = Pass::new();
        assert!(tick(&store, &mut next, &mut Fake(&store, vec![stall("a-1")]), 120).is_empty());
        assert_eq!(tick(&store, &mut next, &mut Fake(&store, vec![]), 180).len(), 1, "the clearing was lost");
    }

    /// It is a passenger on the daemon's loop and keeps its own time, so a
    /// busy fleet waking the daemon every second does not turn a minute's job
    /// into a per-event one.
    #[test]
    fn the_pass_keeps_its_own_interval_rather_than_the_loops() {
        let (_env, store) = store("due");
        let mut pass = Pass::new();
        assert!(pass.due(0), "a fresh daemon looks at once, whatever the clock says");
        tick(&store, &mut pass, &mut Fake(&store, vec![]), 1_000);
        assert!(!pass.due(1_030));
        assert!(pass.due(1_000 + EVERY));
    }

    fn put_level(store: &Store, s: &Signal) {
        let mut rec = store.watches().get(KEY).cloned().unwrap_or(json!({ "ledger": {}, "build": crate::base::stamp::build_stamp(), "pid": 0 }));
        let mut v = s.json();
        v["since"] = json!(0);
        v["told"] = json!(true);
        rec["ledger"][s.key()] = v;
        store.set_watch(KEY, rec);
        let mut wake = store.watches().get("wake:compounding").cloned().unwrap_or(json!({ "wake": true, "spool": [] }));
        let n = wake["spool"].as_array().unwrap().len();
        wake["spool"].as_array_mut().unwrap().push(
            json!({ "seq": n + 1, "at": 0, "class": "news", "text": "", "edge": "up", "held": 0, "to": "everyone", "signal": s.json() }),
        );
        store.set_watch("wake:compounding", wake);
    }

    /// `wsp-649`: what a despawn drops is the seat's levels, in the ledger and
    /// in the spool, and nothing else on the row.
    #[test]
    fn a_despawned_seat_takes_its_levels_and_the_wake_spooled_for_them() {
        let (_env, store) = store("gone");
        task(&store, "a-1", None);
        put_level(&store, &Signal::new(Kind::NeedsAPerson, "a-1", "cpd-9 · no turn running"));
        put_level(&store, &Signal::new(Kind::Review, "a-1", "ready"));
        put_level(&store, &Signal::new(Kind::NeedsAPerson, "a-2", "cpd-8 · no turn running"));

        let dropped = seat_gone(&store, Some("a-1"), Some("cpd-9"));
        assert!(dropped.iter().any(|d| d == "daemon/ledger/needs-a-person:a-1"), "{dropped:?}");
        let rec = store.watches()[KEY].clone();
        let keys: Vec<&String> = rec["ledger"].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["needs-a-person:a-2", "review:a-1"], "the row's review and another seat's stall stay");
        assert_eq!(rec["standing"], 2);
        let spooled = store.watches()["wake:compounding"]["spool"].as_array().unwrap().len();
        assert_eq!(spooled, 2, "the review and the other seat's stall are still owed");
    }

    /// `wsp-649`: with no seat named — a park, a cancel — every seat-shaped
    /// level on the row goes, and the doctor's key clears one by itself.
    #[test]
    fn a_row_let_go_of_loses_its_seat_levels_and_a_key_forgets_one() {
        let (_env, store) = store("row");
        put_level(&store, &Signal::new(Kind::NeedsAPerson, "a-1", "cpd-9 · no turn running"));
        put_level(&store, &Signal::new(Kind::AgentGone, "a-1", "cpd-9 · the pane is gone"));
        put_level(&store, &Signal::new(Kind::Blocked, "a-1", "asks"));
        let gone = seat_gone(&store, Some("a-1"), None);
        assert_eq!(gone.iter().filter(|g| g.starts_with("daemon/ledger/")).count(), 2, "{gone:?}");
        assert!(store.watches()[KEY]["ledger"].get("blocked:a-1").is_some());

        put_level(&store, &Signal::new(Kind::NeedsAPerson, "a-3", "cpd-3 · no turn running"));
        assert!(forget_level(&store, "w1:p1").is_none(), "not a ledger key");
        let one = forget_level(&store, "daemon/ledger/needs-a-person:a-3").unwrap();
        assert_eq!(one[0], "daemon/ledger/needs-a-person:a-3");
        assert!(store.watches()[KEY]["ledger"].get("needs-a-person:a-3").is_none());
    }

    /// `wsp-649`: the doctor names the entry and the command that clears it.
    #[test]
    fn doctor_names_a_level_held_for_a_gone_seat_with_the_command_that_clears_it() {
        let (_env, store) = store("doctor");
        put_level(&store, &Signal::new(Kind::NeedsAPerson, "a-1", "cpd-9 · no turn running"));
        let found = orphans(&store);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "daemon/ledger/needs-a-person:a-1");
        assert!(found[0].1.contains("wsp watch --forget daemon/ledger/needs-a-person:a-1"), "{}", found[0].1);
    }

    /// `wsp-649`: a seat's agent record gets its end and is not read as sitting
    /// in the seat any more.
    #[test]
    fn an_ended_agent_is_no_longer_the_one_in_its_seat() {
        let (_env, store) = store("ended");
        store.set_agent("a-1", json!({ "seat": "cpd-9", "started": "2026-11-15T00:00:00Z" }));
        assert_eq!(store.agent_in_seat("cpd-9").as_deref(), Some("a-1"));
        assert_eq!(store.end_agents_in("cpd-9"), ["a-1"]);
        assert!(store.agents_held()["a-1"]["ended"].is_string());
        assert_eq!(store.agent_in_seat("cpd-9"), None);
        assert!(store.end_agents_in("cpd-9").is_empty(), "an end is kept, not moved");
    }
}
