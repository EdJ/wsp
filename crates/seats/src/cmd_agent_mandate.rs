//! `wsp agent mandate` and `wsp share`: the person writes their agent's mandate
//! and marks what of their private workspace it may share (wsp-648;
//! docs/personal-agents.md, "The mandate, as built").
//!
//! Every verb here goes through [`wsp_engine::agent_mandate`], the person's
//! wsp's side of `mandate.set` and `share.mark` (wsp-654), whose guards decide:
//! only `person:<user>` sets their own mandate or marks a record, a `seen` that
//! is not the current `rev` is refused `conflict`, and a mark on a record of a
//! shared workspace is refused with why. The mandate and the marks are records
//! of the person's private workspace, kept in this wsp's state directory, so
//! they never leave the machine (d7).
//!
//! Who calls is read the way `wsp whoami` reads it ([`caller`]): in the agent
//! seat a process is `agent:<user>`, which may read the mandate and the marks
//! and set neither; anywhere else it is the person the login names. With no
//! login there is no person whose agent this is, and every verb says so.
//!
//! - `wsp agent mandate [--json] [--form]`: the mandate in prose, as JSON, or as
//!   the text form `edit` reads. A person with none reads the empty default,
//!   said as such.
//! - `wsp agent mandate edit [--from FILE|-]`: the form in `$VISUAL`/`$EDITOR`,
//!   or read from a file or stdin. The form carries the `rev:` it was read at,
//!   and that is the `seen` sent, so an edit made over a newer mandate is
//!   refused as stale and writes nothing.
//! - `wsp agent mandate set <field> <change>…`: one field changed, sent with
//!   the `rev` just read.
//! - `wsp share <row> [--off]`, `wsp share ls [--json]`: the share mark.
//!
//! Not `wsp mandate` ([`crate::cmd_mandate`]), a seat's standing direction.

use std::collections::BTreeSet;
use std::io::Read;

use serde_json::json;
use wsp_engine::agent_mandate as kept;
use wsp_store_contract::{
    AgentMandate, AskKind, Principal, ProposalKind, QuietHours, Refusal, Rev, RowId, Sender, ShareTopic, Subject, UserName,
};

use crate::base::args::Args;
use crate::store::Store;

const USAGE: &str = "usage: wsp agent mandate [--json|--form] | wsp agent mandate edit [--from FILE|-] | \
wsp agent mandate set agree|topic|urgent|kinds +X -Y… | set per-hour N | set quiet HH:MM-HH:MM [ZONE]|off | set active yes|no";

const SHARE_USAGE: &str = "usage: wsp share <row> [--off] | wsp share ls [--json]";

/// What a verb says and the code it exits with: stdout for 0, stderr otherwise.
type Said = (String, i32);

/// Who is calling: whose mandate it is, and the principal the guards are told.
#[derive(Clone, Debug)]
pub struct Caller {
    pub user: UserName,
    pub by: Principal,
}

/// The caller as `wsp whoami` reads it: the agent seat speaks as
/// `agent:<user>`; any other process, in a pane or not, is `person:<user>`.
/// `None` with no login.
pub fn caller(store: &Store) -> Option<Caller> {
    let user = crate::address::logged_in_user().map(|u| u.trim().to_string()).filter(|u| !u.is_empty())?;
    let by = match crate::cmd_message::speaks_as_agent_here(store) {
        true => Principal::Agent(UserName(user.clone())),
        false => Principal::Person(user.clone()),
    };
    Some(Caller { user: UserName(user), by })
}

const NO_LOGIN: &str =
    "not logged in to a hub: the mandate and the share marks are your agent's, which speaks as your login — `wsp login` first";

fn say((text, code): Said) -> i32 {
    match code {
        0 => println!("{text}"),
        _ => eprintln!("{text}"),
    }
    code
}

/// `wsp agent mandate …`, `args.rest` starting with `mandate`.
pub fn run(store: &Store, args: &Args) -> i32 {
    let Some(c) = caller(store) else {
        return say((format!("wsp agent mandate: {NO_LOGIN}"), 1));
    };
    // `set agree +schedule -trunk`: the parse reads `-trunk` as a flag, so the
    // changes are taken from the command line as typed.
    let typed = match args.rest.get(1).map(String::as_str) {
        Some("set") => typed_after(args, &["agent", "mandate", "set"]),
        _ => None,
    };
    say(answer(store, &c, args, typed))
}

/// The words after `prefix` on this process's own command line, `--json` and
/// `--` aside, with every flag the parse made of them marked read. `None` when
/// the command line does not hold `prefix`: a call made from inside wsp.
fn typed_after(args: &Args, prefix: &[&str]) -> Option<Vec<String>> {
    typed_in(&std::env::args().skip(1).collect::<Vec<_>>(), args, prefix)
}

