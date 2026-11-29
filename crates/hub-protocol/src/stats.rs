//! `hub.stats`: how the hub itself is doing, read-only, for an admin: the
//! connections open now, when it started, the requests and refusals of the
//! last hour, the size of its database and the disk it is on, and its last
//! sweep. The counts are the running hub's, kept in memory: they start at
//! zero when it starts and nothing of them is stored.
//!
//! Its times are RFC 3339 UTC to the second (`2026-11-29T10:15:30Z`), as text.
//! A field that may be unknown is `null`, never left out. A field added later
//! is `#[serde(default)]`; one a newer hub adds is passed over.

use serde::{Deserialize, Serialize};

use crate::Code;

/// The answer to `hub.stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubStats {
    /// The hub's clock when it answered.
    pub now: String,
    /// When this run of the hub started: every count below is since then.
    pub started_at: String,
    pub connections: StatsConnections,
    pub requests: StatsRequests,
    pub refusals: StatsRefusals,
    pub database: StatsDatabase,
    /// The last sweep of this run; `null` until its first.
    #[serde(default)]
    pub sweep: Option<StatsSweep>,
}

/// The connections open now, against the config's limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsConnections {
    /// Every connection the hub holds a seat for, one not yet admitted (no
    /// hello answered yet, or a login) included.
    pub total: u64,
    /// The config's `max_connections`, as `hub.info` says it.
    pub max: u64,
    /// The config's `max_connections_per_peer`, as `hub.info` says it.
    pub max_per_peer: u64,
    /// The admitted connections by who and on which machine, the most first,
    /// then by principal, then by machine. A connection not yet admitted is in
    /// `total` and in none of these.
    #[serde(default)]
    pub peers: Vec<PeerConnections>,
}

/// The admitted connections of one principal on one machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerConnections {
    /// A user's name; the bootstrap principal in its text form (`wsp:<instance>`).
    pub principal: String,
    /// The machine the hello named (its name, else its id); `null` where it named none.
    #[serde(default)]
    pub machine: Option<String>,
    pub count: u64,
}

/// The requests the hub was sent: one per line after a welcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsRequests {
    /// In the last 60 minutes, the current one included.
    pub last_hour: u64,
    /// One per whole minute, the last 30 ending with the current one, oldest
    /// first, a minute with none included.
    #[serde(default)]
    pub per_minute: Vec<MinuteCount>,
}

/// The requests of one minute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinuteCount {
    /// The minute's start.
    pub at: String,
    pub count: u64,
}

/// The requests answered with an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsRefusals {
    /// In the last 60 minutes, the current one included.
    pub last_hour: u64,
    /// The same, by code, the most first, then by code; empty when none.
    #[serde(default)]
    pub by_code: Vec<CodeCount>,
}

/// The refusals of one code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeCount {
    pub code: Code,
    pub count: u64,
}

/// The hub's database file and the disk it is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsDatabase {
    /// The size of the database file, in bytes.
    pub bytes: u64,
    /// The size of the disk the file is on; `null` where the hub cannot tell.
    #[serde(default)]
    pub disk_bytes: Option<u64>,
    /// What of that disk the hub may still write; `null` where it cannot tell.
    #[serde(default)]
    pub disk_free_bytes: Option<u64>,
}

/// One sweep: when it ran, the leases it ended past their TTL and the
/// events it dropped past the retention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsSweep {
    pub at: String,
    pub leases_ended: u64,
    pub events_dropped: u64,
}
