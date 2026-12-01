//! The hub's spoke as a shared-work add-on: [`Spoke`] answers core's
//! [`SharedWork`] questions with the `hub_*` modules, unchanged.
//!
//! Core never names a module of the spoke; it asks [`wsp_engine::addon::get`], which
//! `main` filled with a [`Spoke`]. Each answer is the standalone one for a
//! private row or list, for a spoke with no login, and, for new shared work,
//! while the hub connection is switched off ([`crate::hub_switch`]): then no
//! lease is taken, no shared list is advanced from here, a row filed shared
//! takes a provisional local id ([`crate::hub_ids`]) and nothing is dialled, while what is kept here (the cache, the
//! journal, who holds what) stays readable.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::Value;

use wsp_engine::addon::{Drives, Elsewhere, Held, Lent, Member, SharedWork, WhoAmI};
use wsp_engine::model::Worklist;
use wsp_engine::store::{log_line, Store};
use crate::{hub_cache, hub_journal, hub_lease, hub_switch, hub_sync};

/// The spoke. Holds only the lines it has said once, so a switched-off list is
/// not said every tick.
#[derive(Default)]
pub struct Spoke {
    said: Mutex<BTreeSet<String>>,
}

impl Spoke {
    pub fn new() -> Spoke {
        Spoke::default()
    }

    fn say_once(&self, store: &Store, line: String) {
        let fresh = self.said.lock().map(|mut s| s.insert(line.clone())).unwrap_or(true);
        if fresh {
            log_line(store, &line);
        }
    }

    fn forget_said(&self, prefix: &str) {
        if let Ok(mut s) = self.said.lock() {
            s.retain(|l| !l.starts_with(prefix));
        }
    }

    /// This user's agent usage for the day on the hub (wsp-995's
    /// `agent.usage`), counted per person across every machine of theirs:
    /// `turns` and `spend_micros` added and the totals after the add answered,
    /// with the hub's caps; `0, 0` only reads them (`agent.usage.read`), adding
    /// nothing. What wsp-990's `SharedWork::agent_usage` answers on a spoke.
    /// Refused with no login, and while the connection is switched off (the
    /// caller counts locally then, so a hub that is away never lifts a cap).
    pub fn hub_agent_usage(&self, store: &Store, turns: u64, spend_micros: u64) -> Result<wsp_hub_protocol::AgentUsage, String> {
        if !logged_in() {
            return Err(wsp_engine::addon::NOT_LOGGED_IN.into());
        }
        if hub_switch::off(store) {
            return Err(off_said("the agent's usage is not counted on the hub"));
        }
        let home = home().ok_or("no HOME, so no hub login")?;
        let mut c = hub_sync::dial(&home)?;
        match (turns, spend_micros) {
            (0, 0) => c.agent_usage_read(),
            _ => c.agent_usage(turns, spend_micros),
        }
        .map_err(|e| e.to_string())
    }
}

/// The hub's `usage` as core's [`wsp_engine::addon::AgentUsage`]: `since` from
/// the hub's epoch milliseconds to epoch seconds, and its caps
/// (`max_agent_turns_day`, `max_agent_spend_day`) as `max_turns` and
/// `max_spend`, `None` where the hub does not say one.
pub fn addon_usage(u: wsp_hub_protocol::AgentUsage) -> wsp_engine::addon::AgentUsage {
    wsp_engine::addon::AgentUsage {
        since: (u.since.0 / 1000) as i64,
        turns: u.turns,
        spend_micros: u.spend_micros,
        max_turns: u.max_agent_turns_day,
        max_spend: u.max_agent_spend_day,
    }
}

/// The home the login is under (`$WSP_HUB_HOME`, else `$HOME`).
fn home() -> Option<PathBuf> {
    crate::hub_client::hub_home()
}

/// How long a `whoami` dial waits for the hub: a verb writing one line does not wait on it for long.
const WHOAMI_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Whether this machine is logged in to a hub: the login file, or the
/// environment's URL.
pub fn logged_in() -> bool {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    home().is_some_and(|h| crate::hub_client::hub_url_in(env(crate::hub_client::HUB_URL_ENV), &h).is_ok())
}

/// Logged in and switched off: the one state in which the spoke refuses new
/// shared work it would otherwise take.
fn switched_off(store: &Store) -> bool {
    hub_switch::off(store) && logged_in()
}

/// What a refusal says while the connection is off.
pub fn off_said(what: &str) -> String {
    format!("{what}: the hub connection is disabled here, so no shared work is taken (`wsp hub enable` turns it back on)")
}

fn is_shared_row(store: &Store, row: &str) -> bool {
    store.task(row).is_some_and(|t| !t.workspace.is_private())
}

/// `whoami` at the hub `url` with `credential`: the principal it names, a
/// refused login, or no answer, each in words.
pub fn whoami_at(url: &str, credential: crate::hub_client::Credential, ca: Option<&std::path::Path>) -> WhoAmI {
    let mut client = match crate::hub_client::Client::dial_hub_ca(url, credential, ca, WHOAMI_WAIT) {
        Ok(c) => c,
        Err(e) => {
            let why = hub_sync::said_of(&e);
            return match hub_sync::is_refused_login(&why) {
                true => WhoAmI::Refused(why),
                false => WhoAmI::Unanswered(why),
            };
        }
    };
    match client.whoami() {
        Ok((by, server, admin)) => {
            // Whether the user is an admin now, as the hub read it at this request: for `wsp hub status`.
            if let (Some(admin), Some(home)) = (admin, crate::hub_client::hub_home()) {
                crate::hub_client::keep_admin(&home, url, &by, admin);
            }
            WhoAmI::Known(by, server)
        }
        Err(e) => WhoAmI::Unanswered(e.to_string()),
    }
}