/// [`typed_after`] on a stated command line.
fn typed_in(argv: &[String], args: &Args, prefix: &[&str]) -> Option<Vec<String>> {
    let at = (0..argv.len()).find(|&i| argv.get(i..i + prefix.len()).is_some_and(|w| w.iter().zip(prefix).all(|(a, b)| a == b)))?;
    for name in args.flag_names() {
        args.mark(name);
    }
    Some(argv[at + prefix.len()..].iter().filter(|w| *w != "--json" && *w != "--").cloned().collect())
}

/// The verbs, for `c`. `typed` is `set`'s words as typed, where the command
/// line had them; else `args.rest` after `set`.
pub fn answer(store: &Store, c: &Caller, args: &Args, typed: Option<Vec<String>>) -> Said {
    match args.rest.get(1).map(String::as_str) {
        None => show(store, c, args),
        Some("edit") => edit(store, c, args),
        Some("set") => {
            let words = typed.unwrap_or_else(|| args.rest[2..].to_vec());
            set(store, c, &words, args.json())
        }
        Some(other) => (format!("wsp agent mandate: unknown `{other}` — {USAGE}"), 2),
    }
}

fn show(store: &Store, c: &Caller, args: &Args) -> Said {
    let m = kept::mandate(store, &c.user);
    if args.has("form") {
        return (form(&m), 0);
    }
    let marks = kept::marked(store);
    match args.json() {
        true => (shown_json(&m, &marks).to_string(), 0),
        false => (prose(&m, marks.len()), 0),
    }
}

fn shown_json(m: &AgentMandate, marks: &BTreeSet<Subject>) -> serde_json::Value {
    json!({
        "mandate": m,
        "empty": m.rev == Rev::default(),
        "marks": marks.iter().map(subject_text).collect::<Vec<_>>(),
    })
}

/// Whether a person who has written none has the default, or the mandate's rev.
fn written(m: &AgentMandate) -> bool {
    m.rev != Rev::default()
}

/// The mandate as a person reads it.
pub fn prose(m: &AgentMandate, marks: usize) -> String {
    let who = format!("agent:{}", m.user.0);
    let mut out = vec![match written(m) {
        true => format!("your agent's mandate ({who}), rev {}", m.rev.0),
        false => format!("you have written no mandate, so your agent ({who}) holds the empty default:"),
    }];
    let topics: Vec<&str> = m.may_share.topics.iter().map(|t| topic_word(*t)).collect();
    let marked = match marks {
        0 => String::new(),
        1 => " — and the 1 record you marked (`wsp share ls`)".into(),
        n => format!(" — and the {n} records you marked (`wsp share ls`)"),
    };
    out.push(match topics.is_empty() {
        true => format!("shares: nothing of your private workspace{marked}"),
        false => format!("shares: {}{marked}", topics.join(", ")),
    });
    out.push(match m.may_agree.is_empty() {
        true => "agrees to: nothing — every proposal needs you".into(),
        false => format!("agrees to: {} — any other proposal needs you", words(m.may_agree.iter().map(|k| k.0.clone()))),
    });
    let u = &m.urgent;
    out.push(match (u.from.is_empty(), u.kinds.is_empty() || u.per_hour == 0) {
        (true, _) => "may interrupt you: nobody".into(),
        (false, true) => format!(
            "may interrupt you: nobody yet — {} named, but no kind or hourly limit (`set kinds +ask`, `set per-hour 2`)",
            words(u.from.iter().map(sender_text))
        ),
        (false, false) => format!(
            "may interrupt you: {}, with {}, at most {} an hour each",
            words(u.from.iter().map(sender_text)),
            words(u.kinds.iter().map(|k| kind_word(*k).to_string())),
            u.per_hour
        ),
    });
    let mut quiet: Vec<String> = m.quiet.hours.iter().map(hours_text).collect();
    if let Some(at) = m.quiet.until {
        quiet.push(format!("until {}", crate::util::iso_at((at.0 / 1000) as i64)));
    }
    out.push(match quiet.is_empty() {
        true => "quiet hours: none".into(),
        false => format!("quiet hours: {}", quiet.join(", ")),
    });
    out.push(match m.answer_while_active {
        true => "while you are active: it answers for you".into(),
        false => "while you are active: it files and surfaces, and leaves answering to you".into(),
    });
    if !written(m) {
        out.push("`wsp agent mandate set …` or `wsp agent mandate edit` writes one".into());
    }
    out.join("\n")
}

fn words(it: impl Iterator<Item = String>) -> String {
    it.collect::<Vec<_>>().join(", ")
}

pub(crate) fn topic_word(t: ShareTopic) -> &'static str {
    match t {
        ShareTopic::Availability => "availability",
        ShareTopic::WorkingOn => "working_on",
        ShareTopic::Unknown => "unknown",
    }
}

fn topic_of(w: &str) -> Result<ShareTopic, String> {
    match w {
        "availability" => Ok(ShareTopic::Availability),
        "working_on" | "working-on" => Ok(ShareTopic::WorkingOn),
        _ => Err(format!("no topic `{w}`: the topics are availability and working_on")),
    }
}

