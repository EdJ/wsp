//! A person's safeguards on the hub (wsp-996; the wire is wsp-995's, the hub's
//! side wsp-988 and wsp-991): whom this user blocks and mutes, and a report of
//! a message they received.
//!
//! ```text
//! wsp block @ed           ed's messages to you are refused, as a send with no shared workspace is
//! wsp unblock @ed         …and pass again
//! wsp mute @ed            ed's messages are kept here, and never notify or interrupt
//! wsp unmute @ed          …and are handed over as any other again
//! wsp blocks [--json]     whom you have blocked and muted
//! wsp report <message> "why"   keep a message you received, and its envelope, for the hub's admins
//! ```
//!
//! Each is one sync verb sent to the hub as the user the login names
//! ([`crate::hub_client::Client`]): `msg.block`, `msg.mute`, `msg.blocks` and
//! `msg.report`. The lists are the user's own on the hub, so they hold on every
//! machine the user is logged in on; nothing is kept here. A refusal is the
//! hub's, said as `wsp hub` says one ([`crate::cmd_hub::Said`]): on stderr, and
//! with `--json` also as `{"error": {"code", "message", …}}` on stdout.
//!
//! `block` and `report` are also core verbs (`wsp block <row> "why"`, a Claude
//! Code hook's `wsp report <hook>`), so the root asks [`intercept`] first: a
//! `block` whose subject is `@name`, and a `report` with a message and a
//! reason, are these.
//!
//! What a block or a mute does to a send, the sender sees as the hub says it
//! (`wsp tell @x`): a block reads as the existing `not_found`, and a send past
//! a per-sender limit as `rate_limited`, saying when a send may pass again
//! ([`crate::hub_client::words::rate_limited`]). A muted sender's message is
//! delivered marked `muted`; the receiving wsp records it and tells no one
//! ([`crate::hub_sync::Worker::take_messages`]).

use serde_json::{json, Value};
use wsp_hub_protocol::{MsgBlocks, Report};

use crate::cmd_hub::{dial, say, Said};
use crate::hub_client::Client;
use wsp_engine::base::args::Args;
use wsp_engine::store::Store;

/// Which list a verb sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Blocked,
    Muted,
}

/// Whether `user` is on `list` in `b`.
fn on(list: List, b: &MsgBlocks, user: &str) -> bool {
    let names = match list {
        List::Blocked => &b.blocked,
        List::Muted => &b.muted,
    };
    names.iter().any(|u| u.0 == user)
}

/// The user a verb names: `@ed` (or, where the verb is this module's alone,
/// `ed`, `person:ed` or `agent:ed`). `None` for anything else.
pub fn user_of(word: &str, bare: bool) -> Option<String> {
    let w = word.trim();
    let name = match w.strip_prefix('@') {
        Some(n) => n,
        None if bare => w.strip_prefix("person:").or_else(|| w.strip_prefix("agent:")).unwrap_or(w),
        None => return None,
    };
    let ok = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
    ok.then(|| name.to_string())
}

/// What a set verb did: the user, the list, the state asked for, whether it
/// changed anything, and both lists as they now stand.
#[derive(Debug, Clone, PartialEq)]
pub struct Set {
    pub user: String,
    pub list: List,
    pub on: bool,
    pub changed: bool,
    pub now: MsgBlocks,
}

/// Block (or mute) `user`, or stop: the lists read first, so a set that
/// changes nothing says so.
pub fn set(client: &mut Client, list: List, user: &str, want: bool) -> Result<Set, Said> {
    let before = client.msg_blocks().map_err(say)?;
    let now = match list {
        List::Blocked => client.msg_block(user, want),
        List::Muted => client.msg_mute(user, want),
    }
    .map_err(say)?;
    let changed = on(list, &before, user) != on(list, &now, user);
    Ok(Set { user: user.to_string(), list, on: want, changed, now })
}

/// The line a set says.
pub fn set_line(s: &Set) -> String {
    let u = &s.user;
    match (s.list, s.on, s.changed) {
        (List::Blocked, true, true) => {
            format!("⊘ {u} is blocked: their messages to you are refused as a send with no shared workspace is, and they are not told")
        }
        (List::Blocked, true, false) => format!("{u} was blocked already"),
        (List::Blocked, false, true) => format!("{u} is no longer blocked: their messages reach you again"),
        (List::Blocked, false, false) => format!("{u} was not blocked"),
        (List::Muted, true, true) => {
            format!("◌ {u} is muted: their messages are kept here, and never notify you or interrupt your agent")
        }
        (List::Muted, true, false) => format!("{u} was muted already"),
        (List::Muted, false, true) => format!("{u} is no longer muted: their messages are handed over as any other"),
        (List::Muted, false, false) => format!("{u} was not muted"),
    }
}