impl SharedWork for Spoke {
    /// Logged in with a login file (as the sync worker starts and a tell
    /// through the hub is sent only with one), and switched on.
    fn active(&self, store: &Store) -> bool {
        home().is_some_and(|h| h.join(crate::hub_client::HUBS_FILE).exists()) && !hub_switch::off(store)
    }

    fn user(&self) -> Option<String> {
        let home = home()?;
        let login = crate::hub_client::hub_login_in(&home).ok().flatten()?;
        Some(login.user).filter(|u| !u.trim().is_empty())
    }

    fn whoami(&self) -> WhoAmI {
        // A test never dials: a developer's own login must not change what it
        // reads. A test of any crate (wsp-544's `under_test`), not this one's alone.
        if wsp_engine::base::under_test() {
            return WhoAmI::NotLoggedIn;
        }
        let Ok(credential) = crate::hub_client::Credential::for_hub() else { return WhoAmI::NotLoggedIn };
        let Ok(url) = crate::hub_client::hub_url() else { return WhoAmI::NotLoggedIn };
        let ca = match crate::hub_client::hub_ca() {
            Ok(ca) => ca,
            Err(e) => return WhoAmI::Unanswered(e.to_string()),
        };
        whoami_at(&url, credential, ca.as_deref())
    }

    /// A login is what filing shared needs. Switched off, a row filed shared
    /// is provisional (a local id, nothing pushed) until the next connection.
    fn may_file_shared(&self, _store: &Store) -> Result<(), String> {
        crate::hub_client::Credential::for_hub().map(|_| ()).map_err(|e| e.to_string())
    }

    /// A member of `workspace`, as far as this spoke knows ([`crate::hub_members`]):
    /// what the hub last said, kept by the worker, or the hub asked now where
    /// that does not say yes and the connection is on. Nothing known (never
    /// connected here) and no hub to ask: yes, and the hub refuses at the sync.
    fn may_file_into(&self, store: &Store, workspace: &wsp_engine::model::WorkspaceId) -> Result<(), String> {
        let Some(user) = self.user() else { return Ok(()) };
        let ask = || {
            if hub_switch::off(store) {
                return None;
            }
            crate::cmd_publish::dial(&home()?).ok()
        };
        crate::hub_members::check(store, workspace, &user, ask)
    }

    fn new_row_id(&self, store: &Store, project: Option<&str>, workspace: &wsp_engine::model::WorkspaceId, parent: Option<&str>) -> Result<Option<String>, String> {
        crate::hub_ids::new_row_id(store, project, workspace, parent)
    }

    fn marks(&self, store: &Store) -> std::collections::BTreeMap<String, String> {
        crate::hub_ids::Book::read(store).rows.into_keys().map(|r| (r, "not yet published".to_string())).collect()
    }

    fn before_claim(&self, store: &Store, row: &str) -> Result<Option<Held>, String> {
        // A provisional row is on a local id the hub does not know: no lease
        // until it has its hub id (the rename leases a claimed row then).
        if crate::hub_ids::is_provisional(store, row) {
            return Ok(None);
        }
        if is_shared_row(store, row) && switched_off(store) {
            return Err(off_said(&format!("{row} is shared")));
        }
        hub_lease::before_claim(store, row)
    }

    fn stamp(&self, claim: &mut Value, held: &Held) {
        hub_lease::stamp(claim, held);
    }

    fn leased(&self, claim: &Value) -> bool {
        hub_lease::token_of(claim).is_some()
    }

    fn let_go(&self, store: &Store, row: &str, claim: &Value) {
        // An agent the disable asked to end at the end of its turn is gone:
        // its row's lease goes back now (whether or not the connection is
        // still off), and the row is said to be parked with its agent ended.
        if hub_switch::agent_gone(store, row, claim) {
            return;
        }
        // Switched off, nothing is dialled: `wsp hub disable` gave back what it
        // could, and a lease it could not runs out on the hub.
        if hub_switch::off(store) {
            return;
        }
        hub_lease::let_go(store, row, claim);
    }

    /// A verb moved `row`'s status: a lease no claim holds (`wsp start`'s) goes
    /// back once the work is over (`done`, `park`, put back). Switched off,
    /// nothing is dialled: disable gave back what it could.
    fn row_moved(&self, store: &Store, row: &str) {
        if hub_switch::off(store) {
            return;
        }
        hub_lease::release_if_finished(store, row);
    }

    fn allocated_elsewhere(&self, store: &Store, row: &str) -> Option<String> {
        crate::cmd_allocate::allocated_elsewhere(store, row)
    }

