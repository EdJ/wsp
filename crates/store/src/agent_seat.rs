//! The agent seat's record: which pane on this wsp is its person's agent, and
//! since when (docs/personal-agents.md, "Phase 1 on the hub"; wsp-874).
//!
//! Beside the governors' records ([`crate::governors`]) and kept the same way,
//! in a state file rather than the store: the seat is a live pane on this host
//! and means nothing tomorrow. A wsp has at most one agent seat, so the file
//! holds one record, not a map. wsp-878's keep-alive writes it ([`seat`]), and
//! it is cleared ([`clear`]) when the seat ends or the agent is disabled.
//!
//! The same file carries the start in flight, so a replayed start is no second
//! seat (wsp-878): the reconciler takes a [`claim`] under a fresh key before it
//! launches `wsp agent seat --key <key>`, and that process may [`begin`] only
//! on the key the record holds, once. The pane is written as soon as it is
//! opened, before its agent starts. A start that fails keeps the claim with
//! the failure on it ([`start_failed`]), so the next attempt waits out
//! [`CLAIMED_FOR`] rather than coming every tick.
//!
//! The record is only half of who speaks as `agent:<user>`: the engine's
//! `cmd_whoami::speaks_as` also wants the pane alive and a login, and believes
//! nothing a pane says about itself beyond which pane it is.

use serde_json::{json, Value};

use crate::model::Policy;
use crate::store::{write_atomic, Store};
use crate::util;

/// The state file the record lives in.
pub const FILE: &str = "agent_seat.json";

/// This wsp's agent seat: the pane it is in, when it was seated, and the
/// harness profile it was started under, in one line (wsp-1072). A seat
/// started before profiles existed has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSeat {
    pub pane: String,
    pub since: String,
    pub profile: Option<String>,
}

/// The agent seat, if one is recorded. A record naming no pane is none.
pub fn read(store: &Store) -> Option<AgentSeat> {
    of(&store.read_json_shared(FILE))
}

/// The record a file's contents name, if any.
pub fn of(v: &Value) -> Option<AgentSeat> {
    let pane = v.get("pane").and_then(Value::as_str).unwrap_or_default();
    if pane.is_empty() {
        return None;
    }
    Some(AgentSeat {
        pane: pane.to_string(),
        since: v.get("since").and_then(Value::as_str).unwrap_or_default().to_string(),
        profile: v.get("profile").and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_string),
    })
}

/// Record `pane` as this wsp's agent seat, replacing any other and ending the
/// start that opened it. The same pane again keeps its `since`, so a keep-alive
/// that re-asserts it every pass does not move when it was seated.
pub fn seat(store: &Store, pane: &str) {
    seat_under(store, pane, None);
}

/// [`seat`], saying the harness profile the seat was started under
/// (wsp-1072). `None` keeps the one recorded for the same pane, so the
/// keep-alive's re-assertion does not drop it.
pub fn seat_under(store: &Store, pane: &str, profile: Option<&str>) {
    store.locked(|| {
        let v = store.read_json_shared(FILE);
        let was = of(&v).filter(|s| s.pane == pane);
        let profile = profile.map(str::to_string).or_else(|| was.as_ref().and_then(|s| s.profile.clone()));
        let since = match was {
            Some(s) if v.get("claim").is_none() && s.profile == profile => return,
            Some(s) if !s.since.is_empty() => s.since,
            _ => util::now_iso(),
        };
        let mut rec = json!({ "pane": pane, "since": since });
        if let Some(p) = profile {
            rec["profile"] = json!(p);
        }
        // The order the same seat was given stays its own (wsp-652).
        if let Some(k) = ordered_in(&v, pane) {
            rec["ordered"] = json!(k);
        }
        let _ = write(store, &rec);
    });
}

/// The key the recorded seat's order was rendered under (wsp-652): what it
/// was told its mandate is, as `wsp_seats::personal_agent`'s grounds key it.
/// `None` with no seat, or for a seat never given an order rendered from the
/// mandate (one started before wsp-652, or recorded by hand).
pub fn ordered(store: &Store) -> Option<String> {
    let v = store.read_json_shared(FILE);
    let pane = of(&v)?.pane;
    ordered_in(&v, &pane)
}

fn ordered_in(v: &Value, pane: &str) -> Option<String> {
    of(v).filter(|s| s.pane == pane)?;
    v.get("ordered").and_then(Value::as_str).filter(|k| !k.is_empty()).map(str::to_string)
}

