//! The agent seat's record: which pane on this wsp is its person's agent, and
//! since when (docs/personal-agents.md, "Phase 1 on the hub"; wsp-874).
//!
//! Beside the governors' records ([`crate::governors`]) and kept the same way,
//! in a state file rather than the store: the seat is a live pane on this host
//! and means nothing tomorrow. A wsp has at most one agent seat, so the file
//! holds one record, not a map. wsp-878's keep-alive writes it ([`seat`]), and
//! it is cleared ([`clear`]) when the seat ends or the agent is disabled.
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

/// This wsp's agent seat: the pane it is in and when it was seated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSeat {
    pub pane: String,
    pub since: String,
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
    })
}

/// Record `pane` as this wsp's agent seat, replacing any other. The same pane
/// again keeps its `since`, so a keep-alive that re-asserts it every pass does
/// not move when it was seated.
pub fn seat(store: &Store, pane: &str) {
    store.locked(|| {
        if read(store).is_some_and(|s| s.pane == pane) {
            return;
        }
        let rec = json!({ "pane": pane, "since": util::now_iso() });
        let _ = std::fs::create_dir_all(store.state_file(""));
        let _ = write_atomic(&store.state_file(FILE), &rec.to_string());
    });
}

/// Clear the agent seat: it ended, or the agent was disabled. Says whether
/// there was one.
pub fn clear(store: &Store) -> bool {
    store.locked(|| {
        let was = read(store).is_some();
        let _ = std::fs::remove_file(store.state_file(FILE));
        was
    })
}

/// The state file the person's setting lives in: whether this wsp's agent is
/// enabled, and what it runs on. Per wsp, so each machine enables its own.
/// Kept apart from [`FILE`], which is cleared with the seat.
pub const SETTING_FILE: &str = "personal_agent.json";

/// What the agent runs on where its person named nothing, as a policy line
/// (`kind [model] [effort]`). It names a kind and no model or tier: which model
/// runs personal agents is open question 5 of docs/personal-agents.md.
pub const DEFAULT_AGENT: &str = "claude";

/// Whether the agent is enabled on this wsp, and the policy its person chose.
/// No file reads as disabled with nothing chosen.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Setting {
    pub enabled: bool,
    /// The chosen policy line; `None` follows [`DEFAULT_AGENT`].
    pub agent: Option<String>,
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
}

pub fn setting(store: &Store) -> Setting {
    let v = store.read_json_shared(SETTING_FILE);
    Setting {
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        agent: v.get("agent").and_then(Value::as_str).filter(|a| Policy::parse(a).is_some()).map(str::to_string),
    }
}

/// Change the setting under the state lock. An error is the write's.
pub fn update_setting(store: &Store, f: impl FnOnce(&mut Setting)) -> std::io::Result<Setting> {
    store.locked(|| {
        let mut s = setting(store);
        f(&mut s);
        std::fs::create_dir_all(store.state_file(""))?;
        let rec = json!({ "enabled": s.enabled, "agent": s.agent });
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
}
