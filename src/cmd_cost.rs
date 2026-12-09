//! `wsp worklist cost <slug> [--json]`: what a worklist spent, by group and member.
//!
//! Every seat that worked for the list is counted once, in this order of
//! precedence: governor, barrier check, verifier, member attempt. A seat's
//! figures are its `cmd_burn::reading` (live burn record, else the ledger
//! `stop()` appends to), kept apart as input, output, cache read and cache write
//! and never summed into one number. A seat with no reading falls back to the
//! rounded clause its log line or pass carries (`exact: false`), and with
//! neither it is *unmeasured*, which is not zero: a member's row with such a
//! seat has no cost (null, with `why`), and a group's or the list's total is
//! what was read, marked a floor.
//!
//! Pane ids are handed out again, so every entry, whatever its role, reads the
//! session of its id that ran from the entry's opening (see [`Sessions`]), not
//! the newest one. An entry is *shared* only where its seat was still in a
//! session already counted when it opened, or its session is one a check or
//! pass opened after it was counted for (`wsp-1148`). Member attempts are read in the
//! order they were claimed, whatever group or row they are listed under, so the
//! session is the first claim's (`wsp-1143`).
//!
//! **A session that took two rows is split by the windows the claims were open**
//! (`wsp-956`): where nothing says when the session started, and an earlier row
//! on the seat has only its release line's window, the later row is not given
//! the whole session. It counts its own release line's window, and is
//! unmeasured until it has one. An earlier row whose release logged no spend
//! does not hide the one before it. A claim a spawn wrote (`spawned at` or
//! `packet` on its line) opened a new session, whatever its id held before.
//!
//! **A governor counts in full toward the group the run stood at when it was
//! seated** (wsp-264): one plus the highest `passed` of the list's earlier
//! `worklist-go` events. A pass short of the end rotates in a fresh seat, so
//! each seat governs one group; burn is whole-session and cannot be split.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::cmd_attempts::{attempts_of, priced, Row};
use crate::store::Store;
use crate::util::{self, Paint};
use crate::base::args::Args;

/// What one seat spent. `None` is unmeasured.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fig {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub usd: Option<u64>,
    pub turns: usize,
    /// The seconds the seat was seated; `None` where they were not read (a
    /// barrier seat with no reading: not measured, which is not zero).
    pub seconds: Option<i64>,
    /// The seat's tool time, read off its own transcript (`wsp-1164`): by kind,
    /// and the union of its tools' intervals (a background run and the calls
    /// inside it count once). Kept for a barrier check seat, whose time no row's
    /// figures hold. `None`
    /// where not read: not 0, which is a seat that ran no tool.
    pub tools: Option<crate::timeline::SessionTools>,
    pub exact: bool,
    pub measured: bool,
}

/// One seat in the tree.
#[derive(Clone, Debug)]
pub struct Entry {
    pub group: usize,
    pub member: Option<String>,
    /// `worker`, `rework`, `leg`, `verifier`, `barrier` or `governor`.
    pub role: &'static str,
    pub label: String,
    pub seat: String,
    pub tier: String,
    pub dropped: bool,
    /// A verifier pass whose seat is the list's governor, counted there.
    pub by_governor: bool,
    /// Its seat's session is counted at another entry.
    pub shared: bool,
    /// Where `shared`, the opening of the entry on its seat that its session is
    /// counted at, listed above it or below.
    pub counted_at: Option<i64>,
    /// The figures here hold later work's turns too: a later entry is shared
    /// with this one's session (`wsp-1142`), or the session ran on past a
    /// later claim on the seat, of any row, listed or not (`wsp-1143`).
    pub held_later: bool,
    pub through: Option<usize>,
    /// When the entry opened (epoch); 0 where it is not recorded.
    pub opened: i64,
    /// Why `fig` is unmeasured; `None` where it was read or is counted
    /// elsewhere.
    pub why: Option<&'static str>,
    pub fig: Fig,
}

fn of_reading(r: &Value, turns_hint: usize, seconds: Option<i64>) -> Fig {
    let n = |k: &str| r.get(k).and_then(Value::as_u64);
    Fig {
        input: n("input"),
        output: n("output"),
        cache_read: n("cache_read"),
        cache_write: n("cache_write"),
        usd: n("cost"),
        turns: n("turns").map_or(turns_hint, |t| t as usize),
        seconds,
        tools: None,
        exact: true,
        measured: true,
    }
}

fn of_clause(ran: &str, s: &crate::agent_kind::Spend, turns: usize, seconds: Option<i64>) -> Fig {
    if s.nothing() {
        return Fig { turns, seconds, ..Fig::default() };
    }
    Fig {
        input: Some(s.input),
        output: Some(s.output),
        cache_read: Some(s.cache),
        cache_write: None,
        usd: priced(ran, s),
        turns,
        seconds,
        tools: None,
        exact: false,
        measured: true,
    }
}

/// The figures for a seat: its reading, else the clause, else unmeasured.
fn fig_of(reading: Option<Value>, clause: Option<(&str, &crate::agent_kind::Spend, usize)>, seconds: Option<i64>) -> Fig {
    if let Some(r) = reading {
        return of_reading(&r, clause.map_or(0, |c| c.2), seconds);
    }
    match clause {
        Some((ran, s, turns)) => of_clause(ran, s, turns, seconds),
        None => Fig { seconds, ..Fig::default() },
    }
}

/// One use of a pane id, as the store records it.
struct Use {
    at: i64,
    pane: String,
    /// Whose seat: `row:<id>`, `verify:<id>`, `check:<opened>` or
    /// `gov:<project>`. `None` is a `sweep: forgot` line: the seat before it is
    /// gone.
    holder: Option<String>,
}

/// How many seconds a governor's session may have started before its
/// `governor-set` (`wsp-1087`): the seat is already acting when the event is
/// written, and both stamps are cut to whole seconds.
const GOVERNOR_LEAD: i64 = 5;

/// **A seat entry's own session**, for every role and every reader. Pane ids
/// are handed out again, so a reading by id alone is the newest seat's; this
/// one is tied to when the entry opened.
pub(crate) struct Sessions {
    state: std::path::PathBuf,
    /// Every use of a seat the store records: a check entry, an attempt, a
    /// verifier pass, a governor's seating, a `sweep: forgot` line.
    uses: Vec<Use>,
    /// Each governor's seating, as `(epoch, pane, project)`.
    seated: Vec<(i64, String, String)>,
    /// The attempts that logged what their own window spent, as `(pane, epoch)`.
    windowed: Vec<(String, i64)>,
    /// The claims a spawn wrote, as `(pane, epoch)`.
    spawned: Vec<(String, i64)>,
    /// Every attempt, claim or leg, as `(pane, epoch)`.
    claimed: Vec<(String, i64)>,
    /// `cycle.log`'s lines ending a verifier's seat, as `(pane, epoch)`.
    verifier_ends: Vec<(String, i64)>,
    /// The stop ledger, read once for every entry asked after (`wsp-815`).
    ledger: crate::cmd_burn::Ledger,
}

