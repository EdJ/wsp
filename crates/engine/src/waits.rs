//! What a planned list waits on (`wsp-383`): one answer, for each planned
//! list, that is either "may start" or the first reason it may not.
//!
//! Second of three pieces of `wsp-381`, and it **computes and shows; it starts
//! nothing**. The daemon that acts on it is the third piece; `wsp worklist ls`
//! and `wsp worklist next <slug>` are the readers now.
//!
//! # The reasons, in the order the first is told
//!
//! 1. **room** — the seat's agent cap (`wsp-231`), counted as `wsp-353` counts
//!    it ([`crate::room`]: seats holding work only), against what the list's
//!    first group would take: its `--parallel` (or its members) plus one
//!    verifier. No cap is room enough.
//! 2. **throttle** — the load warning `wsp throttle` shows: the 1- and
//!    5-minute averages both over 1.5 times the core count, which holds builds
//!    back today.
//! 3. **after** — the list it is `after` is not yet complete (`complete` or
//!    `closed`); then **align** — the increment before its own has finished
//!    but its align has not been passed (`wsp initiative align pass`).
//! 4. **alone** — a list on the same project is executing. On by default for
//!    wsp's own source, and `--alone` / `--no-alone` on the list say otherwise.
//!    An executing list that waits on a person (a manual group, or a question
//!    only the person can close) with no seat of its own working does not count
//!    as executing (`wsp-435`); it counts again when a seat of it starts.
//!    Nor does one, for a planned list, whose open members all released their
//!    seats to wait on that list (`wsp after`, `wsp-1008`), or are not started
//!    and held by `after:` behind one of those (`wsp-1114`): it cannot move
//!    until that list has run, so holding it would hold both for ever.
//! 5. **manual group** — its next group has no `agent:` line, so wsp would not
//!    run it.
//!
//! # The queue
//!
//! `--prio high|normal|low` first, then the time the list was planned, then
//! the slug. **A list is judged on its own**: one blocked on `after` is
//! passed over and does not hold back a later one that may start. What the
//! lists ahead of it that *may* start do take is room — they are going to
//! seat their agents — so a later list is told the room that is left.
//!
//! The decision is [`queue`], a function of plain values, so each reason and
//! the ordering is a test that touches no store. [`read`] gathers the values.

use std::collections::BTreeSet;

use crate::model::Worklist;
use crate::store::Store;
use crate::util;
use crate::worklist::{self, ListStatus, Listed};

/// The project whose lists default to `alone`: wsp's own source, where two
/// runs in one trunk is two runs rebasing over each other's changes.
pub const OWN_SOURCE: &str = "wsp";

/// Where a list stands in the queue, before its slug.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Prio {
    High,
    Normal,
    Low,
}

impl Prio {
    pub fn parse(word: &str) -> Option<Prio> {
        match word.trim().to_ascii_lowercase().as_str() {
            "high" => Some(Prio::High),
            "normal" | "default" => Some(Prio::Normal),
            "low" => Some(Prio::Low),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Prio::High => "high",
            Prio::Normal => "normal",
            Prio::Low => "low",
        }
    }

    /// A list's priority as it is stored: absent is normal.
    pub fn of(w: &Worklist) -> Prio {
        w.prio.as_deref().and_then(Prio::parse).unwrap_or(Prio::Normal)
    }
}

/// Why a planned list may not start, the first reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    /// This many more places than there are.
    Room { short: usize },
    /// The machine is held back: which reading, and where it lets go.
    Throttle(crate::throttle::Pause),
    /// The list it is `after` is not complete yet.
    After(String),
    /// An increment before this list's has not passed its align (`wsp-793`):
    /// `align I1 of init-3`.
    Align(String),
    /// A list on the same project is executing, and this one runs alone.
    Alone(String),
    /// Its next group has no `agent:` line.
    Manual,
    /// It has no groups to run.
    Empty,
}

impl Wait {
    /// The sentence `ls` and `next` print.
    pub fn text(&self) -> String {
        match self {
            Wait::Room { short: 1 } => "room: 1 slot short".into(),
            Wait::Room { short } => format!("room: {short} slots short"),
            Wait::Throttle(hold) => hold.text(),
            Wait::After(other) => format!("after {other}"),
            Wait::Align(at) => format!("waiting on {at}"),
            Wait::Alone(other) => format!("alone: {other} executing"),
            Wait::Manual => "manual group".into(),
            Wait::Empty => "no groups".into(),
        }
    }
}