fn names(v: &[wsp_hub_protocol::UserName]) -> Vec<String> {
    v.iter().map(|u| u.0.clone()).collect()
}

/// `--json` of a set: `{"user", "blocked", "muted", "changed", "blocks": {"blocked", "muted"}}`,
/// `blocked` and `muted` the user's state now.
pub fn set_json(s: &Set) -> Value {
    json!({
        "user": s.user,
        "blocked": on(List::Blocked, &s.now, &s.user),
        "muted": on(List::Muted, &s.now, &s.user),
        "changed": s.changed,
        "blocks": blocks_json(&s.now),
    })
}

/// `{"blocked": [...], "muted": [...]}`, each in name order.
pub fn blocks_json(b: &MsgBlocks) -> Value {
    json!({ "blocked": names(&b.blocked), "muted": names(&b.muted) })
}

/// `wsp blocks` in lines.
pub fn blocks_lines(b: &MsgBlocks) -> Vec<String> {
    if b.blocked.is_empty() && b.muted.is_empty() {
        return vec!["you have blocked nobody and muted nobody".into()];
    }
    let list = |v: &[wsp_hub_protocol::UserName]| match v.is_empty() {
        true => "nobody".to_string(),
        false => names(v).join(", "),
    };
    vec![format!("blocked  {}", list(&b.blocked)), format!("muted    {}", list(&b.muted))]
}

/// The line `wsp report` says.
pub fn report_line(r: &Report) -> String {
    let m = &r.message;
    let from = m.by.clone().unwrap_or_else(|| wsp_store_contract::Principal::Person(m.from_user.clone()));
    format!(
        "⚑ {} from {} is reported ({}): the hub keeps it and its envelope for its admins, whatever the sender does to it",
        m.id,
        wsp_engine::sender::line(&from),
        r.id
    )
}

/// Refused while the hub connection is switched off here, as a send is.
fn switched_off(store: &Store, verb: &str) -> Option<Said> {
    crate::hub_switch::off(store).then(|| Said::new("disabled", crate::spoke::off_said(&format!("`wsp {verb}` is not sent"))))
}

fn fail(verb: &str, said: Said, json: bool) -> i32 {
    eprintln!("wsp: {verb}: {said}");
    if json {
        println!("{}", said.json());
    }
    1
}

fn connect(store: &Store, verb: &str) -> Result<Client, Said> {
    if let Some(off) = switched_off(store, verb) {
        return Err(off);
    }
    dial()
}

/// `wsp block|unblock|mute|unmute @name`.
fn run_set(store: &Store, args: &Args, verb: &str, list: List, want: bool) -> i32 {
    let json = args.json();
    let usage = format!("usage: wsp {verb} @<user>");
    let (Some(word), None) = (args.rest.first(), args.rest.get(1)) else {
        eprintln!("wsp: {usage}");
        return 2;
    };
    let Some(user) = user_of(word, verb != "block") else {
        eprintln!("wsp: {verb}: `{word}` names no user: {usage}");
        return 2;
    };
    let done = connect(store, verb).and_then(|mut c| set(&mut c, list, &user, want));
    match done {
        Ok(s) => {
            match json {
                true => println!("{}", set_json(&s)),
                false => println!("{}", set_line(&s)),
            }
            0
        }
        Err(said) => fail(verb, said, json),
    }
}

/// `wsp blocks [--json]`.
fn run_blocks(store: &Store, args: &Args) -> i32 {
    let json = args.json();
    if !args.rest.is_empty() {
        eprintln!("wsp: usage: wsp blocks [--json]");
        return 2;
    }
    match connect(store, "blocks").and_then(|mut c| c.msg_blocks().map_err(say)) {
        Ok(b) => {
            match json {
                true => println!("{}", blocks_json(&b)),
                false => println!("{}", blocks_lines(&b).join("\n")),
            }
            0
        }
        Err(said) => fail("blocks", said, json),
    }
}

/// `wsp report <message> "why"|-`: `-` reads the reason from stdin.
fn run_report(store: &Store, args: &Args) -> i32 {
    let json = args.json();
    let usage = "usage: wsp report <message> \"why\"|-";
    let Some(id) = args.rest.first().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
        eprintln!("wsp: {usage}");
        return 2;
    };
    let why = match args.rest[1..].join(" ").trim() {
        "-" => {
            let mut buf = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf);
            buf.trim().to_string()
        }
        w => w.to_string(),
    };
    if why.is_empty() {
        eprintln!("wsp: report: say why {id} is reported: {usage}");
        return 2;
    }
    match connect(store, "report").and_then(|mut c| c.msg_report(&id, &why).map_err(say)) {
        Ok(r) => {
            match json {
                true => println!("{}", serde_json::to_value(&r).unwrap_or(Value::Null)),
                false => println!("{}", report_line(&r)),
            }
            0
        }
        Err(said) => fail("report", said, json),
    }
}