impl Sessions {
    pub(crate) fn of(store: &Store) -> Sessions {
        let mut uses: Vec<Use> = Vec::new();
        let mut seated = Vec::new();
        let mut windowed = Vec::new();
        let mut spawned = Vec::new();
        let mut claimed = Vec::new();
        let mut put = |at: &str, pane: &str, holder: Option<String>| uses.push(Use { at: util::epoch_of(at), pane: pane.to_string(), holder });
        for c in store.worklists().iter().flat_map(|w| w.groups()).flat_map(|g| g.checks) {
            if let Some(pane) = c.pane.as_deref() {
                put(&c.at, pane, Some(format!("check:{}", c.at)));
            }
        }
        // Archived rows too: a pane id's next use bounds an entry's session
        // whether or not the row that used it has been filed since (`wsp-901`).
        for t in store.tasks().into_iter().chain(store.archived_tasks()) {
            for a in attempts_of(&t) {
                put(&a.at, &a.pane, Some(format!("row:{}", t.id)));
                claimed.push((a.pane.clone(), util::epoch_of(&a.at)));
                if !a.spend.nothing() {
                    windowed.push((a.pane.clone(), util::epoch_of(&a.at)));
                }
                if !a.spawned.is_empty() || a.packet {
                    spawned.push((a.pane.clone(), util::epoch_of(&a.at)));
                }
            }
            for p in crate::verification::passes(&t) {
                if let Some(pane) = p.pane.as_deref() {
                    put(&p.at, pane, Some(format!("verify:{}", t.id)));
                }
            }
        }
        let events = std::fs::read_to_string(store.state_file("events.jsonl")).unwrap_or_default();
        for v in events.lines().filter(|l| l.contains("governor-set")).filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
            if v["kind"] == "governor-set" {
                let (at, pane) = (v["ts"].as_str().unwrap_or(""), v["data"]["workspace"].as_str().unwrap_or(""));
                let project = v["data"]["project"].as_str().unwrap_or("");
                put(at, pane, Some(format!("gov:{project}")));
                seated.push((util::epoch_of(at), pane.to_string(), project.to_string()));
            }
        }
        let cycle = std::fs::read_to_string(store.state_file("cycle.log")).unwrap_or_default();
        for (at, rest) in cycle.lines().filter_map(|l| l.split_once(" sweep: forgot ")) {
            for pane in rest.split_once(": ").map_or("", |r| r.1).split_whitespace() {
                put(at, pane, None);
            }
        }
        let verifier_ends = cycle
            .lines()
            .filter_map(|l| l.split_once(" ended "))
            .filter_map(|(at, rest)| rest.split_once(", which verified ").map(|(pane, _)| (pane.to_string(), util::epoch_of(at))))
            .collect();
        let ledger = crate::cmd_burn::Ledger::read(&store.state);
        let mut s = Sessions { state: store.state.clone(), uses, seated, windowed, spawned, claimed, verifier_ends, ledger };
        // What a governor's seat claims or verifies while it lives is the
        // governor's own use of its id, not a reuse.
        let theirs: Vec<(usize, String)> = s
            .uses
            .iter()
            .enumerate()
            .filter(|(_, u)| u.holder.as_deref().is_some_and(|h| h.starts_with("row:") || h.starts_with("verify:")))
            .filter_map(|(i, u)| s.governed(&u.pane, u.at).map(|p| (i, format!("gov:{p}"))))
            .collect();
        for (i, holder) in theirs {
            s.uses[i].holder = Some(holder);
        }
        s
    }

    /// The project `pane`'s seat governed at `at`: its latest seating by then,
    /// with nothing since saying that seat had gone.
    fn governed(&self, pane: &str, at: i64) -> Option<&str> {
        let (set, _, project) = self.seated.iter().filter(|s| s.1 == pane && s.0 <= at).max_by_key(|s| s.0)?;
        let within = |t: i64| t > *set && t <= at;
        let gone = self.uses.iter().any(|u| u.pane == pane && within(u.at) && u.holder.as_deref().is_none_or(|h| h.starts_with("check:")))
            || self.ledger.lines(pane).iter().any(|l| within(ended_of(l).unwrap_or(0)));
        (!gone).then_some(project.as_str())
    }

    /// The id's next reuse after the entry that opened on it at `opened`.
    fn next_use(&self, pane: &str, opened: i64) -> Option<i64> {
        let own_uses: Vec<&Option<String>> = self.uses.iter().filter(|u| u.pane == pane && u.at == opened).map(|u| &u.holder).collect();
        self.uses
            .iter()
            .filter(|u| u.pane == pane && u.at > opened && (u.holder.is_none() || !own_uses.contains(&&u.holder)))
            .map(|u| u.at)
            .min()
    }

    /// Whether the session on `pane` at `opened` may be one that already held
    /// another row: going back from the last use of the id by another holder,
    /// past row attempts that logged no window and opened no session, the use
    /// reached is an attempt with a window of its own, and no session of the id
    /// ended since. Never where a spawn wrote the claim at `opened`: an earlier
    /// line that is missing was lost, and the session found is this row's.
    fn took_an_earlier_row(&self, pane: &str, opened: i64) -> bool {
        let spawned = |at: i64| self.spawned.iter().any(|c| c.0 == pane && c.1 == at);
        let windowed = |at: i64| self.windowed.iter().any(|w| w.0 == pane && w.1 == at);
        if spawned(opened) {
            return false;
        }
        let own: Vec<&Option<String>> = self.uses.iter().filter(|u| u.pane == pane && u.at == opened).map(|u| &u.holder).collect();
        let mut earlier: Vec<&Use> = self.uses.iter().filter(|u| u.pane == pane && u.at < opened && !own.contains(&&u.holder)).collect();
        earlier.sort_by_key(|u| std::cmp::Reverse(u.at));
        let reached = earlier.into_iter().find(|u| windowed(u.at) || spawned(u.at) || !u.holder.as_deref().is_some_and(|h| h.starts_with("row:")));
        reached.is_some_and(|u| {
            windowed(u.at) && !self.ledger.lines(pane).iter().any(|l| (u.at..=opened).contains(&ended_of(l).unwrap_or(0)))
        })
    }

    /// Why [`reading`](Self::reading) found nothing for this entry, or why what
    /// it found was not counted for it.
    fn unread_why(&self, pane: &str, opened: i64) -> &'static str {
        if pane.is_empty() {
            return "no seat is recorded for it";
        }
        if self.session(pane, opened).is_some() {
            return "its seat's session took an earlier row, and no line says which part is its own";
        }
        let next = self.next_use(pane, opened);
        if crate::cmd_burn::garbled_stamps(&self.state, pane).iter().any(|&t| t >= opened && next.is_none_or(|n| t <= n)) {
            "its ledger line is unreadable: two stops wrote it at once (fixed by wsp-864; the line is left as it is)"
        } else {
            "no ledger line or live record of its session"
        }
    }

    /// The stop ledger as this was built with it.
    pub(crate) fn ledger(&self) -> &crate::cmd_burn::Ledger {
        &self.ledger
    }

    /// Whether a row, in the list or not, was claimed on `pane` after `from`
    /// and before `to`.
    fn claimed_within(&self, pane: &str, from: i64, to: i64) -> bool {
        self.claimed.iter().any(|c| c.0 == pane && from < c.1 && c.1 < to)
    }

    /// The reading of the entry that opened on `pane` at `opened` (epoch): its
    /// [`session`](Self::session). A row's attempt reads nothing where that may
    /// hold an earlier row's window too and names no transcript to say when it
    /// began (`wsp-956`, `wsp-1030`), so a caller keeps the claim's own window.
    pub(crate) fn reading(&self, pane: &str, opened: i64) -> Option<Value> {
        self.session(pane, opened).filter(|r| self.all_its_own(pane, opened, r))
    }

    /// Whether the session `r` is the entry's to read whole (see [`reading`](Self::reading)).
    fn all_its_own(&self, pane: &str, opened: i64, r: &Value) -> bool {
        let attempt = self.claimed.iter().any(|c| c.0 == pane && c.1 == opened);
        !(attempt && session_start(r).is_none() && self.took_an_earlier_row(pane, opened))
    }

    /// The session that ran from the entry's opening: the one of that id that
    /// started at or after then (a governor's seating: at most [`GOVERNOR_LEAD`]
    /// before) and ended before the id's next reuse, which is a use by another
    /// holder than the entry's. The first such ledger line;
    /// else, while the id has not been reused, the live record. `None` is
    /// unmeasured: another session's figures are never read for it.
    fn session(&self, pane: &str, opened: i64) -> Option<Value> {
        let next = self.next_use(pane, opened);
        let lead = if self.seated.iter().any(|s| s.1 == pane && s.0 == opened) { GOVERNOR_LEAD } else { 0 };
        let own = |r: &Value| session_start(r).is_none_or(|t| t >= opened - lead);
        let banked = self.ledger.lines(pane).iter().find(|l| {
            let ended = ended_of(l).unwrap_or(0);
            ended >= opened && next.is_none_or(|n| ended <= n) && own(l)
        }).cloned();
        // A live record carries no `ended`; `reading_in` falls back to the ledger.
        banked.or_else(|| crate::cmd_burn::reading_in(&self.state, pane).filter(|r| next.is_none() && r.get("ended").is_none() && own(r)))
    }

    /// A verifier pass's seconds (`wsp-973`): from its spawn to its verdict;
    /// with none (superseded, running), to when its seat ended, by the ledger,
    /// else by `cycle.log`. `None` where neither is read: the pass ran, so it
    /// is never 0 for want of a verdict.
    pub(crate) fn pass_seconds(&self, p: &crate::verification::Pass) -> Option<i64> {
        let opened = util::epoch_of(&p.at);
        let end = match p.decided.as_deref() {
            Some(d) => util::epoch_of(d),
            None => self.verifier_end(p.pane.as_deref()?, opened)?,
        };
        Some((end - opened).max(0))
    }

    /// When the seat of the pass opened on `pane` at `opened` ended, before the
    /// id's next reuse. A governor's session says nothing of a pass in it.
    fn verifier_end(&self, pane: &str, opened: i64) -> Option<i64> {
        let banked = self.governed(pane, opened).is_none().then(|| self.reading(pane, opened)).flatten();
        banked.as_ref().and_then(ended_of).or_else(|| {
            let next = self.next_use(pane, opened);
            self.verifier_ends.iter().filter(|(p, t)| p == pane && *t >= opened && next.is_none_or(|n| *t <= n)).map(|e| e.1).min()
        })
    }
}

/// When a ledger line's session ended; `None` on a live record.
fn ended_of(r: &Value) -> Option<i64> {
    r.get("ended").and_then(Value::as_str).map(util::epoch_of).filter(|t| *t > 0)
}

/// The sessions counted so far, by pane: each from the opening of the entry that
/// read it to its end (a live one has none yet).
#[derive(Default)]
struct Counted(BTreeMap<String, Vec<(i64, i64)>>);

impl Counted {
    /// The reading for the entry that opened on `seat` at `opened`. `Err` is
    /// shared, with the opening of the entry the session is counted at: its seat
    /// was still in a session already counted, or its session is one that an
    /// entry opened later was read for first: a check or pass is read ahead of
    /// the claims (`wsp-1148`).
    fn read(&mut self, sessions: &Sessions, seat: &str, opened: i64) -> Result<Option<Value>, i64> {
        if let Some(from) = self.holding(seat, opened) {
            return Err(from);
        }
        let Some(r) = sessions.session(seat, opened) else { return Ok(None) };
        // A seat's session ends once, so its end names it.
        let to = ended_of(&r).unwrap_or(i64::MAX);
        if let Some(w) = self.0.get(seat).and_then(|w| w.iter().find(|w| w.1 == to)) {
            return Err(w.0);
        }
        if !sessions.all_its_own(seat, opened, &r) {
            return Ok(None);
        }
        self.0.entry(seat.to_string()).or_default().push((opened, to));
        Ok(Some(r))
    }

    /// [`read`](Self::read) for `e`: marks it shared, and reads nothing, where
    /// its session is counted at another entry.
    fn read_for(&mut self, sessions: &Sessions, e: &mut Entry, opened: i64) -> Option<Value> {
        self.read(sessions, &e.seat, opened).unwrap_or_else(|at| {
            e.shared = true;
            e.counted_at = Some(at);
            None
        })
    }

    /// When the session read by the entry that opened on `seat` at `opened`
    /// ended; `None` where that entry read none.
    fn end_of(&self, seat: &str, opened: i64) -> Option<i64> {
        self.0.get(seat)?.iter().find(|w| w.0 == opened).map(|w| w.1)
    }

    /// The opening of the entry whose counted session `seat` was in at `at`.
    fn holding(&self, seat: &str, at: i64) -> Option<i64> {
        self.0.get(seat)?.iter().find(|&&(from, to)| from <= at && at < to).map(|w| w.0)
    }
}

/// The first stamp in the transcript a reading names, by path or session id.
fn session_start(r: &Value) -> Option<i64> {
    let s = |k: &str| r.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
    s("transcript").or(s("session_id")).and_then(crate::timeline::first_act)
}

/// A barrier check seat's seated seconds (`wsp-066`): from its first act (the
/// first stamp in its transcript, else the check's opening) to its end (when the
/// ledger says `stop()` banked it, else now while its seat still runs).
fn check_seconds(r: &Value, opened: i64) -> Option<i64> {
    let end = ended_of(r).unwrap_or_else(util::epoch_secs);
    let start = session_start(r).unwrap_or(opened);
    (start > 0 && end >= start).then_some(end - start)
}

/// A barrier check seat's tool time (`wsp-1164`), off the transcript
/// its reading names (by path, else session id): no row's figures hold them.
/// `None` where no transcript is found.
fn check_tools(r: &Value) -> Option<crate::timeline::SessionTools> {
    let s = |k: &str| r.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
    crate::timeline::session_tools(s("transcript").or(s("session_id"))?)
}