    /// [`hub_lease::drive`], with who drives the list said in `cycle.log` once
    /// each time it changes (wsp-467). Switched off, a shared list is not
    /// advanced from here, said once.
    fn drive(&self, store: &Store, w: &Worklist) -> Drives {
        if w.workspace.is_private() {
            return Drives::Here;
        }
        let off = format!("{}: not advanced — ", w.id);
        if switched_off(store) {
            let why = "the hub connection is disabled here (`wsp hub enable`)".to_string();
            self.say_once(store, format!("{off}{why}"));
            return Drives::NotYet(why);
        }
        self.forget_said(&off);
        let drives = hub_lease::drive(store, w);
        let (user, line) = match &drives {
            Drives::Here => match self.user() {
                Some(me) => (me.clone(), format!("{}: driven here, by {me}'s wsp", w.id)),
                None => return drives,
            },
            Drives::Elsewhere(u) => (u.clone(), format!("{}: driven by {u} — this spoke does not advance it", w.id)),
            Drives::NotYet(why) => {
                log_line(store, &format!("{}: not advanced — the drive lease was not taken: {why}", w.id));
                return drives;
            }
        };
        let changed = hub_lease::Book::edit(store, |b| b.driven_by.insert(w.id.clone(), user.clone()) != Some(user));
        if changed {
            log_line(store, &line);
        }
        drives
    }

    fn driven_by(&self, store: &Store, w: &Worklist) -> Option<String> {
        hub_lease::driven_by(store, w)
    }

    fn lease_member(&self, store: &Store, row: &str) -> Member {
        if crate::hub_ids::is_provisional(store, row) {
            return Member::Free;
        }
        if is_shared_row(store, row) && switched_off(store) {
            return Member::NotYet(off_said(&format!("{row} is shared")));
        }
        hub_lease::lease_member(store, row)
    }

    fn unused(&self, store: &Store, row: &str, held: &Held) {
        if hub_switch::off(store) {
            return;
        }
        hub_lease::unused(store, row, held);
    }

    fn running_elsewhere(&self, store: &Store, row: &str) -> Option<String> {
        hub_lease::running_elsewhere(store, row)
    }

    fn verdict_held(&self, store: &Store, row: &str) -> bool {
        hub_lease::verdict_held(store, row)
    }

    fn refusal(&self, store: &Store, row: &str, verb: &str) -> Option<String> {
        hub_journal::refusal(store, row, verb)
    }

    fn fetch(&self, store: &Store, row: &str) -> Option<Result<(), String>> {
        if !hub_cache::is_head(store, row) {
            return None;
        }
        if switched_off(store) {
            return Some(Err(off_said(&format!("{row} is kept here as the hub's head only"))));
        }
        Some(hub_sync::fetch(store, row))
    }

    fn removing(&self, store: &Store, row: &str) -> Option<wsp_engine::addon::Removal> {
        crate::hub_retire::removing(store, row)
    }

    fn show_lines(&self, store: &Store, row: &str) -> Vec<String> {
        let head = hub_cache::show_line(store, row, self.row_facts(store).get(row));
        let stale = head.is_some() && switched_off(store);
        let mut out: Vec<String> = head.into_iter().chain(hub_journal::show_line(store, row)).collect();
        if stale {
            out.push("not live: the hub connection is disabled here, so this head is as it was last synced".into());
        }
        out.extend(crate::hub_retire::show_line(store, row));
        if crate::hub_ids::is_provisional(store, row) {
            out.push("not yet published: a local id until the hub gives this row its own, at the next connection; nothing of it is sent before then".into());
        }
        out
    }

    /// What is known here of each shared row, with no dial: its lease's
    /// holder as the stream last said (`hub_holders`: user, machine, expiry),
    /// else the user a refused take named (`drive.json`'s `elsewhere`: the
    /// user alone); this spoke's own leases (its book's rows and its claims'
    /// tokens: held here, on this machine, until their expiry) over either;
    /// and whether the row is kept as a head only (`heads.json`).
    fn row_facts(&self, store: &Store) -> BTreeMap<String, wsp_engine::addon::RowFacts> {
        let me = self.user();
        let my_machine = home().and_then(|h| crate::hub_client::machine::kept_id(&h));
        let now = wsp_engine::util::epoch_secs();
        let mut out = crate::hub_holders::facts(store, me.as_deref(), my_machine.as_deref(), now);
        let book = hub_lease::Book::read(store);
        for (row, user) in &book.elsewhere {
            out.entry(row.clone()).or_insert_with(|| wsp_engine::addon::RowFacts { held_by: Some(user.clone()), ..Default::default() });
        }
        let name = crate::hub_client::machine::name_of(&wsp_engine::util::hostname());
        let mut own: BTreeMap<String, i64> = book.rows.iter().map(|(r, d)| (r.clone(), d.expires)).collect();
        for (row, claim) in store.claims() {
            if hub_lease::token_of(&claim).is_some() {
                own.insert(row, wsp_engine::store::record_expires(&claim).unwrap_or(0));
            }
        }
        for (row, expires) in own {
            let f = out.entry(row).or_default();
            f.held_by = me.clone();
            f.held_on = Some(name.clone());
            f.held_until = Some(expires).filter(|t| *t > 0);
            f.held_here = true;
        }
        for (row, _) in hub_cache::Cache::read(store).rows() {
            out.entry(row.clone()).or_default().head_only = true;
        }
        out
    }

