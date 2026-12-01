//! The one door between core wsp and a shared-work add-on (the hub's spoke).
//!
//! Core wsp runs alone: a person's rows, lists, seats and runs on their own
//! machine. Work shared with other people is an add-on that plugs in here. Core
//! asks it the few things only it can answer (may this shared row be claimed,
//! who drives this shared list, is this member running on somebody else's
//! machine, is this verb refused because another user holds the row, where does
//! a message for another user go) and never names the add-on's modules.
//!
//! [`SharedWork`] is that interface. Every method has a default that is the
//! standalone answer, so a wsp with nothing installed behaves exactly as a wsp
//! with no login always has: nothing is leased, every list is driven here,
//! nothing is held elsewhere, nothing is refused, no message leaves the
//! machine. The add-on answers the same way for a private row, and whenever it
//! is not logged in or is switched off ([`SharedWork::active`]).
//!
//! Like the other hooks the binary fills (`cmd_checkout::install_engine`,
//! `outputs::install`), the add-on is installed once by `main`, before any
//! verb runs ([`install`]); [`get`] hands back the installed one, or the
//! standalone default. The types that cross ([`Held`], [`Drives`], [`Member`],
//! [`Elsewhere`], [`Outgoing`], [`Incoming`], [`Lent`], [`Hand`]) are plain data
//! with no logic, and none is a type of the hub's wire, so the add-on can live
//! in a crate of its own that depends on this one and not the other way round,
//! and speak to its hub in whatever types it likes.
//!
//! A test that needs an add-on saying something in particular installs one on
//! its own thread for as long as a guard lives ([`scoped`]): tests run in
//! threads of one process, and a process-wide install would leak into the
//! tests beside it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use serde_json::Value;
use wsp_store_contract::{AskKind, Deliver, Leg, Principal, SeatId, Token};

use crate::model::{WorkspaceId, Worklist};
use crate::store::Store;

/// A lease the add-on took for a row: its fencing token and when it runs out,
/// in epoch seconds. Written into the claim by [`SharedWork::stamp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub token: Token,
    pub expires: i64,
}

/// Whether the run advances a list on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drives {
    /// Advance it: a private list, a shared one this machine drives, or no
    /// add-on (the standalone case).
    Here,
    /// Another user's machine drives it, or is the one that may.
    Elsewhere(String),
    /// Not advanced this turn, in words: the hub did not answer, or the add-on
    /// is switched off.
    NotYet(String),
}

/// What the run does about one member of a list it drives, before starting it.
#[derive(Debug)]
pub enum Member {
    /// No lease to take: a private row, or no add-on.
    Free,
    /// Leased to this machine's user; the spawn's claim takes it again.
    Leased(Held),
    /// Another user's machine holds it: it runs there.
    Elsewhere(String),
    /// Not started this turn, in words.
    NotYet(String),
}

/// What the add-on knows to be another user's: rows held or kept on another
/// machine, and shared lists with the user who drives each.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Elsewhere {
    pub rows: BTreeSet<String>,
    /// List -> the user it was last read as driven by.
    pub lists: BTreeMap<String, String>,
}

/// What the add-on knows of one shared row here without dialling: who holds
/// its lease (a user, the machine where known, until when), whether that is
/// this user on this machine, and whether the row is kept here only as the
/// shared side's head (a stub `wsp show --fetch` brings whole). Plain data,
/// engine-agnostic: the feed's row fields and `show --json` are made from it
/// ([`fields_of`], [`json_of`]).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RowFacts {
    /// The user whose lease holds the row, as last heard.
    pub held_by: Option<String>,
    /// The name of the machine that holds it, where the shared side said.
    pub held_on: Option<String>,
    /// When that lease runs out, epoch seconds, where known.
    pub held_until: Option<i64>,
    /// Leased by this user on this machine.
    pub held_here: bool,
    /// Kept here as the shared side's head only, not whole.
    pub head_only: bool,
}

/// "Mine", defined once: a shared row leased by this user on this machine, or
/// allocated (`for`) to this user (`user`, the add-on's [`SharedWork::user`]).
pub fn mine(facts: &RowFacts, for_user: Option<&str>, user: Option<&str>) -> bool {
    facts.held_here || (for_user.is_some_and(|f| !f.is_empty()) && for_user == user)
}