fn kind_word(k: AskKind) -> &'static str {
    match k {
        AskKind::Ask => "ask",
        AskKind::Note => "note",
        AskKind::Flag => "flag",
        AskKind::Tell => "tell",
    }
}

fn kind_of(w: &str) -> Result<AskKind, String> {
    match w {
        "ask" => Ok(AskKind::Ask),
        "note" => Ok(AskKind::Note),
        "flag" => Ok(AskKind::Flag),
        "tell" => Ok(AskKind::Tell),
        _ => Err(format!("no kind `{w}`: the kinds are ask, note, flag and tell")),
    }
}

fn sender_text(s: &Sender) -> String {
    match s {
        Sender::User(u) => format!("@{}", u.0),
        Sender::Principal(Principal::Person(p)) => format!("person:{p}"),
        Sender::Principal(Principal::Agent(u)) => format!("agent:{}", u.0),
        Sender::Principal(other) => format!("{other:?}"),
    }
}

fn sender_of(w: &str) -> Result<Sender, String> {
    let named = |n: &str| match n.is_empty() || n.contains(|c: char| c.is_whitespace() || c == ':' || c == '@') {
        true => Err(format!("`{w}` names nobody: @<user>, person:<user> or agent:<user>")),
        false => Ok(n.to_string()),
    };
    if let Some(u) = w.strip_prefix('@') {
        return Ok(Sender::User(UserName(named(u)?)));
    }
    if let Some(u) = w.strip_prefix("person:") {
        return Ok(Sender::Principal(Principal::Person(named(u)?)));
    }
    if let Some(u) = w.strip_prefix("agent:") {
        return Ok(Sender::Principal(Principal::Agent(UserName(named(u)?))));
    }
    Err(format!("`{w}` names nobody: @<user>, person:<user> or agent:<user>"))
}

fn clock(min: u16) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

fn hours_text(h: &QuietHours) -> String {
    format!("{}-{} {}", clock(h.from), clock(h.to), h.zone)
}

fn minutes(w: &str) -> Option<u16> {
    let (h, m) = w.split_once(':')?;
    let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && w.len() == 5).then_some(h * 60 + m)
}

/// `22:00-07:00 [ZONE]`; the zone is this machine's where none is named.
fn hours_of(words: &[&str]) -> Result<QuietHours, String> {
    let bad = || format!("quiet hours are HH:MM-HH:MM [ZONE] (22:00-07:00 Europe/Copenhagen), not `{}`", words.join(" "));
    let (span, zone) = match words {
        [span] => (*span, local_zone()),
        [span, zone] => (*span, zone.to_string()),
        _ => return Err(bad()),
    };
    let (a, b) = span.split_once('-').ok_or_else(bad)?;
    let (from, to) = (minutes(a).ok_or_else(bad)?, minutes(b).ok_or_else(bad)?);
    if zone.is_empty() || zone.contains(char::is_whitespace) {
        return Err(bad());
    }
    Ok(QuietHours { from, to, zone })
}

/// This machine's zone: `$TZ`, else what `/etc/localtime` points at, else UTC.
fn local_zone() -> String {
    if let Some(tz) = std::env::var("TZ").ok().map(|t| t.trim_start_matches(':').to_string()).filter(|t| !t.is_empty()) {
        return tz;
    }
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|p| p.to_string_lossy().split_once("zoneinfo/").map(|(_, z)| z.to_string()))
        .filter(|z| !z.is_empty())
        .unwrap_or_else(|| "UTC".into())
}

fn yes_no(w: &str) -> Result<bool, String> {
    match w {
        "yes" | "on" | "true" => Ok(true),
        "no" | "off" | "false" => Ok(false),
        _ => Err(format!("`{w}` is yes or no")),
    }
}

/// `+x`, `-x` or a bare `x` (an add), each applied to `set`.
fn changes<T: Ord>(set: &mut BTreeSet<T>, ops: &[String], of: impl Fn(&str) -> Result<T, String>) -> Result<(), String> {
    if ops.is_empty() {
        return Err("no change named: +X adds, -X takes away".into());
    }
    for op in ops {
        let (add, w) = match op.as_bytes().first() {
            Some(b'+') => (true, &op[1..]),
            Some(b'-') => (false, &op[1..]),
            _ => (true, op.as_str()),
        };
        let v = of(w)?;
        match add {
            true => set.insert(v),
            false => set.remove(&v),
        };
    }
    Ok(())
}