    fn facts_stamp(&self, store: &Store) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for f in [crate::hub_holders::path(store), store.state.join("hub").join("drive.json"), store.state.join("hub").join("heads.json")] {
            std::fs::metadata(&f).and_then(|m| m.modified()).ok().hash(&mut h);
        }
        h.finish()
    }

    fn elsewhere(&self, store: &Store) -> Elsewhere {
        let drive = hub_lease::Book::read(store);
        let mut rows: BTreeSet<String> = drive.elsewhere.keys().cloned().collect();
        rows.extend(hub_cache::Cache::read(store).rows().map(|(r, _)| r.clone()));
        Elsewhere { rows, lists: drive.driven_by }
    }

    fn isolate(&self, dir: &std::path::Path) -> Vec<(String, String)> {
        vec![(crate::hub_client::HUB_HOME_ENV.to_string(), dir.join("hub").display().to_string())]
    }

    fn send(&self, store: &Store, msg: wsp_engine::addon::Outgoing) -> Result<(String, String), String> {
        if hub_switch::off(store) {
            return Err(off_said("a message for another user's wsp is not sent"));
        }
        let home = home().ok_or("no HOME, so no hub login")?;
        hub_sync::dial(&home).and_then(|mut c| c.msg_send(hub_sync::msg_send(msg)).map_err(|e| e.to_string()))
    }

    /// `msg.leg`, and the message as it now stands kept on the record here
    /// ([`wsp_engine::cmd_message::note_leg`]). While the connection is off it
    /// is refused with the switch's sentence: a leg move is not journaled
    /// (phase 1), so it was not sent.
    fn leg(&self, store: &Store, id: &str, leg: wsp_store_contract::Leg, text: Option<&str>) -> Result<wsp_engine::addon::Incoming, String> {
        if !logged_in() {
            return Err(wsp_engine::addon::NOT_LOGGED_IN.into());
        }
        if hub_switch::off(store) {
            return Err(off_said(&format!("the leg of {id} is not moved, and nothing was sent")));
        }
        let home = home().ok_or("no HOME, so no hub login")?;
        // The agent seat's move is the agent's; anyone else's is the person's (wsp-877).
        let as_agent = wsp_engine::cmd_message::speaks_as_agent_here(store);
        let ask = wsp_hub_protocol::MsgLeg { id: id.to_string(), leg, as_agent, text: text.map(str::to_string) };
        let m = hub_sync::dial(&home).and_then(|mut c| c.msg_leg(ask).map_err(|e| e.to_string()))?;
        let now = hub_sync::incoming(&m);
        if let Err(e) = wsp_engine::cmd_message::note_leg(store, &now) {
            log_line(store, &format!("hub: {id} moved to {leg:?} on the hub, and the record of it here was not written: {e}"));
        }
        Ok(now)
    }

    /// `msg.list` of both boxes, each kept on the record here
    /// ([`hub_sync::list_boxes`]): sent first, then received. Refused while the
    /// connection is off, as every dial is.
    fn messages(&self, store: &Store) -> Result<Vec<wsp_engine::addon::Incoming>, String> {
        if !logged_in() {
            return Err(wsp_engine::addon::NOT_LOGGED_IN.into());
        }
        if hub_switch::off(store) {
            return Err(off_said("this user's messages on the hub are not listed"));
        }
        let home = home().ok_or("no HOME, so no hub login")?;
        let mut c = hub_sync::dial(&home)?;
        let boxes = hub_sync::list_boxes(store, &mut c).map_err(|e| e.to_string())?;
        Ok(boxes.iter().flat_map(|(_, all)| all.iter().map(hub_sync::incoming)).collect())
    }

    /// The day's agent usage counted per person on the hub (wsp-990's caps,
    /// wsp-995's `agent.usage`): [`Spoke::hub_agent_usage`], in core's terms
    /// ([`addon_usage`]). With no login, or while the connection is switched
    /// off, this machine counts, as standalone ([`wsp_engine::addon::local_usage`]):
    /// there is no hub to ask, and that is no failure (wsp-1052). A hub that
    /// does not answer, or refuses, is the `Err`, on which core's guard and
    /// keep-alive count on this machine instead.
    fn agent_usage(&self, store: &Store, turns: u64, spend_micros: u64) -> Result<wsp_engine::addon::AgentUsage, String> {
        if !logged_in() || hub_switch::off(store) {
            return Ok(wsp_engine::addon::local_usage(store, turns, spend_micros));
        }
        self.hub_agent_usage(store, turns, spend_micros).map(addon_usage)
    }

    fn health(
        &self,
        store: &Store,
        now: i64,
        alive: &mut dyn FnMut(&str) -> bool,
        problems: &mut Vec<String>,
        warnings: &mut Vec<String>,
        notes: &mut Vec<String>,
    ) {
        hub_sync::health(store, home().as_deref(), now, alive, problems, warnings, notes);
        if switched_off(store) {
            warnings.push(hub_switch::health_line(store));
        }
    }

    /// The hooks the lease follower and the message hand need from above, and
    /// the sync worker (which idles while the connection is switched off).
    fn start(&self, store: &Store, lent: Lent) -> Option<std::thread::JoinHandle<()>> {
        hub_lease::install(lent.release, lent.alive);
        hub_sync::install_spool(lent.spool);
        hub_sync::start(store)
    }
}

#[cfg(test)]
mod tests {
    //! The drive lease through the run (wsp-467, wsp-486), moved here from
    //! `cycle`'s tests: the run asks the add-on, so these install the spoke on
    //! their thread and drive a real hub.
    use super::*;

    /// The spoke's half of the drive-lease tests (wsp-467, wsp-486): the same
    /// scenarios against a real hub, asking the real [`Spoke`] directly the
    /// questions the run asks it, and reading what it did to the hub and its
    /// books. The run's half, what `cycle::step` does with these answers, is
    /// in the engine's `cycle` tests, under a scripted add-on that answers as
    /// this one does here.
    mod drive {
    use super::*;
    use wsp_engine::model::{Group, Status, Task, WorklistStatus};

    // ---- the drive lease (wsp-467) ------------------------------------------------