/// A shared row's facts as the feed row's string fields: `mine` and
/// `head_only` (`"true"`/`"false"`) always, `held_by`, `held_on` and
/// `held_until` (ISO 8601 UTC) where known.
pub fn fields_of(facts: &RowFacts, mine: bool) -> Vec<(&'static str, String)> {
    let mut out = vec![(FIELD_MINE, mine.to_string()), (FIELD_HEAD_ONLY, facts.head_only.to_string())];
    if let Some(u) = &facts.held_by {
        out.push((FIELD_HELD_BY, u.clone()));
    }
    if let Some(m) = &facts.held_on {
        out.push((FIELD_HELD_ON, m.clone()));
    }
    if let Some(t) = facts.held_until {
        out.push((FIELD_HELD_UNTIL, crate::util::iso_at(t)));
    }
    out
}

/// The same facts as `show --json`'s keys: `mine` and `head_only` booleans,
/// `held_by`, `held_on`, `held_until` strings or `null`.
pub fn json_of(facts: &RowFacts, mine: bool) -> Vec<(&'static str, Value)> {
    vec![
        (FIELD_MINE, Value::Bool(mine)),
        (FIELD_HEAD_ONLY, Value::Bool(facts.head_only)),
        (FIELD_HELD_BY, facts.held_by.clone().map(Value::String).unwrap_or(Value::Null)),
        (FIELD_HELD_ON, facts.held_on.clone().map(Value::String).unwrap_or(Value::Null)),
        (FIELD_HELD_UNTIL, facts.held_until.map(|t| Value::String(crate::util::iso_at(t))).unwrap_or(Value::Null)),
    ]
}

/// The feed row's field and `show --json`'s key: see [`mine`].
pub const FIELD_MINE: &str = wsp_view::common::key::MINE;
/// The feed row's field and `show --json`'s key: kept as a head only.
pub const FIELD_HEAD_ONLY: &str = wsp_view::common::key::HEAD_ONLY;
/// The feed row's field and `show --json`'s key: the user holding the lease.
pub const FIELD_HELD_BY: &str = wsp_view::common::key::HELD_BY;
/// The feed row's field and `show --json`'s key: the holding machine's name.
pub const FIELD_HELD_ON: &str = wsp_view::common::key::HELD_ON;
/// The feed row's field and `show --json`'s key: when the lease runs out.
pub const FIELD_HELD_UNTIL: &str = wsp_view::common::key::HELD_UNTIL;

/// A message leaving this machine for another user's: the address it is for
/// (`to`), who sends it (`from`, an address or `wsp`), the sending seat's pane
/// when a seat sends it, the words, and the id of the message it replies to;
/// whether it speaks as this user's agent, what it is (`kind`) and how the
/// recipient's agent hands it to its person (`deliver`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub to: String,
    pub from: String,
    pub seat: Option<String>,
    pub text: String,
    pub re: Option<String>,
    /// Speak as this user's agent (the hub stamps `agent:<user>`). Set only
    /// where the sending pane is the recorded agent seat
    /// (`cmd_whoami::speaks_as`, read by `cmd_message::off_machine`), never
    /// from an argument.
    pub as_agent: bool,
    pub kind: AskKind,
    pub deliver: Deliver,
    /// The id of the message this one corrects (wsp-651); who may is the hub's guard.
    pub corrects: Option<String>,
}

impl Outgoing {
    /// A tell from the connection's own principal, handed over when the
    /// person is next active: what every message was before `as_agent`,
    /// `kind` and `deliver`.
    pub fn tell(to: String, from: String, seat: Option<String>, text: String, re: Option<String>) -> Outgoing {
        Outgoing { to, from, seat, text, re, as_agent: false, kind: AskKind::Tell, deliver: Deliver::WhenActive, corrects: None }
    }
}

/// A message the hub carries, as the add-on hands it to core: its id (the
/// hub's, which a reply names), the address it is for, the user it was routed
/// to, the sending user, the sender's address and seat, the words, and what it
/// replies to; the principal the hub stamped on it (`by`), what it is, how it
/// is handed to its person, where it is on its two legs, who answered it and
/// the agent's line on why it queued it. What `cmd_message::receive` takes
/// (one sent here), and what [`SharedWork::leg`] and
/// [`SharedWork::messages`] answer (one sent here or from here).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    pub id: String,
    pub to: String,
    pub user: String,
    pub from_user: String,
    pub from: String,
    pub seat: Option<String>,
    pub text: String,
    pub re: Option<String>,
    /// The principal the hub stamped from the sending connection: none from a
    /// hub older than it.
    pub by: Option<Principal>,
    pub kind: AskKind,
    pub deliver: Deliver,
    pub leg: Leg,
    pub answered_by: Option<Principal>,
    pub why: Option<String>,
    /// The id of the message this one corrects.
    pub corrects: Option<String>,
}