/// Whether the recorded pane is still mid-start: [`opened`] recorded it with
/// its claim, and the start has not yet seated its agent (wsp-652: no order
/// is sent to a seat its start is still giving one).
pub fn starting(store: &Store) -> bool {
    let v = store.read_json_shared(FILE);
    of(&v).is_some() && v.get("claim").and_then(Value::as_str).is_some_and(|k| !k.is_empty())
}

/// Record that the seat in `pane` was given the order rendered under `key`,
/// so the keep-alive sends it again only once that key changes. `false`,
/// writing nothing, when `pane` is no longer the recorded seat.
pub fn set_ordered(store: &Store, pane: &str, key: &str) -> bool {
    store.locked(|| {
        let mut v = (*store.read_json_shared(FILE)).clone();
        if of(&v).is_none_or(|s| s.pane != pane) {
            return false;
        }
        v["ordered"] = json!(key);
        if let Some(o) = v.as_object_mut() {
            o.remove("order_failed");
        }
        write(store, &v).is_ok()
    })
}

/// Record that giving the seat in `pane` its order under `key` failed:
/// `true` the first time for that key, so a failure is said once and tried
/// again every pass without saying it again.
pub fn order_failed(store: &Store, pane: &str, key: &str) -> bool {
    store.locked(|| {
        let mut v = (*store.read_json_shared(FILE)).clone();
        if of(&v).is_none_or(|s| s.pane != pane) || v.get("order_failed").and_then(Value::as_str) == Some(key) {
            return false;
        }
        v["order_failed"] = json!(key);
        write(store, &v).is_ok()
    })
}

/// Clear the agent seat: it ended, or the agent was disabled. A start in
/// flight goes with it. Says whether a seat was recorded.
pub fn clear(store: &Store) -> bool {
    store.locked(|| {
        let was = read(store).is_some();
        let _ = std::fs::remove_file(store.state_file(FILE));
        was
    })
}

/// How long a claimed start is honoured before the reconciler takes another:
/// the governors' bound ([`crate::governors::SEAT_CLAIMED_FOR`]), for its
/// reason. A start that is running holds it as long as the spawn takes, one
/// that was killed holds it for ever, and one that failed backs off by it.
pub const CLAIMED_FOR: i64 = crate::governors::SEAT_CLAIMED_FOR;

/// A start of the agent seat that is under way, or that failed and is backing
/// off: the record's half that is not a pane.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Start {
    /// The key the reconciler launched `wsp agent seat --key` with.
    pub key: String,
    /// When it was claimed.
    pub at: i64,
    /// Whether the process with that key has begun; a second never may.
    pub begun: bool,
    /// When it failed, and why, if it did.
    pub failed: Option<(i64, String)>,
}

/// The start the record holds, if any (a recorded pane holds none).
pub fn start(store: &Store) -> Option<Start> {
    start_of(&store.read_json_shared(FILE))
}

fn start_of(v: &Value) -> Option<Start> {
    if of(v).is_some() {
        return None;
    }
    let key = v.get("claim").and_then(Value::as_str).filter(|k| !k.is_empty())?;
    let failed = v.get("failed").and_then(Value::as_i64).map(|at| {
        (at, v.get("why").and_then(Value::as_str).unwrap_or_default().to_string())
    });
    Some(Start {
        key: key.to_string(),
        at: v.get("claimed_at").and_then(Value::as_i64).unwrap_or(0),
        begun: v.get("begun").and_then(Value::as_bool).unwrap_or(false),
        failed,
    })
}

/// Claim the next start under a fresh key, which is returned. `None` when a
/// pane is recorded, or a claim younger than [`CLAIMED_FOR`] is held.
pub fn claim(store: &Store) -> Option<String> {
    claim_at(store, util::epoch_secs())
}

/// [`claim`] at a stated instant.
pub fn claim_at(store: &Store, at: i64) -> Option<String> {
    store.locked(|| {
        let v = store.read_json_shared(FILE);
        if of(&v).is_some() || start_of(&v).is_some_and(|s| s.at + CLAIMED_FOR > at) {
            return None;
        }
        // The pid as well as the second: two claims in one second are two
        // daemons, and their keys must differ.
        let key = format!("agent-{at}-{}", std::process::id());
        write(store, &json!({ "claim": key, "claimed_at": at })).ok()?;
        Some(key)
    })
}

/// Begin the start claimed under `key`: `true` once, for the process holding
/// the record's key. A replay of the same key, a stale key or a recorded pane
/// is `false`, and begins nothing.
pub fn begin(store: &Store, key: &str) -> bool {
    store.locked(|| {
        let mut v = (*store.read_json_shared(FILE)).clone();
        match start_of(&v) {
            Some(s) if s.key == key && !s.begun && s.failed.is_none() => {}
            _ => return false,
        }
        v["begun"] = json!(true);
        write(store, &v).is_ok()
    })
}

