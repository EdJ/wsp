//! Builds on a shared machine: `wsp-331`.
//!
//! Ed, 2026-11-01 23:33: load average 48 on 8 cores and the machine unusable.
//! One agent was running two cargo builds at once in one tree, one of them
//! compiling gpui, and each fanned out to every core. Other agents and Ed's own
//! debug window were competing with it.
//!
//! # Two things that look alike and are not
//!
//! **A throttle** is a courtesy to the person at the machine: builds run niced,
//! under a job cap, and wait their turn for a machine-wide slot. It is a
//! setting with three modes, `off`, `on` and `auto` (the default), and `auto`
//! holds it only while the person is there, read from the HID idle time
//! `ioreg` reports. Heavy use is fine on a machine nobody is using.
//!
//! **One build per tree** is correctness, not courtesy. Two cargos in one tree
//! segfaulted the linker, and it reads as a compile error in whatever the agent
//! was changing. It is held in every mode, including `off`.
//!
//! # How it reaches a build
//!
//! Every seat wsp spawns gets a directory of shims first on its `PATH`
//! ([`seat_env`]), one script per tool that execs `wsp throttle run <tool>`.
//! The decision is made **at each build, not at spawn**, and that is the whole
//! shape of this module: `auto` flips while an agent is running, and a niceness
//! can be raised but never lowered without root, so an agent niced at spawn
//! would stay niced after the person left, which is exactly what `auto`
//! promises to lift. A build is short-lived, so it is the right unit to nice.
//! The agent itself waits on the network and burns nothing worth niceing.
//!
//! [`run_in`] resolves the real tool past the shims, holds the tree, and, when
//! the throttle is in force, takes a slot, sets the job cap and runs the build
//! niced. A nested invocation (a build script calling cargo, a test running a
//! fixture build) finds [`HELD`] in its environment and passes straight
//! through, because the build above it already holds everything and waiting for
//! it would deadlock.
//!
//! # Holds are files, and a hold belongs to a process
//!
//! A slot and a tree are each a file under `builds/` in the state directory,
//! created `O_EXCL`, naming the `wsp throttle run` process that owns it. There
//! is no release to forget: a holder that dies (SIGKILL, a terminal closed, an
//! agent's tool call timing out) is found dead by the next waiter, which takes
//! the file over under a short-lived mutex so two waiters cannot both inherit
//! it. Only the wait for a slot is bounded by nothing, deliberately: a build
//! that is queued is not failing, and the message says so and says who has the
//! slots.
//!
//! Only subcommands that compile and finish take the tree and a slot
//! ([`heavy`]). `cargo run` does not: it may stay up for hours, and a hold on
//! the tree that outlasted the compile would block every build after it. Cargo's
//! own lock already serialises its compile phase.
//!
//! # Seeing it
//!
//! `wsp throttle` prints the mode, whether it is in force this minute, the
//! load, and which builds are running and for whom. The load warning (the
//! 1-minute and the 5-minute average both over 1.5 times the core count, so
//! it has lasted) shows in every mode, on `wsp wip`, `wsp watch --status` and
//! `wsp doctor`, and the daemon's tick reaps dead holds and logs the warning
//! when it starts and clears.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use crate::host::Host;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{json, Value};

use crate::store::Store;
use crate::host::LOCAL;
use crate::host::{HostId, JobAt, JobClass, JobError, JobKey, JobRow, JobRun, JobState};
use wsp_host_api::{HostFacts, Thermal};
use crate::util;
use crate::base::args::Args;

/// Set in the environment of a build wsp is holding, so a build nested in it
/// passes through. `WSP_`-prefixed so a spawned seat sheds it
/// ([`crate::cmd_spawn`]'s `unowned`) and is never born inside someone's hold.
pub const HELD: &str = "WSP_BUILD_HELD";

/// How much a throttled build is niced by.
const NICE: i32 = 12;

/// Minutes without a keypress or mouse move after which the person has left.
const AWAY_MINUTES: u64 = 5;

/// Load over this many times the core count, in both the 1- and 5-minute
/// average, is a machine nobody can work on.
const LOAD_FACTOR: f64 = 1.5;

/// `CPU_Speed_Limit` (percent of the rated clock, `pmset -g therm`) under which
/// the machine is thermally limited (`wsp-347`). Ed's i7-8559U read 31 under a
/// fleet of builds; a cool one reads 100, and it sat at 82 with a light load.
const THERMAL_BELOW: u32 = 70;

/// What a thermally limited machine is held to: heavy builds at once, and jobs
/// in each, as measured in `compounding/docs/fast-loop/thermal.md` on the
/// 4-core, 8-thread i7-8559U: four builds of two jobs finished the most per
/// hour (about 135) once it was hot, against about 95 for two of four and 55
/// for one of eight. A warm edit's build is mostly one rustc and a link, so
/// the slots matter more than the jobs; the total jobs stay at the threads.
const HOT_SLOTS: usize = 4;
const HOT_JOBS: usize = 2;

/// Tools that get a shim when the settings declare none, and the variable that
/// caps each one's parallelism.
fn default_tools() -> BTreeMap<String, String> {
    BTreeMap::from([("cargo".to_string(), "CARGO_BUILD_JOBS".to_string())])
}

/// What `cargo` subcommands compile something and then finish. Aliases
/// included. `run` is [`Weight::Runs`]; anything else passes through.
const HEAVY: &[&str] = &[
    "build", "b", "check", "c", "test", "t", "clippy", "bench", "doc", "d", "install", "rustc", "fix", "nextest",
    "llvm-cov", "miri",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    On,
    Auto,
}

impl Mode {
    pub fn word(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::On => "on",
            Mode::Auto => "auto",
        }
    }

    fn parse(s: &str) -> Option<Mode> {
        match s {
            "off" => Some(Mode::Off),
            "on" => Some(Mode::On),
            "auto" => Some(Mode::Auto),
            _ => None,
        }
    }
}

/// The machine's choice, in `throttle.json` under the state directory: it is
/// this machine's and not the store's, so it is not committed or synced.
#[derive(Clone, Debug)]
pub struct Settings {
    pub mode: Mode,
    /// Heavy builds at once across the fleet. `None` is a quarter of the cores.
    pub slots: Option<usize>,
    /// Parallel jobs in one build. `None` is the cores, less one, shared out
    /// across the slots.
    pub jobs: Option<usize>,
    pub away_minutes: u64,
    /// `CPU_Speed_Limit` under which the machine counts as thermally limited.
    pub thermal_below: u32,
    /// Slots and jobs while it is. `None` is the measured best ([`HOT_SLOTS`],
    /// [`HOT_JOBS`]), kept under whatever `slots` and `jobs` a hand set.
    pub hot_slots: Option<usize>,
    pub hot_jobs: Option<usize>,
    /// Checks, verifier builds and barrier runs at once machine-wide
    /// (`wsp-668`). `None` is half the cores, between 2 and 8.
    pub checks: Option<usize>,
    /// Tool name to the variable that caps its parallelism. Edited by hand in
    /// the file; the default is cargo.
    pub tools: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            mode: Mode::Auto,
            slots: None,
            jobs: None,
            away_minutes: AWAY_MINUTES,
            thermal_below: THERMAL_BELOW,
            hot_slots: None,
            hot_jobs: None,
            checks: None,
            tools: default_tools(),
        }
    }
}

fn settings_path(state: &Path) -> PathBuf {
    state.join("throttle.json")
}

impl Settings {
    pub fn load(state: &Path) -> Settings {
        let mut s = Settings::default();
        let Some(v) = fs::read_to_string(settings_path(state)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            return s;
        };
        if let Some(m) = v.get("mode").and_then(Value::as_str).and_then(Mode::parse) {
            s.mode = m;
        }
        s.slots = v.get("slots").and_then(Value::as_u64).map(|n| n.max(1) as usize);
        s.jobs = v.get("jobs").and_then(Value::as_u64).map(|n| n.max(1) as usize);
        if let Some(n) = v.get("away_minutes").and_then(Value::as_u64) {
            s.away_minutes = n;
        }
        if let Some(n) = v.get("thermal_below").and_then(Value::as_u64) {
            s.thermal_below = n.min(100) as u32;
        }
        s.hot_slots = v.get("hot_slots").and_then(Value::as_u64).map(|n| n.max(1) as usize);
        s.hot_jobs = v.get("hot_jobs").and_then(Value::as_u64).map(|n| n.max(1) as usize);
        s.checks = v.get("checks").and_then(Value::as_u64).map(|n| n.max(1) as usize);
        if let Some(t) = v.get("tools").and_then(Value::as_object) {
            let tools: BTreeMap<String, String> =
                t.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect();
            if !tools.is_empty() {
                s.tools = tools;
            }
        }
        s
    }

    pub fn save(&self, state: &Path) -> std::io::Result<()> {
        let _ = fs::create_dir_all(state);
        let v = json!({
            "mode": self.mode.word(),
            "slots": self.slots,
            "jobs": self.jobs,
            "away_minutes": self.away_minutes,
            "thermal_below": self.thermal_below,
            "hot_slots": self.hot_slots,
            "hot_jobs": self.hot_jobs,
            "checks": self.checks,
            "tools": self.tools,
        });
        crate::store::write_atomic(&settings_path(state), &serde_json::to_string_pretty(&v).unwrap_or_default())
    }

    pub fn slot_count(&self, cores: usize) -> usize {
        self.slots.unwrap_or((cores / 4).max(1))
    }

    pub fn job_cap(&self, cores: usize) -> usize {
        self.jobs.unwrap_or_else(|| (cores.saturating_sub(1) / self.slot_count(cores)).max(1))
    }

    /// Whether a `CPU_Speed_Limit` reading is a thermally limited machine.
    /// Unreadable is not: the reading is only there on a Mac, and a cool
    /// machine must not be held back for want of one.
    pub fn is_hot(&self, speed_limit: Option<u32>) -> bool {
        speed_limit.is_some_and(|l| l < self.thermal_below)
    }

    /// [`Settings::slot_count`], or while the machine is hot the measured best,
    /// which is not the ordinary count's to cap: a quarter of the cores is
    /// fewer builds than the machine finishes most with. A hand's `slots` and
    /// `jobs` still are a ceiling.
    pub fn slots_at(&self, cores: usize, hot: bool) -> usize {
        match hot {
            true => self.hot_slots.unwrap_or_else(|| self.slots.map_or(HOT_SLOTS, |s| s.min(HOT_SLOTS))),
            false => self.slot_count(cores),
        }
    }

    pub fn jobs_at(&self, cores: usize, hot: bool) -> usize {
        match hot {
            true => self.hot_jobs.unwrap_or_else(|| self.jobs.map_or(HOT_JOBS, |j| j.min(HOT_JOBS))),
            false => self.job_cap(cores),
        }
    }

    /// Checks, verifier builds and barrier runs at once (`wsp-668`): the seat
    /// cap holds agents only, and each wide group starts its members' checks
    /// beside them. While the clock is limited the count is held to the hot
    /// slots, so a machine that has more cores than it can cool runs fewer.
    pub fn check_slots_at(&self, cores: usize, hot: bool) -> usize {
        let cool = self.checks.unwrap_or_else(|| (cores / 2).clamp(2, 8));
        match hot {
            true => cool.min(self.hot_slots.unwrap_or(HOT_SLOTS)).max(1),
            false => cool,
        }
    }

    /// The agent cap to suggest on a hot machine: one for each slot, so a
    /// finished step finds a build slot free more often than not. Not measured;
    /// the file says so.
    pub fn hot_agents(&self, cores: usize) -> usize {
        self.slots_at(cores, true).max(1)
    }
}

/// Whether the throttle holds right now. When `auto` cannot read the idle time
/// it holds: wrongly throttling an idle machine costs minutes, and wrongly
/// not throttling one with a person at it costs the person.
pub fn in_force(mode: Mode, idle_secs: Option<u64>, away_minutes: u64) -> bool {
    match mode {
        Mode::Off => false,
        Mode::On => true,
        Mode::Auto => idle_secs.is_none_or(|i| i < away_minutes * 60),
    }
}

/// `"HIDIdleTime" = 4294967296` in `ioreg -c IOHIDSystem` output, nanoseconds.
pub fn parse_hid_idle(ioreg: &str) -> Option<u64> {
    let line = ioreg.lines().find(|l| l.contains("\"HIDIdleTime\""))?;
    let ns: u64 = line.split('=').nth(1)?.trim().parse().ok()?;
    Some(ns / 1_000_000_000)
}

/// The machine a test build reads, pinned (wsp-305): `WSP_TEST_MACHINE` holds
/// `{"cores": 8, "load": [1.5, 1.0, 0.5], "mem_free": 60, "swap": [512, 4096],
/// "pageouts": 7, "thermal": 100, "idle": 30}`, and each reading below answers
/// from it instead of the machine; a key absent or null is a reading this
/// machine could not take. The golden test of the `--json` projections
/// (tests/view_golden.rs) reads the same bytes on any machine through it. A
/// release build has no such variable.
#[cfg(any(test, feature = "test-support"))]
fn pinned() -> Option<Value> {
    std::env::var("WSP_TEST_MACHINE").ok().and_then(|s| serde_json::from_str(&s).ok())
}

#[cfg(not(any(test, feature = "test-support")))]
fn pinned() -> Option<Value> {
    None
}

fn hid_idle_secs() -> Option<u64> {
    if let Some(m) = pinned() {
        return m["idle"].as_u64();
    }
    parse_hid_idle(&LOCAL.idle()?)
}

/// `CPU_Speed_Limit 	= 31` in `pmset -g therm` output: percent of the rated
/// clock the machine is allowed right now.
pub fn parse_speed_limit(pmset: &str) -> Option<u32> {
    let line = pmset.lines().find(|l| l.trim_start().starts_with("CPU_Speed_Limit"))?;
    line.split('=').nth(1)?.trim().parse().ok()
}

/// The clock as `pmset` limits it: a limit under 100%, and none for an
/// unlimited clock, whether `pmset` records no level or records 100 (which
/// macOS does once a machine has run hot: wsp-370). That is the clock a
/// manager's beat says ([`limit_of`]), which cannot tell the two apart, so
/// `wip` draws the same cell through the API and through the files. Linux has
/// no `pmset`, so there is no clock on either path. A pinned machine's
/// `thermal` is taken as it is given.
fn speed_limit() -> Option<u32> {
    if let Some(m) = pinned() {
        return m["thermal"].as_u64().map(|n| n as u32);
    }
    if cfg!(test) {
        return None;
    }
    limited(parse_speed_limit(&LOCAL.thermal()?))
}

/// A `CPU_Speed_Limit` as a limit: under 100%, or none. The one rule for the
/// clock cell, on the files path ([`speed_limit`]) and from a beat
/// ([`limit_of`], `wip`'s `throttle_of_facts`).
pub fn limited(pct: Option<u32>) -> Option<u32> {
    pct.filter(|&p| p < 100)
}

/// Three load averages out of `/proc/loadavg` (`0.5 0.4 0.3 1/200 99`) or
/// `sysctl -n vm.loadavg` (`{ 0.5 0.4 0.3 }`).
pub fn parse_loadavg(s: &str) -> Option<(f64, f64, f64)> {
    let mut n = s.split(|c: char| c.is_whitespace() || c == '{' || c == '}').filter(|w| !w.is_empty());
    Some((n.next()?.parse().ok()?, n.next()?.parse().ok()?, n.next()?.parse().ok()?))
}

fn load_average() -> Option<(f64, f64, f64)> {
    if let Some(m) = pinned() {
        let n = |i: usize| m["load"].get(i).and_then(Value::as_f64);
        return Some((n(0)?, n(1)?, n(2)?));
    }
    parse_loadavg(&LOCAL.load()?)
}

/// The three load averages now (`wsp-597`: a seat's death is logged with them).
pub fn load_avgs() -> Option<(f64, f64, f64)> {
    load_average()
}

/// Percent of memory free now, as `memory_pressure` gives it.
pub fn mem_free_now() -> Option<u32> {
    mem_free()
}

/// The one-minute load average now.
pub fn load1() -> Option<f64> {
    load_average().map(|l| l.0)
}

/// Is the one-minute load over the line at which new work is held (`wsp-595`:
/// a check that timed out while it was is not a verdict on the change)?
pub fn load_over_hold(one: f64, cores: usize) -> bool {
    one > HOLD_LOAD * cores as f64
}

/// Has the one-minute load fallen under the line that lets held work go?
pub fn load_released(one: f64, cores: usize) -> bool {
    one < RELEASE_LOAD * cores as f64
}

pub fn load_high(one: f64, five: f64, cores: usize) -> bool {
    one.min(five) > LOAD_FACTOR * cores as f64
}

// ---- what holds new work back (wsp-447) ----------------------------------------
//
// 2026-11-06 15:11, after a thrash at 14:20 (load 388): the 1-minute load was
// back to 4.2 and the 5-minute to 6.9, planned lists were still held, and two
// of four agent slots stood idle. The hold on new work reads the **recent**
// machine: the 1-minute load, the free memory and the clock limit. The
// 5- and 15-minute averages are history by the time a spike is over, and are
// not read for it ([`load_high`] stays the *warning*, which wants a load that
// has lasted).
//
// Each reading has two lines, the way a thermostat has: it holds at the first
// and lets go only past the second, so a load hovering at the line does not
// start and stop lists every tick. The words of what held it last are kept in
// `hold.json` in the state directory, because the CLI and the daemon are
// separate processes and a line that remembers nothing is not a hysteresis.

/// The 1-minute load, in cores, at which new work is held, and under which it
/// is let go again.
const HOLD_LOAD: f64 = LOAD_FACTOR;
const RELEASE_LOAD: f64 = 1.0;

// Memory (wsp-591). `memory_pressure`'s "free percentage" counts compressed and
// purgeable memory as free: it read 32% at 20:37 on 2026-11-09 while swap was
// 6.4 of 8 GB, 5,271 pages (20 MB) were free and the load was 734, so a gate on
// it never held anything. What says "out of memory" on macOS is paging: swap
// that is *growing*, and pages going out to it. The percentage is still read
// and shown, and gates nothing.
//
// Swap's level alone cannot gate: macOS leaves swap at 60-90% of its (growing)
// total long after the pressure has passed. This machine, on a calm evening
// (load 35), read swap 4.1 of 5.1 GB and ~1,500 pageouts a minute; the heavy
// day read swap 6.4/8 then 8.4/9.2 GB and a swap total that kept growing. So:
//
// - swap holds when it is over 60% of its total *and* grew by 100 MB a minute or
//   more; it lets go once growth is under 25 MB a minute. A full but flat swap
//   with nothing paging out is a machine that has settled, and it releases.
// - pageouts hold at 20,000 pages (4 KB) a minute, 80 MB a minute, 13 times the
//   calm figure; they let go under 5,000.
//
// Growth and the pageout rate need two samples, so the last one is kept in
// `mem.json` in the state directory (the CLI and the daemon are separate
// processes) and a rate is taken over at least [`MEM_WINDOW_SECS`] seconds.
const HOLD_SWAP_PERCENT: u32 = 60;
const HOLD_SWAP_GROWTH_MB: i64 = 100;
const RELEASE_SWAP_GROWTH_MB: i64 = 25;
const HOLD_PAGEOUTS: u32 = 20_000;
const RELEASE_PAGEOUTS: u32 = 5_000;
/// A rate is taken over at least this long; a closer call reuses the last rate.
const MEM_WINDOW_SECS: u64 = 10;
/// A sample older than this is history, not a baseline.
const MEM_STALE_SECS: u64 = 900;

/// The clock limit is let go this many points above where it held.
const RELEASE_THERMAL_ABOVE: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseKind {
    Load,
    Memory,
    Thermal,
}

impl PauseKind {
    const ALL: [PauseKind; 3] = [PauseKind::Load, PauseKind::Memory, PauseKind::Thermal];

    fn word(self) -> &'static str {
        match self {
            PauseKind::Load => "load",
            PauseKind::Memory => "memory",
            PauseKind::Thermal => "thermal",
        }
    }
}

/// One reading that holds new work back, with the reading and the line it is
/// let go at. Load in tenths, the others in percent, so the value is `Eq` and
/// `Copy` and rides in a [`crate::waits::Wait`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pause {
    pub kind: PauseKind,
    pub reading: u32,
    pub release: u32,
    /// What held, for a memory hold; `None` for the others.
    pub mem: Option<MemHold>,
}

/// The memory reading that held, in the words `wsp wip` prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemHold {
    pub swap_used_mb: u32,
    pub swap_total_mb: u32,
    /// Swap is over its line and growing.
    pub swap_growing: bool,
    pub pageouts_min: Option<u32>,
    /// The pageout rate alone holds.
    pub paging: bool,
}

fn gb(mb: u32) -> String {
    format!("{:.1}", mb as f64 / 1024.0)
}

fn thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl MemHold {
    fn text(&self) -> String {
        let mut s = format!("swap {}/{} GB", gb(self.swap_used_mb), gb(self.swap_total_mb));
        if self.swap_growing {
            s.push_str(" and growing");
        }
        if let Some(p) = self.pageouts_min {
            s.push_str(&format!(", {} pageouts/min", thousands(p)));
        }
        s
    }
}

impl Pause {
    /// The sentence `wsp worklist ls` prints: which reading held it, and when
    /// it will let go.
    pub fn text(&self) -> String {
        let tenths = |n: u32| format!("{:.1}", n as f64 / 10.0);
        match self.kind {
            PauseKind::Load => format!(
                "throttle: the 1-minute load is {}, held until it is under {}",
                tenths(self.reading),
                tenths(self.release)
            ),
            PauseKind::Memory => match self.mem {
                Some(m) => format!(
                    "throttle: memory ({}), held until swap stops growing and pageouts are under {}/min",
                    m.text(),
                    thousands(self.release)
                ),
                None => "throttle: memory".into(),
            },
            PauseKind::Thermal => format!(
                "throttle: the CPU is limited to {}% of its clock, held until it is at {}%",
                self.reading, self.release
            ),
        }
    }
}

/// The machine's recent readings, the input of [`decide_hold`].
#[derive(Clone, Copy, Debug)]
pub struct Reading {
    pub one: f64,
    pub cores: usize,
    /// Percent of memory free (`memory_pressure`); shown, gates nothing.
    pub mem_free: Option<u32>,
    /// Swap, used and total in MB; `None` where it cannot be read.
    pub swap: Option<(u32, u32)>,
    /// MB of swap gained a minute since the last sample; negative when it fell.
    pub swap_growth_mb_min: Option<i64>,
    /// Pages (4 KB) paged out a minute since the last sample.
    pub pageouts_min: Option<u32>,
    /// `CPU_Speed_Limit`; `None` where there is no `pmset`.
    pub thermal: Option<u32>,
}