/// One field of `m` changed by `words` (`agree +schedule -trunk`).
fn changed(mut m: AgentMandate, words: &[String]) -> Result<AgentMandate, String> {
    let Some((field, ops)) = words.split_first() else {
        return Err(USAGE.into());
    };
    let refs: Vec<&str> = ops.iter().map(String::as_str).collect();
    match field.as_str() {
        "agree" => changes(&mut m.may_agree, ops, |w| match w.is_empty() || w.contains(char::is_whitespace) {
            true => Err(format!("`{w}` is no proposal kind: one word (schedule, information)")),
            false => Ok(ProposalKind(w.to_string())),
        })?,
        "topic" | "share" => changes(&mut m.may_share.topics, ops, topic_of)?,
        "urgent" => changes(&mut m.urgent.from, ops, sender_of)?,
        "kinds" => changes(&mut m.urgent.kinds, ops, kind_of)?,
        "per-hour" => match refs.as_slice() {
            [n] => m.urgent.per_hour = n.parse().map_err(|_| format!("per-hour is a number, not `{n}`"))?,
            _ => return Err("per-hour takes one number: `set per-hour 2`".into()),
        },
        "quiet" => match refs.as_slice() {
            ["off"] => m.quiet.hours.clear(),
            ws => m.quiet.hours = vec![hours_of(ws)?],
        },
        "active" => match refs.as_slice() {
            [w] => m.answer_while_active = yes_no(w)?,
            _ => return Err("active takes yes or no: whether it answers for you while you are active".into()),
        },
        other => return Err(format!("no field `{other}` — {USAGE}")),
    }
    Ok(m)
}

fn set(store: &Store, c: &Caller, words: &[String], json: bool) -> Said {
    let held = kept::mandate(store, &c.user);
    let seen = held.rev.clone();
    let next = match changed(held, words) {
        Ok(m) => m,
        Err(why) => return (format!("wsp agent mandate set: {why}"), 2),
    };
    send(store, c, next, seen, "set", json)
}

/// `next` sent as `mandate.set` with `seen`, and what came of it in the CLI's words.
fn send(store: &Store, c: &Caller, next: AgentMandate, seen: Rev, verb: &str, json: bool) -> Said {
    match kept::set(store, &c.user, &c.by, AgentMandate { user: c.user.clone(), ..next }, seen.clone()) {
        Ok(stored) => match json {
            true => (shown_json(&stored, &kept::marked(store)).to_string(), 0),
            false => (format!("mandate {verb}, now rev {}\n{}", stored.rev.0, prose(&stored, kept::marked(store).len())), 0),
        },
        Err(Refusal::Conflict { current }) => (
            format!(
                "wsp agent mandate {verb}: stale — this change was made against {} and the mandate is at rev {} now, \
                 set since it was read; nothing was written. Read it again (`wsp agent mandate`) and make the change over that",
                match seen == Rev::default() {
                    true => "no mandate".into(),
                    false => format!("rev {}", seen.0),
                },
                current.0
            ),
            1,
        ),
        Err(r) => (format!("wsp agent mandate {verb}: {}", refused(&r, c)), 1),
    }
}

/// A refusal of the guards, said to the person.
fn refused(r: &Refusal, c: &Caller) -> String {
    match r {
        Refusal::Forbidden { by: Principal::Agent(u) } => format!(
            "refused: this is the agent seat, which speaks as agent:{} — it reads the mandate and its share marks and never sets them; \
             your own shell does",
            u.0
        ),
        Refusal::Forbidden { by } => format!("refused: only person:{} sets the mandate or a share mark, not {by:?}", c.user.0),
        Refusal::Invalid { reason } => reason.clone(),
        Refusal::NotFound { subject } => format!(
            "no {} on this wsp (a note has no record of its own to mark until phase 3, wsp-882)",
            subject_text(subject)
        ),
        other => format!("refused: {other:?}"),
    }
}

fn edit(store: &Store, c: &Caller, args: &Args) -> Said {
    let extra = args.rest.get(2).filter(|w| *w != "-");
    if let Some(extra) = extra {
        return (format!("wsp agent mandate edit: unexpected `{extra}` — {USAGE}"), 2);
    }
    let held = kept::mandate(store, &c.user);
    let text = match args.get("from") {
        // `--from -`: the parse leaves the dash a word of its own.
        Some(f) if f == "-" || (f == "true" && args.rest.get(2).is_some_and(|w| w == "-")) => {
            let mut s = String::new();
            if let Err(e) = std::io::stdin().read_to_string(&mut s) {
                return (format!("wsp agent mandate edit: stdin could not be read: {e}"), 1);
            }
            s
        }
        Some(f) if f == "true" => return ("wsp agent mandate edit: --from takes a file, or - for stdin".into(), 2),
        Some(f) => match std::fs::read_to_string(crate::util::expand(&f)) {
            Ok(s) => s,
            Err(e) => return (format!("wsp agent mandate edit: {f} could not be read: {e}"), 1),
        },
        None => {
            let before = form(&held);
            match in_editor(&before) {
                Ok(after) if after == before => return ("mandate unchanged: the form came back as it went out".into(), 0),
                Ok(after) => after,
                Err(why) => return (format!("wsp agent mandate edit: {why}"), 1),
            }
        }
    };
    let (next, seen) = match from_form(&text, &held) {
        Ok(read) => read,
        Err(why) => return (format!("wsp agent mandate edit: {why}; nothing was written"), 2),
    };
    send(store, c, next, seen, "edit", args.json())
}