/// What [`SharedWork::leg`] and [`SharedWork::messages`] answer standalone.
pub const NOT_LOGGED_IN: &str = "not logged in to a hub";

/// How a message from another machine is handed to a seat here: to `seat`, the
/// dressed text, from a principal, under an idempotency key; the order's id,
/// or why not.
pub type Hand<'a> = dyn Fn(&SeatId, &str, &Principal, &str) -> Result<String, String> + 'a;

/// Ending a claim the way `wsp despawn --lost` does: the row, and why.
pub type Release = fn(&Store, &str, &str) -> Result<(), String>;
/// Whether a seat is alive, the census read at most once into the cache given.
pub type SeatAlive = fn(&Store, &str, &mut Option<Option<Vec<String>>>) -> bool;
/// A tell kept for a seat's next idle (the held-tell spool): the seat, the text.
pub type Spool = fn(&Store, &str, &str);

/// What the daemon lends the add-on's background work from the layers above
/// it, which the add-on cannot reach itself.
#[derive(Clone, Copy)]
pub struct Lent {
    pub release: Release,
    pub alive: SeatAlive,
    pub spool: Spool,
}

/// What removing a row (`wsp rm`) does past this machine, in words: `warning`
/// is said before it is done (and why `--force` is asked), `done` after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    pub warning: String,
    pub done: String,
}

/// One person's agent usage for the day, and the caps on it (wsp-990): what
/// [`SharedWork::agent_usage`] answers. The day is UTC; `since` is its
/// midnight, epoch seconds. Spend is in millionths of a US dollar, as a
/// seat's `cost_micros` counts it. A cap is `None` where the shared side
/// does not say one, and the agent's own default stands
/// (`cmd_message::DEFAULT_MAX_TURNS_DAY`, `cmd_message::DEFAULT_MAX_SPEND_DAY`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentUsage {
    pub since: i64,
    pub turns: u64,
    pub spend_micros: u64,
    pub max_turns: Option<u64>,
    pub max_spend: Option<u64>,
}

/// The file the standalone count is kept in, under the state dir.
pub const LOCAL_USAGE_FILE: &str = "agent-usage.json";

/// The standalone [`SharedWork::agent_usage`]: this machine's own count for
/// the day, kept in [`LOCAL_USAGE_FILE`], `turns` and `spend_micros` added
/// to it (both 0 reads it and writes nothing). A new day starts at 0. It
/// says no caps. Also what a caller falls back to where the shared side does
/// not answer, so a hub that is down never lifts the caps.
pub fn local_usage(store: &Store, turns: u64, spend_micros: u64) -> AgentUsage {
    local_usage_at(store, crate::util::epoch_secs(), turns, spend_micros)
}

/// [`local_usage`] at `now`, epoch seconds.
pub fn local_usage_at(store: &Store, now: i64, turns: u64, spend_micros: u64) -> AgentUsage {
    let since = now - now.rem_euclid(86_400);
    let path = store.state.join(LOCAL_USAGE_FILE);
    let read = || {
        let v: Value = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        match v.get("since").and_then(Value::as_i64) == Some(since) {
            true => AgentUsage { since, turns: n("turns"), spend_micros: n("spend_micros"), max_turns: None, max_spend: None },
            false => AgentUsage { since, ..AgentUsage::default() },
        }
    };
    if turns == 0 && spend_micros == 0 {
        return read();
    }
    store.locked(|| {
        let mut u = read();
        u.turns += turns;
        u.spend_micros += spend_micros;
        let _ = std::fs::create_dir_all(&store.state);
        let v = serde_json::json!({ "since": u.since, "turns": u.turns, "spend_micros": u.spend_micros });
        let tmp = store.state.join(format!(".{LOCAL_USAGE_FILE}.{}.tmp", std::process::id()));
        let _ = std::fs::write(&tmp, v.to_string()).and_then(|()| std::fs::rename(&tmp, &path));
        u
    })
}