/// Whether memory holds: swap over its line and growing, or pageouts over
/// theirs; once held, until growth is under the lower line and pageouts under
/// theirs. A gauge that cannot be read (no swap, no earlier sample) does not
/// hold.
fn mem_hold(was_held: bool, r: &Reading) -> Option<MemHold> {
    let (used, total) = r.swap?;
    let over = total > 0 && used as u64 * 100 >= total as u64 * HOLD_SWAP_PERCENT as u64;
    let growth_line = if was_held { RELEASE_SWAP_GROWTH_MB } else { HOLD_SWAP_GROWTH_MB };
    let swap_growing = over && r.swap_growth_mb_min.is_some_and(|g| g >= growth_line);
    let page_line = if was_held { RELEASE_PAGEOUTS } else { HOLD_PAGEOUTS };
    let paging = r.pageouts_min.is_some_and(|p| p >= page_line);
    (swap_growing || paging).then_some(MemHold {
        swap_used_mb: used,
        swap_total_mb: total,
        swap_growing,
        pageouts_min: r.pageouts_min,
        paging,
    })
}

/// Every reading that holds new work back, given the kinds that held it last
/// time (`was`). A reading that cannot be read does not hold: a machine must
/// not be held for want of a gauge.
pub fn decide_hold(was: &[PauseKind], r: &Reading, s: &Settings) -> Vec<Pause> {
    let held = |k: PauseKind| was.contains(&k);
    let tenths = |x: f64| (x * 10.0).round() as u32;
    let cores = r.cores as f64;
    let mut out = Vec::new();
    let load_line = if held(PauseKind::Load) { RELEASE_LOAD } else { HOLD_LOAD } * cores;
    if r.one > load_line {
        out.push(Pause { kind: PauseKind::Load, reading: tenths(r.one), release: tenths(RELEASE_LOAD * cores), mem: None });
    }
    if let Some(m) = mem_hold(held(PauseKind::Memory), r) {
        out.push(Pause { kind: PauseKind::Memory, reading: m.swap_used_mb, release: RELEASE_PAGEOUTS, mem: Some(m) });
    }
    if let Some(limit) = r.thermal {
        let release = (s.thermal_below + RELEASE_THERMAL_ABOVE).min(100);
        let line = if held(PauseKind::Thermal) { release } else { s.thermal_below };
        if limit < line {
            out.push(Pause { kind: PauseKind::Thermal, reading: limit, release, mem: None });
        }
    }
    out
}

/// A load hold at 14.2 on 8 cores, for tests that need one to carry.
/// The verbs this module answers to, each with the help it carries. `main` and
/// the help text are assembled from these; nothing in `main.rs` names them.
pub const VERBS: &[crate::verbs::Verb] = &[
    crate::verbs::Verb {
        names: &["throttle"],
        run: throttle,
        help: &[
            crate::verbs::Help {
                section: crate::verbs::Section::Plumbing,
                order: 120,
                text: r##"  wsp throttle [off|on|auto] [--json]
                                    how builds are held back for the person at
                                    the machine: niced, capped in jobs, and a
                                    slot for each heavy one across the fleet.
                                    `auto` (the default) holds it only while the
                                    person is at the machine; bare, it shows the
                                    mode, whether it is in force, the load and
                                    who is building. One cargo per tree is held
                                    in every mode"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Plumbing,
                order: 130,
                text: r##"  wsp throttle set slots=N jobs=N away=MINUTES   …the sizes (`auto` for the first two)"##,
            },
            crate::verbs::Help {
                section: crate::verbs::Section::Plumbing,
                order: 140,
                text: r##"  wsp throttle set hot-slots=N hot-jobs=N hot-below=PERCENT
                                    …what a thermally limited machine (the
                                    `pmset -g therm` CPU_Speed_Limit under
                                    PERCENT) is held to, in every mode"##,
            },
        ],
    },
];

#[cfg(any(test, feature = "test-support"))]
pub fn sample_pause() -> Pause {
    Pause { kind: PauseKind::Load, reading: 142, release: 80, mem: None }
}

fn hold_path(state: &Path) -> PathBuf {
    state.join("hold.json")
}

fn held_before(state: &Path) -> Vec<PauseKind> {
    let Some(v) = fs::read_to_string(hold_path(state)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Vec::new();
    };
    let words: Vec<&str> = v.get("held").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    PauseKind::ALL.into_iter().filter(|k| words.contains(&k.word())).collect()
}

/// Decide against what held last time and remember the answer. The state
/// directory is the machine's, so every process that asks sees one memory.
pub fn hold_step(state: &Path, r: &Reading, s: &Settings) -> Vec<Pause> {
    let was = held_before(state);
    let now = decide_hold(&was, r, s);
    let kinds: Vec<PauseKind> = now.iter().map(|h| h.kind).collect();
    if kinds != was {
        let words: Vec<&str> = kinds.iter().map(|k| k.word()).collect();
        let _ = crate::store::write_atomic(&hold_path(state), &json!({ "held": words }).to_string());
    }
    now
}

/// Percent of memory free, out of the last line of `memory_pressure`:
/// `System-wide memory free percentage: 57%`.
pub fn parse_mem_free(out: &str) -> Option<u32> {
    let line = out.lines().find(|l| l.contains("memory free percentage"))?;
    line.split(':').nth(1)?.trim().trim_end_matches('%').trim().parse().ok()
}

fn mem_free() -> Option<u32> {
    if let Some(m) = pinned() {
        return m["mem_free"].as_u64().map(|n| n as u32);
    }
    if cfg!(test) {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        return parse_meminfo_free(&std::fs::read_to_string("/proc/meminfo").ok()?);
    }
    #[cfg(not(target_os = "linux"))]
    {
    parse_mem_free(&LOCAL.memory_pressure()?)
    }
}

/// One `/proc/meminfo` field in kB.
fn meminfo_kb(meminfo: &str, key: &str) -> Option<u64> {
    meminfo.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse().ok())
}

/// Linux: percent of memory available, `MemAvailable / MemTotal`.
pub fn parse_meminfo_free(meminfo: &str) -> Option<u32> {
    let total = meminfo_kb(meminfo, "MemTotal")?;
    let avail = meminfo_kb(meminfo, "MemAvailable")?;
    (total > 0).then(|| (avail * 100 / total).min(100) as u32)
}

/// Linux: swap in MB, `(used, total)`, out of `/proc/meminfo`. No swap is
/// `(0, 0)`, as macOS reports it.
pub fn parse_meminfo_swap(meminfo: &str) -> Option<(u32, u32)> {
    let total = meminfo_kb(meminfo, "SwapTotal")?;
    let free = meminfo_kb(meminfo, "SwapFree")?;
    Some((((total.saturating_sub(free)) / 1024) as u32, (total / 1024) as u32))
}

/// Linux: pages swapped out since boot (4 KB), `pswpout` in `/proc/vmstat`.
pub fn parse_vmstat_pageouts(vmstat: &str) -> Option<u64> {
    vmstat.lines().find_map(|l| l.strip_prefix("pswpout ")?.trim().parse().ok())
}

/// Swap in MB, `(used, total)`, out of `sysctl vm.swapusage`:
/// `vm.swapusage: total = 8192.00M  used = 6553.50M  free = 1638.50M  (encrypted)`.
pub fn parse_swapusage(out: &str) -> Option<(u32, u32)> {
    let after = |key: &str| -> Option<u32> {
        let rest = out.split(key).nth(1)?.trim_start().strip_prefix('=')?.trim_start();
        let num: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let unit = rest[num.len()..].chars().next()?;
        let v: f64 = num.parse().ok()?;
        let mb = match unit {
            'K' => v / 1024.0,
            'M' => v,
            'G' => v * 1024.0,
            _ => return None,
        };
        Some(mb.round() as u32)
    };
    Some((after("used")?, after("total")?))
}

/// Pages paged out since boot, in 4 KB units, out of `vm_stat`:
/// `Mach Virtual Memory Statistics: (page size of 16384 bytes)` … `Pageouts:   12205611.`
pub fn parse_pageouts(out: &str) -> Option<u64> {
    let size: u64 = out
        .lines()
        .next()
        .and_then(|l| l.split("page size of").nth(1))
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(4096);
    let line = out.lines().find(|l| l.starts_with("Pageouts:"))?;
    let n: u64 = line.split(':').nth(1)?.trim().trim_end_matches('.').parse().ok()?;
    Some(n * size / 4096)
}

fn swap_now() -> Option<(u32, u32)> {
    if let Some(m) = pinned() {
        let n = |i: usize| m["swap"].get(i).and_then(Value::as_u64).map(|n| n as u32);
        return Some((n(0)?, n(1)?));
    }
    if cfg!(test) {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        return parse_meminfo_swap(&std::fs::read_to_string("/proc/meminfo").ok()?);
    }
    #[cfg(not(target_os = "linux"))]
    {
    parse_swapusage(&LOCAL.swap()?)
    }
}

fn pageouts_now() -> Option<u64> {
    if let Some(m) = pinned() {
        return m["pageouts"].as_u64();
    }
    if cfg!(test) {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        return parse_vmstat_pageouts(&std::fs::read_to_string("/proc/vmstat").ok()?);
    }
    #[cfg(not(target_os = "linux"))]
    {
    parse_pageouts(&LOCAL.pageouts()?)
    }
}

/// The last memory sample and the rates taken from it, in `mem.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct MemMark {
    at: u64,
    swap_used_mb: u32,
    pageouts: u64,
    growth_mb_min: Option<i64>,
    pageouts_min: Option<u32>,
}

fn mem_path(state: &Path) -> PathBuf {
    state.join("mem.json")
}

fn mem_mark_before(state: &Path) -> Option<MemMark> {
    let v: Value = serde_json::from_str(&fs::read_to_string(mem_path(state)).ok()?).ok()?;
    Some(MemMark {
        at: v.get("at")?.as_u64()?,
        swap_used_mb: v.get("swap_used_mb")?.as_u64()? as u32,
        pageouts: v.get("pageouts")?.as_u64()?,
        growth_mb_min: v.get("growth_mb_min").and_then(Value::as_i64),
        pageouts_min: v.get("pageouts_min").and_then(Value::as_u64).map(|n| n as u32),
    })
}

/// Take the rates for a sample at `now` (seconds) against the last mark, and
/// remember it. Closer than [`MEM_WINDOW_SECS`] to the last, the last rates
/// stand and the baseline stays, so a caller that asks every second reads the
/// rate over a window, not the noise of one tick. A mark older than
/// [`MEM_STALE_SECS`], or counters that went backwards (a reboot), give no rate.
/// Returns `(swap growth MB/min, pageouts/min)`.
fn mem_rates(state: &Path, now: u64, swap_used_mb: u32, pageouts: u64) -> (Option<i64>, Option<u32>) {
    let prev = mem_mark_before(state);
    if let Some(p) = prev {
        let dt = now.saturating_sub(p.at);
        if now >= p.at && dt < MEM_WINDOW_SECS {
            return (p.growth_mb_min, p.pageouts_min);
        }
    }
    let rates = prev
        .filter(|p| now > p.at && now - p.at <= MEM_STALE_SECS && pageouts >= p.pageouts)
        .map(|p| {
            let dt = (now - p.at) as f64;
            let growth = ((swap_used_mb as f64 - p.swap_used_mb as f64) * 60.0 / dt).round() as i64;
            let paged = ((pageouts - p.pageouts) as f64 * 60.0 / dt).round().min(u32::MAX as f64) as u32;
            (Some(growth), Some(paged))
        })
        .unwrap_or((None, None));
    let mark = json!({
        "at": now,
        "swap_used_mb": swap_used_mb,
        "pageouts": pageouts,
        "growth_mb_min": rates.0,
        "pageouts_min": rates.1,
    });
    let _ = crate::store::write_atomic(&mem_path(state), &mark.to_string());
    rates
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// An unreadable load reads as none, so the memory and the clock still count.
fn reading_now(state: &Path) -> Reading {
    let swap = swap_now();
    let (growth, paged) = match (swap, pageouts_now()) {
        (Some((used, _)), Some(po)) => mem_rates(state, unix_now(), used, po),
        _ => (None, None),
    };
    Reading {
        one: load_average().map_or(0.0, |l| l.0),
        cores: cores(),
        mem_free: mem_free(),
        swap,
        swap_growth_mb_min: growth,
        pageouts_min: paged,
        thermal: speed_limit(),
    }
}

/// How many times the readiness wait of a spawn is stretched at this load
/// (`wsp-335`): once per core's worth of load queued, from 1 to 4. A
/// `compound-956` agent never became ready inside sixty seconds at load about
/// 60 on 8 cores; the same agent is up in twenty on a quiet machine, so the
/// wait grows with the load rather than for everyone. The cap is four minutes:
/// past that the start is better ended and tried again on the backoff.
pub fn readiness_scale(one: f64, cores: usize) -> u32 {
    ((one / cores.max(1) as f64).ceil() as u32).clamp(1, 4)
}

/// [`readiness_scale`] for the machine as it is now. 1 when the load cannot be
/// read, and under test, where the clock is a dial and a load reading is noise.
pub fn readiness_scale_now() -> u32 {
    if cfg!(test) {
        return 1;
    }
    load_average().map_or(1, |(one, _, _)| readiness_scale(one, cores()))
}

/// The cores the throttle decides by (a pinned count first): what `wsp
/// install` sizes the manager's job capacities from too (wsp-056).
pub fn cores() -> usize {
    if let Some(n) = pinned().and_then(|m| m["cores"].as_u64()) {
        return n as usize;
    }
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

/// The `cargo` subcommand: the first word that is not a `+toolchain` or a flag.
fn subcommand(args: &[String]) -> Option<&str> {
    args.iter().map(String::as_str).find(|a| !a.starts_with('+') && !a.starts_with('-'))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    /// Compiles and finishes: holds the tree and takes a slot.
    Heavy,
    /// Compiles and may then stay up (`cargo run`): niced and capped like a
    /// heavy build, but holds nothing, so the compile it contains is not the
    /// unthrottled one and a long run does not hold the tree.
    Runs,
    Light,
}

pub fn weight(tool: &str, args: &[String]) -> Weight {
    if tool != "cargo" {
        return Weight::Heavy;
    }
    match subcommand(args) {
        // A probe for nextest builds nothing, and a check step makes one (wsp-527).
        Some("nextest") if args.iter().any(|a| a == "--version" || a == "-V") => Weight::Light,
        Some(s) if HEAVY.contains(&s) => Weight::Heavy,
        Some("run" | "r") => Weight::Runs,
        _ => Weight::Light,
    }
}

fn fnv(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The tree a build is in: the nearest ancestor with a `.git`, else the
/// directory itself. A worktree has a `.git` file, so each agent's tree is its
/// own.
pub fn tree_of(cwd: &Path) -> PathBuf {
    let start = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    start.ancestors().find(|d| d.join(".git").exists()).unwrap_or(&start).to_path_buf()
}

// ---- holds ------------------------------------------------------------------

fn builds_dir(state: &Path) -> PathBuf {
    state.join("builds")
}

fn record(task: &str, tool: &str, args: &[String], tree: &Path) -> Value {
    let cmd = std::iter::once(tool).chain(args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ");
    json!({
        "pid": std::process::id(),
        "task": task,
        "cmd": cmd.chars().take(80).collect::<String>(),
        "tree": tree.display().to_string(),
        "since": util::epoch_secs(),
    })
}

/// The job a hold's build runs as, under `WSP_JOBS=manager` (wsp-052): its
/// key, written into the hold before the job is asked for.
fn job_of(v: &Value) -> Option<JobKey> {
    serde_json::from_value(v.get("job")?.clone()).ok()
}

/// A hold's mark that its build runs in the shim's own process, with no
/// manager (wsp-1119) or outside the manager's tree root (wsp-361), so its pid,
/// not a job table, says it holds.
const HERE: &str = "here";

/// How long a hold whose job the manager's table does not hold yet is still
/// its holder's: the moment between taking the hold and `job.run`, and a run
/// refused `full` that waits. The holder keeps the file fresh while it waits
/// ([`touch`]), so only a holder gone before its job started outlives this.
const JOB_START_GRACE: Duration = Duration::from_secs(60);

fn age_of(path: &Path) -> Duration {
    fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).unwrap_or_default()
}

/// A hold's file marked fresh, for [`JOB_START_GRACE`].
fn touch(path: &Path) {
    if let Ok(f) = fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
}

/// Whether a hold's holder still holds it: a hold is a job's, judged by the
/// manager's job table, `table`. Its job running holds, its job ended does not,
/// and a job not in the table yet holds for [`JOB_START_GRACE`] after the file
/// was last marked. A table that could not be read says nothing, so every hold
/// with a job holds; a record with no job is nobody's.
pub(crate) fn live_by(table: Option<Vec<JobRow>>) -> impl Fn(&Path, &Value) -> bool {
    move |path: &Path, v: &Value| match (job_of(v), &table) {
        // A run in its shim's process is in no table the others read
        // (wsp-361, wsp-1119): its hold is its pid's.
        _ if v.get(HERE).and_then(Value::as_bool) == Some(true) => {
            v.get("pid").and_then(Value::as_u64).is_some_and(|p| crate::gc::alive(p as u32))
        }
        (Some(key), Some(t)) => match t.iter().find(|r| r.key == key) {
            Some(r) => r.state == JobState::Running,
            None => age_of(path) < JOB_START_GRACE,
        },
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// The job table of the host this machine's builds run on: the manager's,
/// or `wsp-host`'s in-process runner where there is no manager.
fn jobs_now(state: &Path) -> Option<Vec<JobRow>> {
    jobs_host(state).ok().and_then(|h| h.jobs().ok())
}

/// The holds' liveness now: the job table read once.
fn live_now(state: &Path) -> impl Fn(&Path, &Value) -> bool {
    live_by(jobs_now(state))
}

/// A hold taken. Dropping it releases the file, if it is still ours.
pub struct Hold {
    path: PathBuf,
    /// The job the hold was taken for, which is how it knows it is still ours.
    job: Value,
}

impl Hold {
    fn none() -> Hold {
        Hold { path: PathBuf::new(), job: Value::Null }
    }

    fn of(path: &Path, rec: &Value) -> Hold {
        Hold { path: path.to_path_buf(), job: rec.get("job").cloned().unwrap_or(Value::Null) }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mine = fs::read_to_string(&self.path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .is_some_and(|v| !self.job.is_null() && v.get("job") == Some(&self.job));
        if mine {
            let _ = fs::remove_file(&self.path);
        }
    }
}

enum Taken {
    Yours(Hold),
    HeldBy(Value),
}

/// Try for the hold at `path`, the current holder judged by `live`
/// ([`live_by`]): a file whose job has ended, or that never got its contents
/// and is old, is taken over under a mutex.
fn take_by(path: &Path, rec: &Value, live: &dyn Fn(&Path, &Value) -> bool) -> Taken {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let text = rec.to_string();
    match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut f) => {
            let _ = f.write_all(text.as_bytes());
            return Taken::Yours(Hold::of(path, rec));
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        // An unwritable state directory is not a reason to stop a build.
        Err(_) => return Taken::Yours(Hold::none()),
    }
    let current = || fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let age = || {
        fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).unwrap_or_default()
    };
    let stale = |v: &Option<Value>| match v {
        Some(v) => !live(path, v),
        None => age() > Duration::from_secs(5),
    };
    let seen = current();
    if !stale(&seen) {
        return Taken::HeldBy(seen.unwrap_or(Value::Null));
    }
    let mutex = path.with_extension("reclaim");
    if let Ok(m) = fs::metadata(&mutex) {
        if m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e > Duration::from_secs(10)) {
            let _ = fs::remove_file(&mutex);
        }
    }
    if fs::OpenOptions::new().write(true).create_new(true).open(&mutex).is_err() {
        return Taken::HeldBy(seen.unwrap_or(Value::Null));
    }
    let again = current();
    let out = match stale(&again) {
        true => match fs::write(path, &text) {
            Ok(()) => Taken::Yours(Hold::of(path, rec)),
            Err(_) => Taken::HeldBy(Value::Null),
        },
        false => Taken::HeldBy(again.unwrap_or(Value::Null)),
    };
    let _ = fs::remove_file(&mutex);
    out
}

fn tree_path(state: &Path, tree: &Path) -> PathBuf {
    builds_dir(state).join(format!("tree-{}", fnv(&tree.display().to_string())))
}

fn slot_path(state: &Path, n: usize) -> PathBuf {
    builds_dir(state).join(format!("slot-{n}"))
}

/// What a build in the line is told while it waits.
fn who(v: &Value) -> String {
    let task = v.get("task").and_then(Value::as_str).filter(|t| !t.is_empty()).unwrap_or("someone");
    let cmd = v.get("cmd").and_then(Value::as_str).unwrap_or("a build");
    match v.get("since").and_then(Value::as_i64) {
        Some(s) => format!("{task} `{cmd}` for {}", util::duration_human(util::epoch_secs() - s)),
        None => format!("{task} `{cmd}`"),
    }
}

// ---- running a build --------------------------------------------------------

/// Everything a build decision reads, so it can be made against a fake.
pub struct Ctx<'a> {
    pub state: &'a Path,
    pub cwd: PathBuf,
    pub path_var: String,
    pub task: String,
    pub cores: usize,
    pub idle: &'a dyn Fn() -> Option<u64>,
    /// `CPU_Speed_Limit` now, read at each decision: it moves with the build.
    pub thermal: &'a dyn Fn() -> Option<u32>,
    pub say: &'a dyn Fn(&str),
    pub poll: Duration,
    /// Set for a build already inside a hold.
    pub held: bool,
    /// The variable already in the build's environment, by name.
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// A line for the row's log, by row (`wsp-538`: the reason a member gave for
    /// a full suite).
    pub log: &'a dyn Fn(&str, &str),
    /// The row's body, by row: its `## Checks` and the barrier's failing tests,
    /// named in the refusal so the narrow path is the obvious one.
    pub body: &'a dyn Fn(&str) -> String,
}

/// What a member says to run a full suite anyway (`wsp-538`).
pub const FULL_SUITE_WHY: &str = "WSP_FULL_SUITE";

/// What the seat is, in `WSP_SEAT_KIND`: `member`, `verifier` or `check`.
/// Only a member is held to its row's own checks.
pub const SEAT_KIND: &str = "WSP_SEAT_KIND";

/// The row's log line for a full suite a member ran with a reason.
pub const FULL_SUITE_LOGGED: &str = "full suite run in this seat:";

/// Whether a command is a full-workspace run a member is asked to confirm:
/// `cargo test` / `cargo nextest run` with no filter (see [`is_full_suite`]), the
/// same over many packages (see [`is_many_packages`]), or the full
/// `npm run check` of a React tree.
pub fn is_gated_suite(tool: &str, args: &[String]) -> bool {
    is_whole_suite(tool, args) || is_many_packages(tool, args)
}

/// The run of everything: what [`asks_full_suite`] refuses in a row's text.
fn is_whole_suite(tool: &str, args: &[String]) -> bool {
    if tool == "npm" {
        return args.len() == 2 && args[0] == "run" && args[1] == "check";
    }
    // `--exclude` is a run over many packages, in either spelling (`wsp-1258`).
    is_full_suite(tool, args) && !args.iter().take_while(|a| *a != "--").any(|a| a.starts_with("--exclude="))
}

/// Whether a `cargo test` / `cargo nextest run` is narrowed by nothing but its
/// choice of many packages: naming two or more (`wsp-1257`), a `-p` glob, or
/// `--exclude` (`wsp-1258`). Each can be near the whole suite, so `-p` narrows
/// only a run of one. A filter or a target flag still narrows.
fn is_many_packages(tool: &str, args: &[String]) -> bool {
    let mut packages = std::collections::BTreeSet::new();
    let mut excludes = false;
    let mut others = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        // Past `--` the words are the test binary's, not cargo's.
        if a == "--" {
            others.push(a.clone());
            others.extend(it.by_ref().cloned());
            break;
        }
        // The package left out is the flag's value, not a filter.
        if a == "--exclude" || a.starts_with("--exclude=") {
            excludes = true;
            if a == "--exclude" {
                it.next();
            }
            continue;
        }
        let name = match a.as_str() {
            "-p" | "--package" => it.next().map(String::as_str),
            a => a.strip_prefix("--package=").or_else(|| a.strip_prefix("-p")).map(|v| v.trim_start_matches('=')),
        };
        match name {
            Some(n) => {
                packages.insert(n);
            }
            None => others.push(a.clone()),
        }
    }
    let many = excludes || packages.len() > 1 || packages.iter().any(|n| n.contains(['*', '?', '[']));
    many && is_full_suite(tool, &others)
}

/// The full-workspace command a piece of row text requires, if it does: a
/// backticked span (or a line) that is `cargo test` / `cargo nextest run` with no
/// filter, or the full `npm run check` (`wsp-538`). A done-when that says so
/// sends the member to the one run the barrier owns.
///
/// A run over named packages is not one, however many (`wsp-1257`): a row may
/// name it, and its member runs it as one of the row's `## Checks` lines.
pub fn asks_full_suite(text: &str) -> Option<String> {
    let mut cands: Vec<&str> = text.split('`').skip(1).step_by(2).collect();
    cands.extend(text.lines().map(|l| l.trim().trim_start_matches("$ ").trim_start_matches("verify").trim()));
    cands.into_iter().find_map(|c| {
        let words: Vec<String> = c.split_whitespace().map(|w| w.trim_end_matches(['.', ',', ';']).to_string()).collect();
        let (tool, rest) = words.split_first()?;
        let tool = tool.as_str();
        // A sentence that starts with a command's name is not a command: it
        // has to read as the command, whole (`cargo test` and its flags).
        let rest: Vec<String> = rest.iter().take_while(|w| w.starts_with('-') || matches!(w.as_str(), "run" | "nextest" | "test" | "t" | "check") || w.starts_with('+')).cloned().collect();
        let full = rest.len() + 1 == words.len() && is_whole_suite(tool, &rest);
        full.then(|| c.to_string())
    })
}

/// Why a row may not require a full-workspace run of its member.
pub fn full_suite_ask_refusal(found: &str) -> String {
    format!(
        "wsp: this asks the member to run `{found}`, the whole suite. The barrier runs it once per group; a row's done-when names the failing test and the scoped check instead (`cargo nextest run -E 'test(=<test>)'` or `wsp check <row>`). A person may still write one."
    )
}

/// The `## Checks` lines of a row, as written.
fn checks_of(body: &str) -> Vec<String> {
    let mut in_checks = false;
    let mut out = Vec::new();
    for l in body.lines() {
        if let Some(h) = l.strip_prefix("## ") {
            in_checks = h.trim() == "Checks";
            continue;
        }
        if in_checks && !l.trim().is_empty() {
            out.push(l.trim().to_string());
        }
    }
    out
}

/// Whether `tool args` is a command of one of the row's `## Checks` lines:
/// `label (time): command`, the command bare or in backticks, alone or one of
/// several joined by `&&`, `;` or a pipe.
fn is_row_check(body: &str, tool: &str, args: &[String]) -> bool {
    let run: Vec<&str> = std::iter::once(tool).chain(args.iter().map(String::as_str)).collect();
    checks_of(body).iter().any(|line| {
        let line = line.trim_start_matches("- ").trim_start_matches("* ");
        let command = line.split_once("): ").or_else(|| line.split_once(": ")).map_or(line, |(_, c)| c).trim();
        let command = command.strip_prefix('`').and_then(|c| c.split_once('`')).map_or(command, |(c, _)| c);
        // A quoted glob reaches the tool without its quotes.
        let words: Vec<&str> = command.split_whitespace().map(|w| w.trim_matches(['\'', '"'])).collect();
        words.split(|w| matches!(*w, "&&" | "||" | ";" | "|")).any(|simple| {
            // Variables set before it and redirects after it are the shell's.
            simple.iter().copied().skip_while(|w| !w.starts_with('-') && w.contains('=')).take_while(|w| !w.contains(['<', '>'])).eq(run.iter().copied())
        })
    })
}

/// The tests a nextest run in the row's body reports failing: `FAIL [ 0.2s] crate path::name`.
fn failing_tests(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in body.lines() {
        let l = l.trim().trim_start_matches("- ").trim();
        let Some(at) = l.find("FAIL [") else { continue };
        let Some(close) = l[at..].find(']') else { continue };
        let words: Vec<&str> = l[at + close + 1..].split_whitespace().collect();
        if let Some(name) = words.last().filter(|n| n.contains("::") || words.len() == 1) {
            let name = name.to_string();
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// What a member is told when it asks for the whole suite without a reason.
pub fn full_suite_refusal(body: &str) -> String {
    let mut m = format!(
        "wsp: refused. The barrier runs the full suite once per group; run your row's checks (`wsp check <row>`). Naming two or more packages, a `-p` glob or `--exclude`, with no filter, counts as the full suite, unless the command is one of your row's check lines. If this change needs the whole suite (it moves or renames a variable, path or env name; a shared module, a fixture every test reads, a build-wide setting), run it again with `{FULL_SUITE_WHY}=\"<why>\"`."
    );
    let checks = checks_of(body);
    if !checks.is_empty() {
        m.push_str("\nYour row's checks:");
        for c in checks.iter().take(8) {
            m.push_str(&format!("\n  {c}"));
        }
    }
    let failing = failing_tests(body);
    if !failing.is_empty() {
        m.push_str("\nA test the barrier saw fail, run alone:");
        for t in failing.iter().take(5) {
            m.push_str(&format!("\n  cargo nextest run -E 'test(={t})'"));
        }
    }
    m
}

fn shim_dir(state: &Path) -> PathBuf {
    state.join("shims")
}

/// The line every shim carries; a file that has it is wsp's, whichever state
/// directory it lives in.
const SHIM_MARK: &str = "# wsp's build throttle (wsp-331)";

/// Is `p` a shim wsp wrote? A temp `WSP_STATE` has its own shims dir, but the
/// `PATH` it inherits can still carry the real seat's; resolving to that one
/// runs `wsp throttle run` again, forever (wsp-367).
fn is_shim(p: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 160];
    let n = fs::File::open(p).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    String::from_utf8_lossy(&head[..n]).starts_with("#!/bin/sh\n") && String::from_utf8_lossy(&head[..n]).contains(SHIM_MARK)
}

/// `path` with every directory whose `tool` is a wsp shim left out: what a
/// child is given that must run the real tool, not send it to a manager again.
pub fn without_shims(tool: &str, path: &str) -> String {
    path.split(':').filter(|d| !is_shim(&Path::new(d).join(tool))).collect::<Vec<_>>().join(":")
}

/// The first `tool` on `path` that is not one of ours.
pub fn real_tool(tool: &str, path: &str, shims: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    path.split(':')
        .filter(|d| !d.is_empty() && Path::new(d) != shims)
        .map(|d| Path::new(d).join(tool))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) && !is_shim(p))
}

/// Whether `cargo test` is the whole suite: no filter, no target or package
/// narrowing it. Any bare word after the subcommand is a filter (or a flag's
/// value, which errs toward calling the run narrow, never the other way).
pub fn is_full_suite(tool: &str, args: &[String]) -> bool {
    if tool != "cargo" {
        return false;
    }
    // `cargo nextest run` is the same suite under a per-test timeout (wsp-440).
    let nextest = matches!(subcommand(args), Some("nextest"));
    if !nextest && !matches!(subcommand(args), Some("test" | "t")) {
        return false;
    }
    const NARROW: &[&str] = &["--lib", "--bins", "--bin", "--test", "--tests", "--doc", "--example", "--examples", "--bench", "--benches", "-p", "--package"];
    let at = args.iter().position(|a| !a.starts_with('+') && !a.starts_with('-')).unwrap_or(0);
    let mut rest = &args[at + 1..];
    if nextest {
        if rest.first().map(String::as_str) != Some("run") {
            return false;
        }
        rest = &rest[1..];
    }
    // `-pname` is `-p name`.
    !rest.iter().any(|a| !a.starts_with('-') || a.starts_with("-p") || NARROW.contains(&a.split('=').next().unwrap_or("")))
}

fn full_suite_dir(state: &Path) -> PathBuf {
    state.join("full-suite")
}

/// Note a full-suite `cargo test` started in a row's seat (`wsp-389`): the
/// suite is the barrier's, once per group. A check or the barrier's own run has
/// `WSP_*` stripped from its environment, so a task here is a member's or a
/// verifier's seat. One file per row, kept (the effort report sums `runs`),
/// with the runs by seat: `wsp wip` flags a seat that is in it, so a row
/// reopened into a new seat is not flagged for the last one's run.
fn note_full_suite(ctx: &Ctx) {
    let path = full_suite_dir(ctx.state).join(format!("{}.json", ctx.task));
    let old = fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or(Value::Null);
    let runs = old.get("runs").and_then(Value::as_u64).unwrap_or(0) + 1;
    let mut seats = old.get("seats").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(seat) = (ctx.env)(crate::base::seat::SEAT_ENV) {
        let n = seats.get(&seat).and_then(Value::as_u64).unwrap_or(0) + 1;
        seats.insert(seat, json!(n));
    }
    let _ = fs::create_dir_all(full_suite_dir(ctx.state));
    let rec = json!({
        "task": ctx.task, "runs": runs, "seats": seats, "since": util::epoch_secs(),
        "tree": tree_of(&ctx.cwd).display().to_string(),
    });
    let _ = crate::store::write_atomic(&path, &rec.to_string());
    (ctx.say)(
        "wsp: that is the full suite, and in a member's or verifier's seat it is noted (`wsp wip` says so). Run the tests for what you changed (`cargo nextest run -p <crate> <module>::`, one process per test, or `cargo test -p <crate> <module>::` where cargo-nextest is not installed); the full suite runs once per group, at the barrier.",
    );
}

fn full_suite_record(state: &Path, task: &str) -> Value {
    fs::read_to_string(full_suite_dir(state).join(format!("{task}.json")))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null)
}