/// `text` in `$VISUAL`, else `$EDITOR`, else `vi`; what the file holds after.
fn in_editor(text: &str) -> Result<String, String> {
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "vi".into());
    let path = std::env::temp_dir().join(format!("wsp-agent-mandate-{}.txt", std::process::id()));
    std::fs::write(&path, text).map_err(|e| format!("{} could not be written: {e}", path.display()))?;
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&path)
        .status()
        .map_err(|e| format!("{editor} could not be started: {e}"));
    let read = std::fs::read_to_string(&path).map_err(|e| format!("{} could not be read back: {e}", path.display()));
    let _ = std::fs::remove_file(&path);
    match status? {
        s if s.success() => read,
        s => Err(format!("{editor} exited {s}; nothing was written")),
    }
}

/// The mandate as the small text form `edit` reads, carrying the rev it was read at.
pub fn form(m: &AgentMandate) -> String {
    let list = |v: Vec<String>| v.join(", ");
    let mut out = vec![
        format!("# Your agent's mandate (agent:{}). Lines starting with # are ignored; an empty value is none.", m.user.0),
        "# `rev` is the revision this was read at: an edit over a newer one is refused as stale.".into(),
        format!("rev: {}", m.rev.0),
        "# topics of your private workspace it may share: availability, working_on".into(),
        format!("share: {}", list(m.may_share.topics.iter().map(|t| topic_word(*t).to_string()).collect())),
        "# proposal kinds it may agree to for you, one word each (schedule, information)".into(),
        format!("agree: {}", list(m.may_agree.iter().map(|k| k.0.clone()).collect())),
        "# who may interrupt you: @<user> (as person or agent), person:<user>, agent:<user>".into(),
        format!("urgent: {}", list(m.urgent.from.iter().map(sender_text).collect())),
        "# which kinds of message may interrupt: ask, note, flag, tell".into(),
        format!("urgent kinds: {}", list(m.urgent.kinds.iter().map(|k| kind_word(*k).to_string()).collect())),
        "# the most interruptions one sender gets in an hour (0: none)".into(),
        format!("urgent per hour: {}", m.urgent.per_hour),
        "# quiet hours, one span a line: HH:MM-HH:MM ZONE".into(),
    ];
    match m.quiet.hours.is_empty() {
        true => out.push("quiet: ".into()),
        false => out.extend(m.quiet.hours.iter().map(|h| format!("quiet: {}", hours_text(h)))),
    }
    out.push("# whether it answers for you while you are active: yes or no".into());
    out.push(format!("answer while active: {}", if m.answer_while_active { "yes" } else { "no" }));
    out.join("\n") + "\n"
}

/// The mandate a form says, over `held` (which keeps what the form does not
/// carry: quiet `until`), and the rev it was read at.
pub fn from_form(text: &str, held: &AgentMandate) -> Result<(AgentMandate, Rev), String> {
    let mut m = AgentMandate::empty(held.user.clone());
    m.quiet.until = held.quiet.until;
    let mut seen = None;
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |why: String| format!("line {}: {why}", n + 1);
        let (key, value) = line.split_once(':').ok_or_else(|| at(format!("`{line}` is no `field: value`")))?;
        let items: Vec<String> =
            value.split(|c: char| c == ',' || c.is_whitespace()).filter(|w| !w.is_empty()).map(str::to_string).collect();
        match key.trim() {
            "rev" => seen = Some(Rev(value.trim().to_string())),
            "share" => {
                for w in &items {
                    m.may_share.topics.insert(topic_of(w).map_err(at)?);
                }
            }
            "agree" => m.may_agree.extend(items.iter().map(|w| ProposalKind(w.clone()))),
            "urgent" => {
                for w in &items {
                    m.urgent.from.insert(sender_of(w).map_err(at)?);
                }
            }
            "urgent kinds" => {
                for w in &items {
                    m.urgent.kinds.insert(kind_of(w).map_err(at)?);
                }
            }
            "urgent per hour" => {
                m.urgent.per_hour = value.trim().parse().map_err(|_| at(format!("per hour is a number, not `{}`", value.trim())))?
            }
            "quiet" if items.is_empty() => {}
            "quiet" => m.quiet.hours.push(hours_of(&value.split_whitespace().collect::<Vec<_>>()).map_err(at)?),
            "answer while active" => m.answer_while_active = yes_no(value.trim()).map_err(at)?,
            other => return Err(at(format!("no field `{other}`"))),
        }
    }
    let seen = seen.ok_or("the form names no `rev:` — start from `wsp agent mandate --form`, which carries the one it was read at")?;
    Ok((m, seen))
}

fn subject_text(s: &Subject) -> String {
    match s {
        Subject::Row(r) => format!("row {}", r.0),
        other => format!("{other:?}"),
    }
}

/// `wsp share <row> [--off]` and `wsp share ls`.
pub fn share(store: &Store, args: &Args) -> i32 {
    let Some(c) = caller(store) else {
        return say((format!("wsp share: {NO_LOGIN}"), 1));
    };
    say(share_answer(store, &c, args))
}