/// Whether `word` reads as a hub message id: one the hub delivered here, or
/// one in the hub's own spelling (`hm-<n>`).
fn is_message(store: &Store, word: &str) -> bool {
    let w = word.trim();
    let hub_spelling = w.strip_prefix("hm-").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    hub_spelling || wsp_engine::cmd_message::received(store, w).is_some()
}

/// The two forms of a core verb that are this module's, run here: `wsp block
/// @name`, and `wsp report <message> "why"` (two words or more, or a first one
/// that is a hub message id). `None` for everything else, which is core's
/// (`wsp block <row> "why"`, a hook's `wsp report <hook>`).
pub fn intercept(store: &Store, args: &Args) -> Option<i32> {
    let first = args.rest.first().map(String::as_str).unwrap_or_default();
    match args.cmd.as_str() {
        "block" if first.trim_start().starts_with('@') => Some(run_set(store, args, "block", List::Blocked, true)),
        "report" if args.rest.len() >= 2 || (!first.is_empty() && is_message(store, first)) => Some(run_report(store, args)),
        _ => None,
    }
}

/// The verbs only this module answers to; `block` and `report` reach it through
/// [`intercept`], and their help is here.
pub const VERBS: &[wsp_engine::verbs::Verb] = &[
    wsp_engine::verbs::Verb {
        names: &["unblock"],
        run: |store, args| run_set(store, args, "unblock", List::Blocked, false),
        help: &[wsp_engine::verbs::Help {
            section: wsp_engine::verbs::Section::Plumbing,
            order: 362,
            text: r##"  wsp block @<user>                 refuse a person's messages to you, on the hub:
                                    they read as a send with no shared workspace,
                                    and they are not told; `wsp unblock @<user>`
                                    lets them through again"##,
        }],
    },
    wsp_engine::verbs::Verb {
        names: &["mute"],
        run: |store, args| run_set(store, args, "mute", List::Muted, true),
        help: &[wsp_engine::verbs::Help {
            section: wsp_engine::verbs::Section::Plumbing,
            order: 363,
            text: r##"  wsp mute|unmute @<user>           keep a person's messages without being told:
                                    recorded here, never notifying you or
                                    interrupting your agent; or stop"##,
        }],
    },
    wsp_engine::verbs::Verb { names: &["unmute"], run: |store, args| run_set(store, args, "unmute", List::Muted, false), help: &[] },
    wsp_engine::verbs::Verb {
        names: &["blocks"],
        run: run_blocks,
        help: &[
            wsp_engine::verbs::Help {
                section: wsp_engine::verbs::Section::Plumbing,
                order: 364,
                text: r##"  wsp blocks [--json]               whom you have blocked and muted on the hub"##,
            },
            // `report` is core's hook verb ([`intercept`]): the help of its other form is here.
            wsp_engine::verbs::Help {
                section: wsp_engine::verbs::Section::Plumbing,
                order: 365,
                text: r##"  wsp report <message> "why"|-      report a message you received: the hub keeps
                                    it and its envelope for its admins, past the
                                    sender's withdraw (`wsp hub reports`)"##,
            },
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use wsp_hub_protocol::UserName;

    #[test]
    fn a_user_is_named_with_an_at_and_bare_only_where_the_verb_is_this_modules() {
        assert_eq!(user_of("@ed", false).as_deref(), Some("ed"));
        assert_eq!(user_of("ed", false), None, "`wsp block ed` is the row ed");
        assert_eq!(user_of("ed", true).as_deref(), Some("ed"));
        assert_eq!(user_of("agent:ed", true).as_deref(), Some("ed"));
        assert_eq!(user_of("@", false), None);
        assert_eq!(user_of("@e d", false), None);
    }

    #[test]
    fn the_lists_read_in_lines_and_in_json() {
        let b = MsgBlocks { blocked: vec![UserName("ann".into()), UserName("bo".into())], muted: vec![] };
        assert_eq!(blocks_lines(&b), vec!["blocked  ann, bo".to_string(), "muted    nobody".to_string()]);
        assert_eq!(blocks_json(&b), json!({ "blocked": ["ann", "bo"], "muted": [] }));
        assert_eq!(blocks_lines(&MsgBlocks::default()), vec!["you have blocked nobody and muted nobody".to_string()]);
        let s = Set { user: "bo".into(), list: List::Blocked, on: true, changed: false, now: b };
        assert_eq!(set_line(&s), "bo was blocked already");
        assert_eq!(set_json(&s)["blocked"], true);
        assert_eq!(set_json(&s)["muted"], false);
    }
}