    /// `$WSP_HUB_HOME` pointed at a spoke's login for the test, put back however
    /// it ends (under test `$HOME` is never the hub home: `hub_client::hub_home`).
    struct Home(Option<std::ffi::OsString>);

    impl Home {
        fn at(home: &std::path::Path) -> Home {
            let was = std::env::var_os(crate::hub_client::HUB_HOME_ENV);
            std::env::set_var(crate::hub_client::HUB_HOME_ENV, home);
            Home(was)
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            match self.0.take() {
                Some(h) => std::env::set_var(crate::hub_client::HUB_HOME_ENV, h),
                None => std::env::remove_var(crate::hub_client::HUB_HOME_ENV),
            }
        }
    }

    fn set(store: &Store, id: &str, status: Status) {
        let mut t = store.find_task(id).unwrap();
        t.set_status(status);
        t.touch();
        store.save_task(&t).unwrap();
    }

    /// A served hub with `ed` and `jesper` in `shared:team`; this store a spoke
    /// logged in as `me`; three shared rows in `todo` and the `run` list over
    /// them, shared and running.
    /// `None` when no hub is named (the test is skipped, `testhub`).
    fn two_spokes(
        env: &wsp_engine::util::Isolated,
        store: &Store,
        me: &str,
        setup: crate::testhub::Setup,
    ) -> Option<(crate::testhub::TestHub, std::collections::BTreeMap<String, String>, Home)> {
        let dir = env.path("hub");
        std::fs::create_dir_all(&dir).unwrap();
        let (running, tokens) = hub_lease::tests::serve_users(setup, &["ed", "jesper"])?;
        let home = Home::at(&hub_lease::tests::login(&dir, &running, &tokens, me));
        for id in ["wsp-1", "wsp-2", "wsp-3"] {
            let mut t = Task::new(id, id);
            t.workspace = "shared:team".parse().unwrap();
            store.save_task(&t).unwrap();
        }
        let mut w = Worklist::new("run", "run");
        w.set_status(WorklistStatus::Running);
        w.set_groups(&[Group { members: vec!["wsp-1".into(), "wsp-2".into(), "wsp-3".into()], agent: "claude".into(), ..Group::default() }]);
        w.workspace = "shared:team".parse().unwrap();
        store.save_worklist(&w).unwrap();
        Some((running, tokens, home))
    }

    /// The spoke's half of Done-when 1 (wsp-467): Ed's spoke takes the drive
    /// and records itself as driver; of the three members it is leased the two
    /// Jesper's spoke does not hold and is told the third runs on Jesper's wsp,
    /// while it is not done; the drive lease and the two member leases keep
    /// Jesper's spoke off them; a pulled verdict counts at the barrier only
    /// while it holds; and once the drive lease expires, Ed's spoke lets it go
    /// and its next gate takes it again with a higher token.
    #[test]
    fn drive_a_shared_list_is_driven_by_eds_spoke_and_the_member_jespers_spoke_leased_runs_there() {
        let (env, store) = crate::testkit::isolated_store("spoke-drive-two");
        let spoke = Spoke::new();
        // The spoke's own lease code asks core who is logged in
        // (`address::logged_in_user`), which asks the installed add-on.
        let _addon = wsp_engine::addon::scoped(std::sync::Arc::new(Spoke::new()));
        // Short leases, so the drive lease runs out in real time below.
        let Some((running, tokens, _home)) = two_spokes(&env, &store, "ed", crate::testhub::Setup::default().lease_secs(8)) else { return };
        let feed_client = hub_lease::tests::dial(&running, &tokens, "ed");
        let mut feed = feed_client.subscribe(None);
        assert!(matches!(feed.next_within(std::time::Duration::from_secs(10)), Some(crate::hub_client::Item::State { .. })), "subscribed before the leases are taken");
        let mut jesper = hub_lease::tests::dial(&running, &tokens, "jesper");
        hub_lease::take(&mut jesper, "shared:team", "wsp-2").unwrap();
        let w = store.worklist("run").unwrap();

        // What the run's first step asks: the gate, then each member's lease.
        assert_eq!(spoke.drive(&store, &w), Drives::Here, "Ed's spoke drives it");
        assert!(matches!(spoke.lease_member(&store, "wsp-1"), Member::Leased(_)), "the two Ed could lease");
        assert!(matches!(spoke.lease_member(&store, "wsp-2"), Member::Elsewhere(ref u) if u == "jesper"), "never the leased one");
        assert!(matches!(spoke.lease_member(&store, "wsp-3"), Member::Leased(_)));
        assert_eq!(spoke.running_elsewhere(&store, "wsp-2").as_deref(), Some("jesper"));
        assert_eq!(hub_lease::running_elsewhere(&store, "wsp-2").as_deref(), Some("jesper"));
        assert_eq!(spoke.driven_by(&store, &w).as_deref(), Some("ed"));
        assert_eq!(hub_lease::driven_by(&store, &w).as_deref(), Some("ed"));
        assert!(hub_lease::Book::read(&store).drives.contains_key("run"), "Ed's spoke holds drive:run");
        let why = hub_lease::take(&mut jesper, "shared:team", &hub_lease::drive_row("run")).unwrap_err();
        assert!(why.contains("ed"), "Jesper's spoke cannot take the drive: {why}");
        // Ed's spoke holds the two it leased: Jesper cannot take them.
        assert!(hub_lease::take(&mut jesper, "shared:team", "wsp-1").unwrap_err().contains("ed"));

        // Jesper's work arrives through the sync, then his landing: still his,
        // so the run neither reseats nor verifies it.
        set(&store, "wsp-2", Status::Doing);
        assert_eq!(spoke.running_elsewhere(&store, "wsp-2").as_deref(), Some("jesper"), "not reseated: it runs on Jesper's wsp");
        set(&store, "wsp-2", Status::Review);
        assert_eq!(spoke.running_elsewhere(&store, "wsp-2").as_deref(), Some("jesper"), "no verifier on Ed's spoke for Jesper's row");
        assert!(!spoke.verdict_held(&store, "wsp-2"), "and no barrier before its verdict");

        // A verdict that blocks is not counted; one that holds is, as pulled (wsp-486).
        let hold = serde_json::json!({ "commit": "abc1234", "verdict": "holds" });
        hub_lease::take_verdict(&store, "wsp-2", &hold);
        assert!(spoke.verdict_held(&store, "wsp-2"));
        hub_lease::take_verdict(&store, "wsp-2", &serde_json::json!({ "commit": "abc1234", "verdict": "blocks" }));
        assert!(!spoke.verdict_held(&store, "wsp-2"), "a later blocks clears the hold: the barrier waits");
        hub_lease::take_verdict(&store, "wsp-2", &hold);
        assert!(spoke.verdict_held(&store, "wsp-2"), "the barrier opens");
        // A landed member is no longer running elsewhere.
        set(&store, "wsp-2", Status::Done);
        assert_eq!(spoke.running_elsewhere(&store, "wsp-2"), None);

        // The drive lease expires on the hub: Ed's spoke lets it go, and the
        // next gate (any spoke of Ed's) takes it again with a higher token.
        let token = hub_lease::Book::read(&store).drives["run"].token;
        running.pass_ttl();
        let payload = loop {
            match feed.next_within(std::time::Duration::from_secs(10)) {
                Some(crate::hub_client::Item::Event(e)) if e.kind == wsp_store_contract::EventKind::LeaseExpired && e.payload["row"] == "drive:run" => break e.payload,
                Some(_) => continue,
                None => panic!("no lease.expired for drive:run on the stream"),
            }
        };
        assert_eq!(payload["token"], token.0, "the drive lease Ed's spoke held expired");
        assert!(hub_lease::follow_expired(&store, &payload));
        assert!(!hub_lease::Book::read(&store).drives.contains_key("run"));
        assert_eq!(spoke.drive(&store, &w), Drives::Here);
        assert!(hub_lease::Book::read(&store).drives["run"].token > token, "taken again");
        drop(running);
    }