pub fn share_answer(store: &Store, c: &Caller, args: &Args) -> Said {
    // `--off <row>`: the parse hands the row to the flag.
    let off = args.get("off");
    let mut words: Vec<String> = args.rest.clone();
    if let Some(row) = off.as_ref().filter(|v| *v != "true") {
        words.insert(0, row.clone());
    }
    match words.as_slice() {
        [ls] if ls == "ls" && off.is_none() => {
            let marks = kept::marked(store);
            if args.json() {
                return (json!({ "marks": marks.iter().map(subject_text).collect::<Vec<_>>() }).to_string(), 0);
            }
            match marks.is_empty() {
                true => ("nothing is marked shareable: your agent shares only your shared workspaces and the mandate's topics".into(), 0),
                false => {
                    let lines: Vec<String> = marks
                        .iter()
                        .map(|s| match s {
                            Subject::Row(r) => match store.task(&r.0) {
                                Some(t) => format!("{}  {}", r.0, t.title),
                                None => format!("{}  (no longer here)", r.0),
                            },
                            other => subject_text(other),
                        })
                        .collect();
                    (lines.join("\n"), 0)
                }
            }
        }
        [needle] => {
            let id = store.find_task(needle).map(|t| t.id).unwrap_or_else(|| needle.clone());
            let on = off.is_none();
            match kept::mark(store, &c.user, &c.by, Subject::Row(RowId(id.clone())), on) {
                Ok(()) => match on {
                    true => (format!("{id} is marked shareable: your agent may share it"), 0),
                    false => (format!("{id} is no longer marked shareable"), 0),
                },
                Err(r) => (format!("wsp share: {}", refused(&r, c)), 1),
            }
        }
        _ => (format!("wsp share: {SHARE_USAGE}"), 2),
    }
}