/// One planned list, as the decision reads it.
#[derive(Debug, Clone)]
pub struct Entry {
    pub id: String,
    pub prio: Prio,
    /// When it was planned, ISO; a list planned by hand-editing the file has
    /// none and queues behind every one that has.
    pub planned: Option<String>,
    /// Every list this one waits on; it starts when all are complete.
    pub after: Vec<String>,
    /// The align this list waits on, if its increment is behind one not yet
    /// passed: `align I1 of init-3`.
    pub align: Option<String>,
    pub alone: bool,
    /// What `alone` is judged against: the project, or [`OWN_SOURCE`] for
    /// anything under it. `None` for a list with no home, which conflicts with
    /// nothing.
    pub scope: Option<String>,
    /// What the list needs free to start. One, unless its first group is
    /// marked `together` (`wsp-584`): then the members (up to its cap) at once
    /// and a verifier. A group not marked starts its members as places free.
    pub need: usize,
    /// How many members the first group runs at once as places free: its
    /// members up to its cap.
    pub width: usize,
    /// The first group asked to be seated all at once.
    pub together: bool,
    pub empty: bool,
    pub manual: bool,
}

/// The machine, as the decision reads it.
#[derive(Debug, Clone, Default)]
pub struct World {
    /// Places free under the seat's cap; `None` where there is no cap.
    pub free: Option<usize>,
    /// What holds new work back, if anything.
    pub throttled: Option<crate::throttle::Pause>,
    /// Lists complete or closed.
    pub complete: BTreeSet<String>,
    /// (list, scope) of every executing list.
    pub executing: Vec<(String, Option<String>)>,
    /// The executing lists stood still with no seat of their own working:
    /// waiting on a person (their next group is manual, or a question only the
    /// person can close is open, `wsp-435`), held by a barrier, or parked
    /// (`wsp-964`). They are in `executing` and **do not hold `alone`**: a seat
    /// of theirs starting (`go`, `resume`) takes them out of here again.
    pub idle: BTreeSet<String>,
    /// Each executing list stood still on planned lists (`wsp-1008`): every
    /// member of its group still to land released its seat to wait on each of
    /// these (`wsp after`), or is not started and held behind another member
    /// ([`crate::after::waiting`]), and no seat of it works. It **does not hold
    /// `alone` against those lists**, which it cannot move without; against
    /// any other list it holds as before.
    pub stood_on: std::collections::BTreeMap<String, BTreeSet<String>>,
}

/// The queue order: priority, then when planned, then slug.
fn order(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    let at = |e: &Entry| e.planned.as_deref().map_or(i64::MAX, util::epoch_of);
    a.prio.cmp(&b.prio).then(at(a).cmp(&at(b))).then(a.id.cmp(&b.id))
}

/// Every planned list in queue order, each with `None` (may start) or the
/// first thing it waits on.
pub fn queue(mut entries: Vec<Entry>, world: &World) -> Vec<(String, Option<Wait>)> {
    entries.sort_by(order);
    let mut free = world.free;
    let mut out = Vec::new();
    for e in entries {
        let wait = first_wait(&e, world, free);
        if wait.is_none() {
            free = free.map(|f| f.saturating_sub(e.need));
        }
        out.push((e.id, wait));
    }
    out
}

fn first_wait(e: &Entry, world: &World, free: Option<usize>) -> Option<Wait> {
    if let Some(free) = free {
        if e.need > free {
            return Some(Wait::Room { short: e.need - free });
        }
    }
    if let Some(hold) = world.throttled {
        return Some(Wait::Throttle(hold));
    }
    let open: Vec<&str> = e.after.iter().filter(|o| !world.complete.contains(*o)).map(String::as_str).collect();
    if !open.is_empty() {
        return Some(Wait::After(open.join(", ")));
    }
    if let Some(at) = &e.align {
        return Some(Wait::Align(at.clone()));
    }
    if e.alone {
        if let Some((other, _)) = world
            .executing
            .iter()
            .find(|(id, scope)| {
                *id != e.id
                    && scope.is_some()
                    && *scope == e.scope
                    && !world.idle.contains(id)
                    && !world.stood_on.get(id).is_some_and(|on| on.contains(&e.id))
            }) {
            return Some(Wait::Alone(other.clone()));
        }
    }
    if e.empty {
        return Some(Wait::Empty);
    }
    if e.manual {
        return Some(Wait::Manual);
    }
    None
}

// ---- reading the store -------------------------------------------------

/// The scope `alone` is judged in: the list's home project, with everything
/// under [`OWN_SOURCE`] counting as it.
fn scope_of(store: &Store, w: &Worklist) -> Option<String> {
    let home = worklist::home(store, w)?.project;
    let projects = store.projects();
    let mut at = Some(home.clone());
    let mut hops = 0;
    while let Some(id) = at {
        if id == OWN_SOURCE {
            return Some(OWN_SOURCE.into());
        }
        hops += 1;
        if hops > 32 {
            break;
        }
        at = projects.iter().find(|p| p.id == id).and_then(|p| p.parent.clone());
    }
    Some(home)
}