/// What the shared side says of who this process is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhoAmI {
    /// No login (or no add-on): the caller is the literal `person`.
    NotLoggedIn,
    /// The principal the login names, and the server that said so.
    Known(Principal, String),
    /// A login is there and the hub refused it (revoked, or a token it never
    /// issued), in words.
    Refused(String),
    /// A login is there and the hub did not answer, in words.
    Unanswered(String),
}

/// What a shared-work add-on provides to core. Every default is the standalone
/// answer; see the module's doc.
pub trait SharedWork: Send + Sync {
    /// Whether the add-on is logged in and switched on, so new shared work may
    /// be taken and messages may leave the machine. False standalone.
    fn active(&self, _store: &Store) -> bool {
        false
    }

    /// The user this machine is logged in as on the shared side, if any: what
    /// `primary:<user>` and an allocation are read against.
    fn user(&self) -> Option<String> {
        None
    }

    /// Who the shared side says this process is (the principal its credential
    /// names) and the name of the server that said it, or why it cannot say.
    /// Never reads a seat's own token.
    fn whoami(&self) -> WhoAmI {
        WhoAmI::NotLoggedIn
    }

    /// The id a new row filed into `workspace` takes, asked once its
    /// workspace is known and before anything is written: `None` is "use the
    /// local counter" (the standalone answer, and a private row's); `Some` is
    /// an id the add-on has reserved (an empty file at its path, as the local
    /// counter leaves one); `Err` is a refusal, and nothing is written.
    /// `parent` is the row's parent, when it has one.
    fn new_row_id(&self, _store: &Store, _project: Option<&str>, _workspace: &WorkspaceId, _parent: Option<&str>) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// What is known here, without dialling, of each shared row the add-on
    /// knows something of, by row ([`RowFacts`]). Empty standalone.
    fn row_facts(&self, _store: &Store) -> BTreeMap<String, RowFacts> {
        BTreeMap::new()
    }

    /// A number that changes whenever [`SharedWork::row_facts`] may answer
    /// otherwise (its files' times, say): the feed re-reads its rows when it
    /// moves, as it does when a row's file does. 0 standalone.
    fn facts_stamp(&self, _store: &Store) -> u64 {
        0
    }

    /// A short word `wsp ls` puts after a row's title, by row: what the add-on
    /// wants seen at a glance (a shared row with a local id the hub has not
    /// yet given its own). Empty standalone.
    fn marks(&self, _store: &Store) -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    /// Whether a new record may be filed into a shared workspace, asked by
    /// `record_workspace` once the flag or the environment named one: a login
    /// is what this asks, of any shared workspace.
    fn may_file_shared(&self, _store: &Store) -> Result<(), String> {
        Err("this wsp has no hub add-on, so it keeps everything private".into())
    }

    /// Whether this user may file into `workspace` in particular, asked by
    /// `record_workspace` after [`SharedWork::may_file_shared`] said yes and
    /// before anything is written: `Err` is a refusal in words (not a member
    /// of it, as far as the add-on knows). Where the add-on cannot know, it
    /// says yes and the shared side refuses later. Yes standalone, where
    /// `may_file_shared` has refused already.
    fn may_file_into(&self, _store: &Store, _workspace: &WorkspaceId) -> Result<(), String> {
        Ok(())
    }

    /// The lease a claim (or `wsp start`) on `row` needs, taken before anything
    /// is written: `None` where none is needed, `Err` for a refusal.
    fn before_claim(&self, _store: &Store, _row: &str) -> Result<Option<Held>, String> {
        Ok(None)
    }

    /// Write a lease [`SharedWork::before_claim`] took into the claim record.
    fn stamp(&self, _claim: &mut Value, _held: &Held) {}

    /// Whether a claim record carries the add-on's lease: such a claim's expiry
    /// is the add-on's to renew, never the daemon's.
    fn leased(&self, _claim: &Value) -> bool {
        false
    }

    /// A verb wrote `row` with a new status (`cmd_task::write_task`): a lease
    /// the add-on holds for it with no claim goes back if the work is over.
    fn row_moved(&self, _store: &Store, _row: &str) {}

    /// A claim on `row` is ending: its lease goes back, best effort.
    fn let_go(&self, _store: &Store, _row: &str, _claim: &Value) {}

