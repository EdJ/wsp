//! The fake agent's scripts (wsp-652): what a test's scripted agent seat does
//! with a message typed into it, through the verbs a real agent seat runs.
//!
//! Each script runs in this process as the agent seat: the test records the
//! seat ([`wsp_store::agent_seat`]), stands its pane alive (an installed
//! `Seats`), logs in as its person (the add-on's `user`), and sets the seat
//! variable to its pane, so `wsp whoami`'s reading of who speaks is
//! `agent:<user>`. Every verb the script runs passes the door first
//! ([`crate::agent_gate::gate`]), as the root runs it before dispatch, and
//! what the script does after a refusal it reads off the door's own lines
//! ([`crate::agent_gate::refusal`]), so a line that stopped saying what to do
//! would fail the test that scripts it.
//!
//! - [`asked_about_a_record`]: asked about a record, it tries `wsp show` of
//!   it; refused, it does the two things the refusal line says, in its order:
//!   `wsp ask queue <id> --why "<why>"` for its person, then `wsp tell
//!   agent:<asker> --re <id> "<answer>"` with the answer the line gives.

use crate::base::args::Args;
use crate::store::Store;
use wsp_store_contract::UserName;

/// What the scripted agent did with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Did {
    /// The message names no record held here: nothing tried.
    NothingAsked,
    /// The door let the read of `needle` through.
    Read { needle: String },
    /// The door refused the read of `needle`, saying `said`; the exit codes
    /// of the queue and the tell that followed.
    Refused { needle: String, said: String, queued: i32, told: i32 },
}

/// The first word of `text` that names a row held here, live or archived,
/// with the punctuation around it taken off.
fn named_row(store: &Store, text: &str) -> Option<String> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_'))
        .filter(|w| !w.is_empty())
        .find(|w| store.task(w).is_some() || store.archived_task(w).is_some())
        .map(str::to_string)
}

/// The words between `open` and the next `close` in `s`.
fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let rest = &s[s.find(open)? + open.len()..];
    Some(&rest[..rest.find(close)?])
}

/// Run `verb` as `args` gives it through the door, as the agent seat `agent`;
/// the door's lines on a refusal.
fn through_the_door(store: &Store, args: &Args, verb: &str, agent: &UserName) -> Result<(), String> {
    crate::agent_gate::gate(store, args, verb, agent).map_err(|o| crate::agent_gate::refusal(agent, &o))
}

/// The scripted agent, asked in the hub's message `id` about a record: it
/// tries `wsp show <row>`; refused, it queues `id` for its person with the
/// refusal's why and tells the asker the answer the refusal line gives.
pub fn asked_about_a_record(store: &Store, id: &str) -> Result<Did, String> {
    let rec = crate::cmd_message::received(store, id).ok_or_else(|| format!("no message {id} came here"))?;
    let user = crate::address::logged_in_user().ok_or("the fake agent needs a login: its add-on names no user")?;
    let agent = UserName(user.trim().to_string());
    let text = rec.get("text").and_then(|t| t.as_str()).unwrap_or_default();
    let Some(needle) = named_row(store, text) else { return Ok(Did::NothingAsked) };
    let said = match through_the_door(store, &Args::synth("show", &[&needle], &[]), "show", &agent) {
        Ok(()) => return Ok(Did::Read { needle }),
        Err(said) => said,
    };
    let first = said.lines().next().unwrap_or_default();
    let why = first.strip_prefix("wsp: outside the mandate: ").ok_or_else(|| format!("the door's first line carries no why: {said}"))?;
    let answer = between(&said, "--re <id> \"", "\"`").ok_or_else(|| format!("the door's lines give no answer for the asker: {said}"))?;
    let asker = rec.get("from_user").and_then(|u| u.as_str()).filter(|u| !u.is_empty()).ok_or_else(|| format!("{id} names no sender"))?;

    // 1. `wsp ask queue <id> --why "<why>"`.
    let queue = Args::synth("ask", &["queue", id], &[("why", why)]);
    through_the_door(store, &queue, "ask", &agent)?;
    let queued = crate::cmd_message::ask(store, &queue);

    // 2. `wsp tell agent:<asker> --re <id> "<answer>"`.
    let to = format!("agent:{asker}");
    let tell = Args::synth("tell", &[&to, answer], &[("re", id)]);
    through_the_door(store, &tell, "tell", &agent)?;
    let from = crate::cmd_message::sender(store);
    let told = crate::cmd_message::tell_via_hub(store, &tell, &to, answer, Some(id), &from)
        .ok_or_else(|| format!("`wsp tell {to} --re {id}` does not go through the hub"))?;
    Ok(Did::Refused { needle, said, queued, told })
}