fn entry_of(store: &Store, l: &Listed, seat_cap: Option<usize>) -> Entry {
    let w = &l.list;
    let groups = w.groups();
    let scope = scope_of(store, w);
    let width = groups.first().map_or(0, |g| {
        let members = g.members.len();
        g.cap.map_or(members, |c| c.min(members))
    });
    let together = groups.first().is_some_and(|g| g.together);
    let need = groups.first().map_or(0, |g| {
        let want = if g.together { width + 1 } else { 1 };
        seat_cap.map_or(want, |c| want.min(c))
    });
    let next = groups.get(l.at.at.unwrap_or(1).saturating_sub(1)).or(groups.first());
    Entry {
        id: w.id.clone(),
        prio: Prio::of(w),
        planned: w.planned.clone(),
        after: w.after.clone(),
        align: crate::cmd_initiative::align_hold(store, &w.id),
        alone: w.alone.unwrap_or(scope.as_deref() == Some(OWN_SOURCE)),
        scope,
        need,
        width,
        together,
        empty: groups.is_empty(),
        manual: next.is_some_and(|g| g.policy().is_none()),
    }
}

/// Places free under the seat's cap, counted as the run counts them.
fn free_places(store: &Store) -> Option<usize> {
    let gate = crate::room::Gate::new(store, crate::cycle::seats());
    gate.free_places()
}

/// What the machine says right now, the two readings [`queue`] cannot get from
/// the store: the places free under the seat's cap, and the load warning.
/// Separate from [`read_on`] so a test can say what the machine says.
#[derive(Debug, Clone, Copy, Default)]
pub struct Machine {
    /// Places free under the cap; `None` where there is no cap.
    pub free: Option<usize>,
    /// The cap itself, for the sentence that says what room there was.
    pub cap: Option<usize>,
    pub throttled: Option<crate::throttle::Pause>,
}

impl Machine {
    /// The machine as it is: the seats counted as `wsp-353` counts them, and
    /// `wsp throttle`'s own answer.
    pub fn now(store: &Store) -> Machine {
        // `holding_back` guards on `cfg!(test)` inside the trees crate, which is not under
        // test when this crate's tests run: on a throttled machine the live reading
        // held every planned list. The guard is asked here, in the crate under test.
        Machine { free: free_places(store), cap: store.seat_cap(), throttled: throttled(store) }
    }

    /// [`Machine::now`], with the working agents counted by `working`, which
    /// is asked only where there is a cap: [`read_on`] counts them once for
    /// this and for [`idle_lists`] (wsp-767), where each had read every
    /// record and asked every seat's backend on its own.
    fn counted(store: &Store, working: &dyn Fn() -> Vec<crate::room::Counted>) -> Machine {
        let cap = store.seat_cap();
        let free = cap.and_then(|_| crate::room::Gate::free_of(cap, &working()));
        Machine { free, cap, throttled: throttled(store) }
    }
}

fn throttled(store: &Store) -> Option<crate::throttle::Pause> {
    (!cfg!(test)).then(|| crate::throttle::holding_back(store)).flatten()
}

/// One planned list in queue order: whether it may start, and what its first
/// group would take, which is what the room was judged against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub wait: Option<Wait>,
    pub need: usize,
    /// Members of the first group that run at once as places free.
    pub width: usize,
    /// The first group is marked `together`, so `need` is all of it at once.
    pub together: bool,
}

/// The planned lists among `listed`, in queue order, each with what it waits
/// on. Reads the seats only when there is a planned list to answer for, and
/// from this machine's manager ([`crate::room::working_managed`]): it is what
/// the read verbs print, which run no `ps` or renderer (wsp-748).
pub fn read(store: &Store, listed: &[Listed]) -> Vec<(String, Option<Wait>)> {
    read_by(store, listed, None, &|| crate::room::working_managed(store)).into_iter().map(|r| (r.id, r.wait)).collect()
}

/// [`read`] with each list's need beside its answer, the machine given where
/// the caller has it already (`None` reads it), and the seats asked of their
/// backends. The daemon's pickup is the caller: it starts lists on the answer,
/// and it needs the need to say how much room there was.
pub fn read_on(store: &Store, listed: &[Listed], machine: Option<Machine>) -> Vec<Row> {
    read_by(store, listed, machine, &|| crate::room::working_now(store, crate::cycle::seats()))
}

/// [`read_on`], with the working agents counted by `count`.
fn read_by(store: &Store, listed: &[Listed], machine: Option<Machine>, count: &dyn Fn() -> Vec<crate::room::Counted>) -> Vec<Row> {
    let planned: Vec<&Listed> = listed.iter().filter(|l| l.phase(store).status == ListStatus::Planned).collect();
    if planned.is_empty() {
        return Vec::new();
    }
    let seat_cap = store.seat_cap();
    let entries: Vec<Entry> = planned.iter().map(|l| entry_of(store, l, seat_cap)).collect();
    // One count of the working agents, taken when first asked, for the
    // room and for the lists waiting on a person.
    let counted: std::cell::OnceCell<Vec<crate::room::Counted>> = std::cell::OnceCell::new();
    let working = || counted.get_or_init(count).clone();
    let machine = machine.unwrap_or_else(|| Machine::counted(store, &working));
    let mut world = World { free: machine.free, throttled: machine.throttled, ..World::default() };
    for l in listed {
        match l.phase(store).status {
            ListStatus::Complete | ListStatus::Closed => {
                world.complete.insert(l.list.id.clone());
            }
            ListStatus::Executing => world.executing.push((l.list.id.clone(), scope_of(store, &l.list))),
            _ => {}
        }
    }
    world.idle = idle_lists(store, listed, &working);
    world.stood_on = stood_on(store, listed, &planned, &entries, &world, &working);
    let need: std::collections::BTreeMap<String, (usize, usize, bool)> =
        entries.iter().map(|e| (e.id.clone(), (e.need, e.width, e.together))).collect();
    queue(entries, &world)
        .into_iter()
        .map(|(id, wait)| {
            let (need, width, together) = need.get(&id).copied().unwrap_or((0, 0, false));
            Row { need, width, together, id, wait }
        })
        .collect()
}