    /// The spoke's half of wsp-486: Jesper's spoke, on a list allocated to Ed,
    /// does not drive it, reads the claim stamped with a hub token as the one
    /// lease it holds, and holds no drive lease.
    #[test]
    fn drive_the_holder_spoke_opens_a_verifier_for_a_member_of_a_list_it_does_not_drive() {
        let (env, store) = crate::testkit::isolated_store("spoke-drive-held");
        let spoke = Spoke::new();
        // The spoke's own lease code asks core who is logged in
        // (`address::logged_in_user`), which asks the installed add-on.
        let _addon = wsp_engine::addon::scoped(std::sync::Arc::new(Spoke::new()));
        let Some((running, _tokens, _home)) = two_spokes(&env, &store, "jesper", crate::testhub::Setup::default()) else { return };
        let mut w = store.worklist("run").unwrap();
        w.for_user = Some("ed".into());
        store.save_worklist(&w).unwrap();
        for id in ["wsp-2", "wsp-3"] {
            set(&store, id, Status::Review);
        }
        store.set_claim("wsp-2", serde_json::json!({ "hub_token": 5, "expires": wsp_engine::util::iso_at(wsp_engine::util::epoch_secs() + 3600) }));
        let before = std::fs::read_to_string(store.worklist_path("run")).unwrap();
        assert_eq!(spoke.drive(&store, &w), Drives::Elsewhere("ed".into()), "not this spoke's to drive");
        assert!(spoke.leased(&store.claims()["wsp-2"]), "only the member held here");
        assert!(store.claims().get("wsp-3").is_none_or(|c| !spoke.leased(c)));
        assert_eq!(spoke.running_elsewhere(&store, "wsp-2"), None, "the member is this spoke's to verify");
        assert!(hub_lease::Book::read(&store).drives.is_empty());
        assert_eq!(std::fs::read_to_string(store.worklist_path("run")).unwrap(), before, "the list untouched");
        drop(running);
    }