    /// The other user `row` is allocated to, where it may not be taken here.
    fn allocated_elsewhere(&self, _store: &Store, _row: &str) -> Option<String> {
        None
    }

    /// The gate before the run advances `w`. The add-on says in `cycle.log`
    /// who drives a shared list when that changes.
    fn drive(&self, _store: &Store, _w: &Worklist) -> Drives {
        Drives::Here
    }

    /// Who `worklist show` says drives `w`; `None` for a list that is only
    /// ever this machine's.
    fn driven_by(&self, _store: &Store, _w: &Worklist) -> Option<String> {
        None
    }

    /// The driver leases `row` before starting it.
    fn lease_member(&self, _store: &Store, _row: &str) -> Member {
        Member::Free
    }

    /// A member lease the run took and did not use goes back at once.
    fn unused(&self, _store: &Store, _row: &str, _held: &Held) {}

    /// The user whose machine runs `row`, while it is not done.
    fn running_elsewhere(&self, _store: &Store, _row: &str) -> Option<String> {
        None
    }

    /// Whether the barrier may count `row` verified by a verdict its holder's
    /// machine sent.
    fn verdict_held(&self, _store: &Store, _row: &str) -> bool {
        false
    }

    /// Why `verb` (`done`, `review`, `submit`, `verified`, `land`) is refused on
    /// `row` here, if it is.
    fn refusal(&self, _store: &Store, _row: &str, _verb: &str) -> Option<String> {
        None
    }

    /// Bring `row` whole where only a stub of it is kept here (`wsp show
    /// --fetch`): `None` for a row there is nothing to fetch for.
    fn fetch(&self, _store: &Store, _row: &str) -> Option<Result<(), String>> {
        None
    }

    /// What removing `row` (`wsp rm`) does past this machine, which the person
    /// is told before it is done; `None` for a row that is this machine's
    /// alone (standalone, private, or never shared). The removal itself is the
    /// archive `rm` makes; the add-on follows it from there.
    fn removing(&self, _store: &Store, _row: &str) -> Option<Removal> {
        None
    }

    /// Lines `wsp show` prints about `row` under the label `hub`.
    fn show_lines(&self, _store: &Store, _row: &str) -> Vec<String> {
        Vec::new()
    }

    /// The rows and lists that are another user's.
    fn elsewhere(&self, _store: &Store) -> Elsewhere {
        Elsewhere::default()
    }

    /// Send a message to another machine: the id it was given and the user it
    /// was routed to, or why not.
    fn send(&self, _store: &Store, _msg: Outgoing) -> Result<(String, String), String> {
        Err("this wsp has no hub to carry a message off this machine".into())
    }

    /// Move the hub's message `id` to `leg`, with the agent's line on why (to
    /// `queued`) or the answer (to `answered`): the message as it now stands,
    /// or why not. Refused standalone ([`NOT_LOGGED_IN`]); nothing is read.
    fn leg(&self, _store: &Store, _id: &str, _leg: Leg, _text: Option<&str>) -> Result<Incoming, String> {
        Err(NOT_LOGGED_IN.into())
    }

    /// This user's messages on the hub, sent and received, each at the leg it
    /// is at. Refused standalone ([`NOT_LOGGED_IN`]); nothing is read.
    fn messages(&self, _store: &Store) -> Result<Vec<Incoming>, String> {
        Err(NOT_LOGGED_IN.into())
    }

    /// Add `turns` agent turns and their `spend_micros` to the day's count of
    /// this user's agent, across all of the user's machines, and answer the
    /// day's totals after the add with the caps on them (wsp-990): `0, 0`
    /// reads it. The keep-alive reports each turn of the agent seat through
    /// it, and the agent's reply guard reads it back. Standalone it counts on
    /// this machine ([`local_usage`]) and says no caps.
    fn agent_usage(&self, store: &Store, turns: u64, spend_micros: u64) -> Result<AgentUsage, String> {
        Ok(local_usage(store, turns, spend_micros))
    }

    /// What `wsp doctor` says of the shared side. `alive` says whether a seat
    /// is alive, as the doctor's census read it; `now` is epoch seconds.
    fn health(
        &self,
        _store: &Store,
        _now: i64,
        _alive: &mut dyn FnMut(&str) -> bool,
        _problems: &mut Vec<String>,
        _warnings: &mut Vec<String>,
        _notes: &mut Vec<String>,
    ) {
    }