/// One governor seat of a list: the workspace, the group it counts toward, the
/// pass it sat through (see [`governors`]), the seconds it held the slot, and
/// each stretch `[from, to)` it held it — `to` is 0 while it still does
/// (`wsp-398`: the governor's sessions are the ones learned for this pane inside
/// a stretch).
pub(crate) struct GovSeat {
    pub seat: String,
    pub group: usize,
    pub through: Option<usize>,
    pub seconds: i64,
    pub spans: Vec<(i64, i64)>,
}

/// The list's governor seats, each with the group it counts toward: from the
/// event log in file order, a `worklist-go` raising the run's pass and a
/// `governor-set` for the slug seating one. A workspace set twice counts at its
/// first group; `through` is set where it sat through a pass beyond its own group's, since
/// the pass that rotates it out is the one it was seated for.
pub(crate) fn governors(store: &Store, slug: &str, groups: usize) -> Vec<GovSeat> {
    let text = std::fs::read_to_string(store.state_file("events.jsonl")).unwrap_or_default();
    let mut passed = 0usize;
    // seat, first group, group at the end of its tenure, set at, ended at
    let mut seats: Vec<(String, usize, usize, i64, i64)> = Vec::new();
    let mut spans: Vec<Vec<(i64, i64)>> = Vec::new();
    let mut current: Option<usize> = None;
    for v in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let kind = v["kind"].as_str().unwrap_or("");
        let d = &v["data"];
        let ts = util::epoch_of(v["ts"].as_str().unwrap_or(""));
        match kind {
            "worklist-go" if d["id"] == slug => {
                if let Some(p) = d["passed"].as_u64() {
                    passed = passed.max(p as usize);
                }
                if let Some(i) = current {
                    seats[i].2 = passed;
                }
            }
            "governor-set" | "governor-vacated" if d["project"] == slug => {
                if let Some(i) = current.take() {
                    seats[i].4 = ts;
                    if let Some(sp) = spans[i].last_mut().filter(|sp| sp.1 == 0) {
                        sp.1 = ts;
                    }
                }
                if kind == "governor-set" {
                    let ws = d["workspace"].as_str().unwrap_or("").to_string();
                    let g = (passed + 1).min(groups.max(1));
                    match seats.iter().position(|s| s.0 == ws) {
                        Some(i) => {
                            spans[i].push((ts, 0));
                            current = Some(i);
                        }
                        None => {
                            seats.push((ws, g, g, ts, 0));
                            spans.push(vec![(ts, 0)]);
                            current = Some(seats.len() - 1);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let now = util::epoch_secs();
    seats
        .into_iter()
        .zip(spans)
        .map(|((seat, group, end, at, until), spans)| GovSeat {
            seat,
            group,
            through: (end > group).then_some(end),
            seconds: ((if until == 0 { now } else { until }) - at).max(0),
            spans,
        })
        .collect()
}

/// The whole tree for one list, governor and barrier entries first because
/// they take a seat before a verifier or member can.
pub fn entries(store: &Store, slug: &str) -> Option<Vec<Entry>> {
    let w = store.worklist(slug)?;
    let groups = w.groups();
    let mut out: Vec<Entry> = Vec::new();
    let sessions = Sessions::of(store);
    let mut counted = Counted::default();
    let entry = |group: usize, member: Option<&str>, role: &'static str, seat: &str| Entry {
        group,
        member: member.map(str::to_string),
        role,
        label: String::new(),
        seat: seat.to_string(),
        tier: String::new(),
        dropped: false,
        by_governor: false,
        shared: false,
        counted_at: None,
        held_later: false,
        through: None,
        opened: 0,
        why: None,
        fig: Fig::default(),
    };
    for GovSeat { seat, group: g, through, seconds, spans } in governors(store, slug, groups.len()) {
        let mut e = entry(g, None, "governor", &seat);
        e.through = through;
        e.opened = spans.first().map_or(0, |s| s.0);
        let opened = e.opened;
        let r = counted.read_for(&sessions, &mut e, opened);
        e.fig = fig_of(r, None, Some(seconds));
        out.push(e);
    }
    for (i, g) in groups.iter().enumerate() {
        for c in &g.checks {
            let Some(pane) = c.pane.as_deref() else { continue };
            let mut e = entry(i + 1, None, "barrier", pane);
            e.tier = c.on.clone().unwrap_or_default();
            let opened = util::epoch_of(&c.at);
            e.opened = opened;
            if let Some(r) = counted.read_for(&sessions, &mut e, opened) {
                e.fig = of_reading(&r, 0, check_seconds(&r, opened));
                e.fig.tools = check_tools(&r);
            }
            out.push(e);
        }
    }
    let tasks: Vec<(usize, crate::model::Task)> = groups
        .iter()
        .enumerate()
        .flat_map(|(i, g)| g.members.iter().filter_map(|m| crate::timeline::read_row(store, m).ok()).map(move |t| (i + 1, t)))
        .collect();
    for (gi, t) in &tasks {
        for p in crate::verification::passes(t) {
            let Some(pane) = p.pane.as_deref() else { continue };
            let seconds = sessions.pass_seconds(&p);
            let mut e = entry(*gi, Some(&t.id), "verifier", pane);
            e.tier = p.spent.as_ref().map_or_else(|| p.on.clone().unwrap_or_default(), |s| s.ran.clone());
            let opened = util::epoch_of(&p.at);
            e.opened = opened;
            if sessions.governed(pane, opened) == Some(slug) {
                e.by_governor = true;
            } else {
                let r = counted.read_for(&sessions, &mut e, opened);
                if !e.shared {
                    let clause = p.spent.as_ref().map(|s| (s.ran.as_str(), &s.spend, s.turns));
                    e.fig = fig_of(r, clause, seconds);
                }
            }
            out.push(e);
        }
    }
    let mut attempts = Vec::new();
    for (gi, t) in &tasks {
        let mut claims = 0;
        for a in attempts_of(t).into_iter().filter(|a| !a.never_took()) {
            let role = match &a.leg {
                Some(_) => "leg",
                None => {
                    claims += 1;
                    if claims == 1 { "worker" } else { "rework" }
                }
            };
            let mut e = entry(*gi, Some(&t.id), role, &a.pane);
            e.label = a.leg.clone().unwrap_or_default();
            e.tier = Row(a.clone()).tier();
            e.dropped = a.outcome.as_str() == "dropped";
            e.opened = util::epoch_of(&a.at);
            attempts.push((e, a));
        }
    }
    // Read in claim order, kept in listed order: a session belongs to the first
    // claim in it, and a row listed ahead of that one must not read it first
    // (`wsp-1143`).
    let mut by_claim: Vec<usize> = (0..attempts.len()).collect();
    by_claim.sort_by_key(|&i| attempts[i].0.opened);
    for i in by_claim {
        let (e, a) = &mut attempts[i];
        if a.pane.is_empty() {
            e.fig = of_clause(&a.ran, &a.spend, a.turns, Some(a.seconds()));
        } else {
            let opened = e.opened;
            let r = counted.read_for(&sessions, e, opened);
            if !e.shared {
                e.fig = fig_of(r, Some((&a.ran, &a.spend, a.turns)), Some(a.seconds()));
            }
        }
    }
    out.extend(attempts.into_iter().map(|(e, _)| e));
    let held: Vec<(String, i64)> = out.iter().filter(|e| e.shared).filter_map(|e| Some((e.seat.clone(), e.counted_at?))).collect();
    for e in out.iter_mut().filter(|e| !e.shared) {
        let attempt = matches!(e.role, "worker" | "rework" | "leg");
        e.held_later = held.iter().any(|(seat, from)| *seat == e.seat && *from == e.opened)
            || (attempt && counted.end_of(&e.seat, e.opened).is_some_and(|to| sessions.claimed_within(&e.seat, e.opened, to)));
    }
    for e in out.iter_mut().filter(|e| !e.fig.measured && !e.shared && !e.by_governor) {
        e.why = Some(sessions.unread_why(&e.seat, e.opened));
    }
    out.sort_by_key(|e| e.group);
    Some(out)
}

#[derive(Default)]
struct Sum {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    usd: u64,
    turns: usize,
    seconds: i64,
    seats: usize,
    unmeasured: usize,
    /// Measured seats with tokens and no price: their cost is not in `usd`.
    unpriced: usize,
    /// Seats whose seated seconds were not read: `seconds` is a floor then.
    seconds_unread: usize,
    inexact: usize,
}

impl Sum {
    fn of<'a>(es: impl Iterator<Item = &'a Entry>) -> Sum {
        let mut s = Sum::default();
        for e in es.filter(|e| !e.shared && !e.by_governor) {
            s.seats += 1;
            s.turns += e.fig.turns;
            s.seconds += e.fig.seconds.unwrap_or(0);
            s.seconds_unread += usize::from(e.fig.seconds.is_none());
            if !e.fig.measured {
                s.unmeasured += 1;
                continue;
            }
            if !e.fig.exact {
                s.inexact += 1;
            }
            s.input += e.fig.input.unwrap_or(0);
            s.output += e.fig.output.unwrap_or(0);
            s.cache_read += e.fig.cache_read.unwrap_or(0);
            s.cache_write += e.fig.cache_write.unwrap_or(0);
            s.usd += e.fig.usd.unwrap_or(0);
            s.unpriced += usize::from(e.fig.usd.is_none());
        }
        s
    }
    /// Why `usd` is not the whole cost; `None` where every seat's was read.
    fn why(&self) -> Option<String> {
        let mut why = Vec::new();
        if self.unmeasured > 0 {
            why.push(format!("{} of {} seats unmeasured", self.unmeasured, self.seats));
        }
        if self.unpriced > 0 {
            why.push(format!("{} of {} seats with no price", self.unpriced, self.seats));
        }
        (!why.is_empty()).then(|| why.join(", "))
    }
    /// A member's row cost: the whole of it, or none.
    fn row_json(&self) -> Value {
        let mut v = self.json();
        if self.why().is_some() {
            v["usd_micros"] = Value::Null;
        }
        v
    }
    /// A group's or the list's total: a floor where a seat's cost is missing,
    /// and null where none was read at all.
    fn json(&self) -> Value {
        let why = self.why();
        let usd = (why.is_none() || self.unmeasured + self.unpriced < self.seats).then_some(self.usd);
        json!({
            "input_tokens": self.input, "output_tokens": self.output,
            "cache_tokens": self.cache_read, "cache_write_tokens": self.cache_write,
            "usd_micros": usd, "floor": why.is_some(), "why": why, "turns": self.turns, "seconds": self.seconds,
            "seats": self.seats, "unmeasured": self.unmeasured, "seconds_unread": self.seconds_unread, "inexact": self.inexact,
        })
    }
}

fn entry_json(e: &Entry) -> Value {
    let f = &e.fig;
    let mut v = json!({
        "role": e.role, "member": e.member, "leg": (!e.label.is_empty()).then(|| e.label.clone()),
        "seat": e.seat, "tier": e.tier, "dropped": e.dropped, "by_governor": e.by_governor,
        "shared": e.shared, "held_later": e.held_later, "through": e.through,
        "measured": f.measured, "why": e.why, "exact": f.exact,
        "input_tokens": f.input, "output_tokens": f.output,
        "cache_tokens": f.cache_read, "cache_write_tokens": f.cache_write,
        "usd_micros": f.usd, "turns": if f.measured || f.turns > 0 { json!(f.turns) } else { Value::Null }, "seconds": f.seconds,
    });
    // A barrier check seat's tool time is its own (`wsp-1164`): no row's
    // figures hold it. 0 is a check that ran no tool; null, one whose
    // transcript was not read.
    if e.role == "barrier" {
        v["tool_seconds"] = json!(f.tools.as_ref().map(|t| t.seconds));
        v["tool_seconds_by_kind"] = json!(f.tools.as_ref().map(|t| &t.by_kind));
    }
    v
}

pub fn cost_json(slug: &str, es: &[Entry], groups: usize) -> Value {
    json!({
        "list": slug,
        "groups": (1..=groups).map(|g| {
            let of: Vec<&Entry> = es.iter().filter(|e| e.group == g).collect();
            json!({
                "group": g,
                "members": member_ids(&of).iter().map(|m| json!({
                    "task": m,
                    "seats": of.iter().filter(|e| e.member.as_deref() == Some(m)).map(|e| entry_json(e)).collect::<Vec<_>>(),
                    "total": Sum::of(of.iter().copied().filter(|e| e.member.as_deref() == Some(m))).row_json(),
                })).collect::<Vec<_>>(),
                "barrier": of.iter().filter(|e| e.role == "barrier").map(|e| entry_json(e)).collect::<Vec<_>>(),
                "governor": of.iter().filter(|e| e.role == "governor").map(|e| entry_json(e)).collect::<Vec<_>>(),
                "total": Sum::of(of.iter().copied()).json(),
            })
        }).collect::<Vec<_>>(),
        "total": Sum::of(es.iter()).json(),
    })
}

fn member_ids(of: &[&Entry]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for m in of.iter().filter_map(|e| e.member.clone()) {
        if !ids.contains(&m) {
            ids.push(m);
        }
    }
    ids
}

fn tok(n: Option<u64>) -> String {
    n.map_or(String::new(), |n| util::count_human(n))
}

fn line(p: &Paint, what: &str, tier: &str, f: &Fig, note: &str) -> String {
    let usd = f.usd.map(util::money_human).unwrap_or_default();
    let body = if f.measured {
        format!(
            "{}  {}  {}  {}  {}  {}  {}",
            util::pad(&tok(f.input), 6), util::pad(&tok(f.output), 6), util::pad(&tok(f.cache_read), 6),
            util::pad(&tok(f.cache_write), 6), util::pad(&f.turns.to_string(), 5), util::pad(&usd, 8),
            util::pad(&f.seconds.map_or("—".to_string(), util::duration_human), 6)
        )
    } else {
        util::pad("unmeasured", 6 + 2 + 6 + 2 + 6 + 2 + 6 + 2 + 5 + 2 + 8 + 2 + 6)
    };
    format!("  {}  {}  {}  {}", util::pad(what, 28), util::pad(tier, 16), body, p.dim(note))
}

/// The total's line; where a seat's cost is missing the figure is marked `≥`,
/// or left out where none was read, and the note says why.
fn sum_line(p: &Paint, what: &str, s: &Sum) -> String {
    let mut note = format!("{} seats", s.seats);
    if s.unmeasured > 0 {
        note.push_str(&format!(" · {} unmeasured", s.unmeasured));
    }
    if s.inexact > 0 {
        note.push_str(&format!(" · {} rounded", s.inexact));
    }
    let f = Fig {
        input: Some(s.input), output: Some(s.output), cache_read: Some(s.cache_read), cache_write: Some(s.cache_write),
        usd: Some(s.usd), turns: s.turns, seconds: Some(s.seconds), tools: None, exact: true, measured: true,
    };
    let mut l = line(p, what, "", &f, "");
    if let Some(why) = s.why() {
        let read = util::money_human(s.usd);
        let floor = if s.unmeasured + s.unpriced < s.seats { format!("≥{read}") } else { "—".to_string() };
        l = l.replacen(&util::pad(&read, 8), &util::pad(&floor, 8), 1);
        note.push_str(&format!(" · cost is a floor: {why}"));
    }
    p.bold(&l) + &format!("  {}", p.dim(&note))
}

fn render(slug: &str, es: &[Entry], groups: usize) -> String {
    let p = Paint::new();
    let mut out = vec![
        p.bold(&format!("{slug} cost")),
        p.dim(&format!(
            "  {}  {}  {}  {}  {}  {}  {}  {}  {}",
            util::pad("seat", 28), util::pad("tier", 16), util::pad("in", 6), util::pad("out", 6),
            util::pad("cache", 6), util::pad("write", 6), util::pad("turns", 5), util::pad("cost", 8), "clock"
        )),
    ];
    for g in 1..=groups {
        let of: Vec<&Entry> = es.iter().filter(|e| e.group == g).collect();
        if of.is_empty() {
            continue;
        }
        out.push(String::new());
        out.push(p.bold(&format!("group {g}")));
        // The entry a shared one's session is counted at, by its row and role.
        let counted_at = |e: &Entry| -> String {
            let at = es.iter().find(|c| !c.shared && !c.by_governor && c.seat == e.seat && Some(c.opened) == e.counted_at);
            at.map_or("elsewhere".to_string(), |c| {
                let of = c.member.clone().unwrap_or_else(|| format!("group {}", c.group));
                let leg = if c.label.is_empty() { String::new() } else { format!(" {}", c.label) };
                format!("at {of} {}{leg}", c.role)
            })
        };
        let note = |e: &Entry| -> String {
            let mut n = Vec::new();
            if e.dropped { n.push("dropped".to_string()); }
            if e.by_governor { n.push("by the governor".to_string()); }
            if e.shared { n.push(format!("{} counted {}", e.seat, counted_at(e))); }
            if let Some(t) = e.through { n.push(format!("through group {t}")); }
            if !e.fig.measured && !e.by_governor && !e.shared { n.push(e.why.map_or("no reading".to_string(), |w| format!("no reading: {w}"))); }
            if e.fig.measured && !e.fig.exact { n.push("rounded".to_string()); }
            n.join(" · ")
        };
        let blank = Fig::default();
        for m in member_ids(&of) {
            out.push(format!("  {}", p.bold(&m)));
            for e in of.iter().filter(|e| e.member.as_deref() == Some(&m)) {
                let name = if e.label.is_empty() { e.role.to_string() } else { format!("{} {}", e.role, e.label) };
                let f = if e.shared || e.by_governor { &blank } else { &e.fig };
                let mut l = line(&p, &format!("  {name} {}", e.seat), &e.tier, f, &note(e));
                if e.shared || e.by_governor {
                    l = format!("  {}  {}  {}", util::pad(&format!("  {name} {}", e.seat), 28), util::pad(&e.tier, 16), p.dim(&note(e)));
                }
                out.push(l);
            }
        }
        for e in of.iter().filter(|e| matches!(e.role, "barrier" | "governor")) {
            let f = if e.shared { &blank } else { &e.fig };
            out.push(line(&p, &format!("{} {}", e.role, e.seat), &e.tier, f, &note(e)));
        }
        out.push(sum_line(&p, &format!("group {g} total"), &Sum::of(of.iter().copied())));
    }
    out.push(String::new());
    out.push(sum_line(&p, "list total", &Sum::of(es.iter())));
    out.push(p.dim("  tokens are kept apart; an unmeasured seat (ended before the ledger, or never read) is not zero. A governor counts whole toward the group it was seated at."));
    out.join("\n")
}

pub fn cost(store: &Store, args: &Args, slug: &str) -> i32 {
    let Some(es) = entries(store, slug) else {
        eprintln!("wsp: no worklist {slug}");
        return 2;
    };
    let groups = store.worklist(slug).map_or(0, |w| w.groups().len());
    if args.json() {
        println!("{}", cost_json(slug, &es, groups));
    } else if es.is_empty() {
        println!("nothing recorded to cost on {slug} yet");
    } else {
        println!("{}", render(slug, &es, groups));
    }
    0
}

/// The sessions the tasks' verifier passes list, by pane: what a claim in the
/// same session must not list again (`wsp-1153`).
pub fn verifier_sessions(store: &Store, tasks: &[crate::model::Task]) -> Vec<(String, Value)> {
    let (passes, read) = read_passes(&Sessions::of(store), tasks);
    passes.iter().zip(read).filter_map(|((_, p), r)| Some((p.pane.clone()?, r.ok()??))).collect()
}

type Passes<'a> = Vec<(&'a crate::model::Task, crate::verification::Pass)>;

fn read_passes<'a>(sessions: &Sessions, tasks: &'a [crate::model::Task]) -> (Passes<'a>, Vec<Result<Option<Value>, i64>>) {
    let passes: Passes = tasks.iter().flat_map(|t| crate::verification::passes(t).into_iter().map(move |p| (t, p))).filter(|(_, p)| p.pane.is_some()).collect();
    // Read in opening order, kept in listed order, as claims are (`wsp-1143`).
    let mut by_opening: Vec<usize> = (0..passes.len()).collect();
    by_opening.sort_by_key(|&i| util::epoch_of(&passes[i].1.at));
    let mut counted = Counted::default();
    let mut read: Vec<Result<Option<Value>, i64>> = vec![Ok(None); passes.len()];
    for i in by_opening {
        let p = &passes[i].1;
        read[i] = counted.read(sessions, p.pane.as_deref().unwrap_or_default(), util::epoch_of(&p.at));
    }
    (passes, read)
}

/// The tasks' verifier passes as `attempts --json` rows, `role: "verifier"`. A
/// session is listed once among them, at the first pass in it to open; the
/// others are `shared` and list none of it (`wsp-1150`).
pub fn verifier_rows(store: &Store, tasks: &[crate::model::Task]) -> Vec<Value> {
    let sessions = Sessions::of(store);
    let (passes, read) = read_passes(&sessions, tasks);
    passes
        .into_iter()
        .zip(read)
        .map(|((t, p), read)| {
            let seconds = sessions.pass_seconds(&p);
            let clause = p.spent.as_ref().map(|s| (s.ran.as_str(), &s.spend, s.turns));
            let shared = read.is_err();
            let f = read.map_or_else(|_| Fig::default(), |r| fig_of(r, clause, seconds));
            json!({
                "task": t.id, "role": "verifier", "leg": null, "at": p.at, "pane": p.pane,
                "ran_at": p.spent.as_ref().map(|s| s.ran.clone()).unwrap_or_default(),
                "turns": f.turns, "cache_tokens": f.cache_read, "input_tokens": f.input,
                "output_tokens": f.output, "cache_write_tokens": f.cache_write,
                "usd_micros": f.usd, "exact": f.exact, "seconds": seconds, "shared": shared,
                "outcome": p.state.as_str(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Group, Status, Task, Worklist, WorklistStatus};
    use serde_json::json;

    fn seat(state: &std::path::Path, id: &str, turns: u64, output: u64) {
        let d = state.join("compound-seats").join(id);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("burn.json"), json!({ "turns": turns, "input": 10, "output": output, "cache_read": 5, "cache_write": 2, "cost": output * 100 }).to_string()).unwrap();
    }

    fn event(store: &Store, kind: &str, data: Value) {
        store.log_event(kind, data);
    }

    fn fixture(tag: &str) -> (util::Isolated, Store) {
        let env = util::isolated(tag);
        let store = Store::at(env.home(), env.state());
        store.ensure_dirs().unwrap();
        for id in ["m-1", "m-2"] {
            let mut t = Task::new(id, id);
            t.status_raw = Status::Review.as_str().into();
            store.save_task(&t).unwrap();
        }
        let mut w = Worklist::new("run", "run");
        w.set_status(WorklistStatus::Running);
        w.set_groups(&[
            Group { members: vec!["m-1".into()], ..Group::default() },
            Group { members: vec!["m-2".into()], ..Group::default() },
        ]);
        store.save_worklist(&w).unwrap();
        (env, store)
    }

    /// A log of the given `(pane, ended)` claims, in order.
    fn claims(store: &Store, id: &str, log: &[(&str, bool)]) {
        let mut t = store.find_task(id).unwrap();
        let mut body = String::from("## Log\n");
        for (i, (pane, ended)) in log.iter().enumerate() {
            body.push_str(&format!("- 2026-10-18T0{}:00:00Z claimed by pane {pane}\n", i + 1));
            if *ended {
                body.push_str(&format!("- 2026-10-18T0{}:30:00Z released after 30m · ran opus-5-5/high · 3 turns · 1M cache 1k in 1k out\n", i + 1));
            }
        }
        t.body = body;
        store.save_task(&t).unwrap();
    }

    fn verifier(store: &Store, id: &str, pane: &str) {
        verifier_at(store, id, &util::now_iso(), pane);
    }

    fn verifier_at(store: &Store, id: &str, at: &str, pane: &str) {
        let mut t = store.find_task(id).unwrap();
        let mut p = crate::verification::Pass::opened(None, None);
        p.at = at.into();
        p.pane = Some(pane.into());
        let mut all = crate::verification::passes(&t);
        all.push(p);
        crate::verification::write(&mut t, &all);
        store.save_task(&t).unwrap();
    }

    fn go(store: &Store, passed: u64) {
        event(store, "worklist-go", json!({ "id": "run", "passed": passed }));
    }

    fn set(store: &Store, ws: &str) {
        event(store, "governor-set", json!({ "project": "run", "workspace": ws }));
    }

    fn seen(es: &[Entry], role: &str) -> Vec<(String, usize)> {
        es.iter().filter(|e| e.role == role).map(|e| (e.seat.clone(), e.group)).collect()
    }

    #[test]
    fn governors_land_in_the_group_the_run_stood_at_and_a_reset_counts_once() {
        let (env, store) = fixture("cost-gov");
        let st = env.state();
        set(&store, "cpd-1");
        set(&store, "cpd-1");
        go(&store, 1);
        set(&store, "cpd-2");
        set(&store, "cpd-1");
        event(&store, "governor-set", json!({ "project": "other", "workspace": "cpd-9" }));
        seat(&st, "cpd-1", 3, 100);
        seat(&st, "cpd-2", 4, 200);
        let es = entries(&store, "run").unwrap();
        assert_eq!(seen(&es, "governor"), vec![("cpd-1".into(), 1), ("cpd-2".into(), 2)]);
        let total = Sum::of(es.iter());
        assert_eq!((total.usd, total.output), (30_000, 300), "each seat's reading, once");
        assert!(es.iter().all(|e| e.through.is_none()), "a plain rotation sits through no later pass");
    }

    #[test]
    fn a_seat_that_sat_through_a_second_pass_stays_whole_and_says_through() {
        let (_env, store) = fixture("cost-through");
        set(&store, "cpd-1");
        go(&store, 1);
        go(&store, 2);
        let es = entries(&store, "run").unwrap();
        assert_eq!(es[0].group, 1);
        assert_eq!(es[0].through, Some(2), "the last group passed while it sat");
    }

    #[test]
    fn a_pass_by_the_governors_pane_is_not_counted_twice() {
        let (env, store) = fixture("cost-twice");
        seat(&env.state(), "cpd-1", 3, 100);
        seat(&env.state(), "cpd-2", 3, 200);
        set(&store, "cpd-1");
        verifier(&store, "m-1", "cpd-1");
        verifier(&store, "m-2", "cpd-2");
        let es = entries(&store, "run").unwrap();
        let v: Vec<&Entry> = es.iter().filter(|e| e.role == "verifier").collect();
        assert_eq!((v[0].by_governor, v[1].by_governor), (true, false), "{v:?}");
        assert_eq!((v[1].group, v[1].member.as_deref()), (2, Some("m-2")), "a verifier lands on its member's group");
        assert_eq!(Sum::of(es.iter()).usd, 10_000 + 20_000, "the governor once, the other verifier once");
    }

    #[test]
    fn a_member_attempt_is_counted_and_a_dropped_one_is_marked() {
        let (env, store) = fixture("cost-member");
        seat(&env.state(), "cpd-5", 2, 50);
        seat(&env.state(), "cpd-6", 2, 70);
        claims(&store, "m-1", &[("cpd-5", true), ("cpd-6", false)]);
        let es = entries(&store, "run").unwrap();
        let readings: u64 = ["cpd-5", "cpd-6"].iter().map(|s| crate::cmd_burn::reading(s).unwrap()["cost"].as_u64().unwrap()).sum();
        assert_eq!(Sum::of(es.iter()).usd, readings, "the list total is the sum of reading over its seats");
        assert_eq!(es.iter().map(|e| (e.role, e.dropped)).collect::<Vec<_>>(), vec![("worker", true), ("rework", false)]);
    }

    /// compounding-222: a leg start that never took has no transcript, and is not
    /// a seat with a transcript missing: it is not counted as unmeasured, a seat,
    /// or seconds.
    #[test]
    fn a_leg_start_that_never_took_is_not_an_unmeasured_seat() {
        let (env, store) = fixture("cost-ghost");
        seat(&env.state(), "cpd-2", 2, 50);
        let mut t = store.find_task("m-1").unwrap();
        t.body = "## Log\n\
- 2026-10-18T09:00:00Z leg plan started by pane cpd-1 · spawned at sonnet/high\n\
- 2026-10-18T09:00:50Z wsp could not spawn leg plan (try 1 of 3): never became ready\n\
- 2026-10-18T09:05:00Z leg plan started by pane cpd-2 · spawned at sonnet/high\n\
- 2026-10-18T09:20:00Z leg plan ended after 15m · ran sonnet-5-5/high · 9 turns · 1M cache 1k in 1k out\n"
            .into();
        store.save_task(&t).unwrap();
        let es = entries(&store, "run").unwrap();
        let legs: Vec<&Entry> = es.iter().filter(|e| e.role == "leg").collect();
        assert_eq!(legs.len(), 1, "{legs:?}");
        let sum = Sum::of(es.iter());
        assert_eq!((sum.seats, sum.unmeasured, sum.seconds), (1, 0, 15 * 60), "{es:?}");
    }

    /// A seat's line as `stop()` banks it, its directory already gone.
    fn banked(state: &std::path::Path, id: &str, output: u64) {
        use std::io::Write;
        let line = json!({ "seat": id, "ended": "2026-10-18T03:00:00Z", "session_id": id, "turns": 3, "input": 10, "output": output, "cache_read": 5, "cache_write": 2, "cost": output * 100 });
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(state.join(crate::place_super::SPENT_FILE)).unwrap();
        writeln!(f, "{line}").unwrap();
    }

    #[test]
    fn a_verifier_a_rework_and_a_worker_seat_with_a_banked_line_are_measured() {
        let (env, store) = fixture("cost-banked");
        for (seat, output) in [("cpd-751", 10), ("cpd-760", 20), ("cpd-758", 30)] {
            banked(&env.state(), seat, output);
        }
        claims(&store, "m-1", &[("cpd-751", true), ("cpd-760", true)]);
        verifier_at(&store, "m-1", "2026-10-18T02:40:00Z", "cpd-758");
        let j = cost_json("run", &entries(&store, "run").unwrap(), 2);
        let m = &j["groups"][0]["members"][0];
        let got: Vec<_> = m["seats"].as_array().unwrap().iter().map(|s| (s["role"].as_str().unwrap(), s["measured"] == true, s["input_tokens"].as_u64(), s["output_tokens"].as_u64(), s["usd_micros"].as_u64())).collect();
        assert_eq!(got, vec![
            ("verifier", true, Some(10), Some(30), Some(3_000)),
            ("worker", true, Some(10), Some(10), Some(1_000)),
            ("rework", true, Some(10), Some(20), Some(2_000)),
        ]);
        assert_eq!((m["total"]["usd_micros"].as_u64(), m["total"]["floor"].as_bool()), (Some(6_000), Some(false)), "{m}");
        assert!(m["total"]["why"].is_null());
    }

    #[test]
    fn a_row_with_an_unmeasured_seat_has_no_cost_and_the_totals_are_floors() {
        let (env, store) = fixture("cost-floor");
        banked(&env.state(), "cpd-1", 40);
        claims(&store, "m-1", &[("cpd-1", true)]);
        verifier(&store, "m-1", "cpd-2");
        verifier(&store, "m-2", "cpd-3");
        let es = entries(&store, "run").unwrap();
        let j = cost_json("run", &es, 2);
        let row = &j["groups"][0]["members"][0]["total"];
        assert_eq!((&row["usd_micros"], row["why"].as_str()), (&Value::Null, Some("1 of 2 seats unmeasured")), "{row}");
        let none = &j["groups"][1]["members"][0]["total"];
        assert!(none["usd_micros"].is_null() && j["groups"][1]["total"]["usd_micros"].is_null(), "nothing read is not 0: {j}");
        let t = &j["total"];
        assert_eq!((t["usd_micros"].as_u64(), t["floor"].as_bool(), t["why"].as_str()), (Some(4_000), Some(true), Some("2 of 3 seats unmeasured")), "{t}");
        let table = render("run", &es, 2);
        assert!(table.contains("≥$") && table.contains("cost is a floor: 2 of 3 seats unmeasured"), "{table}");
    }

    #[test]
    fn a_measured_seat_with_no_price_leaves_its_row_without_a_cost() {
        let mut e = Sum { seats: 1, unpriced: 1, ..Sum::default() };
        assert_eq!(e.row_json()["usd_micros"], Value::Null);
        assert_eq!(e.json()["why"], "1 of 1 seats with no price");
        e.seats = 2;
        e.usd = 7;
        assert_eq!((e.row_json()["usd_micros"].clone(), e.json()["usd_micros"].clone()), (Value::Null, json!(7)));
    }

    #[test]
    fn a_barrier_check_lands_on_its_group_and_an_unread_seat_is_unmeasured() {
        let (env, store) = fixture("cost-barrier");
        seat(&env.state(), "cpd-7", 2, 40);
        let mut w = store.worklist("run").unwrap();
        let mut gs = w.groups();
        let mut c = crate::barrier::Check::opened(None, None);
        c.pane = Some("cpd-7".into());
        gs[1].checks.push(c);
        let mut c = crate::barrier::Check::opened(None, None);
        c.pane = Some("cpd-8".into());
        gs[0].checks.push(c);
        w.set_groups(&gs);
        store.save_worklist(&w).unwrap();
        let es = entries(&store, "run").unwrap();
        assert_eq!(seen(&es, "barrier"), vec![("cpd-8".into(), 1), ("cpd-7".into(), 2)]);
        let sum = Sum::of(es.iter());
        assert_eq!((sum.usd, sum.unmeasured), (4_000, 1));
        let j = cost_json("run", &es, 2);
        assert_eq!(j["groups"][1]["barrier"][0]["measured"], true);
        assert_eq!(j["groups"][0]["barrier"][0]["measured"], false);
    }

    /// A check entry on group 1 for each `(opened, pane)`.
    fn checked(store: &Store, entries: &[(&str, &str)]) {
        let mut w = store.worklist("run").unwrap();
        let mut gs = w.groups();
        for (at, pane) in entries {
            let mut c = crate::barrier::Check::opened(None, None);
            c.at = at.to_string();
            c.pane = Some(pane.to_string());
            gs[0].checks.push(c);
        }
        w.set_groups(&gs);
        store.save_worklist(&w).unwrap();
    }

    /// A ledger line as the manager's seats bank it: no session id, no transcript.
    fn spent(seat: &str, ended: &str, turns: u64, cost: u64) -> String {
        json!({ "seat": seat, "ended": ended, "session_id": "", "transcript": "", "turns": turns, "input": 1, "output": 2, "cache_read": 3, "cache_write": 4, "cost": cost }).to_string()
    }

    fn ledger(state: &std::path::Path, lines: &[String]) {
        std::fs::write(state.join(crate::place_super::SPENT_FILE), lines.join("\n") + "\n").unwrap();
    }

    /// `(seat, turns, seconds, usd)` of group 1's barrier entries.
    fn barrier(store: &Store) -> Vec<(String, Option<u64>, Option<i64>, Option<u64>)> {
        let j = cost_json("run", &entries(store, "run").unwrap(), 2);
        j["groups"][0]["barrier"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["seat"].as_str().unwrap().to_string(), e["turns"].as_u64(), e["seconds"].as_i64(), e["usd_micros"].as_u64()))
            .collect()
    }

    /// `wsp-847`, trunk-green's barrier 1: four check seats on pane ids that
    /// wsp-075's seats had on 11-17, three killed by those seats' stale endings.
    #[test]
    fn each_check_entry_reads_the_session_that_ran_from_its_opening() {
        let (env, store) = fixture("cost-reused");
        let st = env.state();
        checked(&store, &[
            ("2026-11-23T08:01:25Z", "cpd-388"),
            ("2026-11-23T08:03:12Z", "cpd-390"),
            ("2026-11-23T08:06:19Z", "cpd-393"),
            ("2026-11-23T08:07:21Z", "cpd-394"),
        ]);
        std::fs::write(st.join("cycle.log"), "\
2026-11-23T08:01:25Z spawn trunk-green --agent --check 1 --kind claude --model opus --effort high
2026-11-23T08:03:12Z ended cpd-388, which ran leg serve of wsp-075
2026-11-23T08:03:33Z sweep: forgot 2 gone seat(s) with nothing to say: cpd-388 cpd-389
2026-11-23T08:04:26Z spawn trunk-green --agent --check 1 --kind claude --model opus --effort high
2026-11-23T08:06:17Z ended cpd-390, which ran leg finish of wsp-075
2026-11-23T08:06:19Z spawn trunk-green --agent --check 1 --kind claude --model opus --effort high
2026-11-23T08:06:40Z sweep: forgot 2 gone seat(s) with nothing to say: cpd-390 cpd-391
2026-11-23T08:07:21Z ended cpd-393, which verified wsp-075 (holds), on a later try
2026-11-23T08:07:21Z spawn trunk-green --agent --check 1 --kind claude --model opus --effort high
2026-11-23T08:07:42Z sweep: forgot 1 gone seat(s) with nothing to say: cpd-393
2026-11-23T08:13:17Z trunk-green: the check in cpd-394 settled its barrier and its turn is over — ending it
2026-11-23T08:13:29Z sweep: forgot 1 gone seat(s) with nothing to say: cpd-394
").unwrap();
        let earlier = [
            spent("cpd-390", "2026-11-17T22:52:10Z", 19, 226_596),
            spent("cpd-388", "2026-11-17T22:58:22Z", 39, 665_767),
            spent("cpd-393", "2026-11-17T23:07:14Z", 7, 312_401),
            spent("cpd-394", "2026-11-17T23:07:14Z", 20, 431_346),
        ];
        let later = [
            spent("cpd-390", "2026-11-23T08:06:17Z", 1, 375_888),
            spent("cpd-393", "2026-11-23T08:07:21Z", 1, 263_584),
            spent("cpd-394", "2026-11-23T08:13:17Z", 1, 587_521),
        ];
        let mut lines = earlier.to_vec();
        lines.push(spent("cpd-388", "2026-11-23T08:03:12Z", 2, 461_679));
        lines.extend(later.clone());
        ledger(&st, &lines);
        let others = [
            ("cpd-390".to_string(), Some(1), Some(185), Some(375_888)),
            ("cpd-393".to_string(), Some(1), Some(62), Some(263_584)),
            ("cpd-394".to_string(), Some(1), Some(356), Some(587_521)),
        ];
        let got = barrier(&store);
        assert_eq!(got[0], ("cpd-388".to_string(), Some(2), Some(107), Some(461_679)));
        assert_eq!(got[1..], others);

        // As the real ledger has it: two writers garbled cpd-388's 11-23 line,
        // so its seat stays and is unmeasured, never the 11-17 reading.
        let mut lines = earlier.to_vec();
        lines.push(r#"{{""seatseat""::""cpd-388cpd-388"",,""turnsturns""::22}}"#.to_string());
        lines.extend(later);
        ledger(&st, &lines);
        let got = barrier(&store);
        assert_eq!(got[0], ("cpd-388".to_string(), None, None, None));
        assert_eq!(got[1..], others);
    }

    #[test]
    fn a_pane_id_reused_days_later_leaves_the_check_its_own_session() {
        let (env, store) = fixture("cost-later");
        let st = env.state();
        checked(&store, &[("2026-11-17T19:45:22Z", "cpd-7")]);
        claims_at(&store, "m-1", "2026-11-23T07:10:00Z", "cpd-7");
        let own = spent("cpd-7", "2026-11-17T19:48:20Z", 12, 100);
        let rows = spent("cpd-7", "2026-11-23T07:25:04Z", 4, 900);
        ledger(&st, &[own, rows.clone()]);
        assert_eq!(barrier(&store), [("cpd-7".to_string(), Some(12), Some(178), Some(100))]);
        // Its own line lost: neither the row seat's line nor its live record.
        ledger(&st, &[rows]);
        seat(&st, "cpd-7", 30, 5);
        assert_eq!(barrier(&store), [("cpd-7".to_string(), None, None, None)]);
    }

    fn claims_at(store: &Store, id: &str, at: &str, pane: &str) {
        let mut t = store.find_task(id).unwrap();
        t.body = format!("## Log\n- {at} claimed by pane {pane}\n");
        store.save_task(&t).unwrap();
    }

    /// `(seat, shared, by_governor, measured, usd)` of every entry of `role`.
    fn read_as(es: &[Entry], role: &str) -> Vec<(String, bool, bool, bool, Option<u64>)> {
        es.iter().filter(|e| e.role == role).map(|e| (e.seat.clone(), e.shared, e.by_governor, e.fig.measured, e.fig.usd)).collect()
    }

    fn own(seat: &str, usd: u64) -> (String, bool, bool, bool, Option<u64>) {
        (seat.to_string(), false, false, true, Some(usd))
    }

    fn unread(seat: &str) -> (String, bool, bool, bool, Option<u64>) {
        (seat.to_string(), false, false, false, None)
    }

    /// `wsp-940`: a member's seat, then another row's verifier on its id.
    #[test]
    fn a_member_and_a_later_verifier_on_one_pane_id_each_read_their_own_session() {
        let (env, store) = fixture("cost-two-roles");
        claims_at(&store, "m-1", "2026-11-17T10:00:00Z", "cpd-7");
        verifier_at(&store, "m-2", "2026-11-23T10:00:00Z", "cpd-7");
        ledger(&env.state(), &[spent("cpd-7", "2026-11-17T10:30:00Z", 5, 100), spent("cpd-7", "2026-11-23T10:30:00Z", 6, 900)]);
        let es = entries(&store, "run").unwrap();
        assert_eq!(read_as(&es, "worker"), [own("cpd-7", 100)]);
        assert_eq!(read_as(&es, "verifier"), [own("cpd-7", 900)]);
        assert_eq!(Sum::of(es.iter()).usd, 1_000);
        let rows = verifier_rows(&store, &[store.find_task("m-2").unwrap()]);
        assert_eq!(rows[0]["usd_micros"], 900);
    }

    /// Its own line lost: neither the later seat's line nor its live record.
    #[test]
    fn an_entry_on_a_reused_id_with_no_session_of_its_own_is_unmeasured() {
        let (env, store) = fixture("cost-lost");
        let st = env.state();
        claims_at(&store, "m-1", "2026-11-17T10:00:00Z", "cpd-7");
        verifier_at(&store, "m-1", "2026-11-17T11:00:00Z", "cpd-8");
        claims_at(&store, "m-2", "2026-11-23T10:00:00Z", "cpd-7");
        verifier_at(&store, "m-2", "2026-11-23T11:00:00Z", "cpd-8");
        ledger(&st, &[spent("cpd-7", "2026-11-23T10:30:00Z", 6, 900), spent("cpd-8", "2026-11-23T11:30:00Z", 6, 800)]);
        seat(&st, "cpd-7", 30, 5);
        let es = entries(&store, "run").unwrap();
        assert_eq!(read_as(&es, "worker"), [unread("cpd-7"), own("cpd-7", 900)]);
        assert_eq!(read_as(&es, "verifier"), [unread("cpd-8"), own("cpd-8", 800)]);
        let rows = verifier_rows(&store, &[store.find_task("m-1").unwrap()]);
        assert_eq!(rows[0]["usd_micros"], Value::Null);
    }

    /// m-1's superseded pass on cpd-7, spawned 20:24:27, and its running one on
    /// cpd-8: the seconds each reads in the cost block and in `attempts --json`,
    /// and the group's `(seconds, seconds_unread)`.
    fn unjudged(store: &Store) -> (Vec<Option<i64>>, Vec<Option<i64>>, (Option<i64>, Option<u64>)) {
        let j = cost_json("run", &entries(store, "run").unwrap(), 2);
        let seats = j["groups"][0]["members"][0]["seats"].as_array().unwrap().iter().map(|s| s["seconds"].as_i64()).collect();
        let rows = verifier_rows(store, &[store.find_task("m-1").unwrap()]).iter().map(|r| r["seconds"].as_i64()).collect();
        let total = &j["groups"][0]["total"];
        (seats, rows, (total["seconds"].as_i64(), total["seconds_unread"].as_u64()))
    }

    #[test]
    fn a_pass_with_no_verdict_reads_to_its_seats_end_or_unread_and_never_0() {
        let (env, store) = fixture("cost-superseded");
        let st = env.state();
        verifier_at(&store, "m-1", "2026-11-27T20:24:27Z", "cpd-7");
        assert!(crate::verification::supersede(&store, "m-1", "cpd-7"));
        verifier_at(&store, "m-1", "2026-11-27T20:26:00Z", "cpd-8");
        seat(&st, "cpd-8", 2, 40);
        assert_eq!(unjudged(&store), (vec![None, None], vec![None, None], (Some(0), Some(2))), "no ending recorded");

        std::fs::write(st.join("cycle.log"), "2026-11-27T20:25:50Z ended cpd-7, which verified m-1 (superseded)\n").unwrap();
        assert_eq!(unjudged(&store), (vec![Some(83), None], vec![Some(83), None], (Some(83), Some(1))), "cycle.log's line");

        std::fs::remove_file(st.join("cycle.log")).unwrap();
        ledger(&st, &[spent("cpd-7", "2026-11-27T20:25:50Z", 5, 100)]);
        assert_eq!(unjudged(&store), (vec![Some(83), None], vec![Some(83), None], (Some(83), Some(1))), "the ledger's ended");
    }

    /// cr-sync (`compound-react-124`): both of a row's seats banked into one
    /// line at once, so neither parses; each says that is why.
    #[test]
    fn a_seat_whose_ledger_line_is_garbled_says_so() {
        let (env, store) = fixture("cost-garbled");
        claims_at(&store, "m-1", "2026-11-24T05:10:34Z", "cpd-71");
        verifier_at(&store, "m-1", "2026-11-24T05:11:09Z", "cpd-712");
        let line = r#"{{""cache_read"cache_read:"284398:,284398,""ended""ended:"":2026-11-24T05:12:07Z""2026-11-24T05:12:07Z,"",seat""seat:"":cpd-712""cpd-712,""turns""turns:1}1}"#;
        std::fs::write(env.state().join(crate::place_super::SPENT_FILE), format!("{line}\n")).unwrap();
        let es = entries(&store, "run").unwrap();
        let why = |role: &str| es.iter().find(|e| e.role == role).map(|e| entry_json(e)["why"].as_str().unwrap_or("").to_string()).unwrap();
        assert!(why("verifier").starts_with("its ledger line is unreadable"), "{}", why("verifier"));
        assert_eq!(why("worker"), "no ledger line or live record of its session", "cpd-71 is not cpd-712");
    }

    /// A governor's id and a check's id handed out again once the seat had gone.
    #[test]
    fn a_governor_and_a_second_check_on_a_reused_id_are_not_shared() {
        let (env, store) = fixture("cost-gov-reused");
        let st = env.state();
        std::fs::write(st.join("events.jsonl"), json!({ "kind": "governor-set", "ts": "2026-11-17T09:00:00Z", "data": { "project": "run", "workspace": "cpd-1" } }).to_string() + "\n").unwrap();
        verifier_at(&store, "m-1", "2026-11-23T10:00:00Z", "cpd-1");
        checked(&store, &[("2026-11-17T12:00:00Z", "cpd-2"), ("2026-11-23T12:00:00Z", "cpd-2")]);
        ledger(&st, &[
            spent("cpd-1", "2026-11-17T18:00:00Z", 9, 100),
            spent("cpd-1", "2026-11-23T10:30:00Z", 6, 200),
            spent("cpd-2", "2026-11-17T12:30:00Z", 3, 300),
            spent("cpd-2", "2026-11-23T12:30:00Z", 4, 400),
        ]);
        let es = entries(&store, "run").unwrap();
        assert_eq!(read_as(&es, "governor"), [own("cpd-1", 100)]);
        assert_eq!(read_as(&es, "verifier"), [own("cpd-1", 200)]);
        assert_eq!(read_as(&es, "barrier"), [own("cpd-2", 300), own("cpd-2", 400)]);
    }

    /// `wsp-1087`: the governor's transcript starts a second before its
    /// `governor-set`; an earlier session's line on the pane, banked late, does
    /// not.
    #[test]
    fn a_governor_whose_transcript_starts_just_before_its_seating_is_measured() {
        let (env, store) = fixture("cost-gov-lead");
        let st = env.state();
        std::fs::write(st.join("events.jsonl"), json!({ "kind": "governor-set", "ts": "2026-11-29T16:11:29Z", "data": { "project": "run", "workspace": "cpd-1" } }).to_string() + "\n").unwrap();
        let line = |name: &str, started: &str, ended: &str, cost: u64| {
            let transcript = st.join(name);
            std::fs::write(&transcript, json!({ "timestamp": started }).to_string() + "\n").unwrap();
            json!({ "seat": "cpd-1", "ended": ended, "transcript": transcript, "turns": 12, "input": 1, "output": 2, "cache_read": 3, "cache_write": 4, "cost": cost }).to_string()
        };
        let earlier = line("earlier.jsonl", "2026-11-29T15:00:00.000Z", "2026-11-29T16:12:00Z", 100);
        let own_line = line("own.jsonl", "2026-11-29T16:11:28.619Z", "2026-11-29T16:26:25Z", 900);
        ledger(&st, &[earlier.clone(), own_line]);
        assert_eq!(read_as(&entries(&store, "run").unwrap(), "governor"), [own("cpd-1", 900)]);
        ledger(&st, &[earlier]);
        assert_eq!(read_as(&entries(&store, "run").unwrap(), "governor"), [unread("cpd-1")]);
    }

    /// `wsp-956`: one seat releases a row and claims a second, and banks one
    /// line that names no transcript, so nothing says when it started.
    #[test]
    fn a_session_that_took_two_rows_is_counted_once_by_their_windows() {
        let (env, store) = fixture("cost-two-rows");
        let row = |id: &str, from: &str, to: &str, tokens: &str| {
            let mut t = store.find_task(id).unwrap();
            t.body = format!("## Log\n- {from} claimed by pane cpd-7\n- {to} released after 30m · ran opus-5-5/high · 3 turns · 1M cache {tokens} in {tokens} out\n");
            store.save_task(&t).unwrap();
        };
        row("m-1", "2026-10-18T01:00:00Z", "2026-10-18T01:30:00Z", "1k");
        row("m-2", "2026-10-18T02:00:00Z", "2026-10-18T02:30:00Z", "2k");
        ledger(&env.state(), &[spent("cpd-7", "2026-10-18T03:00:00Z", 6, 900)]);
        let es = entries(&store, "run").unwrap();
        let outputs: Vec<_> = es.iter().map(|e| (e.member.as_deref().unwrap(), e.fig.output, e.fig.exact)).collect();
        assert_eq!(outputs, [("m-1", Some(1_000), false), ("m-2", Some(2_000), false)]);
        assert_eq!(Sum::of(es.iter()).output, 3_000, "each window once, and not the whole session beside them");

        // The second row still open: nothing says which part of the line is its.
        claims_at(&store, "m-2", "2026-10-18T02:00:00Z", "cpd-7");
        let es = entries(&store, "run").unwrap();
        assert_eq!((es[1].fig.measured, Sum::of(es.iter()).output), (false, 1_000), "{es:?}");
        assert!(es[1].why.unwrap().starts_with("its seat's session took an earlier row"), "{es:?}");

        // The id swept between them: the line is the second row's own session.
        std::fs::write(env.state().join("cycle.log"), "2026-10-18T01:45:00Z sweep: forgot 1 gone seat(s) with nothing to say: cpd-7\n").unwrap();
        assert_eq!(Sum::of(entries(&store, "run").unwrap().iter()).output, 1_000 + 2);
    }

    /// `wsp-956`: the first row's ledger line is lost and nothing swept the id;
    /// days later a spawn hands it to a second row, whose line is its own.
    #[test]
    fn a_spawned_claim_on_a_reused_id_keeps_its_own_session() {
        let (env, store) = fixture("cost-spawned-reuse");
        let row = |id: &str, log: &str| {
            let mut t = store.find_task(id).unwrap();
            t.body = format!("## Log\n{log}");
            store.save_task(&t).unwrap();
        };
        row("m-1", "- 2026-11-17T19:11:56Z claimed by pane cpd-7 · spawned at opus/high\n- 2026-11-17T19:15:43Z released after 3m · ran opus-5-5/high · 3 turns · 1M cache 1k in 1k out\n");
        ledger(&env.state(), &[spent("cpd-7", "2026-11-20T12:27:50Z", 6, 900)]);
        for clause in ["spawned at opus/high", "packet 14007"] {
            row("m-2", &format!("- 2026-11-20T12:25:31Z claimed by pane cpd-7 · {clause}\n- 2026-11-20T12:27:50Z released after 2m\n"));
            let es = entries(&store, "run").unwrap();
            assert_eq!((es[1].fig.measured, es[1].fig.exact, es[1].fig.usd), (true, true, Some(900)), "{clause}: {es:?}");
        }
    }

    /// `wsp-1033`: three rows on one session, and the middle release logs no
    /// spend: the third still reads its own window, not the whole line.
    #[test]
    fn a_release_with_no_spend_does_not_hide_the_sessions_earlier_row() {
        let (env, store) = fixture("cost-three-rows");
        store.save_task(&Task::new("m-3", "m-3")).unwrap();
        let mut w = store.worklist("run").unwrap();
        let mut gs = w.groups();
        gs[1].members.push("m-3".into());
        w.set_groups(&gs);
        store.save_worklist(&w).unwrap();
        let row = |id: &str, hour: u32, spend: &str| {
            let mut t = store.find_task(id).unwrap();
            t.body = format!("## Log\n- 2026-10-18T0{hour}:00:00Z claimed by pane cpd-7\n- 2026-10-18T0{hour}:30:00Z released after 30m{spend}\n");
            store.save_task(&t).unwrap();
        };
        row("m-1", 1, " · ran opus-5-5/high · 3 turns · 1M cache 1k in 1k out");
        row("m-2", 2, "");
        row("m-3", 3, " · ran opus-5-5/high · 3 turns · 1M cache 3k in 3k out");
        ledger(&env.state(), &[spent("cpd-7", "2026-10-18T04:00:00Z", 9, 900)]);
        let es = entries(&store, "run").unwrap();
        let outputs: Vec<_> = es.iter().map(|e| (e.member.as_deref().unwrap(), e.fig.output)).collect();
        assert_eq!(outputs, [("m-1", Some(1_000)), ("m-2", None), ("m-3", Some(3_000))], "{es:?}");
    }

    /// One session that took its row twice is counted once.
    #[test]
    fn a_second_claim_inside_one_session_is_shared() {
        let (env, store) = fixture("cost-reclaim");
        claims(&store, "m-1", &[("cpd-7", true), ("cpd-7", false)]);
        ledger(&env.state(), &[spent("cpd-7", "2026-10-18T05:00:00Z", 5, 100)]);
        let es = entries(&store, "run").unwrap();
        assert_eq!(read_as(&es, "worker"), [own("cpd-7", 100)]);
        assert!(es.iter().any(|e| e.role == "rework" && e.shared), "{es:?}");
    }

    /// `wsp-1148`: a seat governing another project claims a rework, then
    /// verifies or is checked on. Passes and checks are read before claims.
    fn governing_claim(tag: &str, earlier: bool) -> (util::Isolated, Store) {
        let (env, store) = fixture(tag);
        std::fs::write(env.state().join("events.jsonl"), json!({ "kind": "governor-set", "ts": "2026-11-17T09:00:00Z", "data": { "project": "other", "workspace": "cpd-9" } }).to_string() + "\n").unwrap();
        let spend = "ran opus-5-5/high · 3 turns · 1M cache 1k in 1k out";
        let mut t = store.find_task("m-1").unwrap();
        t.body = format!("## Log\n- 2026-11-17T01:00:00Z claimed by pane cpd-2\n- 2026-11-17T01:30:00Z released after 30m · {spend}\n- 2026-11-17T10:00:00Z claimed by pane cpd-9\n- 2026-11-17T10:30:00Z released after 30m · {spend}\n");
        store.save_task(&t).unwrap();
        if earlier {
            // A row of the seat's own before it, with a window of its own.
            store.save_task(&Task { body: format!("## Log\n- 2026-11-17T09:10:00Z claimed by pane cpd-9\n- 2026-11-17T09:40:00Z released after 30m · {spend}\n"), ..Task::new("m-0", "m-0") }).unwrap();
        }
        ledger(&env.state(), &[spent("cpd-9", "2026-11-17T12:00:00Z", 8, 900)]);
        (env, store)
    }

    #[test]
    fn a_claim_opened_before_a_pass_on_a_governing_seat_does_not_sum_its_session_again() {
        for earlier in [false, true] {
            let (_env, store) = governing_claim("cost-claim-pass", earlier);
            verifier_at(&store, "m-2", "2026-11-17T11:00:00Z", "cpd-9");
            let es = entries(&store, "run").unwrap();
            assert_eq!(read_as(&es, "verifier"), [own("cpd-9", 900)]);
            let rework = es.iter().find(|e| e.role == "rework").unwrap();
            assert_eq!((rework.shared, &rework.fig), (true, &Fig::default()), "earlier {earlier}: {es:?}");
            let of_seat = Sum::of(es.iter().filter(|e| e.seat == "cpd-9"));
            assert_eq!((of_seat.turns, of_seat.usd, of_seat.seats), (8, 900, 1), "earlier {earlier}: {es:?}");
        }
    }

    /// `wsp-1153`: the pass that holds an earlier claim's turns is marked
    /// `held_later`, and the claim, which is shared, is not.
    #[test]
    fn a_pass_holding_an_earlier_claims_turns_is_held_later() {
        for earlier in [false, true] {
            let (_env, store) = governing_claim("cost-claim-pass-held", earlier);
            verifier_at(&store, "m-2", "2026-11-17T11:00:00Z", "cpd-9");
            let es = entries(&store, "run").unwrap();
            let held = |role: &str| es.iter().filter(|e| e.role == role && e.seat == "cpd-9").map(|e| e.held_later).collect::<Vec<_>>();
            assert_eq!((held("verifier"), held("rework")), (vec![true], vec![false]), "earlier {earlier}: {es:?}");
        }
    }

    /// A check on the id is a new seat: the claim's session ended before it.
    #[test]
    fn a_claim_opened_before_a_check_on_a_governing_seat_holds_none_of_its_turns() {
        let (_env, store) = governing_claim("cost-claim-check", false);
        checked(&store, &[("2026-11-17T11:00:00Z", "cpd-9")]);
        let es = entries(&store, "run").unwrap();
        assert_eq!(read_as(&es, "barrier"), [own("cpd-9", 900)]);
        let rework = es.iter().find(|e| e.role == "rework").unwrap();
        assert_eq!((rework.fig.exact, rework.fig.turns), (false, 3), "its own window only: {es:?}");
    }

    /// `wsp-1150`: one seat verifies a row twice, and a seat governing another
    /// project verifies two rows, the one listed second first.
    #[test]
    fn passes_sharing_a_session_list_its_turns_once_in_attempts_json() {
        let listed = |store: &Store| -> Vec<(String, u64, Option<u64>, bool)> {
            let tasks = [store.find_task("m-1").unwrap(), store.find_task("m-2").unwrap()];
            verifier_rows(store, &tasks).iter().map(|r| (r["task"].as_str().unwrap().to_string(), r["turns"].as_u64().unwrap(), r["usd_micros"].as_u64(), r["shared"] == true)).collect()
        };
        // Each fixture holds the test environment until it drops.
        {
            let (env, store) = fixture("cost-pass-twice");
            verifier_at(&store, "m-1", "2026-11-17T10:00:00Z", "cpd-7");
            verifier_at(&store, "m-1", "2026-11-17T11:00:00Z", "cpd-7");
            ledger(&env.state(), &[spent("cpd-7", "2026-11-17T12:00:00Z", 8, 900)]);
            assert_eq!(listed(&store), [("m-1".to_string(), 8, Some(900), false), ("m-1".to_string(), 0, None, true)]);
        }

        let (env, store) = fixture("cost-pass-two-rows");
        std::fs::write(env.state().join("events.jsonl"), json!({ "kind": "governor-set", "ts": "2026-11-17T09:00:00Z", "data": { "project": "other", "workspace": "cpd-9" } }).to_string() + "\n").unwrap();
        verifier_at(&store, "m-1", "2026-11-17T11:00:00Z", "cpd-9");
        verifier_at(&store, "m-2", "2026-11-17T10:00:00Z", "cpd-9");
        ledger(&env.state(), &[spent("cpd-9", "2026-11-17T12:00:00Z", 8, 900)]);
        assert_eq!(listed(&store), [("m-1".to_string(), 0, None, true), ("m-2".to_string(), 8, Some(900), false)]);
    }

    /// `wsp-1150`: the table names the row a shared claim is counted at, which
    /// may be listed above it or below.
    #[test]
    fn a_shared_claim_names_the_row_its_turns_are_counted_at() {
        let rework = |store: &Store| render("run", &entries(store, "run").unwrap(), 2).lines().find(|l| l.contains("rework")).unwrap().to_string();
        {
            let (env, store) = fixture("cost-note-above");
            claims(&store, "m-1", &[("cpd-7", true), ("cpd-7", false)]);
            ledger(&env.state(), &[spent("cpd-7", "2026-10-18T05:00:00Z", 5, 100)]);
            let l = rework(&store);
            assert!(l.contains("cpd-7 counted at m-1 worker"), "{l}");
        }
        let (_env, store) = governing_claim("cost-note-below", false);
        verifier_at(&store, "m-2", "2026-11-17T11:00:00Z", "cpd-9");
        let l = rework(&store);
        assert!(l.contains("cpd-9 counted at m-2 verifier"), "{l}");
    }
}