    /// The spoke's half of Done-when 2 (wsp-467): with the drive lease held by
    /// Ed's spoke, Jesper's gate says Ed drives it, records that, and takes no
    /// lease; allocated to Ed, it says so without asking the hub.
    #[test]
    fn drive_a_spoke_without_the_drive_lease_never_advances_the_list() {
        let (env, store) = crate::testkit::isolated_store("spoke-drive-none");
        let spoke = Spoke::new();
        // The spoke's own lease code asks core who is logged in
        // (`address::logged_in_user`), which asks the installed add-on.
        let _addon = wsp_engine::addon::scoped(std::sync::Arc::new(Spoke::new()));
        let Some((mut running, tokens, _home)) = two_spokes(&env, &store, "jesper", crate::testhub::Setup::default()) else { return };
        let mut ed = hub_lease::tests::dial(&running, &tokens, "ed");
        hub_lease::take(&mut ed, "shared:team", &hub_lease::drive_row("run")).unwrap();
        let w = store.worklist("run").unwrap();
        let file = || std::fs::read_to_string(store.worklist_path("run")).unwrap();
        let before = file();

        assert_eq!(spoke.drive(&store, &w), Drives::Elsewhere("ed".into()));
        assert_eq!(file(), before, "nothing written to the list");
        assert!(["wsp-1", "wsp-2", "wsp-3"].iter().all(|r| store.find_task(r).unwrap().status() == Status::Todo));
        assert_eq!(hub_lease::driven_by(&store, &w).as_deref(), Some("ed"));
        assert_eq!(spoke.driven_by(&store, &w).as_deref(), Some("ed"));
        assert!(hub_lease::Book::read(&store).drives.is_empty());

        // Allocated to ed: Jesper's spoke does not even ask the hub, which is
        // stopped here to show it.
        let mut w = store.worklist("run").unwrap();
        w.for_user = Some("ed".into());
        store.save_worklist(&w).unwrap();
        let before = file();
        running.stop();
        assert_eq!(hub_lease::drive(&store, &w), hub_lease::Drives::Elsewhere("ed".into()));
        assert_eq!(spoke.drive(&store, &w), Drives::Elsewhere("ed".into()));
        assert_eq!(file(), before);
    }
    }

    /// The spoke's half of `verification`'s side-chain test (wsp-469): a row
    /// its journal side-chained while offline, now another user's, is refused
    /// for a verdict and a landing in words that name the holder; with the side
    /// chain gone it is not.
    #[test]
    fn spoke_refuses_a_verdict_and_a_landing_on_a_row_its_journal_side_chained() {
        let (_env, store) = crate::testkit::isolated_store("spoke-side-chained");
        let mut sides = hub_journal::Sides::default();
        sides.rows.insert(
            "m-1".into(),
            hub_journal::Side {
                workspace: "ws-1".into(),
                row: "m-1".into(),
                tip: "sha256:0123456789abcdef0123456789abcdef".into(),
                holder: "bo".into(),
                old: "ann".into(),
                mine: true,
                token: Some(1),
                at: "2026-11-23T10:00:00Z".into(),
            },
        );
        sides.write(&store).unwrap();
        let spoke = Spoke::new();
        let why = spoke.refusal(&store, "m-1", "verified").expect("the row is refused");
        assert!(why.contains("`wsp verified` is refused here") && why.contains("bo"), "{why}");
        assert!(spoke.refusal(&store, "m-1", "land").is_some_and(|w| w.contains("`wsp land`")));
        assert_eq!(spoke.refusal(&store, "m-2", "land"), None, "another row is not");
        std::fs::remove_file(store.state.join("hub").join("side.json")).unwrap();
        assert_eq!(spoke.refusal(&store, "m-1", "land"), None);
    }