/// How many full suites a row's seats have started, ever.
pub fn full_suite_runs(state: &Path, task: &str) -> u64 {
    full_suite_record(state, task).get("runs").and_then(Value::as_u64).unwrap_or(0)
}

/// The seats that have started a full suite.
pub fn full_suite_seats(state: &Path) -> std::collections::BTreeSet<String> {
    let Ok(rd) = fs::read_dir(full_suite_dir(state)) else { return Default::default() };
    rd.flatten()
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .filter_map(|t| serde_json::from_str::<Value>(&t).ok())
        .flat_map(|v| v.get("seats").and_then(Value::as_object).map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default())
        .collect()
}

/// Where `throttle run` sends an admitted build under `WSP_JOBS=manager`
/// (wsp-052): the manager on the host this shim runs on.
pub struct Jobs<'a> {
    pub host: &'a dyn crate::host::Host,
    /// The host the job runs on, as its manager names itself: this one. A
    /// job's place is never a path read on another machine.
    pub on: HostId,
    /// The manager's tree root, which the job's `dir` is relative to.
    pub tree_root: PathBuf,
    /// Where a run whose cwd is outside `tree_root` goes (wsp-361): `wsp-host`'s
    /// runner in this process, its root `/`, as on a host with no manager
    /// (wsp-346's rule for a check). The manager's jobs stay under its root;
    /// a seat's scratch and the shared check tree, under the state directory,
    /// run here rather than being refused. `None` refuses such a run, 126.
    pub outside: Option<&'a dyn crate::host::Host>,
    /// Whether `host` is the runner in this process, as with no manager
    /// (wsp-1119): no other shim reads its job table.
    pub inproc: bool,
    /// The caller's environment, which the job's is drawn from ([`job_env`]).
    pub env: Vec<(String, String)>,
    /// Where the job's output goes as it comes: the shim's own stdout.
    pub out: &'a (dyn Fn(&str) + Sync),
}

/// A job's bound when nothing else bounds it: today's in-process run has
/// none, and a day stands in for none (the manager's own job retention).
const JOB_TIMEOUT_SECS: u64 = 24 * 60 * 60;

/// The job class of a run: one that only reads the code (`check`, `clippy`)
/// is the manager's `check`, any other is a `build`.
pub fn job_class(tool: &str, args: &[String]) -> JobClass {
    match (tool, subcommand(args)) {
        ("cargo", Some("check" | "c" | "clippy")) => JobClass::Check,
        _ => JobClass::Build,
    }
}

/// The names of the caller's environment a job gets: `PATH`, `HOME`, `TERM`,
/// `CARGO_TERM_COLOR`, `CARGO_*`, `RUST*`, `SCCACHE_*`, and the `WSP_*` names
/// that hold no secret. Nothing else crosses, a token least of all.
pub fn job_env_allows(name: &str) -> bool {
    let secret = ["TOKEN", "SECRET", "KEY", "PASS", "AUTH", "CRED", "COOKIE"].iter().any(|w| name.contains(w));
    match name {
        "PATH" | "HOME" | "TERM" | "CARGO_TERM_COLOR" => true,
        _ if secret => false,
        _ => ["CARGO_", "RUST", "SCCACHE_", "WSP_"].iter().any(|p| name.starts_with(p)),
    }
}

/// The job's environment: the allowed names of `caller`, then what this run
/// sets (its hold, its job cap) over them, in name order.
pub fn job_env(caller: &[(String, String)], set: &[(String, String)]) -> Vec<(String, String)> {
    let mut env: BTreeMap<String, String> = caller.iter().filter(|(k, _)| job_env_allows(k)).cloned().collect();
    env.extend(set.iter().cloned());
    env.into_iter().collect()
}

/// The job's argv: `nice -n N` when niced, then `env -i K=V …` so the job
/// runs with [`job_env`] and nothing of the manager's own, then the tool.
pub fn job_argv(real: &Path, args: &[String], env: &[(String, String)], nice: Option<i32>) -> Vec<String> {
    let mut argv = Vec::new();
    if let Some(n) = nice {
        argv.extend(["nice".to_string(), "-n".to_string(), n.to_string()]);
    }
    argv.extend(["env".to_string(), "-i".to_string()]);
    argv.extend(env.iter().map(|(k, v)| format!("{k}={v}")));
    argv.push(real.display().to_string());
    argv.extend(args.iter().cloned());
    argv
}

/// The shim process that sent the throttle job named `job` ([`job_key_now`]),
/// while it waits for it. `None` for any other job's name.
pub fn shim_of(job: &str) -> Option<u32> {
    job.strip_prefix("throttle:")?.rsplit_once('.')?.1.parse().ok()
}

/// The run's key, made once: unique per run (wsp-040), under its row when
/// there is one. Its name ends in this process's pid ([`shim_of`]).
fn job_key_now(task: &str, tool: &str, args: &[String]) -> JobKey {
    let row = if task.is_empty() { "throttle" } else { task };
    let what = subcommand(args).unwrap_or(tool);
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    crate::host::job_key(row, 0, &format!("throttle:{what}@{at}.{}", std::process::id()))
}

/// Every run is a job on `jobs`' host, the manager's or `wsp-host`'s runner
/// in this process: the decision (the tree, the slot, the nice and the job
/// cap) is taken here, and the holds carry the job's key so their liveness is
/// read from the job table. A light run and a run inside a hold are jobs too,
/// with no slot.
pub fn run_on(ctx: &Ctx, jobs: &Jobs, tool: &str, args: &[String]) -> i32 {
    let settings = Settings::load(ctx.state);
    let shims = shim_dir(ctx.state);
    let Some(real) = real_tool(tool, &ctx.path_var, &shims) else {
        eprintln!("wsp: no `{tool}` on PATH past wsp's own shim");
        return 127;
    };
    // A run over several packages that the row lists as a check is its own
    // (`wsp-1257`): neither refused nor noted.
    let listed = || is_many_packages(tool, args) && is_row_check(&(ctx.body)(&ctx.task), tool, args);
    if !ctx.held && !ctx.task.is_empty() && is_gated_suite(tool, args) && !listed() {
        // A member confirms, with a reason, before the whole suite (`wsp-538`);
        // a verifier is noted as before, and a check or the barrier has no task.
        if (ctx.env)(SEAT_KIND).as_deref() == Some("member") {
            match (ctx.env)(FULL_SUITE_WHY).map(|w| w.trim().to_string()).filter(|w| !w.is_empty()) {
                Some(why) => (ctx.log)(&ctx.task, &format!("{FULL_SUITE_LOGGED} {why}")),
                None => {
                    (ctx.say)(&full_suite_refusal(&(ctx.body)(&ctx.task)));
                    return 2;
                }
            }
        }
        if tool == "cargo" {
            note_full_suite(ctx);
        }
    }
    let weight = weight(tool, args);
    let key = job_key_now(&ctx.task, tool, args);
    if ctx.held || weight == Weight::Light {
        let argv = job_argv(&real, args, &job_env(&jobs.env, &[]), None);
        return as_job(ctx, jobs, key, job_class(tool, args), argv, &[]);
    }
    let force = || {
        let idle = match settings.mode {
            Mode::Auto => (ctx.idle)(),
            _ => None,
        };
        in_force(settings.mode, idle, settings.away_minutes)
    };
    // A thermally limited machine is throughput, not politeness (`wsp-347`):
    // the slots and the job cap hold in every mode, `off` included, and the
    // nice stays the person's.
    let hot = || settings.is_hot((ctx.thermal)());
    let mut _holds = Vec::new();
    // The job table, read at each try: the holds are jobs.
    let table = || jobs.host.jobs().ok();
    let mut set: Vec<(String, String)> = Vec::new();
    if weight == Weight::Heavy {
        let tree = tree_of(&ctx.cwd);
        let mut rec = record(&ctx.task, tool, args, &tree);
        rec["job"] = serde_json::to_value(&key).unwrap_or(Value::Null);
        if runs_here(ctx, jobs) {
            rec[HERE] = Value::Bool(true);
        }
        // The tree first and the slot second: a build waiting on its own tree
        // must not be sitting on a slot somebody else could use.
        if tool == "cargo" {
            let mut grab = || take_by(&tree_path(ctx.state, &tree), &rec, &live_by(table()));
            _holds.push(wait_for(ctx, "its tree", &mut grab, None));
        }
        if force() || hot() {
            let fresh: Vec<PathBuf> = _holds.iter().map(|h: &Hold| h.path.clone()).collect();
            let mut grab = || {
                // A job's tree hold stays its own while it waits here.
                fresh.iter().for_each(|p| touch(p));
                let live = live_by(table());
                // Read at each try: a wait that began cool ends hot.
                let n = settings.slots_at(ctx.cores, hot());
                let mut seen = Value::Null;
                for i in 0..n {
                    match take_by(&slot_path(ctx.state, i), &rec, &live) {
                        Taken::Yours(h) => return Taken::Yours(h),
                        Taken::HeldBy(v) => seen = v,
                    }
                }
                Taken::HeldBy(seen)
            };
            _holds.push(wait_for(ctx, "a build slot", &mut grab, Some(&|| !force() && !hot())));
        }
        set.push((HELD.to_string(), tree.display().to_string()));
    }
    let mut niced = None;
    let limited = hot();
    if force() || limited {
        if force() {
            niced = Some(NICE);
        }
        if let Some(var) = settings.tools.get(tool) {
            let wanted = settings.jobs_at(ctx.cores, limited);
            let wanted = if force() && limited { wanted.min(settings.job_cap(ctx.cores)) } else { wanted };
            let theirs = (ctx.env)(var).and_then(|v| v.parse::<usize>().ok());
            let cap = theirs.map_or(wanted, |t| t.min(wanted)).to_string();
            set.push((var.clone(), cap));
        }
    }
    let argv = job_argv(&real, args, &job_env(&jobs.env, &set), niced);
    as_job(ctx, jobs, key, job_class(tool, args), argv, &_holds)
}