/// The verbs this module answers to at the top level: `wsp agent mandate` is
/// dispatched by `wsp agent` and helped there.
pub const VERBS: &[crate::verbs::Verb] = &[crate::verbs::Verb {
    names: &["share"],
    run: share,
    help: &[crate::verbs::Help {
        section: crate::verbs::Section::Agents,
        order: 507,
        text: r##"  wsp share <row> [--off]           mark a row of your private workspace as one
                                    your agent may share, or clear the mark; a
                                    shared workspace's rows are shared already
  wsp share ls [--json]             the rows marked shareable"##,
    }],
}];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Task;
    use wsp_store_contract::{SharedName, WorkspaceId};

    fn ed() -> Caller {
        Caller { user: UserName("ed".into()), by: Principal::Person("ed".into()) }
    }

    fn agent() -> Caller {
        Caller { user: UserName("ed".into()), by: Principal::Agent(UserName("ed".into())) }
    }

    fn go(store: &Store, c: &Caller, rest: &[&str], flags: &[(&str, &str)]) -> Said {
        let mut all = vec!["mandate"];
        all.extend_from_slice(rest);
        answer(store, c, &Args::synth("agent", &all, flags), None)
    }

    fn share_go(store: &Store, c: &Caller, rest: &[&str], flags: &[(&str, &str)]) -> Said {
        share_answer(store, c, &Args::synth("share", rest, flags))
    }

    fn task(store: &Store, id: &str, workspace: WorkspaceId) {
        let mut t = Task::new("a row", id);
        t.workspace = workspace;
        store.save_task(&t).unwrap();
    }

    fn held(store: &Store) -> AgentMandate {
        kept::mandate(store, &UserName("ed".into()))
    }

    /// The parse makes a flag of `-trunk` and hands it `+x` after it; `set`
    /// reads the line as typed and marks those flags read.
    #[test]
    fn set_takes_its_changes_from_the_line_as_typed() {
        let line: Vec<String> =
            ["agent", "mandate", "set", "agree", "-trunk", "+schedule", "--json"].iter().map(|w| w.to_string()).collect();
        let args = Args::parse(line.clone());
        assert_eq!(args.rest, ["mandate", "set", "agree"], "the parse alone loses -trunk and +schedule");
        let typed = typed_in(&line, &args, &["agent", "mandate", "set"]).unwrap();
        assert_eq!(typed, ["agree", "-trunk", "+schedule"]);
        assert!(args.dropped().is_empty(), "the word -trunk took is read, so nothing is misheard");
        assert_eq!(typed_in(&line[1..], &args, &["agent", "mandate", "set"]), None);

        let s = crate::testkit::store("am-cli-typed");
        assert_eq!(go(&s, &ed(), &["set", "agree", "+trunk"], &[]).1, 0);
        assert_eq!(answer(&s, &ed(), &args, Some(typed)).1, 0);
        assert_eq!(held(&s).may_agree, BTreeSet::from([ProposalKind("schedule".into())]));
    }

    #[test]
    fn a_person_with_none_reads_the_empty_default_said_as_such() {
        let s = crate::testkit::store("am-cli-empty");
        let (said, code) = go(&s, &ed(), &[], &[]);
        assert_eq!(code, 0);
        assert!(said.starts_with("you have written no mandate, so your agent (agent:ed) holds the empty default:"), "{said}");
        for line in ["shares: nothing", "agrees to: nothing", "may interrupt you: nobody", "quiet hours: none"] {
            assert!(said.contains(line), "{line} in {said}");
        }
        let v: serde_json::Value = serde_json::from_str(&go(&s, &ed(), &[], &[("json", "true")]).0).unwrap();
        assert_eq!((v["empty"].as_bool(), v["mandate"]["user"].as_str()), (Some(true), Some("ed")));
        assert!(!s.state_file(kept::FILE).exists(), "a read writes nothing");
    }

    #[test]
    fn each_set_round_trips_through_the_kept_mandate() {
        let s = crate::testkit::store("am-cli-set");
        let (said, code) = go(&s, &ed(), &["set", "agree", "+schedule", "+trunk"], &[]);
        assert_eq!(code, 0, "{said}");
        assert!(said.starts_with("mandate set, now rev 1\nyour agent's mandate (agent:ed), rev 1"), "{said}");
        assert_eq!(go(&s, &ed(), &["set", "agree", "-trunk"], &[]).1, 0);
        assert_eq!(held(&s).may_agree, BTreeSet::from([ProposalKind("schedule".into())]));

        assert_eq!(go(&s, &ed(), &["set", "urgent", "+@bo", "+agent:al"], &[]).1, 0);
        assert_eq!(go(&s, &ed(), &["set", "kinds", "+ask"], &[]).1, 0);
        assert_eq!(go(&s, &ed(), &["set", "per-hour", "2"], &[]).1, 0);
        assert_eq!(go(&s, &ed(), &["set", "quiet", "22:00-07:00", "Europe/Copenhagen"], &[]).1, 0);
        assert_eq!(go(&s, &ed(), &["set", "topic", "+availability"], &[]).1, 0);
        assert_eq!(go(&s, &ed(), &["set", "active", "yes"], &[]).1, 0);

        let m = held(&s);
        assert_eq!(m.rev, Rev("8".into()));
        assert_eq!(
            m.urgent.from,
            BTreeSet::from([Sender::User(UserName("bo".into())), Sender::Principal(Principal::Agent(UserName("al".into())))])
        );
        assert_eq!((m.urgent.kinds.clone(), m.urgent.per_hour), (BTreeSet::from([AskKind::Ask]), 2));
        assert_eq!(m.quiet.hours, vec![QuietHours { from: 1320, to: 420, zone: "Europe/Copenhagen".into() }]);
        assert_eq!(m.may_share.topics, BTreeSet::from([ShareTopic::Availability]));
        assert!(m.answer_while_active);

        let said = go(&s, &ed(), &[], &[]).0;
        assert!(said.contains("shares: availability\n"), "{said}");
        assert!(said.contains("agrees to: schedule — any other proposal needs you"), "{said}");
        assert!(said.contains("may interrupt you: agent:al, @bo, with ask, at most 2 an hour each"), "{said}");
        assert!(said.contains("quiet hours: 22:00-07:00 Europe/Copenhagen"), "{said}");
        assert!(said.contains("while you are active: it answers for you"), "{said}");

        assert_eq!(go(&s, &ed(), &["set", "quiet", "off"], &[]).1, 0);
        assert!(held(&s).quiet.hours.is_empty());

        for bad in [&["set", "topic", "+gossip"][..], &["set", "quiet", "25:00-07:00"], &["set", "urgent", "+bo"], &["set", "nope", "x"], &["set"]] {
            assert_eq!(go(&s, &ed(), bad, &[]).1, 2, "{bad:?}");
        }
        assert_eq!(held(&s).rev, Rev("9".into()), "a refused set writes nothing");
    }

    #[test]
    fn edit_from_a_form_round_trips_and_a_stale_one_is_refused() {
        let s = crate::testkit::store("am-cli-edit");
        let path = std::env::temp_dir().join(format!("am-cli-edit-{}.txt", std::process::id()));

        // The form as read, changed, and read back.
        let read = go(&s, &ed(), &[], &[("form", "true")]).0;
        assert!(read.contains("\nrev: \n"), "{read}");
        let changed = read
            .replace("share: \n", "share: availability, working_on\n")
            .replace("agree: \n", "agree: schedule\n")
            .replace("urgent: \n", "urgent: @bo\n")
            .replace("quiet: \n", "quiet: 22:00-07:00 Europe/Copenhagen\nquiet: 12:00-13:00 UTC\n");
        std::fs::write(&path, &changed).unwrap();
        let (said, code) = go(&s, &ed(), &["edit"], &[("from", path.to_str().unwrap())]);
        assert_eq!(code, 0, "{said}");
        let m = held(&s);
        assert_eq!(m.rev, Rev("1".into()));
        assert_eq!(m.may_share.topics, BTreeSet::from([ShareTopic::Availability, ShareTopic::WorkingOn]));
        assert_eq!(m.quiet.hours.len(), 2);
        // The form of what is kept reads back as the same mandate.
        let (again, seen) = from_form(&form(&m), &m).unwrap();
        assert_eq!((AgentMandate { rev: m.rev.clone(), ..again }, seen), (m.clone(), m.rev.clone()));

        // Someone sets it in between: the form read at rev 1 is stale.
        let at_one = form(&m);
        assert_eq!(go(&s, &ed(), &["set", "agree", "+info"], &[]).1, 0);
        std::fs::write(&path, at_one.replace("agree: schedule", "agree: trunk")).unwrap();
        let (said, code) = go(&s, &ed(), &["edit"], &[("from", path.to_str().unwrap())]);
        assert_eq!(code, 1);
        assert!(said.starts_with("wsp agent mandate edit: stale — this change was made against rev 1 and the mandate is at rev 2 now"), "{said}");
        assert!(said.contains("nothing was written"), "{said}");
        assert_eq!(held(&s).may_agree, BTreeSet::from([ProposalKind("info".into()), ProposalKind("schedule".into())]));

        // A form that names no rev, or a field there is none of, is refused.
        std::fs::write(&path, "share: availability\n").unwrap();
        assert_eq!(go(&s, &ed(), &["edit"], &[("from", path.to_str().unwrap())]).1, 2);
        std::fs::write(&path, "rev: 2\nmood: sunny\n").unwrap();
        assert_eq!(go(&s, &ed(), &["edit"], &[("from", path.to_str().unwrap())]).1, 2);
        assert_eq!(held(&s).rev, Rev("2".into()));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_agent_seat_reads_and_cannot_set_the_mandate_or_a_share_mark() {
        let s = crate::testkit::store("am-cli-agent");
        task(&s, "wsp-1", WorkspaceId::Private);
        assert_eq!(go(&s, &ed(), &["set", "agree", "+schedule"], &[]).1, 0);

        let (said, code) = go(&s, &agent(), &["set", "agree", "+trunk"], &[]);
        assert_eq!(code, 1);
        assert!(said.contains("this is the agent seat, which speaks as agent:ed"), "{said}");
        let path = std::env::temp_dir().join(format!("am-cli-agent-{}.txt", std::process::id()));
        std::fs::write(&path, form(&held(&s)).replace("agree: schedule", "agree: trunk")).unwrap();
        assert_eq!(go(&s, &agent(), &["edit"], &[("from", path.to_str().unwrap())]).1, 1);
        let _ = std::fs::remove_file(&path);
        assert_eq!(held(&s).may_agree, BTreeSet::from([ProposalKind("schedule".into())]));

        let (said, code) = share_go(&s, &agent(), &["wsp-1"], &[]);
        assert_eq!(code, 1);
        assert!(said.contains("agent seat"), "{said}");
        assert!(kept::marked(&s).is_empty());

        // It reads both.
        assert!(go(&s, &agent(), &[], &[]).0.contains("agrees to: schedule"));
        assert_eq!(share_go(&s, &agent(), &["ls"], &[]).1, 0);
    }

    #[test]
    fn share_marks_lists_and_clears_a_private_row_and_refuses_a_shared_one_with_why() {
        let s = crate::testkit::store("am-cli-share");
        task(&s, "wsp-1", WorkspaceId::Private);
        task(&s, "wsp-2", WorkspaceId::Shared(SharedName("acme".into())));
        assert!(share_go(&s, &ed(), &["ls"], &[]).0.starts_with("nothing is marked shareable"));

        assert_eq!(share_go(&s, &ed(), &["wsp-1"], &[]), ("wsp-1 is marked shareable: your agent may share it".into(), 0));
        assert_eq!(share_go(&s, &ed(), &["ls"], &[]).0, "wsp-1  a row");
        let v: serde_json::Value = serde_json::from_str(&share_go(&s, &ed(), &["ls"], &[("json", "true")]).0).unwrap();
        assert_eq!(v["marks"], json!(["row wsp-1"]));
        assert!(go(&s, &ed(), &[], &[]).0.contains("and the 1 record you marked"));

        assert_eq!(share_go(&s, &ed(), &["wsp-1"], &[("off", "true")]).1, 0);
        assert!(kept::marked(&s).is_empty());
        // `--off wsp-1`, the flag first, the same.
        assert_eq!(share_go(&s, &ed(), &["wsp-1"], &[]).1, 0);
        assert_eq!(share_go(&s, &ed(), &[], &[("off", "wsp-1")]), ("wsp-1 is no longer marked shareable".into(), 0));

        let (said, code) = share_go(&s, &ed(), &["wsp-2"], &[]);
        assert_eq!(code, 1);
        assert!(said.contains("row wsp-2 is in shared:acme") && said.contains("may share already"), "{said}");
        let (said, code) = share_go(&s, &ed(), &["wsp-9"], &[]);
        assert_eq!(code, 1);
        assert!(said.contains("no row wsp-9 on this wsp"), "{said}");
        assert!(kept::marked(&s).is_empty());
        assert_eq!(share_go(&s, &ed(), &[], &[]).1, 2);
    }
}