    /// wsp-985: with the hub connection switched off, a leg move is refused in
    /// the switch's words and nothing is sent (it is not journaled), and the
    /// list is refused the same; with no login both say so.
    #[test]
    fn a_leg_move_and_the_list_are_refused_while_the_connection_is_off() {
        let (env, store) = crate::testkit::isolated_store("spoke-leg-off");
        let spoke = Spoke::new();
        let home = env.home().join("hub-home");
        let was = std::env::var_os(crate::hub_client::HUB_HOME_ENV);
        std::env::set_var(crate::hub_client::HUB_HOME_ENV, &home);
        let not_in = spoke.leg(&store, "h-1", wsp_store_contract::Leg::Queued, Some("later"));
        // A login whose hub nobody answers: the switch refuses before any dial.
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let file = home.join(crate::hub_client::HUBS_FILE);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, json_login(&format!("tcp://{gone}"))).unwrap();
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        hub_switch::Switch::edit(&store, |s| s.off = true).unwrap();
        let moved = spoke.leg(&store, "h-1", wsp_store_contract::Leg::Queued, Some("later"));
        let listed = spoke.messages(&store);
        match was {
            Some(h) => std::env::set_var(crate::hub_client::HUB_HOME_ENV, h),
            None => std::env::remove_var(crate::hub_client::HUB_HOME_ENV),
        }
        assert_eq!(not_in.unwrap_err(), wsp_engine::addon::NOT_LOGGED_IN);
        let why = moved.unwrap_err();
        assert!(why.starts_with("the leg of h-1 is not moved, and nothing was sent") && why.contains("`wsp hub enable`"), "{why}");
        assert!(listed.unwrap_err().contains("the hub connection is disabled here"));
    }

    /// wsp-996 (d1, d2): the hub's `usage` reaches core as the caps' guard
    /// reads it: `since` in seconds, the hub's caps as `max_turns` and
    /// `max_spend`, none where the hub says none.
    #[test]
    fn agent_usage_maps_the_hubs_day_and_caps_into_cores() {
        let hub = wsp_hub_protocol::AgentUsage {
            since: wsp_store_contract::At(1_764_374_400_000),
            turns: 7,
            spend_micros: 1_250_000,
            max_agent_turns_day: Some(200),
            max_agent_spend_day: Some(5_000_000),
        };
        let core = wsp_engine::addon::AgentUsage { since: 1_764_374_400, turns: 7, spend_micros: 1_250_000, max_turns: Some(200), max_spend: Some(5_000_000) };
        assert_eq!(addon_usage(hub.clone()), core);
        let silent = wsp_hub_protocol::AgentUsage { max_agent_turns_day: None, max_agent_spend_day: None, ..hub };
        assert_eq!(addon_usage(silent), wsp_engine::addon::AgentUsage { max_turns: None, max_spend: None, ..core });
    }

    /// wsp-1052: with no login, and while switched off, the add-on core
    /// reaches (`addon::get()`) counts on this machine, as standalone, and
    /// answers it: no hub to ask is no failure.
    #[test]
    fn agent_usage_with_no_login_or_switched_off_counts_on_this_machine() {
        let (env, store) = crate::testkit::isolated_store("spoke-usage-none");
        let was = std::env::var_os(crate::hub_client::HUB_HOME_ENV);
        std::env::set_var(crate::hub_client::HUB_HOME_ENV, env.home().join("hub-home"));
        let _addon = wsp_engine::addon::scoped(std::sync::Arc::new(Spoke::new()));
        let first = wsp_engine::addon::get().agent_usage(&store, 1, 10);
        let second = wsp_engine::addon::get().agent_usage(&store, 2, 30);
        // Logged in to a hub that is switched off here: still this machine.
        let off = {
            std::env::set_var(crate::hub_client::HUB_HOME_ENV, env.home().join("hub-home-off"));
            let file = env.home().join("hub-home-off").join(crate::hub_client::HUBS_FILE);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
            std::fs::write(&file, json_login(&format!("tcp://{gone}"))).unwrap();
            std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
            hub_switch::Switch::edit(&store, |s| s.off = true).unwrap();
            assert!(logged_in());
            wsp_engine::addon::get().agent_usage(&store, 0, 0)
        };
        match was {
            Some(h) => std::env::set_var(crate::hub_client::HUB_HOME_ENV, h),
            None => std::env::remove_var(crate::hub_client::HUB_HOME_ENV),
        }
        let (first, second, off) = (first.unwrap(), second.unwrap(), off.unwrap());
        assert_eq!((first.turns, first.spend_micros), (1, 10));
        assert_eq!((second.turns, second.spend_micros, second.max_turns, second.max_spend), (3, 40, None, None), "{second:?}");
        assert_eq!(off, second, "switched off reads the same local count");
        assert_eq!(wsp_engine::addon::local_usage(&store, 0, 0), second, "the count is this machine's");
    }

    /// wsp-1052, against a real hub: two spokes of one user (two machines,
    /// each its own login and store) add to the one total through
    /// `addon::get()`, a `0, 0` reads it without adding, and the hub's caps
    /// come back as core's `max_turns` and `max_spend` (the default quotas:
    /// 200 turns, 5000000 spend_micros a day). Neither machine counts locally.
    #[test]
    fn agent_usage_of_two_spokes_of_one_user_adds_to_one_total_on_the_hub() {
        // One test environment (its lock is taken once); the second machine's
        // store and hub login beside the first's.
        let (env, store_a) = crate::testkit::isolated_store("spoke-usage-hub");
        let store_b = Store::at(env.home().join("b").join("wsp"), env.home().join("b").join("state"));
        store_b.ensure_dirs().unwrap();
        let Some(hub) = crate::testhub::TestHub::start(crate::testhub::Setup::default()) else { return };
        let tokens = hub.seed(&["mp"], &[("ed", &["mp"])]);
        let (home_a, home_b) = (env.home().join("hub-home-a"), env.home().join("hub-home-b"));
        hub.login(&home_a, "ed", &tokens["ed"]);
        hub.login(&home_b, "ed", &hub.issue("ed"));
        let was = std::env::var_os(crate::hub_client::HUB_HOME_ENV);
        let on = |home: &std::path::Path, store: &Store, turns: u64, spend: u64| {
            std::env::set_var(crate::hub_client::HUB_HOME_ENV, home);
            let _addon = wsp_engine::addon::scoped(std::sync::Arc::new(Spoke::new()));
            wsp_engine::addon::get().agent_usage(store, turns, spend)
        };
        let a = on(&home_a, &store_a, 1, 400);
        let b = on(&home_b, &store_b, 2, 600);
        let read_a = on(&home_a, &store_a, 0, 0);
        let read_b = on(&home_b, &store_b, 0, 0);
        match was {
            Some(h) => std::env::set_var(crate::hub_client::HUB_HOME_ENV, h),
            None => std::env::remove_var(crate::hub_client::HUB_HOME_ENV),
        }
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!((a.turns, a.spend_micros), (1, 400), "{a:?}");
        assert_eq!((b.turns, b.spend_micros), (3, 1000), "the second machine adds to the first's: {b:?}");
        let (read_a, read_b) = (read_a.unwrap(), read_b.unwrap());
        assert_eq!(read_a, read_b, "one total, whichever machine reads it");
        assert_eq!((read_a.turns, read_a.spend_micros), (3, 1000), "0, 0 adds nothing: {read_a:?}");
        assert_eq!((read_a.max_turns, read_a.max_spend), (Some(200), Some(5_000_000)), "the hub's caps: {read_a:?}");
        assert_eq!(read_a.since % 86_400, 0, "the hub's UTC day, in seconds: {read_a:?}");
        for store in [&store_a, &store_b] {
            assert!(!store.state.join(wsp_engine::addon::LOCAL_USAGE_FILE).exists(), "nothing counted on this machine");
        }
        drop(hub);
    }

    fn json_login(url: &str) -> String {
        serde_json::json!({ "url": url, "token": "t", "user": "jesper", "at": "2026-11-23T00:00:00Z" }).to_string()
    }
}