/// Set by ^C while a job runs: the shim's own process is not in the job's
/// process group, so the terminal's ^C reaches only the shim, which turns it
/// into `job.stop`.
static INTERRUPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn on_interrupt(_: i32) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// One `job.run` of `argv` at the shim's cwd on this host, its output to
/// [`Jobs::out`] as it comes, ^C turned into `job.stop`, and the shim's exit
/// the job's: its exit status (a tool's signal is the shell's 128+n), 130 for
/// a run ^C stopped, and 128+15 for a job its bound or a stop ended. A run
/// the manager refuses `full` waits and is asked again under the same key,
/// queued, not failed; any other refusal, and a silent manager, run nothing
/// here instead.
fn as_job(ctx: &Ctx, j: &Jobs, key: JobKey, class: JobClass, argv: Vec<String>, holds: &[Hold]) -> i32 {
    let (host, at) = match (crate::job_place::dir_under(&j.on, &ctx.cwd, &j.tree_root), j.outside) {
        (Some(at), _) => (j.host, at),
        // Outside the root: a job on the runner in this process, the cwd
        // where it is (wsp-361). Nothing crosses to the manager.
        (None, Some(here)) => {
            let Some(at) = crate::job_place::dir_under(&HostId(crate::job_place::trunk_host()), &ctx.cwd, Path::new("/")) else {
                (ctx.say)(&format!("wsp: {} is not a directory this process can run in; the build was not run", ctx.cwd.display()));
                return 126;
            };
            (here, at)
        }
        (None, None) => {
            (ctx.say)(&format!(
                "wsp: {} is not under the manager's tree root {}, so the build cannot run as its job (WSP_JOBS=manager)",
                ctx.cwd.display(),
                j.tree_root.display()
            ));
            return 126;
        }
    };
    let run = JobRun {
        key: key.clone(),
        class,
        argv,
        at: JobAt::Dir(at),
        timeout_secs: JOB_TIMEOUT_SECS,
        hung_after_secs: None,
        detach: false,
    };
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    INTERRUPTED.store(false, Ordering::SeqCst);
    // SAFETY: the handler stores to an atomic, which is async-signal-safe.
    unsafe {
        signal(2, on_interrupt as *const () as usize);
    }
    let out = j.out;
    let mut said_full = false;
    loop {
        let (ended, stopped) = std::thread::scope(|s| {
            let worker = s.spawn(|| host.run_job(&run, &mut |o| out(&o.text)));
            let mut stopped = false;
            while !worker.is_finished() {
                if !stopped && INTERRUPTED.load(Ordering::SeqCst) {
                    stopped = true;
                    let _ = host.stop_job(&run.key, crate::host::JOB_GRACE + Duration::from_secs(5));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            (worker.join().unwrap_or_else(|_| Err(JobError::Unanswered("the job's watcher panicked".into()))), stopped)
        });
        return match ended {
            Err(JobError::Refused { why: wsp_host_api::Refusal::Full, detail }) if !stopped && !INTERRUPTED.load(Ordering::SeqCst) => {
                if !said_full {
                    let class = format!("{class:?}").to_lowercase();
                    (ctx.say)(&format!("wsp: waiting for a {class} job slot at the manager ({detail}). Queued, not failed; this is wsp's build throttle"));
                    said_full = true;
                }
                holds.iter().for_each(|h| touch(&h.path));
                std::thread::sleep(ctx.poll);
                continue;
            }
            _ if stopped || INTERRUPTED.load(Ordering::SeqCst) => 130,
            Ok(e) => e.exit.unwrap_or(128 + 15),
            Err(e) => {
                (ctx.say)(&format!("wsp: the build was not run here instead: {e}"));
                126
            }
        };
    }
}

/// Whether `ctx`'s run is a job in this process: with no manager
/// ([`Jobs::inproc`]), or sent to [`Jobs::outside`], its cwd outside the
/// manager's tree root (wsp-361).
fn runs_here(ctx: &Ctx, j: &Jobs) -> bool {
    j.inproc || (j.outside.is_some() && crate::job_place::dir_under(&j.on, &ctx.cwd, &j.tree_root).is_none())
}

/// Keep trying until `attempt` is ours, saying who has it at the start and
/// each minute. `lifted` ends the wait for nothing when there is no longer
/// anything to wait for (`auto`, with the person gone), looked at every ten
/// polls rather than each because it may cost a process.
fn wait_for(ctx: &Ctx, what: &str, attempt: &mut dyn FnMut() -> Taken, lifted: Option<&dyn Fn() -> bool>) -> Hold {
    wait_loop(ctx.say, ctx.poll, what, attempt, lifted)
}

fn wait_loop(
    say: &dyn Fn(&str),
    poll: Duration,
    what: &str,
    attempt: &mut dyn FnMut() -> Taken,
    lifted: Option<&dyn Fn() -> bool>,
) -> Hold {
    let mut waited = Duration::ZERO;
    let mut next_say = Duration::ZERO;
    let mut polls = 0u32;
    loop {
        let held_by = match attempt() {
            Taken::Yours(h) => return h,
            Taken::HeldBy(v) => v,
        };
        if waited >= next_say {
            let by = match held_by {
                Value::Null => "another build".to_string(),
                v => who(&v),
            };
            say(&format!(
                "wsp: waiting for {what} — held by {by}. Queued, not failed; this is wsp's build throttle (`wsp throttle` shows it, `wsp throttle off` lifts the slots, not the one-build-per-tree hold)"
            ));
            next_say = waited + Duration::from_secs(60);
        }
        std::thread::sleep(poll);
        waited += poll;
        polls += 1;
        if polls % 10 == 0 && lifted.is_some_and(|l| l()) {
            return Hold::none();
        }
    }
}

/// `wsp throttle run <tool> args…`, before argument parsing: the args are the
/// tool's, flags and all.
pub fn run_raw(argv: &[String]) -> i32 {
    let Some((tool, args)) = argv.split_first() else {
        eprintln!("usage: wsp throttle run <tool> [args…]");
        return 2;
    };
    let store = Store::open();
    match manager_jobs(&store.state) {
        Ok(None) => {}
        Ok(Some(host)) => return run_raw_on(&store, host, tool, args),
        Err(why) => {
            eprintln!("wsp: {why}; the build was not run");
            return 126;
        }
    }
    // No manager (`WSP_JOBS=inproc`, or a host with none): the build is a job
    // on `wsp-host`'s runner in this process, the tree where it is.
    let idle = hid_idle_secs;
    let thermal = speed_limit;
    let say = |m: &str| eprintln!("{m}");
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let ctx = Ctx {
        state: &store.state,
        cwd: std::env::current_dir().unwrap_or_default(),
        path_var: std::env::var("PATH").unwrap_or_default(),
        task: std::env::var("WSP_TASK").unwrap_or_default(),
        cores: cores(),
        idle: &idle,
        thermal: &thermal,
        say: &say,
        poll: Duration::from_secs(1),
        held: std::env::var_os(HELD).is_some_and(|v| !v.is_empty()),
        env: &env,
        log: &|task, line| {
            if let Some(mut t) = store.find_task(task) {
                t.log(line);
                t.touch();
                let _ = store.save_task(&t);
            }
        },
        body: &|task| store.find_task(task).map(|t| t.body).unwrap_or_default(),
    };
    let host = inproc_anywhere(&store.state);
    let out = |text: &str| {
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(text.as_bytes());
        let _ = o.flush();
    };
    let jobs = Jobs { host, on: HostId(crate::job_place::trunk_host()), tree_root: PathBuf::from("/"), outside: None, inproc: true, env: std::env::vars().collect(), out: &out };
    run_on(&ctx, &jobs, tool, args)
}

/// The host `throttle run`'s admitted builds go to: under `WSP_JOBS=manager`,
/// the manager this host's record names (loopback, on the host the shim runs
/// on). `None` under `inproc`, and on a host with no manager record (the i5
/// before M2), which keeps today's in-process run. A manager that is recorded
/// and does not answer is "host silent", an error, and nothing is run here in
/// its place.
pub fn manager_jobs(state: &Path) -> Result<Option<&'static dyn crate::host::Host>, String> {
    use crate::host::{HostError, JobsChoice};
    match JobsChoice::from_env().map_err(|e| e.to_string())? {
        JobsChoice::Inproc => Ok(None),
        JobsChoice::Manager => match crate::host::choose_jobs(JobsChoice::Manager, state, env!("CARGO_PKG_VERSION")) {
            Ok(h) => Ok(Some(h)),
            Err(HostError::NoRecord(_)) => Ok(None),
            Err(e) => Err(format!("WSP_JOBS=manager: {e}")),
        },
    }
}

/// `wsp-host`'s runner in this process for `state`: its files under
/// `<state>/inproc` as `choose_jobs(Inproc)`'s are, and the tree root `/`, so a
/// build runs in the tree where it is (wsp-057's d1, as `check`'s steps do).
/// One per state, leaked once.
pub(crate) fn inproc_anywhere(state: &Path) -> &'static dyn crate::host::Host {
    use std::sync::{Mutex, OnceLock};
    static HOSTS: OnceLock<Mutex<BTreeMap<PathBuf, &'static crate::host::InProcess>>> = OnceLock::new();
    let mut map = HOSTS.get_or_init(|| Mutex::new(BTreeMap::new())).lock().unwrap_or_else(|e| e.into_inner());
    *map.entry(state.to_path_buf())
        .or_insert_with(|| Box::leak(Box::new(crate::host::InProcess::new().with_jobs(&state.join("inproc"), Path::new("/")))))
}

/// The host a build's holds are read from: the manager's, or the in-process
/// runner's where there is none.
pub(crate) fn jobs_host(state: &Path) -> Result<&'static dyn crate::host::Host, String> {
    Ok(manager_jobs(state)?.unwrap_or_else(|| inproc_anywhere(state)))
}

/// The decision's readings out of a beat, asked of `facts` at each read: the
/// person's idle time and the clock, as `ioreg` and `pmset` gave them before.
pub fn beat_idle(facts: &dyn Fn() -> Option<HostFacts>) -> impl Fn() -> Option<u64> + '_ {
    move || facts().and_then(|f| f.hid_idle_secs)
}

/// The clock out of a beat, as [`beat_idle`]: under 100% when limited.
pub fn beat_thermal(facts: &dyn Fn() -> Option<HostFacts>) -> impl Fn() -> Option<u32> + '_ {
    move || facts().as_ref().and_then(limit_of)
}

/// [`run_raw`] under `WSP_JOBS=manager`: the decision reads the manager's
/// beat (d1 Q11: wsp keeps the decision), the holds the job table, and an
/// admitted build is one `job.run` at the shim's cwd under the manager's tree
/// root as the running manager says it in its `hello` (wsp-427), not as
/// `jobs.json` wrote it.
fn run_raw_on(store: &Store, host: &'static dyn crate::host::Host, tool: &str, args: &[String]) -> i32 {
    let Some(on) = host.job_host() else {
        eprintln!("wsp: WSP_JOBS=manager and the manager did not say its host; the build was not run");
        return 126;
    };
    let facts = || host.facts();
    let (idle, thermal) = (beat_idle(&facts), beat_thermal(&facts));
    let cores = facts().map(|f| (f.cpus as usize).max(1)).unwrap_or_else(cores_unprobed);
    let say = |m: &str| eprintln!("{m}");
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let out = |text: &str| {
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(text.as_bytes());
        let _ = o.flush();
    };
    let ctx = Ctx {
        state: &store.state,
        cwd: std::env::current_dir().unwrap_or_default(),
        path_var: std::env::var("PATH").unwrap_or_default(),
        task: std::env::var("WSP_TASK").unwrap_or_default(),
        cores,
        idle: &idle,
        thermal: &thermal,
        say: &say,
        poll: Duration::from_secs(1),
        held: std::env::var_os(HELD).is_some_and(|v| !v.is_empty()),
        env: &env,
        log: &|task, line| {
            if let Some(mut t) = store.find_task(task) {
                t.log(line);
                t.touch();
                let _ = store.save_task(&t);
            }
        },
        body: &|task| store.find_task(task).map(|t| t.body).unwrap_or_default(),
    };
    let tree_root = crate::job_place::jobs_tree_root(host, &store.state);
    let outside = Some(inproc_anywhere(&store.state));
    let jobs = Jobs { host, on, tree_root, outside, inproc: false, env: std::env::vars().collect(), out: &out };
    run_on(&ctx, &jobs, tool, args)
}

// ---- the shims, and the seat's PATH -----------------------------------------

fn shim_text(tool: &str) -> String {
    format!(
        "#!/bin/sh\n\
         # wsp's build throttle (wsp-331): `wsp throttle` says what it is doing.\n\
         if command -v wsp >/dev/null 2>&1; then exec wsp throttle run {tool} \"$@\"; fi\n\
         d=$(cd \"$(dirname \"$0\")\" && pwd)\n\
         PATH=$(printf %s \"$PATH\" | tr ':' '\\n' | grep -vx \"$d\" | paste -sd: -)\n\
         exec {tool} \"$@\"\n"
    )
}

/// Write the shims the settings name, leaving a right one alone.
pub fn ensure_shims(state: &Path, settings: &Settings) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = shim_dir(state);
    let _ = fs::create_dir_all(&dir);
    for tool in settings.tools.keys() {
        let path = dir.join(tool);
        let text = shim_text(tool);
        if fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
            continue;
        }
        if crate::store::write_atomic(&path, &text).is_ok() {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
        }
    }
    dir
}

/// What a spawned seat's environment gets: the shims first on `PATH`.
///
/// Only when the spawner's own `PATH` finds a real tool for a shim. A
/// launchd-started daemon has a thin `PATH` and the seat's shell has the
/// person's; replacing the second with the first would take cargo away. When
/// there is nothing to wrap, nothing is set.
pub fn seat_env() -> BTreeMap<String, String> {
    let state = match std::env::var_os("WSP_STATE") {
        Some(v) => PathBuf::from(v),
        // A test that has not isolated itself must not write shims into the
        // live state directory.
        None if cfg!(test) => return BTreeMap::new(),
        None => Store::default_state(),
    };
    seat_env_in(&state, &std::env::var("PATH").unwrap_or_default())
}

pub fn seat_env_in(state: &Path, path: &str) -> BTreeMap<String, String> {
    let settings = Settings::load(state);
    let shims = shim_dir(state);
    if !settings.tools.keys().any(|t| real_tool(t, path, &shims).is_some()) {
        return BTreeMap::new();
    }
    let dir = ensure_shims(state, &settings);
    let rest: Vec<&str> = path.split(':').filter(|d| !d.is_empty() && Path::new(d) != dir).collect();
    BTreeMap::from([("PATH".to_string(), format!("{}:{}", dir.display(), rest.join(":")))])
}

// ---- seeing it ----------------------------------------------------------------

pub struct Build {
    pub holder: Value,
    pub slot: Option<usize>,
}

pub struct View {
    pub settings: Settings,
    pub idle: Option<u64>,
    pub in_force: bool,
    pub cores: usize,
    pub load: Option<(f64, f64, f64)>,
    /// `CPU_Speed_Limit`, percent of the rated clock; `None` where there is no
    /// `pmset`.
    pub thermal: Option<u32>,
    pub builds: Vec<Build>,
    /// The check slots in use and the checks queued for one (`wsp-668`).
    pub checks: Checks,
    pub shims: PathBuf,
}

/// Who holds the check slots, by slot, and who waits for one.
#[derive(Clone, Debug, Default)]
pub struct Checks {
    pub running: Vec<(usize, Value)>,
    pub waiting: Vec<Value>,
}

impl View {
    /// The throttle as it stands. Under `WSP_JOBS=manager` the machine is the
    /// manager's beat and each hold is judged by its job table ([`View::of_host`]).
    pub fn read(state: &Path) -> View {
        if let Ok(Some(host)) = manager_jobs(state) {
            return View::of_host(state, host);
        }
        let settings = Settings::load(state);
        let idle = match settings.mode {
            Mode::Auto => hid_idle_secs(),
            _ => None,
        };
        let in_force = in_force(settings.mode, idle, settings.away_minutes);
        View {
            settings,
            idle,
            in_force,
            cores: cores(),
            load: load_average(),
            thermal: speed_limit(),
            builds: builds_by(state, &live_by(jobs_now(state))),
            checks: checks_by(state, &live_by(jobs_now(state))),
            shims: shim_dir(state),
        }
    }

    /// [`View::read`] under `WSP_JOBS=manager` (wsp-052): the load, cores,
    /// clock and the person's idle time from the manager's last beat, each
    /// hold from its job table. No `sysctl`, `pmset`, `ioreg` or `kill` here;
    /// with no beat yet, no load and no clock are read, and `auto` holds.
    pub fn of_host(state: &Path, host: &dyn crate::host::Host) -> View {
        let f = host.facts();
        let given = match &f {
            Some(f) => Given { speed_limit: limit_of(f), ..Given::of_facts(f) },
            None => Given { load1: 0.0, cores: cores_unprobed(), speed_limit: None },
        };
        let mut v = View::of_live(state, given, f.as_ref().and_then(|f| f.hid_idle_secs), &live_by(host.jobs().ok()));
        v.load = f.as_ref().map(loads_of);
        v
    }

    /// [`View::read`] with the machine's facts handed in ([`Given`]): the
    /// person's idle time is not read, so `auto` reads as in force.
    pub fn given(state: &Path, g: Given) -> View {
        View::of_beat(state, g, None)
    }

    /// [`View::given`] with the person's idle time handed in as well (a beat's
    /// `hid_idle_secs`, read under `auto` only, as [`View::read`] reads it),
    /// and each build holder's liveness read from the job table: for `wip` through
    /// the API, which reads the machine from the manager's beat and runs no
    /// child (wsp-076).
    /// A hold is judged by the job table of the host its build ran on
    /// ([`live_by`], wsp-052).
    pub fn of_beat(state: &Path, g: Given, idle_secs: Option<u64>) -> View {
        View::of_live(state, g, idle_secs, &live_now(state))
    }

    fn of_live(state: &Path, g: Given, idle_secs: Option<u64>, live: &dyn Fn(&Path, &Value) -> bool) -> View {
        let settings = Settings::load(state);
        let idle = match settings.mode {
            Mode::Auto => idle_secs,
            _ => None,
        };
        let in_force = in_force(settings.mode, idle, settings.away_minutes);
        View {
            settings,
            idle,
            in_force,
            cores: g.cores.max(1),
            load: Some((g.load1, g.load1, g.load1)),
            thermal: g.speed_limit,
            builds: builds_by(state, live),
            checks: checks_by(state, live),
            shims: shim_dir(state),
        }
    }

    pub fn load_warning(&self) -> bool {
        self.load.is_some_and(|(one, five, _)| load_high(one, five, self.cores))
    }

    /// Thermally limited now (`wsp-347`): in every mode, the slots and jobs
    /// are the hot ones.
    pub fn hot(&self) -> bool {
        self.settings.is_hot(self.thermal)
    }

    fn thermal_sentence(&self, agent_cap: Option<usize>) -> String {
        let s = &self.settings;
        let limit = self.thermal.unwrap_or(100);
        let mut out = format!(
            "the CPU is thermally limited to {limit}% of its clock (under {}%), so builds are held to {} at once and {} job{} each in every mode — more parallel builds add heat and finish fewer",
            s.thermal_below,
            s.slots_at(self.cores, true),
            s.jobs_at(self.cores, true),
            if s.jobs_at(self.cores, true) == 1 { "" } else { "s" },
        );
        let want = s.hot_agents(self.cores);
        if agent_cap.is_none_or(|c| c > want) {
            out.push_str(&format!("; fewer agents at once would help: `wsp machine set seat agents={want}`"));
        }
        out
    }

    /// Whatever is wrong with the machine worth a warning line: the load, the
    /// clock, or both.
    pub fn warning(&self, agent_cap: Option<usize>) -> Option<String> {
        let parts: Vec<String> = [
            self.load_warning().then(|| self.load_sentence()),
            self.hot().then(|| self.thermal_sentence(agent_cap)),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join("; "))
    }

    fn thermal_cell(&self) -> Option<String> {
        self.thermal.map(|l| match self.hot() {
            true => format!("cpu clock {l}% — thermally limited"),
            false => format!("cpu clock {l}%"),
        })
    }

    fn force_line(&self) -> String {
        let s = &self.settings;
        match (s.mode, self.in_force) {
            (Mode::Off, _) if self.hot() => "off — builds run at full priority, but the CPU is thermally limited, so slots and jobs hold".into(),
            (Mode::Off, _) => "off — builds run at full priority, uncapped, with no slot".into(),
            (Mode::On, _) => "on — in force".into(),
            (Mode::Auto, true) => match self.idle {
                Some(i) => format!("auto — in force, the person is here (idle {})", util::duration_human(i as i64)),
                None => "auto — in force, idle time unreadable so assuming the person is here".into(),
            },
            (Mode::Auto, false) => format!(
                "auto — not in force, away {} (back under {}m)",
                util::duration_human(self.idle.unwrap_or(0) as i64),
                s.away_minutes
            ),
        }
    }

    pub fn render(&self) -> String {
        let s = &self.settings;
        let mut out = vec![format!("throttle: {}", self.force_line())];
        out.push(format!(
            "  when in force: builds niced +{NICE}, {} job{} each, {} at once machine-wide ({} cores)",
            s.job_cap(self.cores),
            if s.job_cap(self.cores) == 1 { "" } else { "s" },
            s.slot_count(self.cores),
            self.cores
        ));
        if self.hot() {
            out.push(format!(
                "  thermally limited, so in every mode: {} at once machine-wide, {} job{} each",
                s.slots_at(self.cores, true),
                s.jobs_at(self.cores, true),
                if s.jobs_at(self.cores, true) == 1 { "" } else { "s" },
            ));
        }
        let hot = self.hot();
        out.push(format!(
            "  checks: {} at once machine-wide{}",
            s.check_slots_at(self.cores, hot),
            if hot { " (the clock is limited)" } else { "" }
        ));
        out.push("  always: one cargo build per tree".into());
        out.push(format!("  shims: {} (first on every spawned seat's PATH)", util::contract(&self.shims)));
        if let Some((a, b, c)) = self.load {
            out.push(format!("load: {a:.1} {b:.1} {c:.1} on {} cores", self.cores));
        }
        if let Some(c) = self.thermal_cell() {
            out.push(format!("thermal: {c} (limited under {}%)", s.thermal_below));
        }
        if self.load_warning() {
            out.push(format!("  ⚠ {}", self.load_sentence()));
        }
        match self.builds.is_empty() {
            true => out.push("builds running: none".into()),
            false => {
                out.push("builds running:".into());
                for b in &self.builds {
                    let slot = b.slot.map_or(String::new(), |n| format!("  [slot {}/{}]", n + 1, s.slot_count(self.cores)));
                    let tree = b.holder.get("tree").and_then(Value::as_str).unwrap_or("");
                    out.push(format!("  {}  {}{slot}", who(&b.holder), util::contract(Path::new(tree))));
                }
            }
        }
        for (n, h) in &self.checks.running {
            out.push(format!("  check slot {}/{}  {}", n + 1, s.check_slots_at(self.cores, hot), who(h)));
        }
        for h in &self.checks.waiting {
            out.push(format!("  waiting for a check slot  {}", who(h)));
        }
        out.join("\n")
    }

    /// The one line `wsp wip` and `wsp watch --status` carry in every mode: the
    /// mode, whether it holds this minute, and who is building.
    pub fn status_line(&self) -> String {
        let building = match self.builds.is_empty() {
            true => String::new(),
            false => format!(
                " · building: {}",
                self.builds.iter().map(|b| who(&b.holder)).collect::<Vec<_>>().join("; ")
            ),
        };
        let thermal = self.thermal_cell().map_or(String::new(), |c| format!(" · {c}"));
        let slots = self.settings.check_slots_at(self.cores, self.hot());
        let mut checks = format!(" · check slots {}/{slots}", self.checks.running.len());
        if !self.checks.waiting.is_empty() {
            checks.push_str(&format!(
                ", waiting: {}",
                self.checks.waiting.iter().map(who).collect::<Vec<_>>().join("; ")
            ));
        }
        format!("throttle: {}{thermal}{checks}{building}", self.force_line())
    }

    fn load_sentence(&self) -> String {
        let (one, five, _) = self.load.unwrap_or_default();
        let names: Vec<String> = self.builds.iter().map(|b| who(&b.holder)).collect();
        let building = match names.is_empty() {
            true => "no wsp-run build is among it".to_string(),
            false => format!("builds running: {}", names.join("; ")),
        };
        format!(
            "load is {one:.1} (1m) and {five:.1} (5m) on {} cores, over {LOAD_FACTOR}x for a while — hold off heavy runs; {building}",
            self.cores
        )
    }
}