/// The start under `key` did not seat an agent: the pane it recorded is
/// dropped and the claim is kept with `why`, so the next attempt waits out
/// [`CLAIMED_FOR`]. A record that has moved on (another key, or cleared) is
/// left alone; `false` then.
pub fn start_failed(store: &Store, key: &str, why: &str) -> bool {
    store.locked(|| {
        let v = store.read_json_shared(FILE);
        if v.get("claim").and_then(Value::as_str) != Some(key) {
            return false;
        }
        let at = v.get("claimed_at").and_then(Value::as_i64).unwrap_or_else(util::epoch_secs);
        let rec = json!({ "claim": key, "claimed_at": at, "begun": true, "failed": util::epoch_secs(), "why": why });
        write(store, &rec).is_ok()
    })
}

/// Record `pane`, opened by the start under `key`, before its agent starts:
/// the pane and the claim together, so a pass that reads the record mid-start
/// finds a seat and opens no second one, and [`start_failed`] can still name
/// the start. `false` when the record no longer holds `key`.
pub fn opened(store: &Store, key: &str, pane: &str) -> bool {
    store.locked(|| {
        let v = store.read_json_shared(FILE);
        if start_of(&v).is_none_or(|s| s.key != key) {
            return false;
        }
        let at = v.get("claimed_at").cloned().unwrap_or(Value::Null);
        let rec = json!({ "pane": pane, "since": util::now_iso(), "claim": key, "claimed_at": at });
        write(store, &rec).is_ok()
    })
}

/// Count one more pass that read the recorded pane `Empty`, and say how many
/// in a row. A pane reads `Empty` between agents, so one reading is not an end.
pub fn count_empty(store: &Store) -> u64 {
    store.locked(|| {
        let mut v = (*store.read_json_shared(FILE)).clone();
        if of(&v).is_none() {
            return 0;
        }
        let n = v.get("empty").and_then(Value::as_u64).unwrap_or(0) + 1;
        v["empty"] = json!(n);
        let _ = write(store, &v);
        n
    })
}

/// The recorded pane read alive: the count of empty readings starts again.
pub fn forget_empty(store: &Store) {
    store.locked(|| {
        let mut v = (*store.read_json_shared(FILE)).clone();
        if let Some(o) = v.as_object_mut().filter(|o| o.contains_key("empty")) {
            o.remove("empty");
            let _ = write(store, &v);
        }
    });
}

fn write(store: &Store, rec: &Value) -> std::io::Result<()> {
    std::fs::create_dir_all(store.state_file(""))?;
    write_atomic(&store.state_file(FILE), &rec.to_string())
}

/// The state file the person's setting lives in: whether this wsp's agent is
/// enabled, and what it runs on. Per wsp, so each machine enables its own.
/// Kept apart from [`FILE`], which is cleared with the seat.
pub const SETTING_FILE: &str = "personal_agent.json";

/// What the agent runs on where its person named nothing, as a policy line
/// (`kind [model] [effort]`). It names a kind and no model or tier: which model
/// runs personal agents is open question 5 of docs/personal-agents.md.
pub const DEFAULT_AGENT: &str = "claude";

/// How long an ask may sit at `delivered` in the agent's inbox, in seconds,
/// before the keep-alive's pass queues it for the person (wsp-879), where its
/// person named no bound of their own ([`Setting::ask_after`]).
pub const DEFAULT_ASK_AFTER: i64 = 3600;

/// Whether the agent is enabled on this wsp, and the policy its person chose.
/// No file reads as disabled with nothing chosen.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Setting {
    pub enabled: bool,
    /// The chosen policy line; `None` follows [`DEFAULT_AGENT`].
    pub agent: Option<String>,
    /// The chosen bound on an unanswered ask, in seconds; `None` follows
    /// [`DEFAULT_ASK_AFTER`].
    pub ask_after: Option<i64>,
}

impl Setting {
    /// The policy line the agent runs on: the chosen one, or [`DEFAULT_AGENT`].
    pub fn line(&self) -> &str {
        self.agent.as_deref().unwrap_or(DEFAULT_AGENT)
    }

    /// [`Setting::line`], read: what the seat's start takes its flags from.
    pub fn policy(&self) -> Policy {
        Policy::parse(self.line()).or_else(|| Policy::parse(DEFAULT_AGENT)).expect("the default is a policy")
    }