/// The executing lists stood still — waiting on a person (`wsp-435`), held or
/// parked (`wsp-964`) — with no seat of their own working. Reads the seats
/// only when there is such a list.
fn idle_lists(store: &Store, listed: &[Listed], working: &dyn Fn() -> Vec<crate::room::Counted>) -> BTreeSet<String> {
    let waiting: Vec<&Listed> = listed
        .iter()
        .filter(|l| {
            let p = l.phase(store);
            p.status == ListStatus::Executing && (p.flags.waiting_on_ed || p.flags.held || p.flags.parked || p.flags.collecting)
        })
        .collect();
    if waiting.is_empty() {
        return BTreeSet::new();
    }
    let working = working();
    waiting.into_iter().filter(|l| !has_a_seat_working(&l.list, &working)).map(|l| l.list.id.clone()).collect()
}

/// The executing lists stood still on planned ones (`wsp-1008`), as
/// [`World::stood_on`] has them. Asked only of a list that would otherwise hold
/// `alone` against a planned list, and reads the seats only for one whose
/// members all wait.
fn stood_on(
    store: &Store,
    listed: &[Listed],
    planned: &[&Listed],
    entries: &[Entry],
    world: &World,
    working: &dyn Fn() -> Vec<crate::room::Counted>,
) -> std::collections::BTreeMap<String, BTreeSet<String>> {
    let mut out = std::collections::BTreeMap::new();
    let holding: Vec<&Listed> = listed
        .iter()
        .filter(|l| {
            let id = &l.list.id;
            !world.idle.contains(id)
                && world.executing.iter().any(|(x, scope)| {
                    x == id && scope.is_some() && entries.iter().any(|e| e.alone && e.id != *id && e.scope == *scope)
                })
        })
        .collect();
    if holding.is_empty() {
        return out;
    }
    let claims = store.claims();
    let mut repos = None;
    let mut seats: Option<Vec<crate::room::Counted>> = None;
    for l in holding {
        let Some(on) = waits_only_on(store, l, planned, &claims, &mut repos) else { continue };
        if has_a_seat_working(&l.list, seats.get_or_insert_with(working)) {
            continue;
        }
        out.insert(l.list.id.clone(), on);
    }
    out
}

/// The planned lists that every member of `l`'s current group still to land
/// waits on, having released its seat for it: the list itself named with
/// `wsp after`, or a row of it. A member not yet started that the run holds
/// behind another of the group ([`crate::after::waiting`]) says nothing of its
/// own (`wsp-1114`): what it rests on is a member judged here. `None` when a
/// member does anything else — works, is free to start, waits for a verifier —
/// or no planned list is common to them all, or no member is left that waits.
fn waits_only_on(
    store: &Store,
    l: &Listed,
    planned: &[&Listed],
    claims: &std::collections::BTreeMap<String, serde_json::Value>,
    repos: &mut Option<worklist::Repos>,
) -> Option<BTreeSet<String>> {
    let groups = l.list.groups();
    let g = groups.get(l.at.at?.checked_sub(1)?)?;
    let holds = |w: &Worklist, row: &str| w.groups().iter().any(|g| g.members.iter().any(|m| m == row));
    let held = crate::after::waiting(store, g);
    let mut common: Option<BTreeSet<String>> = None;
    for m in &g.members {
        if held.contains_key(m) || crate::after::landed(store, repos, m) {
            continue;
        }
        let t = store.find_task(m)?;
        let owed = crate::cycle::awaiting_prerequisite(store, &t, claims)?;
        let on: BTreeSet<String> = planned
            .iter()
            .map(|p| &p.list)
            .filter(|p| owed.iter().any(|o| *o == p.id || holds(p, o)))
            .map(|p| p.id.clone())
            .collect();
        let both = match common {
            None => on,
            Some(c) => c.intersection(&on).cloned().collect(),
        };
        if both.is_empty() {
            return None;
        }
        common = Some(both);
    }
    common
}

/// Whether one of the working agents is this list's: a member's, by the task it
/// holds or its verifier's or leg's label, or a barrier check of the list.
fn has_a_seat_working(w: &Worklist, working: &[crate::room::Counted]) -> bool {
    let groups = w.groups();
    working.iter().any(|c| {
        let head = c.what.split(" · ").next().unwrap_or(&c.what);
        head == w.id || groups.iter().any(|g| g.members.iter().any(|m| m == head))
    })
}