fn builds_by(state: &Path, live: &dyn Fn(&Path, &Value) -> bool) -> Vec<Build> {
    let read = |name: &str| -> Vec<(String, Value)> {
        let mut v: Vec<(String, Value)> = fs::read_dir(builds_dir(state))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(name))
            .filter_map(|e| {
                let v: Value = serde_json::from_str(&fs::read_to_string(e.path()).ok()?).ok()?;
                live(&e.path(), &v).then(|| (e.file_name().to_string_lossy().to_string(), v))
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    };
    let slots = read("slot-");
    let mut out: Vec<Build> = read("tree-").into_iter().map(|(_, h)| Build { holder: h, slot: None }).collect();
    for (name, h) in slots {
        let n: usize = name.trim_start_matches("slot-").parse().unwrap_or(0);
        match out.iter_mut().find(|b| job_of(&b.holder) == job_of(&h)) {
            Some(b) => b.slot = Some(n),
            None => out.push(Build { holder: h, slot: Some(n) }),
        }
    }
    out
}

fn checks_by(state: &Path, live: &dyn Fn(&Path, &Value) -> bool) -> Checks {
    let mut out = Checks::default();
    for e in fs::read_dir(builds_dir(state)).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(v) = fs::read_to_string(e.path()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
        if !live(&e.path(), &v) {
            continue;
        }
        if let Some(n) = name.strip_prefix("check-").and_then(|n| n.parse::<usize>().ok()) {
            out.running.push((n, v));
        } else if name.starts_with("waiting-") && !name.ends_with(".reclaim") {
            out.waiting.push(v);
        }
    }
    out.running.sort_by_key(|(n, _)| *n);
    out.waiting.sort_by_key(|v| v.get("since").and_then(Value::as_i64).unwrap_or(0));
    out
}

/// The warning alone, for `wsp wip`: absent while the machine is fine.
pub fn loud(store: &Store) -> Option<String> {
    View::read(&store.state).warning(store.seat_cap())
}

/// What holds new work back now, the first reading, for what waits on the
/// machine (`wsp-383`). Decided on the recent load, memory and clock with
/// hysteresis (`wsp-447`), not on the warning [`loud`] words. Never under
/// test, where a reading is noise; [`hold_step`] is what the tests drive.
pub fn holding_back(store: &Store) -> Option<Pause> {
    if cfg!(test) {
        return None;
    }
    let s = Settings::load(&store.state);
    hold_step(&store.state, &reading_now(&store.state), &s).into_iter().next()
}

/// The memory readings as `wsp throttle --json` carries them, and which, if
/// any, is holding. Blank under test, like [`holding_back`].
/// `throttle --json`'s input, as `wsp-view` takes it (wsp-743: the daemon's
/// `throttle` reading is this, read afresh).
pub fn view(store: &Store) -> wsp_view::throttle::Throttle {
    view_of(store, &View::read(&store.state))
}

fn view_of(store: &Store, v: &View) -> wsp_view::throttle::Throttle {
    wsp_view::throttle::Throttle {
        mode: v.settings.mode.word().to_string(),
        in_force: v.in_force,
        idle_secs: v.idle,
        cores: v.cores,
        slots: v.settings.slot_count(v.cores),
        jobs: v.settings.job_cap(v.cores),
        load: v.load,
        load_warning: v.load_warning(),
        memory: memory_json(store),
        cpu_speed_limit: v.thermal,
        thermal_below: v.settings.thermal_below,
        thermally_limited: v.hot(),
        hot_slots: v.settings.slots_at(v.cores, true),
        hot_jobs: v.settings.jobs_at(v.cores, true),
        suggested_agents: v.hot().then(|| v.settings.hot_agents(v.cores)),
        agents: store.seat_cap(),
        builds: v.builds.iter().map(|b| (b.holder.clone(), b.slot)).collect(),
    }
}

pub fn memory_json(store: &Store) -> Value {
    if cfg!(test) {
        return Value::Null;
    }
    let s = Settings::load(&store.state);
    let r = reading_now(&store.state);
    let held = hold_step(&store.state, &r, &s).into_iter().find(|h| h.kind == PauseKind::Memory);
    wsp_view::throttle::memory_json(&wsp_view::throttle::Memory {
        free_percent: r.mem_free,
        swap: r.swap,
        swap_growth_mb_min: r.swap_growth_mb_min,
        pageouts_min: r.pageouts_min,
        held_text: held.map(|h| h.text()),
    })
}

/// [`View::status_line`], for the surfaces that are not `wsp throttle`.
pub fn status_line(store: &Store) -> String {
    View::read(&store.state).status_line()
}

pub fn health(store: &Store, notes: &mut Vec<String>) {
    let v = View::read(&store.state);
    notes.push(format!("build throttle {}", v.force_line()));
    if let Some(w) = v.warning(store.seat_cap()) {
        notes.push(format!("⚠ {w}"));
    }
}

/// Whether the load warning is up, per store (keyed by its state directory),
/// so [`warn`] logs only the edge. Per store rather than one flag for the
/// process: tests that each open their own isolated store in one test binary
/// do not see each other's edge (wsp-116).
static WARNED: std::sync::Mutex<BTreeMap<PathBuf, bool>> = std::sync::Mutex::new(BTreeMap::new());

/// The daemon's half: drop holds whose job has ended, and log the load
/// warning when it starts and when it clears. Not under test; [`reap_by`] and
/// [`View`] are.
pub fn tidy(store: &Store) {
    if cfg!(test) {
        return;
    }
    reap_by(&store.state, &live_now(&store.state));
    warn(store, &View::read(&store.state));
}

/// The facts a manager's beat carries, in place of this process's own
/// `sysctl` and `pmset` (`docs/agent-manager.md` 4.3; wsp-028).
#[derive(Clone, Copy, Debug)]
pub struct Given {
    /// The one-minute load. The beat carries no five-minute one, so the
    /// warning's "for a while" is the one-minute load alone here.
    pub load1: f64,
    pub cores: usize,
    /// The thermal state as a `CPU_Speed_Limit`: the top of its band.
    pub speed_limit: Option<u32>,
}

impl Given {
    /// A beat's facts as the throttle reads them: the one-minute load, the
    /// cores, and the clock as its `CPU_Speed_Limit`, or, from a manager that
    /// sends no percent, the top of its thermal state's band
    /// (`wsp_host::facts::parse_thermal`'s bands).
    pub fn of_facts(f: &HostFacts) -> Given {
        Given {
            load1: f.load_centi as f64 / 100.0,
            cores: (f.cpus as usize).max(1),
            speed_limit: Some(f.speed_limit_pct.unwrap_or(match f.thermal {
                Thermal::Nominal => 100,
                Thermal::Fair => 99,
                Thermal::Serious => 79,
                Thermal::Critical => 49,
            })),
        }
    }
}

/// The clock a beat says, as `pmset` would have: a limit under 100%, and no
/// cell for an unlimited clock (the beat says 100 where `pmset` records none).
fn limit_of(f: &HostFacts) -> Option<u32> {
    limited(Given::of_facts(f).speed_limit)
}

/// The three load averages a beat says; a five- or fifteen-minute one it does
/// not carry reads as the shorter one.
fn loads_of(f: &HostFacts) -> (f64, f64, f64) {
    let centi = |c: u32| c as f64 / 100.0;
    let one = centi(f.load_centi);
    let five = f.load5_centi.map(centi).unwrap_or(one);
    (one, five, f.load15_centi.map(centi).unwrap_or(five))
}

/// The cores as this process knows them without asking anything.
fn cores_unprobed() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

/// [`tidy`] over `given` rather than a reading of its own: no `sysctl`, no
/// `pmset`, no `ioreg`. Under test as well, because nothing here probes.
pub fn tidy_given(store: &Store, given: Option<Given>) {
    if !cfg!(test) {
        reap_by(&store.state, &live_now(&store.state));
    }
    // Nothing folded yet is no reading, and no warning edge either way.
    let Some(g) = given else { return };
    warn(store, &View::given(&store.state, g));
}

fn warn(store: &Store, v: &View) {
    let warning = v.warning(store.seat_cap());
    let was = {
        let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
        warned.insert(store.state.clone(), warning.is_some()).unwrap_or(false)
    };
    if warning.is_some() != was {
        match warning {
            Some(w) => crate::store::log_line(store, &w),
            None => crate::store::log_line(store, "load and clock are back under the warning line"),
        }
    }
}

/// Drop the holds `live` ([`live_by`]) says are nobody's.
fn reap_by(state: &Path, live: &dyn Fn(&Path, &Value) -> bool) -> usize {
    let mut n = 0;
    for e in fs::read_dir(builds_dir(state)).into_iter().flatten().flatten() {
        let path = e.path();
        if path.extension().is_some() {
            continue;
        }
        let dead = match fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
            Some(v) => !live(&path, &v),
            None => false,
        };
        if dead && fs::remove_file(&path).is_ok() {
            n += 1;
        }
    }
    n
}

// ---- the verb -----------------------------------------------------------------

pub fn throttle(store: &Store, args: &Args) -> i32 {
    let mut s = Settings::load(&store.state);
    let words: Vec<&str> = args.rest.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] => {}
        [m @ ("off" | "on" | "auto")] => {
            s.mode = Mode::parse(m).unwrap_or(Mode::Auto);
            if let Err(e) = s.save(&store.state) {
                eprintln!("wsp: could not write the throttle setting: {e}");
                return 1;
            }
        }
        ["set", pairs @ ..] if !pairs.is_empty() => {
            for p in pairs {
                let Some((k, v)) = p.split_once('=') else {
                    eprintln!("wsp: `{p}` is not k=v — slots=N jobs=N checks=N hot-slots=N hot-jobs=N hot-below=PERCENT away=MINUTES; `auto` for the counts");
                    return 2;
                };
                let n = || v.parse::<usize>().ok().filter(|n| *n > 0);
                match (k, v) {
                    ("slots", "auto") => s.slots = None,
                    ("jobs", "auto") => s.jobs = None,
                    ("slots", _) => match n() {
                        Some(n) => s.slots = Some(n),
                        None => return bad(k, v),
                    },
                    ("jobs", _) => match n() {
                        Some(n) => s.jobs = Some(n),
                        None => return bad(k, v),
                    },
                    ("hot-slots", "auto") => s.hot_slots = None,
                    ("hot-jobs", "auto") => s.hot_jobs = None,
                    ("hot-slots", _) => match n() {
                        Some(n) => s.hot_slots = Some(n),
                        None => return bad(k, v),
                    },
                    ("hot-jobs", _) => match n() {
                        Some(n) => s.hot_jobs = Some(n),
                        None => return bad(k, v),
                    },
                    ("checks", "auto") => s.checks = None,
                    ("checks", _) => match n() {
                        Some(n) => s.checks = Some(n),
                        None => return bad(k, v),
                    },
                    ("hot-below", _) => match v.parse::<u32>() {
                        Ok(n) if n <= 100 => s.thermal_below = n,
                        _ => return bad(k, v),
                    },
                    ("away", _) => match v.parse::<u64>() {
                        Ok(n) => s.away_minutes = n,
                        Err(_) => return bad(k, v),
                    },
                    _ => {
                        eprintln!("wsp: no throttle setting `{k}` — slots, jobs, checks, away, hot-slots, hot-jobs, hot-below");
                        return 2;
                    }
                }
            }
            if let Err(e) = s.save(&store.state) {
                eprintln!("wsp: could not write the throttle setting: {e}");
                return 1;
            }
        }
        _ => {
            eprintln!("usage: wsp throttle [off|on|auto | set slots=N jobs=N hot-slots=N hot-jobs=N hot-below=PERCENT away=MINUTES]   (bare: what it is doing now)");
            return 2;
        }
    }
    ensure_shims(&store.state, &s);
    match args.json() {
        true => println!("{}", serde_json::to_string_pretty(&document(store)).unwrap_or_default()),
        false => {
            let v = View::read(&store.state);
            println!("{}", v.render());
            match holding_back(store) {
                Some(h) => println!("new work: held — {}", h.text().trim_start_matches("throttle: ")),
                None => println!("new work: not held (1-minute load, memory and clock are all fine)"),
            }
            let cap = store.seat_cap();
            let want = v.settings.hot_agents(v.cores);
            if v.hot() && cap.is_none_or(|c| c > want) {
                println!(
                    "agents: {} — the machine is thermally limited; fewer agents at once would help: wsp machine set seat agents={want}",
                    cap.map_or("no cap".to_string(), |c| format!("capped at {c}"))
                );
            }
        }
    }
    0
}

/// `wsp throttle --json`'s document, as of now: what the bare verb prints
/// under `--json`, and what the API's `throttle` verb answers (wsp-307).
pub fn document(store: &Store) -> Value {
    let v = View::read(&store.state);
    wsp_view::throttle::json(&wsp_view::throttle::Throttle {
        mode: v.settings.mode.word().to_string(),
        in_force: v.in_force,
        idle_secs: v.idle,
        cores: v.cores,
        slots: v.settings.slot_count(v.cores),
        jobs: v.settings.job_cap(v.cores),
        load: v.load,
        load_warning: v.load_warning(),
        memory: memory_json(store),
        cpu_speed_limit: v.thermal,
        thermal_below: v.settings.thermal_below,
        thermally_limited: v.hot(),
        hot_slots: v.settings.slots_at(v.cores, true),
        hot_jobs: v.settings.jobs_at(v.cores, true),
        suggested_agents: v.hot().then(|| v.settings.hot_agents(v.cores)),
        agents: store.seat_cap(),
        builds: v.builds.iter().map(|b| (b.holder.clone(), b.slot)).collect(),
    })
}

fn bad(k: &str, v: &str) -> i32 {
    eprintln!("wsp: `{k}={v}` is not a number worth setting");
    2
}

#[cfg(test)]
mod tests {
    #[test]
    fn linux_proc_readers() {
        let mi = "MemTotal:       16000000 kB\nMemAvailable:    4000000 kB\nSwapTotal:       2097152 kB\nSwapFree:        1048576 kB\n";
        assert_eq!(parse_meminfo_free(mi), Some(25));
        assert_eq!(parse_meminfo_swap(mi), Some((1024, 2048)));
        assert_eq!(parse_vmstat_pageouts("pswpin 3\npswpout 4242\n"), Some(4242));
        assert_eq!(parse_meminfo_free(""), None);
    }

    use super::*;
    use std::cell::RefCell;