    /// How long an ask may sit at `delivered` before it is queued for the
    /// person: the chosen bound, or [`DEFAULT_ASK_AFTER`].
    pub fn ask_bound(&self) -> i64 {
        self.ask_after.unwrap_or(DEFAULT_ASK_AFTER)
    }
}

pub fn setting(store: &Store) -> Setting {
    let v = store.read_json_shared(SETTING_FILE);
    Setting {
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        agent: v.get("agent").and_then(Value::as_str).filter(|a| Policy::parse(a).is_some()).map(str::to_string),
        ask_after: v.get("ask_after").and_then(Value::as_i64).filter(|n| *n >= 0),
    }
}

/// Change the setting under the state lock. An error is the write's.
pub fn update_setting(store: &Store, f: impl FnOnce(&mut Setting)) -> std::io::Result<Setting> {
    store.locked(|| {
        let mut s = setting(store);
        f(&mut s);
        std::fs::create_dir_all(store.state_file(""))?;
        let rec = json!({ "enabled": s.enabled, "agent": s.agent, "ask_after": s.ask_after });
        write_atomic(&store.state_file(SETTING_FILE), &rec.to_string())?;
        Ok(s)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wsp_holds_one_agent_seat_seated_cleared_and_kept_on_reassert() {
        let store = crate::testkit::store("agent-seat");
        assert_eq!(read(&store), None);
        seat(&store, "cpd-1");
        let first = read(&store).expect("seated");
        assert_eq!(first.pane, "cpd-1");
        assert!(!first.since.is_empty());
        seat(&store, "cpd-1");
        assert_eq!(read(&store), Some(first), "a re-assert keeps its since");
        seat(&store, "cpd-2");
        assert_eq!(read(&store).map(|s| s.pane).as_deref(), Some("cpd-2"), "at most one");
        assert!(clear(&store));
        assert_eq!(read(&store), None);
        assert!(!clear(&store));
        assert_eq!(of(&json!({ "pane": "", "since": "x" })), None);
    }

    #[test]
    fn the_profile_a_seat_was_started_under_is_kept_by_a_reassert() {
        let store = crate::testkit::store("agent-seat-profile");
        seat_under(&store, "cpd-1", Some("reads and writes only /s, runs only wsp"));
        let first = read(&store).expect("seated");
        assert_eq!(first.profile.as_deref(), Some("reads and writes only /s, runs only wsp"));
        seat(&store, "cpd-1");
        assert_eq!(read(&store), Some(first), "the keep-alive's re-assert keeps the profile and the since");
        seat(&store, "cpd-2");
        assert_eq!(read(&store).and_then(|s| s.profile), None, "another pane is not the seat that profile was for");
    }

    #[test]
    fn a_start_is_claimed_once_begun_once_and_a_failure_backs_off() {
        let store = crate::testkit::store("agent-seat-claim");
        let key = claim_at(&store, 1000).expect("nothing held");
        assert_eq!(claim_at(&store, 1001), None, "a claim in flight is held");
        assert!(!begin(&store, "agent-other"), "a stale key begins nothing");
        assert!(begin(&store, &key));
        assert!(!begin(&store, &key), "a replay of the same key begins nothing");
        assert!(opened(&store, &key, "cpd-3"));
        assert_eq!(read(&store).map(|s| s.pane).as_deref(), Some("cpd-3"), "the pane is recorded before the agent starts");
        assert_eq!(claim_at(&store, 1002), None, "a recorded pane is a seat");

        assert!(start_failed(&store, &key, "claude did not start"));
        assert_eq!(read(&store), None, "a failed start leaves no pane");
        let s = start(&store).expect("the claim is kept");
        assert_eq!((s.key.as_str(), s.failed.map(|f| f.1)), (key.as_str(), Some("claude did not start".into())));
        assert_eq!(claim_at(&store, 1000 + CLAIMED_FOR - 1), None, "backed off");
        let again = claim_at(&store, 1000 + CLAIMED_FOR).expect("a stale claim is taken again");
        assert_ne!(again, key);
        assert!(!start_failed(&store, &key, "late"), "the old start's failure does not touch the new one");

        seat(&store, "cpd-4");
        assert_eq!(start(&store), None, "seated: no start in flight");
        assert_eq!((count_empty(&store), count_empty(&store)), (1, 2));
        forget_empty(&store);
        assert_eq!(count_empty(&store), 1);
        assert_eq!(read(&store).map(|s| s.pane).as_deref(), Some("cpd-4"), "counting keeps the seat");
    }
}