impl Wait {
    /// What the wait is, without its numbers: `room`, `after pre-prep`. The
    /// pickup records this, so the line it tells when the list starts can say
    /// what it had been waiting on without a different count in it every tick.
    pub fn kind(&self) -> String {
        match self {
            Wait::Room { .. } => "room".into(),
            Wait::Throttle(_) => "throttle".into(),
            Wait::After(other) => format!("after {other}"),
            Wait::Align(at) => format!("waiting on {at}"),
            Wait::Alone(other) => format!("alone with {other}"),
            Wait::Manual => "manual group".into(),
            Wait::Empty => "no groups".into(),
        }
    }
}

/// The line `ls` and `next` print after a planned list: `may start`, or what
/// it waits on.
pub fn line(wait: &Option<Wait>) -> String {
    match wait {
        None => "may start".into(),
        Some(w) => w.text(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Group, Status, Task, WorklistStatus};

    fn entry(id: &str) -> Entry {
        Entry {
            id: id.into(),
            prio: Prio::Normal,
            planned: Some("2026-11-05T10:00:00Z".into()),
            after: Vec::new(),
            align: None,
            alone: false,
            scope: Some("proj".into()),
            need: 3,
            width: 2,
            together: true,
            empty: false,
            manual: false,
        }
    }

    fn world() -> World {
        World { free: Some(8), ..World::default() }
    }

    fn only(e: Entry, w: &World) -> Option<Wait> {
        queue(vec![e], w).remove(0).1
    }

    #[test]
    fn a_list_with_nothing_in_its_way_may_start() {
        assert_eq!(only(entry("a"), &world()), None);
        assert_eq!(only(entry("a"), &World::default()), None, "no cap is room enough");
    }

    #[test]
    fn room_is_counted_against_the_first_group_and_a_verifier() {
        let mut w = world();
        w.free = Some(2);
        assert_eq!(only(entry("a"), &w), Some(Wait::Room { short: 1 }));
        w.free = Some(0);
        assert_eq!(only(entry("a"), &w).unwrap().text(), "room: 3 slots short");
        w.free = Some(3);
        assert_eq!(only(entry("a"), &w), None);
        assert_eq!(Wait::Room { short: 1 }.text(), "room: 1 slot short");
    }

    /// A first group not marked together needs one place to start (`wsp-584`);
    /// a together group still needs its whole width and a verifier.
    #[test]
    fn a_group_not_marked_together_needs_one_place_and_a_together_one_all_of_them() {
        let mut e = entry("a");
        e.need = 1;
        e.together = false;
        let mut w = world();
        w.free = Some(1);
        assert_eq!(only(e.clone(), &w), None, "one place of four is enough for an x2 group");
        assert_eq!(line(&only(e.clone(), &w)), "may start");
        w.free = Some(0);
        assert_eq!(only(e, &w), Some(Wait::Room { short: 1 }));
        w.free = Some(1);
        assert_eq!(only(entry("t"), &w).unwrap().text(), "room: 2 slots short", "together keeps its full need");
    }

    #[test]
    fn the_throttle_holds_a_list_back() {
        let mut w = world();
        w.throttled = Some(crate::throttle::sample_pause());
        assert_eq!(only(entry("a"), &w), Some(Wait::Throttle(crate::throttle::sample_pause())));
        assert!(only(entry("a"), &w).unwrap().text().contains("1-minute load is 14.2"));
    }

    #[test]
    fn a_list_waits_for_the_one_it_is_after_until_that_is_complete() {
        let mut e = entry("b");
        e.after = vec!["a".into()];
        let mut w = world();
        assert_eq!(only(e.clone(), &w).unwrap().text(), "after a");
        w.complete.insert("a".into());
        assert_eq!(only(e, &w), None);
    }

    #[test]
    fn a_list_after_several_waits_until_every_one_is_complete() {
        let mut e = entry("c");
        e.after = vec!["a".into(), "b".into()];
        let mut w = world();
        assert_eq!(only(e.clone(), &w).unwrap().text(), "after a, b");
        w.complete.insert("a".into());
        assert_eq!(only(e.clone(), &w), Some(Wait::After("b".into())), "one done is not enough");
        w.complete.insert("b".into());
        assert_eq!(only(e, &w), None);
    }

    #[test]
    fn alone_waits_for_an_executing_list_on_the_same_project_only() {
        let mut e = entry("b");
        e.alone = true;
        let mut w = world();
        w.executing.push(("a".into(), Some("other".into())));
        assert_eq!(only(e.clone(), &w), None, "another project is no obstacle");
        w.executing.push(("c".into(), Some("proj".into())));
        assert_eq!(only(e.clone(), &w).unwrap().text(), "alone: c executing");
        e.alone = false;
        assert_eq!(only(e.clone(), &w), None, "--no-alone shares the project");
        e.alone = true;
        e.scope = None;
        assert_eq!(only(e, &w), None, "a list with no home conflicts with nothing");
    }

    #[test]
    fn a_list_waiting_on_ed_does_not_hold_alone() {
        let mut e = entry("b");
        e.alone = true;
        let mut w = world();
        w.executing.push(("c".into(), Some("proj".into())));
        assert_eq!(only(e.clone(), &w).unwrap().text(), "alone: c executing");
        w.idle.insert("c".into());
        assert_eq!(only(e.clone(), &w), None, "c waits on a person with no seat working");
        w.executing.push(("d".into(), Some("proj".into())));
        assert_eq!(only(e, &w).unwrap().text(), "alone: d executing", "another still holds it");
    }

    /// A held list, and a parked one, with no seat of its own working does not
    /// hold `alone` (`wsp-964`): s2-state-core-2, held for a fortnight with
    /// nobody working, had stood every planned list of its project still. A
    /// seat of its working (`go`, `resume`) has it hold the queue again.
    #[test]
    fn a_held_or_parked_list_with_no_seat_working_does_not_hold_alone() {
        use crate::model::WorklistStatus;
        let env = util::isolated("waits-idle-held-parked");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let mut e = entry("b");
        e.alone = true;
        for (status, word) in [(WorklistStatus::Held, "held"), (WorklistStatus::Parked, "parked")] {
            let mut c = Worklist::new("c", "c");
            let mut g = crate::model::Group::default();
            g.members = vec!["m-1".into()];
            c.set_groups(&[g]);
            c.set_status(status);
            store.save_worklist(&c).unwrap();
            let listed = worklist::listing(&store, vec![store.worklist("c").unwrap()]);
            let p = listed[0].phase(&store);
            assert_eq!(p.status, ListStatus::Executing, "{word}");
            assert_eq!((p.flags.held, p.flags.parked), (word == "held", word == "parked"));
            let mut w = world();
            w.executing.push(("c".into(), Some("proj".into())));

            w.idle = idle_lists(&store, &listed, &Vec::new);
            assert_eq!(only(e.clone(), &w), None, "{word} c with no seat working leaves the queue free");

            let seat = || vec![crate::room::Counted::whole("m-1")];
            w.idle = idle_lists(&store, &listed, &seat);
            assert_eq!(only(e.clone(), &w).unwrap().text(), "alone: c executing", "a seat of {word} c works: it holds again");
        }
        let mut c = store.worklist("c").unwrap();
        c.set_status(WorklistStatus::Running);
        store.save_worklist(&c).unwrap();
        let listed = worklist::listing(&store, vec![store.worklist("c").unwrap()]);
        assert!(idle_lists(&store, &listed, &Vec::new).is_empty(), "a running list holds alone as before, seat or none");
    }

    /// A row of [`OWN_SOURCE`] as the stood-on tests need it.
    fn save_row(store: &Store, id: &str, status: Status, after: &[&str], log: &[&str]) {
        let mut t = Task::new(id, id);
        t.project = Some(OWN_SOURCE.into());
        t.set_status(status);
        t.after = after.iter().map(|s| s.to_string()).collect();
        for l in log {
            t.log(l);
        }
        store.save_task(&t).unwrap();
    }

    /// A list of one group on [`OWN_SOURCE`]: planned at `planned`, else running.
    fn save_list(store: &Store, id: &str, members: &[&str], planned: Option<&str>) {
        let mut w = Worklist::new(id, id);
        w.project = Some(OWN_SOURCE.into());
        let g = Group { members: members.iter().map(|s| s.to_string()).collect(), agent: "claude".into(), ..Group::default() };
        w.set_groups(&[g]);
        match planned {
            Some(at) => {
                w.set_planned();
                w.planned = Some(at.into());
            }
            None => w.set_status(WorklistStatus::Running),
        }
        store.save_worklist(&w).unwrap();
    }

    /// The log line of a member that released its seat to wait on `on`.
    fn waits_on(on: &str) -> String {
        format!("{} {on} waited on from run: release the seat", crate::cycle::PREREQUISITE)
    }

    /// Each planned list in queue order with what it waits on, on a machine
    /// with room.
    fn read_lines(store: &Store) -> Vec<(String, String)> {
        let free = Some(Machine { free: None, cap: None, throttled: None });
        let listed = worklist::listing(store, store.worklists());
        read_on(store, &listed, free).into_iter().map(|r| (r.id, line(&r.wait))).collect()
    }

    /// A member that released its seat to wait on a planned `alone` list of its
    /// own project, by `wsp after`, held that list from starting, and so held
    /// itself for ever (`wsp-1008`). A running list whose members still to land
    /// all wait on the planned list no longer counts for it; one member that
    /// works, or waits on something else, has it count again, and it still
    /// counts against any other planned list.
    #[test]
    fn a_running_list_whose_members_only_wait_on_a_planned_list_does_not_hold_it_alone() {
        let env = util::isolated("waits-stood-on");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = |id: &str, status: Status, after: &[&str], log: &[&str]| save_row(&store, id, status, after, log);
        let list = |id: &str, members: &[&str], planned: Option<&str>| save_list(&store, id, members, planned);
        row("m-1", Status::Doing, &["fixes"], &["started by wsp: run group 1", &waits_on("fixes")]);
        row("m-2", Status::Doing, &["f-1"], &["started by wsp: run group 1", &waits_on("f-1")]);
        row("f-1", Status::Todo, &[], &[]);
        row("o-1", Status::Todo, &[], &[]);
        list("run", &["m-1", "m-2"], None);
        list("fixes", &["f-1"], Some("2026-12-01T10:00:00Z"));
        list("other", &["o-1"], Some("2026-12-01T09:00:00Z"));
        let read = || read_lines(&store);
        assert_eq!(
            read(),
            [("other".to_string(), "alone: run executing".to_string()), ("fixes".into(), "may start".into())],
            "run's members wait on fixes, the list and a row of it: fixes may start, other still waits"
        );

        row("m-2", Status::Doing, &[], &["started by wsp: run group 1"]);
        assert_eq!(read()[1], ("fixes".into(), "alone: run executing".into()), "m-2 works, so run holds fixes again");

        row("m-2", Status::Done, &[], &[&format!("{} abc1234 on master", crate::repair::LANDED)]);
        assert_eq!(read()[1], ("fixes".into(), "may start".into()), "a member landed waits on nothing");

        row("m-1", Status::Doing, &["other"], &["started by wsp: run group 1", &waits_on("other")]);
        assert_eq!(
            read(),
            [("other".to_string(), "may start".to_string()), ("fixes".into(), "alone: run executing".into())],
            "the wait moved to other"
        );
    }

    /// A member not yet started, held by `after:` on a member of its own group,
    /// cannot move before that one does (`wsp-1114`): it does not have the list
    /// count again, through a chain of such holds. Beside a member that works,
    /// or with its hold gone, it does.
    #[test]
    fn a_member_held_unstarted_behind_one_that_waits_does_not_hold_the_list_alone() {
        let env = util::isolated("waits-stood-on-held");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        let row = |id: &str, status: Status, after: &[&str], log: &[&str]| save_row(&store, id, status, after, log);
        row("m-1", Status::Doing, &["fixes"], &["started by wsp: run group 1", &waits_on("fixes")]);
        row("m-2", Status::Todo, &["m-1"], &[]);
        row("m-3", Status::Todo, &["m-2"], &[]);
        row("f-1", Status::Todo, &[], &[]);
        save_list(&store, "run", &["m-1", "m-2", "m-3"], None);
        save_list(&store, "fixes", &["f-1"], Some("2026-12-01T10:00:00Z"));
        let fixes = || read_lines(&store)[0].1.clone();
        assert_eq!(fixes(), "may start", "m-2 and m-3 are held behind m-1, which waits on fixes");

        row("m-3", Status::Todo, &[], &[]);
        assert_eq!(fixes(), "alone: run executing", "m-3 is still to start");

        row("m-3", Status::Todo, &["m-2"], &[]);
        row("m-1", Status::Doing, &[], &["started by wsp: run group 1"]);
        assert_eq!(fixes(), "alone: run executing", "m-1 works, whatever is held behind it");
    }

    /// A declared measure whose reader is `row`, and a sample of `secs` into its ledger.
    fn measure(store: &Store, name: &str, row: &str, span: &str) {
        use wsp_store::measure as m;
        let v = serde_json::json!({"name": name, "for": span, "reader": row, "from": row,
            "metrics": [{"name": "c", "source": "cycle", "contains": "x"}]});
        let x = m::Measure::from_json(&v, 0).unwrap();
        m::save(&m::dir_of(&store.root), &x, &v["metrics"]).unwrap();
    }

    fn sampled(store: &Store, name: &str, secs: i64) {
        use wsp_store::measure as m;
        let path = m::ledger_path(&m::dir_of(&store.root), name);
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        text.push_str(&format!("{}\n", serde_json::json!({"k": "sample", "from": 0, "to": secs, "secs": secs})));
        std::fs::write(path, text).unwrap();
    }

    /// wsp-778: a list whose only open member is the row a collecting measure
    /// holds is not in another list's way, holds no governor, and shows as
    /// collecting; a gap adds no coverage, so it stays so; once the span is
    /// covered the row is startable and the list holds `alone` again.
    #[test]
    fn a_list_standing_on_a_collecting_measure_does_not_hold_the_queue_until_it_is_met() {
        let env = util::isolated("waits-collecting");
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        save_row(&store, "m-1", Status::Todo, &[], &[]);
        save_row(&store, "f-1", Status::Todo, &[], &[]);
        save_list(&store, "run", &["m-1"], None);
        save_list(&store, "fixes", &["f-1"], Some("2026-12-01T10:00:00Z"));
        let fixes = || read_lines(&store)[0].1.clone();
        assert_eq!(fixes(), "alone: run executing", "no measure: the list is executing");

        measure(&store, "mm", "m-1", "2h");
        let g = store.worklist("run").unwrap().groups().remove(0);
        for _ in 0..3 {
            let held = crate::after::waiting(&store, &g);
            assert_eq!(held["m-1"], vec!["measure mm".to_string()], "the row is held across steps");
            assert_eq!(fixes(), "may start", "and the list is out of the queue's way");
        }
        let listed = worklist::listing(&store, store.worklists());
        let run = listed.iter().find(|l| l.list.id == "run").unwrap();
        assert!(run.phase(&store).text().contains("collecting"), "{}", run.phase(&store).text());
        assert!(crate::measuring::standing_on(&store, &run.list));

        sampled(&store, "mm", 3600);
        assert_eq!(fixes(), "may start", "half the span: still collecting");
        sampled(&store, "mm", 3600);
        assert!(crate::after::waiting(&store, &g).is_empty(), "covered: the row is released, once");
        assert_eq!(fixes(), "alone: run executing");
    }

    #[test]
    fn a_list_has_a_seat_working_when_a_member_barrier_or_verifier_of_it_is() {
        let mut w = Worklist::new("l", "l");
        let mut g = crate::model::Group::default();
        g.members = vec!["m-1".into()];
        w.set_groups(&[g]);
        let at = |what: &str| vec![crate::room::Counted::whole(what)];
        assert!(has_a_seat_working(&w, &at("m-1")));
        assert!(has_a_seat_working(&w, &at("m-1 · verifying")));
        assert!(has_a_seat_working(&w, &at("l · barrier 1")));
        assert!(!has_a_seat_working(&w, &at("m-2")));
        assert!(!has_a_seat_working(&w, &[]));
    }

    #[test]
    fn a_manual_next_group_and_an_empty_list_are_waits() {
        let mut e = entry("a");
        e.manual = true;
        assert_eq!(only(e, &world()), Some(Wait::Manual));
        let mut e = entry("a");
        e.empty = true;
        assert_eq!(only(e, &world()).unwrap().text(), "no groups");
    }

    #[test]
    fn the_first_reason_is_told_in_the_order_room_throttle_after_alone_manual() {
        let mut e = entry("b");
        e.after = vec!["a".into()];
        e.alone = true;
        e.manual = true;
        let mut w = world();
        w.executing.push(("c".into(), Some("proj".into())));
        assert_eq!(only(e.clone(), &w), Some(Wait::After("a".into())));
        w.complete.insert("a".into());
        assert_eq!(only(e.clone(), &w), Some(Wait::Alone("c".into())));
        w.executing.clear();
        assert_eq!(only(e.clone(), &w), Some(Wait::Manual));
        w.throttled = Some(crate::throttle::sample_pause());
        assert_eq!(only(e.clone(), &w), Some(Wait::Throttle(crate::throttle::sample_pause())));
        w.free = Some(0);
        assert_eq!(only(e, &w), Some(Wait::Room { short: 3 }));
    }

    #[test]
    fn priority_beats_when_planned_and_then_the_earlier_plan_goes_first() {
        let mut early = entry("early");
        early.planned = Some("2026-11-05T09:00:00Z".into());
        let mut late = entry("late");
        late.planned = Some("2026-11-05T11:00:00Z".into());
        let mut urgent = entry("urgent");
        urgent.prio = Prio::High;
        urgent.planned = Some("2026-11-05T12:00:00Z".into());
        let mut idle = entry("idle");
        idle.prio = Prio::Low;
        idle.planned = Some("2026-11-04T00:00:00Z".into());
        let ids: Vec<String> =
            queue(vec![idle, late, urgent, early], &world()).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, ["urgent", "early", "late", "idle"]);
    }

    #[test]
    fn an_earlier_list_blocked_on_after_does_not_hold_back_a_later_one() {
        let mut first = entry("first");
        first.planned = Some("2026-11-05T09:00:00Z".into());
        first.after = vec!["never".into()];
        let mut second = entry("second");
        second.planned = Some("2026-11-05T10:00:00Z".into());
        let got = queue(vec![second, first], &world());
        assert_eq!(got[0], ("first".into(), Some(Wait::After("never".into()))));
        assert_eq!(got[1], ("second".into(), None));
    }

    #[test]
    fn a_list_that_may_start_takes_the_room_the_next_is_told_of() {
        let mut first = entry("first");
        first.planned = Some("2026-11-05T09:00:00Z".into());
        let mut second = entry("second");
        second.planned = Some("2026-11-05T10:00:00Z".into());
        let mut w = world();
        w.free = Some(4);
        let got = queue(vec![first, second], &w);
        assert_eq!(got[0].1, None);
        assert_eq!(got[1].1, Some(Wait::Room { short: 2 }));
    }

    #[test]
    fn priorities_are_read_by_word_and_default_to_normal() {
        assert_eq!(Prio::parse("HIGH"), Some(Prio::High));
        assert_eq!(Prio::parse("urgent"), None);
        assert_eq!(Prio::of(&Worklist::new("a", "A")), Prio::Normal);
    }
}