    fn s(w: &[&str]) -> Vec<String> {
        w.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_spike_then_recovery_releases_on_the_one_minute_load_not_the_history() {
        // wsp-447: 8 cores. The 5- and 15-minute averages are not an input at
        // all, so a series that still carries a 37 behind it releases as soon
        // as the 1-minute load is under the release line.
        let t = crate::util::isolated("throttle-hold-series");
        let st = Settings::default();
        let at = |one: f64| Reading { one, ..calm() };
        // (seconds since the spike, 1-minute load, held?)
        let series: [(u32, f64, bool); 9] = [
            (0, 4.0, false),
            (30, 388.0, true),
            (90, 120.0, true),
            (150, 30.0, true),
            (210, 11.0, true), // under the hold line, over the release line: still held
            (270, 8.5, true),
            (330, 7.9, false), // recovered: released
            (390, 9.0, false), // between the lines again: not held again, no flap
            (450, 4.2, false),
        ];
        for (secs, one, want) in series {
            let got = hold_step(&t.state(), &at(one), &st);
            assert_eq!(!got.is_empty(), want, "at {secs}s, load {one}: {got:?}");
        }
        // The hold names the reading, so `wsp worklist ls` can say it.
        let h = hold_step(&t.state(), &at(14.2), &st);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].text(), "throttle: the 1-minute load is 14.2, held until it is under 8.0");
    }

    /// A machine with nothing wrong: load 1 on 8 cores, a full clock, swap
    /// 80% used but flat, nothing paging, and `memory_pressure` happy.
    fn calm() -> Reading {
        Reading {
            one: 1.0,
            cores: 8,
            mem_free: Some(57),
            swap: Some((4096, 5120)),
            swap_growth_mb_min: Some(0),
            pageouts_min: Some(1_500),
            thermal: Some(100),
        }
    }

    #[test]
    fn swap_over_the_line_and_growing_holds_and_flat_with_no_paging_releases() {
        let t = crate::util::isolated("throttle-hold-swap");
        let st = Settings::default();
        let r = |used: u32, growth: Option<i64>, po: Option<u32>| Reading {
            swap: Some((used, 9216)),
            swap_growth_mb_min: growth,
            pageouts_min: po,
            ..calm()
        };
        // The heavy day: 8.4 of 9.2 GB and 1,200 pageouts a minute, growing.
        let h = hold_step(&t.state(), &r(8602, Some(300), Some(1_200)), &st);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].kind, PauseKind::Memory);
        assert!(h[0].text().contains("memory (swap 8.4/9.0 GB and growing, 1,200 pageouts/min)"), "{}", h[0].text());
        // Still growing a little (over the release line): still held.
        assert_eq!(hold_step(&t.state(), &r(8700, Some(40), Some(1_200)), &st).len(), 1);
        // High but flat, nothing paging: released.
        assert!(hold_step(&t.state(), &r(8700, Some(5), Some(300)), &st).is_empty());
        // Between the lines: growing 50 MB/min does not hold afresh.
        assert!(hold_step(&t.state(), &r(8700, Some(50), Some(300)), &st).is_empty());
        // Growing fast but swap is mostly empty: the level is not the problem.
        assert!(hold_step(&t.state(), &r(2000, Some(500), Some(300)), &st).is_empty());
        // No earlier sample, no growth, no hold: a gauge not read does not hold.
        assert!(hold_step(&t.state(), &r(8700, None, None), &st).is_empty());
    }

    #[test]
    fn a_high_pageout_rate_holds_alone_and_lets_go_under_its_lower_line() {
        let t = crate::util::isolated("throttle-hold-pageouts");
        let st = Settings::default();
        let r = |po: u32| Reading { pageouts_min: Some(po), ..calm() };
        assert!(hold_step(&t.state(), &r(19_000), &st).is_empty());
        let h = hold_step(&t.state(), &r(25_000), &st);
        assert_eq!(h[0].kind, PauseKind::Memory);
        assert!(h[0].text().contains("swap 4.0/5.0 GB, 25,000 pageouts/min"), "{}", h[0].text());
        assert!(!h[0].text().contains("and growing"));
        assert_eq!(hold_step(&t.state(), &r(8_000), &st).len(), 1, "under the hold line, over the release line");
        assert!(hold_step(&t.state(), &r(4_000), &st).is_empty());
    }

    #[test]
    fn the_free_percentage_is_shown_and_gates_nothing() {
        let t = crate::util::isolated("throttle-hold-free-pct");
        let st = Settings::default();
        // Free percentage at 2% with nothing paging and swap flat: not held.
        assert!(hold_step(&t.state(), &Reading { mem_free: Some(2), ..calm() }, &st).is_empty());
    }

    #[test]
    fn the_clock_holds_with_its_own_release_line_and_no_gauge_no_hold() {
        let t = crate::util::isolated("throttle-hold-heat");
        let st = Settings::default();
        let r = |therm: u32| Reading { thermal: Some(therm), ..calm() };
        assert!(hold_step(&t.state(), &r(100), &st).is_empty());
        let h = hold_step(&t.state(), &r(31), &st);
        assert_eq!(h[0].kind, PauseKind::Thermal);
        assert_eq!(hold_step(&t.state(), &r(72), &st).len(), 1, "still under 75");
        assert!(hold_step(&t.state(), &r(75), &st).is_empty());
        let blind = Reading { one: 0.0, cores: 8, mem_free: None, swap: None, swap_growth_mb_min: None, pageouts_min: None, thermal: None };
        assert!(hold_step(&t.state(), &blind, &st).is_empty());
    }

    #[test]
    fn rates_are_taken_over_a_window_against_the_last_sample() {
        let t = crate::util::isolated("throttle-mem-rates");
        let state = t.state();
        // The first sample has nothing to compare with.
        assert_eq!(mem_rates(&state, 1000, 4000, 1_000_000), (None, None));
        // A call two seconds later reuses the rates (none) and keeps the baseline.
        assert_eq!(mem_rates(&state, 1002, 4010, 1_000_100), (None, None));
        // 30 s on: +200 MB of swap and 20,000 pages out in half a minute.
        assert_eq!(mem_rates(&state, 1030, 4200, 1_020_000), (Some(400), Some(40_000)));
        // Soon after, the same rates stand.
        assert_eq!(mem_rates(&state, 1035, 4300, 1_020_100), (Some(400), Some(40_000)));
        // Against the 1030 baseline, a minute on: swap falling is a negative growth.
        assert_eq!(mem_rates(&state, 1090, 3900, 1_020_100), (Some(-300), Some(100)));
        // A counter that went back (reboot) gives no rate; so does a stale mark.
        assert_eq!(mem_rates(&state, 1150, 100, 5), (None, None));
        assert_eq!(mem_rates(&state, 1150 + MEM_STALE_SECS + 1, 100, 50), (None, None));
    }

    #[test]
    fn swap_and_pageouts_are_read_out_of_their_tools() {
        assert_eq!(
            parse_swapusage("vm.swapusage: total = 9216.00M  used = 8602.50M  free = 613.50M  (encrypted)"),
            Some((8603, 9216))
        );
        assert_eq!(parse_swapusage("total = 8.00G  used = 6.25G  free = 1.75G"), Some((6400, 8192)));
        assert_eq!(parse_swapusage("nothing"), None);
        let vm = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:  2919.\nPageouts:   1000.\n";
        assert_eq!(parse_pageouts(vm), Some(4000), "in 4 KB pages");
        assert_eq!(parse_pageouts("Mach Virtual Memory Statistics: (page size of 4096 bytes)\nPageouts:  12205611.\n"), Some(12205611));
        assert_eq!(parse_pageouts("nothing"), None);
    }

    #[test]
    fn memory_free_is_read_out_of_memory_pressure() {
        assert_eq!(parse_mem_free("Pageouts: 1 \n\nSystem-wide memory free percentage: 57%\n"), Some(57));
        assert_eq!(parse_mem_free("nothing"), None);
    }

    #[test]
    fn auto_holds_while_the_person_is_here_and_lifts_when_they_have_been_away() {
        assert!(in_force(Mode::Auto, Some(20), 5));
        assert!(!in_force(Mode::Auto, Some(5 * 60), 5));
        assert!(!in_force(Mode::Auto, Some(3 * 3600), 5));
    }

    #[test]
    fn auto_that_cannot_read_the_idle_time_holds() {
        assert!(in_force(Mode::Auto, None, 5));
    }

    #[test]
    fn on_and_off_ignore_the_idle_time() {
        assert!(in_force(Mode::On, Some(99_999), 5));
        assert!(!in_force(Mode::Off, Some(0), 5));
    }

    #[test]
    fn the_hid_idle_time_is_read_out_of_ioreg_in_seconds() {
        let out = "    | |   \"HIDIdleTime\" = 125000000000\n    | |   \"Other\" = 1\n";
        assert_eq!(parse_hid_idle(out), Some(125));
        assert_eq!(parse_hid_idle("nothing here"), None);
    }

    #[test]
    fn the_readiness_wait_stretches_with_the_load_per_core_and_stops_at_four() {
        assert_eq!(readiness_scale(0.5, 8), 1);
        assert_eq!(readiness_scale(8.0, 8), 1, "a full machine is not a loaded one");
        assert_eq!(readiness_scale(9.0, 8), 2);
        assert_eq!(readiness_scale(20.0, 8), 3);
        assert_eq!(readiness_scale(60.0, 8), 4, "capped: past it the start is ended and tried again");
        assert_eq!(readiness_scale(5.0, 0), 4, "no core count is not a divide by zero");
    }

    #[test]
    fn the_load_average_reads_from_proc_and_from_sysctl() {
        assert_eq!(parse_loadavg("0.50 0.40 0.30 1/200 99"), Some((0.5, 0.4, 0.3)));
        assert_eq!(parse_loadavg("{ 48.1 30.2 12.0 }"), Some((48.1, 30.2, 12.0)));
        assert_eq!(parse_loadavg("garbage"), None);
    }

    #[test]
    fn a_spike_that_has_not_lasted_is_not_a_load_warning() {
        assert!(load_high(48.0, 30.0, 8));
        assert!(!load_high(48.0, 3.0, 8), "the 5-minute average says it just began");
        assert!(!load_high(11.0, 30.0, 8), "the 1-minute average says it has passed");
        assert!(!load_high(12.0, 12.0, 8), "exactly 1.5x is not over it");
    }

    #[test]
    fn only_a_subcommand_that_compiles_and_finishes_holds_anything() {
        assert_eq!(weight("cargo", &s(&["test", "-p", "x"])), Weight::Heavy);
        assert_eq!(weight("cargo", &s(&["+nightly", "build", "--release"])), Weight::Heavy);
        assert_eq!(weight("cargo", &s(&["-q", "check"])), Weight::Heavy);
        assert_eq!(weight("cargo", &s(&["run"])), Weight::Runs, "a run may stay up for hours and would hold the tree");
        assert_eq!(weight("cargo", &s(&["metadata"])), Weight::Light);
        assert_eq!(weight("cargo", &s(&["nextest", "--version"])), Weight::Light);
        assert_eq!(weight("cargo", &s(&["nextest", "run", "x::"])), Weight::Heavy);
        assert_eq!(weight("cargo", &s(&["--version"])), Weight::Light);
        assert_eq!(weight("make", &s(&["all"])), Weight::Heavy, "a declared tool is heavy whatever it is asked");
    }

    #[test]
    fn the_default_caps_leave_the_person_two_cores_on_eight() {
        let st = Settings::default();
        assert_eq!(st.slot_count(8), 2);
        assert_eq!(st.job_cap(8), 3);
        assert_eq!(st.slot_count(2), 1);
        assert_eq!(st.job_cap(1), 1);
        let set = Settings { slots: Some(4), jobs: Some(2), ..Settings::default() };
        assert_eq!((set.slot_count(8), set.job_cap(8)), (4, 2));
    }

    #[test]
    fn the_setting_survives_a_restart_and_defaults_to_auto() {
        let t = crate::util::isolated("throttle-settings");
        assert_eq!(Settings::load(&t.state()).mode, Mode::Auto);
        let mut st = Settings::default();
        st.mode = Mode::Off;
        st.slots = Some(3);
        st.save(&t.state()).unwrap();
        let back = Settings::load(&t.state());
        assert_eq!((back.mode, back.slots, back.jobs), (Mode::Off, Some(3), None));
    }

    // ---- holds ----

    fn rec_for(job: &str) -> Value {
        let mut rec = json!({"task": "wsp-9", "cmd": "cargo test", "tree": "/t", "since": util::epoch_secs()});
        rec["job"] = serde_json::to_value(crate::host::job_key("wsp-9", 0, job)).unwrap();
        rec
    }

    /// The jobs named `up` are running: the job table, as a closure.
    fn running(up: &'static [&'static str]) -> impl Fn(&Path, &Value) -> bool {
        move |_: &Path, v: &Value| job_of(v).is_some_and(|k| up.iter().any(|j| k == crate::host::job_key("wsp-9", 0, j)))
    }

    #[test]
    fn a_hold_of_a_running_job_is_waited_on_and_one_of_an_ended_job_is_taken_over() {
        let t = crate::util::isolated("throttle-hold");
        let p = slot_path(&t.state(), 0);
        let live = running(&["mine"]);
        let first = take_by(&p, &rec_for("mine"), &live);
        assert!(matches!(first, Taken::Yours(_)));
        // A second taker sees it held by the job.
        let other = take_by(&p, &rec_for("other"), &live);
        assert!(matches!(other, Taken::HeldBy(ref v) if job_of(v) == job_of(&rec_for("mine"))));
        drop(first);
        assert!(!p.exists(), "dropping a hold removes it");

        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, rec_for("ended").to_string()).unwrap();
        let took = take_by(&p, &rec_for("mine"), &live);
        assert!(matches!(took, Taken::Yours(_)), "a hold whose job has ended is not a hold");
        assert_eq!(job_of(&serde_json::from_str::<Value>(&fs::read_to_string(&p).unwrap()).unwrap()), job_of(&rec_for("mine")));
    }

    #[test]
    fn a_hold_that_was_never_filled_in_is_waited_on_until_it_is_old() {
        let t = crate::util::isolated("throttle-empty");
        let p = slot_path(&t.state(), 0);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "").unwrap();
        assert!(matches!(take_by(&p, &rec_for("mine"), &|_, _| true), Taken::HeldBy(_)), "a creator is mid-write");
    }

    #[test]
    fn dropping_a_hold_never_removes_someone_elses() {
        let t = crate::util::isolated("throttle-not-mine");
        let p = slot_path(&t.state(), 0);
        let hold = match take_by(&p, &rec_for("mine"), &|_, _| true) {
            Taken::Yours(h) => h,
            _ => panic!("free"),
        };
        fs::write(&p, rec_for("theirs").to_string()).unwrap();
        drop(hold);
        assert!(p.exists(), "the file was taken over by another holder");
    }

    #[test]
    fn the_daemon_reaps_holds_whose_job_has_ended_and_only_those() {
        let t = crate::util::isolated("throttle-reap");
        let dir = builds_dir(&t.state());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("slot-0"), rec_for("up").to_string()).unwrap();
        fs::write(dir.join("slot-1"), rec_for("ended").to_string()).unwrap();
        assert_eq!(reap_by(&t.state(), &running(&["up"])), 1);
        assert!(dir.join("slot-0").exists() && !dir.join("slot-1").exists());
    }

    #[test]
    fn a_table_that_could_not_be_read_keeps_every_hold_and_a_record_with_no_job_is_nobodys() {
        let live = live_by(None);
        assert!(live(Path::new("/x"), &rec_for("any")));
        let mut old = rec_for("any");
        old.as_object_mut().unwrap().remove("job");
        assert!(!live(Path::new("/x"), &old));
    }

    #[test]
    fn a_tree_is_the_nearest_directory_with_a_git_entry() {
        let t = crate::util::isolated("throttle-tree");
        let root = t.path("repo");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join(".git"), "gitdir: x").unwrap();
        assert_eq!(tree_of(&root.join("a/b")), fs::canonicalize(&root).unwrap());
    }

    // ---- running a build against a fake tool ----

    struct Rig {
        _iso: crate::util::Isolated,
        bin: PathBuf,
        out: PathBuf,
        state: PathBuf,
        tree: PathBuf,
    }

    /// A `cargo` that records the job cap it was given and the niceness it ran
    /// at, then takes `$FAKE_SLEEP` seconds.
    fn rig(name: &str) -> Rig {
        let iso = crate::util::isolated(name);
        // `wsp verify` runs these tests under a shim of its own, so the process
        // is born holding a tree and a job cap; the fake tool must see only
        // what the run under test gave it.
        std::env::remove_var(HELD);
        std::env::remove_var("CARGO_BUILD_JOBS");
        let bin = iso.path("bin");
        fs::create_dir_all(&bin).unwrap();
        let out = iso.path("seen");
        let script = format!(
            "#!/bin/sh\necho \"$$ jobs=${{CARGO_BUILD_JOBS:-none}} nice=$(ps -o ni= -p $$ | tr -d ' ') held=${{{HELD}:+yes}} args=$*\" >> {out}\n[ -n \"$FAKE_SLEEP\" ] && sleep \"$FAKE_SLEEP\"\nexit 0\n",
            out = out.display()
        );
        wsp_testkit::script(&bin.join("cargo"), &script);
        let tree = iso.path("tree");
        fs::create_dir_all(&tree).unwrap();
        fs::write(tree.join(".git"), "gitdir: x").unwrap();
        let state = iso.state();
        Rig { _iso: iso, bin, out, state, tree }
    }

    fn mode(rig: &Rig, m: Mode, slots: usize) {
        let st = Settings { mode: m, slots: Some(slots), jobs: Some(2), ..Settings::default() };
        st.save(&rig.state).unwrap();
    }

    fn ctx<'a>(
        rig: &'a Rig,
        idle: &'a dyn Fn() -> Option<u64>,
        say: &'a dyn Fn(&str),
        env: &'a dyn Fn(&str) -> Option<String>,
    ) -> Ctx<'a> {
        Ctx {
            state: &rig.state,
            cwd: rig.tree.clone(),
            path_var: format!("{}:/usr/bin:/bin", rig.bin.display()),
            task: "wsp-9".into(),
            cores: 8,
            idle,
            thermal: &|| None,
            say,
            poll: Duration::from_millis(20),
            held: false,
            env,
            log: &|_, _| {},
            body: &|_| String::new(),
        }
    }

    /// A build run as a job on `wsp-host`'s runner in this process, its tree
    /// root `/`, with `ctx`'s PATH the caller's.
    fn run_in(ctx: &Ctx, tool: &str, args: &[String]) -> i32 {
        let host = inproc_anywhere(ctx.state);
        let jobs = Jobs {
            host,
            on: HostId(crate::job_place::trunk_host()),
            tree_root: PathBuf::from("/"),
            outside: None,
            inproc: true,
            env: vec![("PATH".into(), ctx.path_var.clone())],
            out: &|_: &str| {},
        };
        run_on(ctx, &jobs, tool, args)
    }

    /// The niceness the test process itself runs at: `nice -n 12 cargo test`
    /// hands every fake cargo that base, throttled or not.
    fn base_nice() -> i32 {
        crate::host::LOCAL.rows_of(&[std::process::id()], "ni=").unwrap().trim().parse().unwrap()
    }

    /// The most `nice -n` reaches: 19 on Linux, 20 on macOS. A suite run from a
    /// seat that is itself niced is born near it.
    const NICE_CEILING: i32 = if cfg!(target_os = "macos") { 20 } else { 19 };

    fn nice_of(line: &str) -> i32 {
        let rest = line.split("nice=").nth(1).unwrap_or_else(|| panic!("no nice in {line}"));
        rest.split_whitespace().next().unwrap().parse().unwrap()
    }

    /// Niced by the throttle: the job's argv starts `nice -n NICE`, which adds
    /// to the runner's own, to the most there is.
    fn niced(line: &str) -> bool {
        nice_of(line) == (base_nice() + NICE).min(NICE_CEILING)
    }

    /// Left at the niceness it was born with, whatever that is.
    fn at_base_nice(line: &str) -> bool {
        nice_of(line) == base_nice()
    }

    fn seen(rig: &Rig) -> Vec<String> {
        fs::read_to_string(&rig.out).unwrap_or_default().lines().map(String::from).collect()
    }

    #[test]
    fn a_build_with_the_throttle_in_force_runs_niced_under_the_job_cap() {
        let rig = rig("throttle-run-on");
        mode(&rig, Mode::On, 2);
        let (idle, say, env) = (|| Some(0), |_: &str| {}, |_: &str| None);
        assert_eq!(run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["test"])), 0);
        let line = &seen(&rig)[0];
        assert!(line.contains("jobs=2") && niced(line), "{line}");
    }

    #[test]
    fn a_job_cap_the_agent_set_lower_is_kept() {
        let rig = rig("throttle-run-lower");
        mode(&rig, Mode::On, 2);
        let (idle, say) = (|| Some(0), |_: &str| {});
        let env = |k: &str| (k == "CARGO_BUILD_JOBS").then(|| "1".to_string());
        run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["build"]));
        assert!(seen(&rig)[0].contains("jobs=1"));
    }

    #[test]
    fn auto_with_the_person_away_runs_at_full_speed() {
        let rig = rig("throttle-run-away");
        mode(&rig, Mode::Auto, 2);
        let (idle, say, env) = (|| Some(3600), |_: &str| {}, |_: &str| None);
        run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["build"]));
        let line = &seen(&rig)[0];
        assert!(line.contains("jobs=none") && at_base_nice(line), "{line}");
        assert!(
            !builds_dir(&rig.state).join("slot-0").exists(),
            "an away machine takes no slot, and the hold is gone after"
        );
    }

    #[test]
    fn auto_with_the_person_at_the_machine_throttles() {
        let rig = rig("throttle-run-here");
        mode(&rig, Mode::Auto, 2);
        let (idle, say, env) = (|| Some(10), |_: &str| {}, |_: &str| None);
        run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["check"]));
        assert!(niced(&seen(&rig)[0]));
    }

    #[test]
    fn off_never_throttles_and_still_holds_the_tree() {
        let rig = rig("throttle-run-off");
        mode(&rig, Mode::Off, 2);
        let tree = tree_of(&rig.tree);
        let (idle, say, env) = (|| Some(0), |_: &str| {}, |_: &str| None);
        run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["test"]));
        let line = &seen(&rig)[0];
        assert!(line.contains("jobs=none") && at_base_nice(line), "{line}");
        // And the tree hold was taken and released: a second build is not stuck.
        assert!(!tree_path(&rig.state, &tree).exists());
    }

    const PMSET: &str = "Note: No thermal warning level has been recorded\n2026-11-02 12:00:00 +0100 CPU Power notify\n\tCPU_Scheduler_Limit \t= 100\n\tCPU_Available_CPUs \t= 8\n\tCPU_Speed_Limit \t= 31\n";

    #[test]
    fn the_speed_limit_is_read_out_of_pmset() {
        assert_eq!(parse_speed_limit(PMSET), Some(31));
        assert_eq!(parse_speed_limit("Note: No thermal warning level has been recorded\n"), None);
        assert_eq!(parse_speed_limit("\tCPU_Speed_Limit \t= x\n"), None);
    }

    /// wsp-370: macOS records `CPU_Speed_Limit = 100` once it has run hot. The
    /// beat says 100 for that and for no level recorded alike, so the files
    /// path draws no cell for it either, and `wip` reads the same both ways.
    #[test]
    fn a_recorded_full_clock_is_no_limit_on_either_path() {
        let recorded = "Note: No thermal warning level has been recorded\nCPU_Speed_Limit \t= 100\n";
        assert_eq!(parse_speed_limit(recorded), Some(100));
        assert_eq!(limited(parse_speed_limit(recorded)), None, "the files path");
        assert_eq!(limited(parse_speed_limit("Note: No thermal warning level has been recorded\n")), None);
        assert_eq!(limited(parse_speed_limit(PMSET)), Some(31), "a limited clock is drawn");
        let beat = |pct| HostFacts {
            load_centi: 0,
            cpus: 8,
            memory: wsp_host_api::MemoryPressure::Normal,
            swap_used_bytes: 0,
            disks: vec![],
            thermal: Thermal::Nominal,
            load5_centi: None,
            load15_centi: None,
            speed_limit_pct: pct,
            hid_idle_secs: None,
            free_memory_bytes: None,
            pageouts: None,
        };
        assert_eq!(limit_of(&beat(Some(100))), limited(parse_speed_limit(recorded)), "the beat for the same pmset");
        assert_eq!(limit_of(&beat(Some(31))), limited(parse_speed_limit(PMSET)));
    }

    #[test]
    fn a_hot_machine_gets_the_measured_slots_and_jobs_never_above_what_a_hand_set() {
        let st = Settings::default();
        assert!(st.is_hot(Some(31)) && !st.is_hot(Some(100)) && !st.is_hot(Some(THERMAL_BELOW)) && !st.is_hot(None));
        assert_eq!((st.slots_at(8, false), st.jobs_at(8, false)), (2, 3));
        assert_eq!((st.slots_at(8, true), st.jobs_at(8, true)), (HOT_SLOTS, HOT_JOBS), "the measured best, which is more slots than a quarter of the cores");
        let low = Settings { slots: Some(1), jobs: Some(1), ..Settings::default() };
        assert_eq!((low.slots_at(8, true), low.jobs_at(8, true)), (1, 1), "never above what was asked for");
        let own = Settings { hot_slots: Some(3), hot_jobs: Some(5), ..Settings::default() };
        assert_eq!((own.slots_at(8, true), own.jobs_at(8, true)), (3, 5), "and the hand's own number wins");
        assert_eq!(st.hot_agents(8), HOT_SLOTS);
    }

    #[test]
    fn the_thermal_settings_are_kept_in_the_file() {
        let t = crate::util::isolated("throttle-hot-settings");
        let st = Settings { thermal_below: 55, hot_slots: Some(1), hot_jobs: Some(3), ..Settings::default() };
        st.save(&t.state()).unwrap();
        let back = Settings::load(&t.state());
        assert_eq!((back.thermal_below, back.hot_slots, back.hot_jobs), (55, Some(1), Some(3)));
    }

    #[test]
    fn off_still_caps_the_jobs_of_a_thermally_limited_machine_and_does_not_nice_it() {
        let rig = rig("throttle-run-off-hot");
        let st = Settings { mode: Mode::Off, slots: Some(4), jobs: Some(4), hot_jobs: Some(1), ..Settings::default() };
        st.save(&rig.state).unwrap();
        let (idle, say, env, hot) = (|| Some(0), |_: &str| {}, |_: &str| None, || Some(31));
        let mut c = ctx(&rig, &idle, &say, &env);
        c.thermal = &hot;
        run_in(&c, "cargo", &s(&["test"]));
        let line = &seen(&rig)[0];
        assert!(line.contains("jobs=1") && at_base_nice(line), "{line}");
    }

    #[test]
    fn off_still_waits_for_the_hot_machines_slot() {
        let rig = rig("throttle-run-off-hot-slot");
        let st = Settings { mode: Mode::Off, slots: Some(4), jobs: Some(4), hot_slots: Some(1), ..Settings::default() };
        st.save(&rig.state).unwrap();
        fs::create_dir_all(builds_dir(&rig.state)).unwrap();
        fs::write(slot_path(&rig.state, 0), rec_for("held").to_string()).unwrap();
        let cooled = std::cell::Cell::new(false);
        let said = RefCell::new(Vec::new());
        let say = |m: &str| {
            said.borrow_mut().push(m.to_string());
            cooled.set(true);
        };
        let (idle, env) = (|| Some(0), |_: &str| None);
        let thermal = || Some(if cooled.get() { 100 } else { 31 });
        let mut c = ctx(&rig, &idle, &say, &env);
        c.thermal = &thermal;
        assert_eq!(run_in(&c, "cargo", &s(&["build"])), 0);
        assert!(said.borrow()[0].contains("waiting for a build slot"), "{:?}", said.borrow());
        assert_eq!(seen(&rig).len(), 1, "and the wait ends when the machine cools");
    }

    #[test]
    fn a_cool_machine_in_off_takes_no_slot() {
        let rig = rig("throttle-run-off-cool");
        let st = Settings { mode: Mode::Off, slots: Some(1), hot_slots: Some(1), ..Settings::default() };
        st.save(&rig.state).unwrap();
        fs::create_dir_all(builds_dir(&rig.state)).unwrap();
        fs::write(slot_path(&rig.state, 0), rec_for("held").to_string()).unwrap();
        let (idle, say, env, cool) = (|| Some(0), |_: &str| panic!("it waited"), |_: &str| None, || Some(100));
        let mut c = ctx(&rig, &idle, &say, &env);
        c.thermal = &cool;
        assert_eq!(run_in(&c, "cargo", &s(&["build"])), 0);
    }

    #[test]
    fn a_hot_view_says_so_and_suggests_fewer_agents() {
        let t = crate::util::isolated("throttle-hot-view");
        let mut v = View::read(&t.state());
        // The real load is the fleet's, and a busy one is a warning of its own.
        v.load = None;
        v.thermal = Some(31);
        assert!(v.hot());
        assert!(v.status_line().contains("cpu clock 31% — thermally limited"), "{}", v.status_line());
        assert!(v.render().contains("thermally limited, so in every mode"), "{}", v.render());
        let w = v.warning(None).unwrap();
        assert!(w.contains("31%") && w.contains("wsp machine set seat agents="), "{w}");
        assert!(!v.warning(Some(1)).unwrap().contains("wsp machine set"), "a cap already low enough is left alone");
        v.thermal = Some(90);
        assert!(!v.hot() && v.warning(None).is_none());
        assert!(v.status_line().contains("cpu clock 90%") && !v.status_line().contains("limited"));
    }

    #[test]
    fn a_nested_build_passes_through_without_a_hold() {
        let rig = rig("throttle-run-nested");
        mode(&rig, Mode::On, 1);
        // Both the only slot and the tree held by someone alive: a nested build
        // that waited would wait forever.
        fs::create_dir_all(builds_dir(&rig.state)).unwrap();
        fs::write(slot_path(&rig.state, 0), rec_for("held").to_string()).unwrap();
        fs::write(tree_path(&rig.state, &tree_of(&rig.tree)), rec_for("held").to_string()).unwrap();
        let (idle, say, env) = (|| Some(0), |_: &str| {}, |_: &str| None);
        let mut c = ctx(&rig, &idle, &say, &env);
        c.held = true;
        assert_eq!(run_in(&c, "cargo", &s(&["build"])), 0);
        assert_eq!(seen(&rig).len(), 1);
    }

    #[test]
    fn a_second_build_in_one_tree_waits_for_the_first_in_every_mode() {
        for (m, name) in [(Mode::Off, "throttle-tree-off"), (Mode::On, "throttle-tree-on")] {
            let rig = rig(name);
            mode(&rig, m, 4);
            let tree = tree_of(&rig.tree);
            fs::create_dir_all(builds_dir(&rig.state)).unwrap();
            let held = tree_path(&rig.state, &tree);
            fs::write(&held, rec_for("held").to_string()).unwrap();
            let said = RefCell::new(Vec::<String>::new());
            let (idle, say, env) = (|| Some(0), |m: &str| said.borrow_mut().push(m.to_string()), |_: &str| None);
            let freer = {
                let held = held.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(300));
                    fs::remove_file(held).unwrap();
                })
            };
            let started = std::time::Instant::now();
            run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["build"]));
            freer.join().unwrap();
            assert!(started.elapsed() >= Duration::from_millis(250), "{name}: it did not wait");
            assert_eq!(seen(&rig).len(), 1);
            let said = said.borrow();
            assert!(said[0].contains("its tree") && said[0].contains("wsp-9"), "{name}: {said:?}");
        }
    }

    #[test]
    fn a_second_heavy_build_waits_for_a_slot_and_says_who_has_it() {
        let rig = rig("throttle-slot");
        mode(&rig, Mode::On, 1);
        fs::create_dir_all(builds_dir(&rig.state)).unwrap();
        let held = slot_path(&rig.state, 0);
        fs::write(&held, rec_for("held").to_string()).unwrap();
        let said = RefCell::new(Vec::<String>::new());
        let (idle, say, env) = (|| Some(0), |m: &str| said.borrow_mut().push(m.to_string()), |_: &str| None);
        let freer = {
            let held = held.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                fs::remove_file(held).unwrap();
            })
        };
        let started = std::time::Instant::now();
        run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["test", "x::"]));
        freer.join().unwrap();
        assert!(started.elapsed() >= Duration::from_millis(250));
        assert!(said.borrow()[0].contains("a build slot") && said.borrow()[0].contains("Queued, not failed"));
    }

    #[test]
    fn a_wait_for_a_slot_ends_when_auto_lifts_because_the_person_left() {
        let rig = rig("throttle-lift");
        mode(&rig, Mode::Auto, 1);
        fs::create_dir_all(builds_dir(&rig.state)).unwrap();
        fs::write(slot_path(&rig.state, 0), rec_for("held").to_string()).unwrap();
        let polls = std::cell::Cell::new(0);
        let idle = || {
            polls.set(polls.get() + 1);
            // Here for the first look, away for every look after.
            Some(if polls.get() == 1 { 5 } else { 9999 })
        };
        let (say, env) = (|_: &str| {}, |_: &str| None);
        run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["test"]));
        let line = &seen(&rig)[0];
        assert!(line.contains("jobs=none") && at_base_nice(line), "{line}");
    }

    #[test]
    fn a_build_that_is_not_heavy_is_neither_held_nor_niced() {
        let rig = rig("throttle-light");
        mode(&rig, Mode::On, 1);
        fs::create_dir_all(builds_dir(&rig.state)).unwrap();
        fs::write(slot_path(&rig.state, 0), rec_for("held").to_string()).unwrap();
        let (idle, say, env) = (|| Some(0), |_: &str| {}, |_: &str| None);
        assert_eq!(run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["metadata"])), 0);
        assert!(seen(&rig)[0].contains("jobs=none"));
    }

    #[test]
    fn cargo_run_is_niced_and_capped_but_holds_nothing() {
        let rig = rig("throttle-run-runs");
        mode(&rig, Mode::On, 1);
        fs::create_dir_all(builds_dir(&rig.state)).unwrap();
        fs::write(slot_path(&rig.state, 0), rec_for("held").to_string()).unwrap();
        let (idle, say, env) = (|| Some(0), |_: &str| {}, |_: &str| None);
        run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["run", "-p", "host"]));
        let line = &seen(&rig)[0];
        assert!(line.contains("jobs=2") && niced(line) && !line.contains("held=yes"), "{line}");
    }

    #[test]
    fn a_cargo_test_with_no_filter_is_the_full_suite_and_a_filtered_one_is_not() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_full_suite("cargo", &a(&["test"])));
        assert!(is_full_suite("cargo", &a(&["+nightly", "test", "--release"])));
        assert!(is_full_suite("cargo", &a(&["test", "--", "--nocapture"])));
        assert!(!is_full_suite("cargo", &a(&["test", "cmd_spawn::"])));
        assert!(!is_full_suite("cargo", &a(&["test", "--lib"])));
        assert!(!is_full_suite("cargo", &a(&["test", "-p", "x"])));
        assert!(!is_full_suite("cargo", &a(&["test", "--", "name"])));
        assert!(!is_full_suite("cargo", &a(&["build"])));
        assert!(is_full_suite("cargo", &a(&["nextest", "run"])));
        assert!(is_full_suite("cargo", &a(&["nextest", "run", "--release"])));
        assert!(!is_full_suite("cargo", &a(&["nextest", "run", "cmd_spawn::"])));
        assert!(!is_full_suite("cargo", &a(&["nextest", "run", "-p", "x"])));
        assert!(!is_full_suite("cargo", &a(&["nextest", "list"])));
        assert!(!is_full_suite("npm", &a(&["test"])));
    }

    #[test]
    fn a_cargo_test_over_two_packages_is_gated_unless_a_filter_or_target_narrows_it() {
        let gated = |c: &str| is_gated_suite("cargo", &c.split_whitespace().map(String::from).collect::<Vec<_>>());
        for yes in [
            "test -p a -p b",
            "t --package a --package=b",
            "+nightly test -pa -p=b --release",
            "nextest run -p a -p b -p c --no-fail-fast",
            "test -p a -p b -- --nocapture",
            "test --workspace --exclude a",
            "nextest run --workspace --exclude=a --exclude b",
            "test -p wsp-*",
            "test --package=wsp-?ase",
            "nextest run -pwsp-[bs]*",
        ] {
            assert!(gated(yes), "{yes}");
        }
        for no in [
            "test -p a",
            "test -p a -p a",
            "test -pa",
            "test -p a -p b cmd_spawn::",
            "test -p a -p b -- cmd_spawn::",
            "test -p a -p b --lib",
            "test -p a -p b --test cli",
            "nextest run -p a -p b -E test(=x)",
            "nextest list -p a -p b",
            "build -p a -p b",
            "test --workspace --exclude a cmd_spawn::",
            "test --workspace --exclude=a --lib",
            "test -p wsp-* cmd_spawn::",
        ] {
            assert!(!gated(no), "{no}");
        }
    }

    #[test]
    fn a_full_suite_in_a_rows_seat_is_noted_and_counted_and_a_filtered_one_is_not() {
        let rig = rig("throttle-full-suite");
        mode(&rig, Mode::Off, 1);
        let idle = || None;
        let said = std::cell::RefCell::new(Vec::<String>::new());
        let say = |m: &str| said.borrow_mut().push(m.to_string());
        let env = |k: &str| (k == crate::base::seat::SEAT_ENV).then(|| "w1:p1".to_string());
        let c = ctx(&rig, &idle, &say, &env);
        run_in(&c, "cargo", &["test".into(), "cmd_spawn::".into()]);
        assert_eq!(full_suite_runs(&rig.state, "wsp-9"), 0, "a filtered run is the member's own");
        run_in(&c, "cargo", &["test".into()]);
        run_in(&c, "cargo", &["test".into()]);
        assert_eq!(full_suite_runs(&rig.state, "wsp-9"), 2);
        assert_eq!(full_suite_seats(&rig.state), std::collections::BTreeSet::from(["w1:p1".to_string()]));
        assert!(said.borrow().iter().any(|m| m.contains("full suite") && m.contains("barrier")), "{:?}", said.borrow());
        let mut seatless = ctx(&rig, &idle, &say, &env);
        seatless.task = String::new();
        run_in(&seatless, "cargo", &["test".into()]);
        assert_eq!(full_suite_runs(&rig.state, ""), 0, "no row, no note");
    }

    /// `wsp-538`: a member confirms with a reason before the whole suite; the
    /// reason is the row's log; a verifier and a check are not asked.
    #[test]
    fn a_members_full_nextest_is_refused_and_allowed_with_a_reason_that_lands_in_the_log() {
        let rig = rig("throttle-member-suite");
        mode(&rig, Mode::Off, 1);
        wsp_testkit::script(&rig.bin.join("cargo"), "#!/bin/sh\nexit 0\n");
        let idle = || None;
        let said = std::cell::RefCell::new(Vec::<String>::new());
        let say = |m: &str| said.borrow_mut().push(m.to_string());
        let logged = std::cell::RefCell::new(Vec::<(String, String)>::new());
        let log = |t: &str, l: &str| logged.borrow_mut().push((t.to_string(), l.to_string()));
        let body = |_: &str| "## Checks\n\ntests: cargo test cmd_spawn::\n\n## Log\n\n- 1 barrier: FAIL [   0.2s] wsp cmd_spawn::a_seat_starts\n".to_string();
        let why = std::cell::RefCell::new(None::<String>);
        let kind = std::cell::RefCell::new("member".to_string());
        let env = |k: &str| match k {
            SEAT_KIND => Some(kind.borrow().clone()),
            FULL_SUITE_WHY => why.borrow().clone(),
            _ => None,
        };
        let mut c = ctx(&rig, &idle, &say, &env);
        c.log = &log;
        c.body = &body;
        let full = s(&["nextest", "run", "--workspace"]);

        assert_eq!(run_in(&c, "cargo", &full), 2, "refused");
        let text = said.borrow().join("\n");
        assert!(text.contains("barrier runs the full suite once per group") && text.contains("wsp check <row>") && text.contains("WSP_FULL_SUITE"), "{text}");
        assert!(text.contains("moves or renames a variable, path or env name"), "{text}");
        assert!(text.contains("tests: cargo test cmd_spawn::"), "the row's own checks: {text}");
        assert!(text.contains("cargo nextest run -E 'test(=cmd_spawn::a_seat_starts)'"), "the failing test, alone: {text}");
        assert_eq!(full_suite_runs(&rig.state, "wsp-9"), 0, "a refused run is not a run");
        assert!(logged.borrow().is_empty());

        assert_eq!(run_in(&c, "cargo", &s(&["nextest", "run", "cmd_spawn::"])), 0, "a filtered run is the member's own");
        assert_eq!(run_in(&c, "cargo", &s(&["test", "--workspace"])), 2, "plain cargo test too");

        *why.borrow_mut() = Some("the fixture every test reads".into());
        assert_eq!(run_in(&c, "cargo", &full), 0, "allowed with a reason");
        assert_eq!(*logged.borrow(), vec![("wsp-9".to_string(), format!("{FULL_SUITE_LOGGED} the fixture every test reads"))]);
        assert_eq!(full_suite_runs(&rig.state, "wsp-9"), 1, "and still counted");

        *kind.borrow_mut() = "verifier".into();
        *why.borrow_mut() = None;
        assert_eq!(run_in(&c, "cargo", &full), 0, "a verifier is not gated");
        *kind.borrow_mut() = "check".into();
        assert_eq!(run_in(&c, "cargo", &full), 0, "a check is not gated");
        let mut person = ctx(&rig, &idle, &say, &env);
        person.task = String::new();
        *kind.borrow_mut() = "member".into();
        assert_eq!(run_in(&person, "cargo", &full), 0, "a person at a shell has no row");
    }

    #[test]
    fn a_member_is_refused_a_run_over_several_packages_unless_it_is_a_check_line_of_the_row() {
        let rig = rig("throttle-member-packages");
        mode(&rig, Mode::Off, 1);
        let idle = || None;
        let said = std::cell::RefCell::new(Vec::<String>::new());
        let say = |m: &str| said.borrow_mut().push(m.to_string());
        let logged = std::cell::RefCell::new(Vec::<String>::new());
        let log = |_: &str, l: &str| logged.borrow_mut().push(l.to_string());
        let body = |_: &str| {
            "## Checks\n\n- both (60s): cargo test -p wsp-base -p wsp-store\n- quoted (5m): `cd . && RUST_LOG=off cargo nextest run -p wsp-base -p wsp-wire 2>&1 | tail` (a note)\n- glob: cargo test -p 'wsp-b*'\n- most: cargo test --workspace --exclude wsp\n\n## Log\n\n- cargo test -p a -p b\n"
                .to_string()
        };
        let why = std::cell::RefCell::new(None::<String>);
        let env = |k: &str| match k {
            SEAT_KIND => Some("member".to_string()),
            FULL_SUITE_WHY => why.borrow().clone(),
            _ => None,
        };
        let mut c = ctx(&rig, &idle, &say, &env);
        c.log = &log;
        c.body = &body;
        let run = |command: &str| run_in(&c, "cargo", &command.split_whitespace().map(String::from).collect::<Vec<_>>());
        let four = "test -p wsp-base -p wsp-store -p wsp-engine -p wsp";

        assert_eq!(run(four), 2, "refused");
        assert!(said.borrow().iter().any(|m| m.contains("two or more packages")), "{:?}", said.borrow());
        assert_eq!(run("test -p wsp-s*"), 2, "a glob no check lists");
        assert_eq!(run("test --workspace --exclude wsp-base"), 2, "an exclude no check lists");
        // A line outside `## Checks` lists nothing.
        assert_eq!(run("test -p a -p b"), 2);
        for passes in [
            "test -p wsp-base",
            "test -p wsp-base -p wsp-store cmd_spawn::",
            "test -p wsp-base -p wsp-store --lib",
            "test -p wsp-base -p wsp-store",
            "nextest run -p wsp-base -p wsp-wire",
            "test -p wsp-b*",
            "test --workspace --exclude wsp",
        ] {
            assert_eq!(run(passes), 0, "{passes}");
        }
        assert_eq!(full_suite_runs(&rig.state, "wsp-9"), 0, "none of those is a full-suite run");
        assert!(logged.borrow().is_empty(), "{:?}", logged.borrow());

        *why.borrow_mut() = Some("a shared module".into());
        assert_eq!(run(four), 0, "allowed with a reason");
        assert_eq!(*logged.borrow(), vec![format!("{FULL_SUITE_LOGGED} a shared module")]);
        assert_eq!(full_suite_runs(&rig.state, "wsp-9"), 1);
    }

    #[test]
    fn a_done_when_requiring_the_full_workspace_run_is_found_and_a_scoped_one_is_not() {
        for yes in [
            "`cargo nextest run --workspace` runs to its end",
            "Done when: `cargo test` is green.",
            "verify  cargo test",
            "the full `npm run check` passes",
        ] {
            assert!(asks_full_suite(yes).is_some(), "{yes}");
        }
        for no in [
            "`cargo nextest run -E 'test(=a::b)'` passes",
            "verify  cargo test cmd_worklist::",
            "cargo test is slow, so run the one test",
            "`cargo nextest run -p wsp a::`",
            "`cargo test -p a -p b` passes",
            "`cargo test --package=a --package=b` passes",
            "`cargo test -pa -pb` passes",
            "`cargo test --workspace --exclude=a` passes",
            "verify  cargo test --package=a --package=b",
            "Save prints ok.",
        ] {
            assert!(asks_full_suite(no).is_none(), "{no}: {:?}", asks_full_suite(no));
        }
    }

    #[test]
    fn the_exit_code_of_the_build_is_the_exit_code_of_the_shim() {
        let rig = rig("throttle-exit");
        mode(&rig, Mode::Off, 1);
        wsp_testkit::script(&rig.bin.join("cargo"), "#!/bin/sh\nexit 101\n");
        let (idle, say, env) = (|| Some(0), |_: &str| {}, |_: &str| None);
        assert_eq!(run_in(&ctx(&rig, &idle, &say, &env), "cargo", &s(&["test"])), 101);
    }

    // ---- the seat's environment ----

    #[test]
    fn a_seat_gets_the_shims_first_on_its_path_and_the_real_tool_still_resolves() {
        let rig = rig("throttle-seat");
        let path = format!("{}:/usr/bin:/bin", rig.bin.display());
        let env = seat_env_in(&rig.state, &path);
        let got = &env["PATH"];
        let shims = shim_dir(&rig.state);
        assert!(got.starts_with(&format!("{}:", shims.display())), "{got}");
        assert!(got.ends_with(&path), "the rest of the PATH is kept whole: {got}");
        assert!(shims.join("cargo").exists());
        assert_eq!(real_tool("cargo", got, &shims), Some(rig.bin.join("cargo")), "the shim does not find itself");
    }

    #[test]
    fn a_shim_from_another_state_dir_is_not_the_real_tool() {
        let rig = rig("throttle-foreign-shim");
        let other = rig.state.join("other-state");
        let foreign = ensure_shims(&other, &Settings::load(&other));
        let path = format!("{}:{}:/usr/bin", foreign.display(), rig.bin.display());
        let mine = shim_dir(&rig.state);
        assert_eq!(real_tool("cargo", &path, &mine), Some(rig.bin.join("cargo")));
        let only = format!("{}:/usr/bin", foreign.display());
        assert_eq!(real_tool("cargo", &only, &mine).filter(|p| p.starts_with(&foreign)), None);
    }

    /// wsp-395: a child that must run the real cargo is given the PATH with
    /// every shim directory out, whichever state dir wrote it, and the rest
    /// kept in order.
    #[test]
    fn a_path_without_shims_keeps_every_other_directory_in_order() {
        let rig = rig("throttle-without-shims");
        let mine = ensure_shims(&rig.state, &Settings::load(&rig.state));
        let other = rig.state.join("other-state");
        let foreign = ensure_shims(&other, &Settings::load(&other));
        let path = format!("{}:{}:{}:/usr/bin", mine.display(), rig.bin.display(), foreign.display());
        assert_eq!(without_shims("cargo", &path), format!("{}:/usr/bin", rig.bin.display()));
        assert_eq!(real_tool("cargo", &without_shims("cargo", &path), Path::new("")), Some(rig.bin.join("cargo")));
    }

    #[test]
    fn a_spawner_with_no_cargo_on_its_path_leaves_the_seats_path_alone() {
        let rig = rig("throttle-no-cargo");
        // A PATH of an empty directory: no machine's /usr/bin (Arch has a cargo there).
        let empty = rig.state.join("empty-path");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(seat_env_in(&rig.state, &empty.display().to_string()).is_empty(), "no tool on {}", empty.display());
    }

    #[test]
    fn the_shim_execs_wsp_throttle_run_and_falls_back_to_the_real_tool() {
        let text = shim_text("cargo");
        assert!(text.contains("exec wsp throttle run cargo \"$@\""));
        assert!(text.contains("exec cargo \"$@\""), "a seat with no wsp on its path still builds");
    }

    #[test]
    fn the_view_names_the_builds_running_and_who_they_are_for() {
        let t = crate::util::isolated("throttle-view");
        fs::create_dir_all(builds_dir(&t.state())).unwrap();
        fs::write(slot_path(&t.state(), 0), rec_for("held").to_string()).unwrap();
        fs::write(tree_path(&t.state(), Path::new("/t")), rec_for("held").to_string()).unwrap();
        let v = View {
            settings: Settings::default(),
            idle: Some(12),
            in_force: true,
            cores: 8,
            load: Some((20.0, 18.0, 10.0)),
            thermal: None,
            builds: builds_by(&t.state(), &running(&["held"])),
            checks: Checks::default(),
            shims: PathBuf::from("/s"),
        };
        assert_eq!(v.builds.len(), 1, "one build, holding a tree and a slot");
        let out = v.render();
        assert!(out.contains("auto — in force, the person is here"), "{out}");
        assert!(out.contains("wsp-9 `cargo test`") && out.contains("[slot 1/2]"), "{out}");
        assert!(out.contains("⚠ load is 20.0 (1m) and 18.0 (5m) on 8 cores"), "{out}");
    }

    #[test]
    fn the_status_line_names_the_mode_and_whether_it_holds_in_every_mode() {
        for (m, idle, want) in [
            (Mode::Off, Some(0), "throttle: off"),
            (Mode::On, Some(9999), "throttle: on — in force"),
            (Mode::Auto, Some(12), "throttle: auto — in force, the person is here"),
            (Mode::Auto, Some(9999), "throttle: auto — not in force, away"),
        ] {
            let v = View {
                settings: Settings { mode: m, ..Settings::default() },
                idle,
                in_force: in_force(m, idle, 5),
                cores: 8,
                load: Some((1.0, 1.0, 1.0)),
                thermal: None,
                builds: vec![],
                checks: Checks::default(),
            shims: PathBuf::from("/s"),
            };
            assert!(v.status_line().starts_with(want), "{m:?}: {}", v.status_line());
            assert!(!v.load_warning(), "the line shows with no load warning up");
        }
    }

    #[test]
    fn the_status_line_names_who_is_building() {
        let v = View {
            settings: Settings::default(),
            idle: Some(1),
            in_force: true,
            cores: 8,
            load: None,
            thermal: None,
            builds: vec![Build { holder: rec_for("a"), slot: Some(0) }],
            checks: Checks::default(),
            shims: PathBuf::from("/s"),
        };
        assert!(v.status_line().contains(" · building: wsp-9 `cargo test`"), "{}", v.status_line());
    }

    #[test]
    fn the_load_warning_shows_whatever_the_mode() {
        for m in [Mode::Off, Mode::On, Mode::Auto] {
            let v = View {
                settings: Settings { mode: m, ..Settings::default() },
                idle: None,
                in_force: false,
                cores: 8,
                load: Some((30.0, 25.0, 20.0)),
                thermal: None,
                builds: vec![],
                checks: Checks::default(),
            shims: PathBuf::from("/s"),
            };
            assert!(v.load_warning() && v.render().contains("hold off heavy runs"), "{m:?}");
        }
    }

    #[test]
    fn the_check_slots_shrink_with_the_clock_and_a_limited_clock_holds_them_down() {
        let s = Settings::default();
        assert_eq!(s.check_slots_at(8, false), 4);
        assert_eq!(s.check_slots_at(16, false), 8);
        assert_eq!(s.check_slots_at(16, true), HOT_SLOTS, "a limited clock holds the count down");
        assert_eq!(s.check_slots_at(2, true), 2.min(HOT_SLOTS));
    }

    #[test]
    fn the_view_names_the_check_slots_and_what_waits_on_them() {
        let v = View {
            settings: Settings { checks: Some(4), ..Settings::default() },
            idle: Some(1),
            in_force: true,
            cores: 8,
            load: None,
            thermal: Some(40),
            builds: vec![],
            checks: Checks { running: vec![(0, rec_for("a")), (1, rec_for("a"))], waiting: vec![rec_for("a")] },
            shims: PathBuf::from("/s"),
        };
        let line = v.status_line();
        assert!(line.contains("check slots 2/4, waiting: wsp-9 `cargo test`"), "{line}");
        let out = v.render();
        assert!(out.contains("checks: 4 at once machine-wide (the clock is limited)"), "{out}");
        assert!(out.contains("check slot 2/4") && out.contains("waiting for a check slot"), "{out}");
    }
}