    /// The environment a sandbox in `dir` sets so that the add-on's own state
    /// (its login, for one) is kept apart from the developer's and from every
    /// other sandbox's: names and values, each value under `dir`. None
    /// standalone.
    fn isolate(&self, _dir: &std::path::Path) -> Vec<(String, String)> {
        Vec::new()
    }

    /// The daemon's background work for the add-on, started once with what the
    /// daemon lends it. `None` when there is nothing to run.
    fn start(&self, _store: &Store, _lent: Lent) -> Option<std::thread::JoinHandle<()>> {
        None
    }
}

/// The add-on with nothing in it: every answer the standalone one.
pub struct Standalone;

impl SharedWork for Standalone {}

static INSTALLED: OnceLock<Arc<dyn SharedWork>> = OnceLock::new();

/// Install the add-on for this process. The first install stands; `main` makes
/// it before any verb runs.
pub fn install(addon: Arc<dyn SharedWork>) {
    let _ = INSTALLED.set(addon);
}

/// The add-on: one a test put on this thread ([`scoped`]), else the installed
/// one, else [`Standalone`].
pub fn get() -> Arc<dyn SharedWork> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(a) = SCOPED.with(|s| s.borrow().clone()) {
        return a;
    }
    match INSTALLED.get() {
        Some(a) => a.clone(),
        None => standalone(),
    }
}

fn standalone() -> Arc<dyn SharedWork> {
    static STANDALONE: OnceLock<Arc<dyn SharedWork>> = OnceLock::new();
    STANDALONE.get_or_init(|| Arc::new(Standalone)).clone()
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static SCOPED: std::cell::RefCell<Option<Arc<dyn SharedWork>>> = const { std::cell::RefCell::new(None) };
}

/// While the guard lives, [`get`] on this thread answers `addon`; dropped, the
/// one before it is back.
#[cfg(any(test, feature = "test-support"))]
pub fn scoped(addon: Arc<dyn SharedWork>) -> Scoped {
    let was = SCOPED.with(|s| s.borrow_mut().replace(addon));
    Scoped(was)
}

#[cfg(any(test, feature = "test-support"))]
pub struct Scoped(Option<Arc<dyn SharedWork>>);

#[cfg(any(test, feature = "test-support"))]
impl Drop for Scoped {
    fn drop(&mut self) {
        let was = self.0.take();
        SCOPED.with(|s| *s.borrow_mut() = was);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Refuses;

    impl SharedWork for Refuses {
        fn refusal(&self, _: &Store, row: &str, verb: &str) -> Option<String> {
            Some(format!("{verb} on {row} is refused"))
        }
    }

    #[test]
    fn addon_nothing_installed_on_this_thread_answers_as_standalone_and_a_scoped_one_is_put_back() {
        let (_env, store) = crate::testkit::isolated_store("addon-scoped");
        let before = get().refusal(&store, "t-1", "done");
        {
            let _a = scoped(Arc::new(Refuses));
            assert_eq!(get().refusal(&store, "t-1", "done").as_deref(), Some("done on t-1 is refused"));
            {
                let _b = scoped(Arc::new(Standalone));
                assert_eq!(get().refusal(&store, "t-1", "done"), None, "the inner one answers");
            }
            assert!(get().refusal(&store, "t-1", "done").is_some(), "the outer one is back");
        }
        assert_eq!(get().refusal(&store, "t-1", "done"), before);
        // The standalone answers.
        let s = Standalone;
        assert!(!s.active(&store));
        assert_eq!(s.before_claim(&store, "t-1"), Ok(None));
        assert!(!s.leased(&serde_json::json!({ "hub_token": 3 })));
        assert!(matches!(s.lease_member(&store, "t-1"), Member::Free));
        assert!(s.send(&store, Outgoing::tell("primary:ed".into(), "wsp".into(), None, "hi".into(), None)).is_err());
        assert_eq!(s.leg(&store, "h-1", Leg::Queued, Some("later")), Err(NOT_LOGGED_IN.to_string()));
        assert_eq!(s.messages(&store), Err(NOT_LOGGED_IN.to_string()));
        assert!(s.may_file_shared(&store).is_err());
        assert_eq!(s.user(), None);
        assert_eq!(s.whoami(), WhoAmI::NotLoggedIn);
    }
}