/// `throttle run` under `WSP_JOBS=manager` (wsp-052), on a loopback manager
/// with `sh` standing in for the tool: an admitted run is one `job.run`, its
/// output and exit reach the caller, ^C stops the job, a slot whose job ended
/// is free with no `kill -0`, and the decision reads the beat's facts with
/// none of `sysctl`, `pmset`, `ioreg`, `vm_stat`, `ps` or `kill` from wsp.
#[cfg(test)]
mod manager_tests {
    use super::*;
    use std::process::Stdio;
    use std::cell::RefCell;
    use std::sync::Mutex;
    use std::time::Instant;
    use wsp_host_api::{Role, Token};
    use wsp_manager::{Config, Manager, TOKEN_FILE};

    fn s(w: &[&str]) -> Vec<String> {
        w.iter().map(|x| x.to_string()).collect()
    }

    /// The stand-in tool: says what it was given, and its niceness, on its
    /// stdout; writes its pid and sleeps when told to; exits as told. What it
    /// reads crosses `env -i`, so its knobs are `WSP_` names.
    const FAKE: &str = "#!/bin/sh\n\
        echo \"built by job: jobs=${CARGO_BUILD_JOBS:-none} held=${WSP_BUILD_HELD:+yes} token=${WSP_TOKEN:-none} other=${OTHER:-none} nice=$(ps -o ni= -p $$ | tr -d ' ') args=$*\"\n\
        [ -n \"$WSP_FAKE_PIDFILE\" ] && echo $$ > \"$WSP_FAKE_PIDFILE\"\n\
        [ -n \"$WSP_FAKE_SLEEP\" ] && sleep \"$WSP_FAKE_SLEEP\"\n\
        exit ${WSP_FAKE_EXIT:-0}\n";

    struct Rig {
        iso: crate::util::Isolated,
        bin: PathBuf,
        state: PathBuf,
        root: PathBuf,
        tree: PathBuf,
        exec: PathBuf,
    }

    fn rig(name: &str) -> Rig {
        let iso = crate::util::isolated(name);
        std::env::remove_var(HELD);
        std::env::remove_var("CARGO_BUILD_JOBS");
        let bin = iso.path("bin");
        fs::create_dir_all(&bin).unwrap();
        wsp_testkit::script(&bin.join("cargo"), FAKE);
        let root = iso.path("root");
        let tree = root.join("tree");
        fs::create_dir_all(&tree).unwrap();
        fs::write(tree.join(".git"), "gitdir: x").unwrap();
        let state = iso.state();
        let exec = iso.path("exec");
        Rig { iso, bin, state, root, tree, exec }
    }

    fn manager(rig: &Rig) -> Manager {
        let mut cfg = Config::new(&rig.exec, "test-host");
        cfg.port = 0;
        cfg.tree_root = rig.root.clone();
        // The beat stays the default, never shorter (wsp-870): the manager drops a client it has not heard
        // for 3 of its beats and TERMs its undetached jobs (the shim's exit 143), and the shim these tests
        // spawn (`shim_at`, a real `Tcp` from the record) beats every `BEAT_SECS`. A 2 s beat here dropped any
        // shim slower than 6 s under load, a 1 s one any slower than 3 s.
        let since = Instant::now();
        loop {
            match Manager::start(cfg.clone()) {
                Ok(m) => return m,
                Err(wsp_manager::StartError::Locked { .. }) if since.elapsed() < Duration::from_secs(2) => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(e) => panic!("the manager starts on loopback: {e}"),
            }
        }
    }

    fn tcp(rig: &Rig, m: &Manager) -> crate::host::Tcp {
        let token = Token(fs::read_to_string(rig.exec.join(TOKEN_FILE)).unwrap().trim().to_string());
        crate::host::Tcp::new(m.addrs()[0], token, Role::Cli, "test")
    }

    fn mode(rig: &Rig, m: Mode, slots: usize) {
        Settings { mode: m, slots: Some(slots), jobs: Some(2), ..Settings::default() }.save(&rig.state).unwrap();
    }

    fn ctx<'a>(rig: &'a Rig, say: &'a dyn Fn(&str)) -> Ctx<'a> {
        Ctx {
            state: &rig.state,
            cwd: rig.tree.clone(),
            path_var: format!("{}:/usr/bin:/bin", rig.bin.display()),
            task: "wsp-9".into(),
            cores: 8,
            idle: &|| Some(0),
            thermal: &|| None,
            say,
            poll: Duration::from_millis(20),
            held: false,
            env: &|_| None,
            log: &|_, _| {},
            body: &|_| String::new(),
        }
    }

    fn caller_env() -> Vec<(String, String)> {
        vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("HOME".into(), "/nowhere".into()),
            ("WSP_TOKEN".into(), "s3cret".into()),
            ("OTHER".into(), "x".into()),
            ("CARGO_HOME".into(), "/c".into()),
        ]
    }

    /// The niceness this process runs at, which the manager in it hands on.
    const NICE_CEILING: i32 = if cfg!(target_os = "macos") { 20 } else { 19 };

    fn base_nice() -> i32 {
        let out = std::process::Command::new("ps").args(["-o", "ni=", "-p", &std::process::id().to_string()]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    }

    #[test]
    fn the_jobs_environment_is_an_allowlist_and_nice_is_an_argv_prefix() {
        for ok in ["PATH", "HOME", "TERM", "CARGO_TERM_COLOR", "CARGO_HOME", "RUSTFLAGS", "RUSTC_WRAPPER", "SCCACHE_DIR", "WSP_TASK", HELD] {
            assert!(job_env_allows(ok), "{ok}");
        }
        for no in ["WSP_TOKEN", "WSP_MANAGER_TOKEN", "CARGO_REGISTRY_TOKEN", "WSP_API_KEY", "GITHUB_TOKEN", "ANTHROPIC_API_KEY", "SSH_AUTH_SOCK", "OTHER", "LD_PRELOAD"] {
            assert!(!job_env_allows(no), "{no}");
        }
        let env = job_env(&caller_env(), &[("CARGO_BUILD_JOBS".into(), "2".into())]);
        let argv = job_argv(Path::new("/bin/cargo"), &s(&["build"]), &env, Some(NICE));
        assert_eq!(&argv[..5], &s(&["nice", "-n", "12", "env", "-i"])[..]);
        assert_eq!(&argv[argv.len() - 2..], &s(&["/bin/cargo", "build"])[..]);
        let line = argv.join(" ");
        assert!(line.contains("CARGO_BUILD_JOBS=2") && line.contains("CARGO_HOME=/c") && line.contains("PATH=/usr/bin:/bin"), "{line}");
        assert!(!line.contains("s3cret") && !line.contains("OTHER"), "a token never crosses: {line}");
        assert_eq!(job_argv(Path::new("/bin/cargo"), &[], &[], None)[0], "env", "unniced, no prefix");
        assert_eq!(job_class("cargo", &s(&["clippy"])), JobClass::Check);
        assert_eq!(job_class("cargo", &s(&["+nightly", "check"])), JobClass::Check);
        assert_eq!(job_class("cargo", &s(&["test"])), JobClass::Build);
    }

    #[test]
    fn an_admitted_run_is_one_job_and_its_output_and_exit_reach_the_caller() {
        let rig = rig("throttle-job-one");
        mode(&rig, Mode::On, 2);
        let m = manager(&rig);
        let host = tcp(&rig, &m);
        let said = RefCell::new(Vec::<String>::new());
        let say = |l: &str| said.borrow_mut().push(l.to_string());
        let got = Mutex::new(String::new());
        let out = |t: &str| got.lock().unwrap().push_str(t);
        let mut env = caller_env();
        env.push(("WSP_FAKE_EXIT".into(), "3".into()));
        let jobs = Jobs { host: &host, on: HostId("test-host".into()), tree_root: rig.root.clone(), outside: None, inproc: false, env, out: &out };
        assert_eq!(run_on(&ctx(&rig, &say), &jobs, "cargo", &s(&["build", "-p", "x"])), 3, "the job's exit is the shim's");
        let text = got.lock().unwrap().clone();
        assert!(text.contains("built by job:") && text.contains("args=build -p x"), "its output reached the caller: {text:?}");
        assert!(text.contains("jobs=2") && text.contains("held=yes"), "the decision's cap and hold went with it: {text}");
        assert!(text.contains("token=none") && text.contains("other=none"), "only the allowlist crossed: {text}");
        let nice: i32 = text.split("nice=").nth(1).unwrap().split_whitespace().next().unwrap().parse().unwrap();
        assert_eq!(nice, (base_nice() + NICE).min(NICE_CEILING), "niced by the argv's prefix: {text}");
        let rows = m.jobs();
        assert_eq!(rows.len(), 1, "one job.run: {rows:?}");
        assert_eq!(rows[0].0.row.0, "wsp-9");
        assert!(rows[0].0.job.starts_with("throttle:build@") && !rows[0].2, "{rows:?}");
        assert!(!builds_dir(&rig.state).join("slot-0").exists(), "the slot is let go: {:?}", said.borrow());
        m.stop();
    }

    #[test]
    fn the_shim_takes_its_tree_root_from_the_running_manager_not_a_jobs_json_that_names_another() {
        // wsp-427: install wrote jobs.json with ~ while a systemd drop-in ran
        // the manager on /mnt/data/src, and every build under it was refused.
        let rig = rig("throttle-427-root");
        mode(&rig, Mode::On, 2);
        let m = manager(&rig);
        let host = tcp(&rig, &m);
        let elsewhere = rig.iso.path("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let wrote = wsp_wire::manager::Jobs { build: 2, check: 4, tree_root: elsewhere.clone() };
        wsp_wire::manager::write_jobs(&rig.state, &wrote).unwrap();
        assert_eq!(crate::job_place::installed_tree_root(&rig.state), elsewhere, "jobs.json names root B");
        let root = crate::job_place::jobs_tree_root(&host, &rig.state);
        assert_eq!(root, rig.root, "the manager's hello names root A, and A is the one used");
        let said = RefCell::new(Vec::<String>::new());
        let say = |l: &str| said.borrow_mut().push(l.to_string());
        let got = Mutex::new(String::new());
        let out = |t: &str| got.lock().unwrap().push_str(t);
        let jobs = Jobs { host: &host, on: HostId("test-host".into()), tree_root: root, outside: None, inproc: false, env: caller_env(), out: &out };
        assert_eq!(run_on(&ctx(&rig, &say), &jobs, "cargo", &s(&["build"])), 0, "the build under A runs: {:?}", said.borrow());
        assert!(got.lock().unwrap().contains("built by job:"), "{:?}", said.borrow());
        m.stop();
    }

    #[test]
    fn a_slot_whose_job_ended_is_free_with_no_kill() {
        let rig = rig("throttle-job-slot");
        mode(&rig, Mode::On, 1);
        let m = manager(&rig);
        let host = tcp(&rig, &m);
        let said = RefCell::new(Vec::<String>::new());
        let say = |l: &str| said.borrow_mut().push(l.to_string());
        let out = |_: &str| {};
        let jobs = Jobs { host: &host, on: HostId("test-host".into()), tree_root: rig.root.clone(), outside: None, inproc: false, env: caller_env(), out: &out };
        // A run whose job has ended; then its hold left behind, in this
        // process's own name: `kill -0` would call it held for ever.
        assert_eq!(run_on(&ctx(&rig, &say), &jobs, "cargo", &s(&["test"])), 0);
        let ended = m.jobs()[0].0.clone();
        let mut rec = json!({"pid": std::process::id(), "task": "wsp-8", "cmd": "cargo test", "tree": "/t", "since": util::epoch_secs()});
        rec["job"] = serde_json::to_value(&ended).unwrap();
        fs::create_dir_all(builds_dir(&rig.state)).unwrap();
        fs::write(slot_path(&rig.state, 0), rec.to_string()).unwrap();
        let start = Instant::now();
        assert_eq!(run_on(&ctx(&rig, &say), &jobs, "cargo", &s(&["build"])), 0);
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(!said.borrow().iter().any(|l| l.contains("waiting")), "the ended job's slot was free: {:?}", said.borrow());
        assert_eq!(m.jobs().len(), 2);
        // The views read it the same way: the ended job holds nothing.
        let left = json!({"pid": std::process::id(), "task": "wsp-8", "cmd": "cargo test", "tree": "/t", "since": util::epoch_secs(), "job": serde_json::to_value(&ended).unwrap()});
        fs::write(slot_path(&rig.state, 0), left.to_string()).unwrap();
        let live = live_by(host.jobs().ok());
        assert!(builds_by(&rig.state, &live).is_empty());
        assert_eq!(reap_by(&rig.state, &live), 1);
        m.stop();
    }

    #[test]
    fn a_job_not_yet_in_the_table_holds_for_its_grace_and_a_running_one_holds() {
        let dir = std::env::temp_dir().join(format!("wsp-t-live-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("slot-0");
        let key = crate::host::job_key("wsp-1", 0, "throttle:build@1");
        let rec = json!({"pid": 1, "job": serde_json::to_value(&key).unwrap()});
        fs::write(&p, rec.to_string()).unwrap();
        assert!(live_by(Some(vec![]))(&p, &rec), "not yet started: within its grace");
        let row = |state| JobRow { key: key.clone(), class: JobClass::Build, pgid: 9, started: wsp_host_api::At(0), state };
        assert!(live_by(Some(vec![row(JobState::Running)]))(&p, &rec));
        assert!(!live_by(Some(vec![row(JobState::Ended)]))(&p, &rec));
        let old = std::time::SystemTime::now() - JOB_START_GRACE - Duration::from_secs(1);
        fs::OpenOptions::new().write(true).open(&p).unwrap().set_modified(old).unwrap();
        assert!(!live_by(Some(vec![]))(&p, &rec), "past its grace with no job: gone");
        touch(&p);
        assert!(live_by(Some(vec![]))(&p, &rec), "a waiting holder keeps it fresh");
        let _ = fs::remove_dir_all(&dir);
    }

    fn facts(idle: Option<u64>, limit: Option<u32>) -> HostFacts {
        HostFacts {
            load_centi: 150,
            cpus: 8,
            memory: wsp_host_api::MemoryPressure::Normal,
            swap_used_bytes: 0,
            disks: vec![],
            thermal: Thermal::Nominal,
            load5_centi: None,
            load15_centi: None,
            speed_limit_pct: limit,
            hid_idle_secs: idle,
            free_memory_bytes: None,
            pageouts: None,
        }
    }

    #[test]
    fn the_decision_reads_the_beats_facts() {
        let rig = rig("throttle-job-facts");
        let m = manager(&rig);
        let host = tcp(&rig, &m);
        let say = |_: &str| {};
        let got = Mutex::new(String::new());
        let out = |t: &str| got.lock().unwrap().push_str(t);
        let jobs = Jobs { host: &host, on: HostId("test-host".into()), tree_root: rig.root.clone(), outside: None, inproc: false, env: caller_env(), out: &out };
        let run = |beat: HostFacts, m: Mode| {
            Settings { mode: m, slots: Some(2), jobs: Some(4), hot_jobs: Some(1), ..Settings::default() }.save(&rig.state).unwrap();
            let read = move || Some(beat.clone());
            let (idle, thermal) = (beat_idle(&read), beat_thermal(&read));
            let mut c = ctx(&rig, &say);
            c.idle = &idle;
            c.thermal = &thermal;
            got.lock().unwrap().clear();
            assert_eq!(run_on(&c, &jobs, "cargo", &s(&["build"])), 0);
            got.lock().unwrap().clone()
        };
        let away = run(facts(Some(3600), Some(100)), Mode::Auto);
        assert!(away.contains("jobs=none") && away.contains(&format!("nice={}", base_nice())), "the beat says the person left: {away}");
        let here = run(facts(Some(10), Some(100)), Mode::Auto);
        assert!(here.contains("jobs=4") && here.contains(&format!("nice={}", (base_nice() + NICE).min(NICE_CEILING))), "the beat says the person is here: {here}");
        let hot = run(facts(Some(3600), Some(31)), Mode::Off);
        assert!(hot.contains("jobs=1") && hot.contains(&format!("nice={}", base_nice())), "the beat's clock is limited: {hot}");
        // And the view the daemon and `wip` read takes the same beat.
        let g = Given::of_facts(&facts(None, Some(31)));
        assert_eq!((g.load1, g.cores, g.speed_limit), (1.5, 8, Some(31)));
        assert_eq!(limit_of(&facts(None, Some(100))), None, "an unlimited clock draws no cell");
        m.stop();
    }

    /// What the child below writes back: the shim's exit and every program
    /// its process ran.
    const CHILD: &str = "WSP_TEST_RUN_RAW_CHILD";

    /// Not a test of its own: the parent tests run this binary again on it,
    /// so that `run_raw` is the whole process and its call log is the shim's.
    #[test]
    fn run_raw_child() {
        let Some(result) = std::env::var_os(CHILD) else { return };
        let args: Vec<String> = std::env::var("WSP_TEST_ARGV").unwrap().split(' ').map(String::from).collect();
        let _ = wsp_base::calls::drain_children();
        let mut argv = vec!["cargo".to_string()];
        argv.extend(args);
        let exit = run_raw(&argv);
        let calls: Vec<String> = wsp_base::calls::drain_children().0.into_keys().collect();
        fs::write(result, json!({"exit": exit, "calls": calls}).to_string()).unwrap();
        std::process::exit(0);
    }

    struct Child {
        child: std::process::Child,
        result: PathBuf,
    }

    /// `wsp throttle run cargo <args>` as its own process, under
    /// `WSP_JOBS=manager` with this host's record naming the loopback manager.
    fn shim(rig: &Rig, m: &Manager, args: &str, extra: &[(&str, &str)]) -> Child {
        shim_at(rig, m, &rig.tree, args, extra)
    }

    /// [`shim`] run from `cwd`.
    fn shim_at(rig: &Rig, m: &Manager, cwd: &Path, args: &str, extra: &[(&str, &str)]) -> Child {
        wsp_wire::manager::install_record(&rig.state, &wsp_wire::manager::Local::new(&rig.exec, m.addrs()[0].port()), Duration::from_secs(5)).unwrap();
        child_at(rig, cwd, args, extra)
    }

    /// [`shim_at`] with no manager record written.
    fn child_at(rig: &Rig, cwd: &Path, args: &str, extra: &[(&str, &str)]) -> Child {
        let result = rig.iso.path(&format!("result-{}", args.replace(' ', "_")));
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["throttle::manager_tests::run_raw_child", "--exact", "--nocapture", "--test-threads=1"])
            .current_dir(cwd)
            .env(CHILD, &result)
            .env("WSP_TEST_ARGV", args)
            .env("WSP_JOBS", "manager")
            .env("HOME", &rig.root)
            .env("PATH", format!("{}:/usr/bin:/bin", rig.bin.display()))
            .env_remove(HELD)
            .env_remove("WSP_TASK")
            .env_remove("CARGO_BUILD_JOBS")
            .env_remove("WSP_TEST_MACHINE")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in extra {
            cmd.env(k, v);
        }
        Child { child: cmd.spawn().unwrap(), result }
    }

    fn finished(c: Child) -> (Value, String) {
        let out = c.child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
        let v = fs::read_to_string(&c.result).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| panic!("the shim wrote no result: {text}"));
        (v, text)
    }

    const PROBES: &[&str] = &["sysctl", "pmset", "ioreg", "vm_stat", "ps", "kill", "memory_pressure"];

    #[test]
    fn run_raw_under_manager_sends_the_build_as_its_job_and_probes_nothing() {
        let rig = rig("throttle-job-raw");
        mode(&rig, Mode::On, 2);
        let m = manager(&rig);
        let (v, text) = finished(shim(&rig, &m, "build", &[("WSP_FAKE_EXIT", "5")]));
        assert_eq!(v["exit"], 5, "{text}");
        assert!(text.contains("built by job:") && text.contains("held=yes"), "its output on the shim's own stdout: {text}");
        let calls: Vec<String> = v["calls"].as_array().unwrap().iter().filter_map(|c| c.as_str().map(String::from)).collect();
        assert!(!calls.iter().any(|c| PROBES.contains(&c.as_str())), "the shim ran {calls:?}");
        let rows = m.jobs();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].0.row.0, "throttle", "no row: the key says throttle");
        m.stop();
    }

    /// A seat's scratch is under the state directory, outside the manager's
    /// tree root (wsp-361): `cargo --version` and `cargo build` there run in
    /// the shim's own process, as on a host with no manager, and exit 0. The
    /// manager runs no job outside its root; a build in a tree under it is
    /// still its job.
    #[test]
    fn run_raw_under_manager_runs_a_build_outside_the_tree_root_in_this_process() {
        let rig = rig("throttle-job-outside");
        mode(&rig, Mode::On, 2);
        let m = manager(&rig);
        let scratch = rig.state.join("scratch").join("wsp-9");
        fs::create_dir_all(&scratch).unwrap();
        assert!(!scratch.starts_with(&rig.root), "the scratch is outside the tree root");
        for args in ["--version", "build"] {
            let (v, text) = finished(shim_at(&rig, &m, &scratch, args, &[]));
            assert_eq!(v["exit"], 0, "{args}: {text}");
            assert!(text.contains("built by job:") && text.contains(&format!("args={args}")), "{args}: {text}");
            assert!(!text.contains("not under the manager's tree root"), "{args}: {text}");
            if args == "build" {
                assert!(text.contains("held=yes"), "a heavy run outside the root takes its holds: {text}");
            }
        }
        assert!(m.jobs().is_empty(), "nothing outside the root reached the manager: {:?}", m.jobs());
        let (v, text) = finished(shim(&rig, &m, "build", &[]));
        assert_eq!(v["exit"], 0, "{text}");
        assert_eq!(m.jobs().len(), 1, "under the root the build is the manager's job: {:?}", m.jobs());
        m.stop();
    }

    /// A hold of a run in the shim's own process (outside the tree root,
    /// wsp-361) is its pid's: it holds while the pid lives, whatever the
    /// manager's table says, and not once the pid is gone.
    #[test]
    fn a_hold_of_a_run_outside_the_tree_root_is_its_pids() {
        let rig = rig("throttle-hold-here");
        let p = rig.iso.path("hold");
        fs::write(&p, "{}").unwrap();
        let mut rec = record("wsp-9", "cargo", &s(&["build"]), &rig.tree);
        rec["job"] = serde_json::to_value(job_key_now("wsp-9", "cargo", &s(&["build"]))).unwrap();
        rec[HERE] = Value::Bool(true);
        assert!(live_by(Some(vec![]))(&p, &rec), "its pid lives, though no table holds its job");
        assert!(live_by(None)(&p, &rec));
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        let dead = gone.id();
        gone.wait().unwrap();
        rec["pid"] = json!(dead);
        assert!(!live_by(Some(vec![]))(&p, &rec), "its pid is gone: free, within the job grace or not");
    }

    /// With no manager the job is in the shim's own table, which another shim
    /// does not read (wsp-1119): that shim's empty table, past the grace, still
    /// finds the tree and slot holds held while the job runs.
    #[test]
    fn with_no_manager_a_running_heavy_builds_holds_outlast_the_grace_for_another_shim() {
        let rig = rig("throttle-inproc-hold");
        mode(&rig, Mode::On, 1);
        let pidfile = rig.iso.path("job.pid");
        let extra = [("WSP_JOBS", "inproc"), ("WSP_FAKE_PIDFILE", pidfile.to_str().unwrap()), ("WSP_FAKE_SLEEP", "60")];
        let c = child_at(&rig, &rig.tree, "build", &extra);
        let since = Instant::now();
        while fs::read_to_string(&pidfile).ok().and_then(|t| t.trim().parse::<u32>().ok()).is_none() {
            assert!(since.elapsed() < Duration::from_secs(20), "the job never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        let other = live_by(Some(vec![]));
        let old = std::time::SystemTime::now() - JOB_START_GRACE - Duration::from_secs(1);
        let held = [tree_path(&rig.state, &tree_of(&rig.tree)), slot_path(&rig.state, 0)].map(|p| {
            let rec = fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
            let aged = fs::OpenOptions::new().write(true).open(&p).and_then(|f| f.set_modified(old));
            aged.is_ok() && rec.is_some_and(|v| other(&p, &v))
        });
        // The job is stopped before asserting, so a failure leaves none behind.
        assert!(std::process::Command::new("kill").args(["-INT", &c.child.id().to_string()]).status().unwrap().success());
        let (v, text) = finished(c);
        assert_eq!(v["exit"], 130, "{text}");
        assert_eq!(held, [true, true], "the tree hold and the slot hold, to another shim: {text}");
    }

    #[test]
    fn ctrl_c_stops_the_job() {
        let rig = rig("throttle-job-int");
        mode(&rig, Mode::On, 2);
        let m = manager(&rig);
        let pidfile = rig.iso.path("job.pid");
        let c = shim(&rig, &m, "test", &[("WSP_FAKE_PIDFILE", pidfile.to_str().unwrap()), ("WSP_FAKE_SLEEP", "60")]);
        let since = Instant::now();
        let pid = loop {
            if let Some(p) = fs::read_to_string(&pidfile).ok().and_then(|t| t.trim().parse::<u32>().ok()) {
                break p;
            }
            assert!(since.elapsed() < Duration::from_secs(20), "the job never started");
            std::thread::sleep(Duration::from_millis(20));
        };
        let shim_pid = c.child.id().to_string();
        assert!(std::process::Command::new("kill").args(["-INT", &shim_pid]).status().unwrap().success());
        let stopped = Instant::now();
        let (v, text) = finished(c);
        assert_eq!(v["exit"], 130, "{text}");
        assert!(stopped.elapsed() < Duration::from_secs(15), "{text}");
        let gone = !std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().unwrap().success();
        assert!(gone, "the job's tool was ended");
        let rows = m.jobs();
        assert!(rows.len() == 1 && !rows[0].2, "and its job has ended: {rows:?}");
        let calls: Vec<String> = v["calls"].as_array().unwrap().iter().filter_map(|c| c.as_str().map(String::from)).collect();
        assert!(!calls.iter().any(|c| PROBES.contains(&c.as_str())), "the stop was job.stop, no kill: {calls:?}");
        m.stop();
    }
}
