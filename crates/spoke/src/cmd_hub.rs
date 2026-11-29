//! `wsp hub` — the hub's admin verbs, from a logged-in admin's spoke (wsp-163).
//!
//! ```text
//! wsp hub state                         the admin's snapshot: the hub, people, workspaces, leases
//! wsp hub stats                         how the hub itself is doing: connections, requests, refusals, disk
//! wsp hub user add <name> [--admin]     add a user, issue its token, print it once
//!          [--no-token]                  … or issue none (they log in with GitHub)
//! wsp hub user ls                       the hub's people, their token records and workspaces
//! wsp hub user revoke <name>            revoke the user and every token of its
//! wsp hub user admin <name> [--remove]  make an active user a hub admin, or not
//! wsp hub user mute-messaging <name>    stop a user's sends, until --until or --remove
//! wsp hub purge-messages <name>         drop the messages a user sent no one has taken
//! wsp hub reports [--after hr-N]        the messages people reported, with their envelopes
//! wsp hub token <name>                  issue a new token, revoking the old admin-issued ones
//! wsp hub token revoke <id>             revoke one token record
//! wsp hub workspace add <name>          a shared workspace
//! wsp hub workspace ls                  the shared workspaces and their members
//! wsp hub member add|rm <ws> <user>     a user in a shared workspace, or out of it
//! wsp hub lease ls                      the leases the hub shows the caller
//! wsp hub lease release <row>           an admin's release of another's lease
//! wsp hub events [--from N] [filters]   the hub's trail, a page at a time
//! wsp hub disable                       stop taking part in shared work, the login kept
//! wsp hub enable                        take part again, taking back what the disable parked
//! ```
//!
//! `disable` and `enable` are this spoke's own switch ([`crate::hub_switch`]),
//! not the hub's admin verbs: any logged-in user runs them, on their own wsp.
//!
//! Each is one or two identity commands or reads sent to the hub over the API
//! as the user the login names ([`crate::hub_client::Client::dial_hub_ca`]);
//! the hub decides them, so a user who is no admin is `forbidden`. The reads
//! are put in fields by [`crate::hub_admin`]. A refusal is said in words
//! ([`crate::hub_client::words`]) on stderr, and with `--json` also as
//! `{"error": {"code", "message", <the refusal's fields>}}` on stdout.
//!
//! The token is minted here ([`crate::hub_client::token::mint`]) and only
//! its hash is sent: it is printed once to stdout (with `--json`, as
//! `token.token`) and is in no log, no command, no event and no file. `wsp
//! hub` needs no local store.

use std::time::Duration;

use serde_json::{json, Map, Value};
use crate::hub_admin::{self, Filter};
use crate::hub_client::{self, token, words, Client, Credential, Error, Silent};
use wsp_hub_protocol::{Answer, Call, Code, IdentityCommand as Command, NoArgs, Outcome, Verb, MAX_EVENTS};
use wsp_store_contract::{EventId, IdentityState, Refusal, SharedName, State, TokenId, UserName};

use wsp_engine::base::args::Args;
use wsp_engine::store::Store;
use wsp_engine::sender;
use wsp_engine::util;

const WAIT: Duration = Duration::from_secs(10);

/// A token minted for a user: shown once, never kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Minted {
    pub user: String,
    /// The token record's id on the hub (`t-<user>-<hex>`).
    pub id: String,
    pub token: String,
}

/// What a verb made: the lines to print, the token it minted, if any, and its
/// fields for `--json`.
#[derive(Debug, Default, PartialEq)]
pub struct Done {
    pub lines: Vec<String>,
    /// Shown once.
    pub token: Option<Minted>,
    /// The verb's fields: a read's whole document, or what a write adds beside
    /// `lines` and `token`.
    pub fields: Map<String, Value>,
    /// A read: `--json` prints `fields` alone.
    pub read: bool,
    /// Done in part (a new token issued, an old one not revoked): exit 1, the output printed all the same.
    pub partial: bool,
}

/// A failed verb: a sentence, a stable code, and the refusal's fields.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    /// The hub's wire code (`illegal`, `not_found`, `forbidden`, `too_old`,
    /// `unauthorised`, …), or wsp's own where the hub said nothing:
    /// `not_logged_in`, `unreachable`, `timeout`, `lost`, `unexpected`.
    pub code: String,
    pub message: String,
    pub fields: Map<String, Value>,
}

impl std::fmt::Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl Said {
    pub(crate) fn new(code: &str, message: impl Into<String>) -> Said {
        Said { code: code.into(), message: message.into(), fields: Map::new() }
    }

    /// `{"error": {"code", "message", …fields}}`.
    pub fn json(&self) -> Value {
        let mut e = Map::new();
        e.insert("code".into(), json!(self.code));
        e.insert("message".into(), json!(self.message));
        for (k, v) in &self.fields {
            e.entry(k.clone()).or_insert_with(|| v.clone());
        }
        json!({ "error": e })
    }

    /// The same, with what was done before it failed said first.
    fn after(mut self, done: &str) -> Said {
        self.message = format!("{done}; {}", self.message);
        self
    }
}

fn silent(s: Silent) -> Said {
    let code = match &s {
        Silent::NotLoggedIn(_) | Silent::BadHubsFile(_) => "not_logged_in".to_string(),
        Silent::Refused(r) => words::code(r.code),
        _ => "unreachable".to_string(),
    };
    Said::new(&code, s.to_string())
}

pub(crate) fn dial() -> Result<Client, Said> {
    let url = hub_client::hub_url().map_err(silent)?;
    let credential = Credential::for_hub().map_err(silent)?;
    let ca = hub_client::hub_ca().map_err(silent)?;
    let client = Client::dial_hub_ca(&url, credential, ca.as_deref(), WAIT).map_err(silent)?;
    // What this welcome said of the user (read at this hello: whether an admin now), for `wsp hub status`.
    if let Some(home) = hub_client::hub_home() {
        hub_client::keep_welcome(&home, &url, &client);
    }
    Ok(client)
}

/// A failed call in words: a refusal for want of being an admin says
/// `forbidden`; any other refusal is the hub's, said as a sentence, its
/// fields kept for `--json`.
pub(crate) fn say(e: Error) -> Said {
    match e {
        Error::Refused(r @ Refusal::Forbidden { .. }, _) => {
            let Refusal::Forbidden { by } = &r else { unreachable!() };
            let message = format!("forbidden: {} is not an admin of this hub", wsp_hub_protocol::principal::text(by));
            let mut fields = words::refusal_fields(&r);
            fields.insert("by".into(), json!(wsp_hub_protocol::principal::text(by)));
            Said { code: "forbidden".into(), message, fields }
        }
        Error::Refused(r, text) => {
            let mut message = words::refusal(&r, &text);
            if matches!(&r, Refusal::Illegal { state, .. } if state == LAST_ADMIN) {
                message.push_str(": make another user an admin first (`wsp hub user admin <name>`)");
            }
            Said { code: words::refusal_code(&r), message, fields: words::refusal_fields(&r) }
        }
        Error::Failed(f) => {
            let mut said = Said::new(&words::code(f.code), words::failure(&f));
            said.fields.insert("text".into(), json!(f.text));
            if f.code == Code::Forbidden {
                said.message = format!("forbidden: {}", f.text);
            }
            said
        }
        Error::Silent(s) => silent(s),
        Error::Timeout => Said::new("timeout", e.to_string()),
        Error::Lost(_) => Said::new("lost", e.to_string()),
        Error::Unexpected(_) => Said::new("unexpected", e.to_string()),
    }
}

/// The state the hub names its last active admin by, refusing to revoke it or
/// clear its admin flag (`wsp-hub crates/ledger/src/identity.rs`).
const LAST_ADMIN: &str = "the last active admin";

/// Sends `cmd`; the ids of the events it wrote (none: it changed nothing).
fn send(client: &mut Client, cmd: Command) -> Result<Vec<EventId>, Said> {
    client.apply(&cmd).map_err(say)
}

/// The hub's state as the admin reads it, the event id it is consistent at,
/// and the machine each lease is held on (where the hub names one).
fn state(client: &mut Client) -> Result<(State, EventId, hub_admin::Machines), Said> {
    match client.request(Call::Verb(Verb::State(NoArgs {}))).map_err(say)?.outcome {
        Outcome::Ok(Answer::State { state, at, lease_machines }) => Ok((state, at, lease_machines)),
        Outcome::Ok(_) => Err(Said::new("unexpected", "the hub answered state with something other than its state")),
        Outcome::Err(f) => Err(say(hub_client::refused(f))),
    }
}

fn fresh_id(user: &str) -> TokenId {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    TokenId(format!("t-{user}-{nanos:x}"))
}

/// Issues `user` a token: minted here, its hash sent, the token returned.
fn issue(client: &mut Client, user: &str) -> Result<Minted, Said> {
    let (secret, hash) = token::mint();
    let id = fresh_id(user);
    send(client, Command::HubTokenIssue { id: id.clone(), user: UserName(user.to_string()), hash })?;
    Ok(Minted { user: user.to_string(), id: id.0, token: secret })
}

/// `hub.user.add`, then (unless `no_token`) `hub.token.issue`: the hub takes
/// them as two commands, so a person who will log in with GitHub is added
/// with no token at all (`--no-token`) and their first GitHub login is theirs.
///
/// A name that is a lookalike of one the hub has had ([`lookalike`]) is refused
/// here, before the hub is asked: the hub refuses it too (wsp-997).
fn user_add(client: &mut Client, name: &str, admin: bool, no_token: bool) -> Result<Done, Said> {
    let (state, _, _) = state(client)?;
    if let Some(said) = lookalike(name, state.users.keys().map(|u| u.0.as_str())) {
        return Err(said);
    }
    send(client, Command::HubUserAdd { name: UserName(name.to_string()), admin })?;
    let kind = if admin { "admin " } else { "" };
    if no_token {
        return Ok(Done { lines: vec![format!("{kind}user {name} added, with no token: {name} logs in with GitHub, or `wsp hub token {name}` issues one")], ..Done::default() });
    }
    let token = issue(client, name).map_err(|why| why.after(&format!("{name} was added, but its token was not issued (`wsp hub token {name}` issues one)")))?;
    Ok(Done { lines: vec![format!("{kind}user {name} added")], token: Some(token), ..Done::default() })
}

/// The refusal of `name` where it is a lookalike of one of `existing`: the same
/// after case folding, with punctuation stripped, under Unicode's confusable
/// skeleton ([`wsp_engine::sender::lookalike`]). Both names are shown escaped,
/// so the sentence itself shows how they differ.
fn lookalike<'a>(name: &str, existing: impl IntoIterator<Item = &'a str>) -> Option<Said> {
    let like = sender::lookalike(name, existing)?;
    let (shown, like_shown) = (sender::escape(name), sender::escape(like));
    let mut said = Said::new(
        "invalid",
        format!("{shown} looks like {like_shown}, a name the hub has had (the same after case folding, with punctuation stripped, under Unicode's confusable skeleton): pick a name no one could take for another"),
    );
    said.fields.insert("name".into(), json!(name));
    said.fields.insert("like".into(), json!(like));
    Some(said)
}

fn user_ls(client: &mut Client) -> Result<Done, Said> {
    let (state, at, _) = state(client)?;
    Ok(read(hub_admin::people_lines(&state), json!({ "users": hub_admin::people(&state), "at": at.0 })))
}

fn user_revoke(client: &mut Client, name: &str) -> Result<Done, Said> {
    let wrote = send(client, Command::HubUserRevoke { name: UserName(name.to_string()) })?;
    let line = if wrote.is_empty() { format!("user {name} was revoked already") } else { format!("user {name} revoked, and every token of its") };
    let mut done = Done { lines: vec![line], ..Done::default() };
    done.fields.insert("already".into(), json!(wrote.is_empty()));
    Ok(done)
}

/// `hub.user.admin {name, admin}`: makes an active user a hub admin, or not.
/// Setting what is changes nothing, and says so.
fn user_admin(client: &mut Client, name: &str, admin: bool) -> Result<Done, Said> {
    let wrote = send(client, Command::HubUserAdmin { name: UserName(name.to_string()), admin })?;
    let line = match (admin, wrote.is_empty()) {
        (true, false) => format!("{name} is a hub admin now"),
        (true, true) => format!("{name} was a hub admin already"),
        (false, false) => format!("{name} is no hub admin now"),
        (false, true) => format!("{name} was no hub admin already"),
    };
    let mut done = Done { lines: vec![line], ..Done::default() };
    done.fields.insert("user".into(), json!(name));
    done.fields.insert("admin".into(), json!(admin));
    done.fields.insert("changed".into(), json!(!wrote.is_empty()));
    Ok(done)
}

/// `hub.user.messaging {user, suspended, until?}` (wsp-991): stop `name`'s
/// sends, until `until` where it is said, else until an admin restarts them;
/// with `suspended` false, restart them. Nothing else of theirs is touched:
/// their rows, leases and reads are as they were, and so are the messages they
/// queued already (`wsp hub purge-messages` drops those). Setting what is
/// changes nothing, and says so. Cutting a person off entirely is `wsp hub user
/// revoke`.
fn user_messaging(client: &mut Client, name: &str, suspended: bool, until: Option<wsp_store_contract::At>) -> Result<Done, Said> {
    let wrote = send(client, Command::HubUserMessaging { user: UserName(name.to_string()), suspended, until })?;
    let line = match (suspended, until, wrote.is_empty()) {
        (true, Some(at), false) => format!("{name}'s messaging is suspended until {}: their sends are refused; their rows and leases are untouched", hub_admin::iso(at)),
        (true, None, false) => format!("{name}'s messaging is suspended until an admin lifts it (`--remove`): their sends are refused; their rows and leases are untouched"),
        (true, _, true) => format!("{name}'s messaging was suspended so already"),
        (false, _, false) => format!("{name}'s messaging is restarted: their sends pass again"),
        (false, _, true) => format!("{name}'s messaging was not suspended"),
    };
    let mut done = Done { lines: vec![line], ..Done::default() };
    done.fields.insert("user".into(), json!(name));
    done.fields.insert("suspended".into(), json!(suspended));
    done.fields.insert("until".into(), until.map_or(Value::Null, |at| json!(hub_admin::iso(at))));
    done.fields.insert("changed".into(), json!(!wrote.is_empty()));
    Ok(done)
}

/// `hub.messages.purge {user}` (wsp-991): drop the messages `name` sent that no
/// receiver has taken yet, from every receiver's queue. A report's copy of one
/// is kept; what a receiver took already is theirs.
fn purge_messages(client: &mut Client, name: &str) -> Result<Done, Said> {
    let wrote = send(client, Command::HubMessagesPurge { user: UserName(name.to_string()) })?;
    let line = match wrote.is_empty() {
        false => format!("{name}'s messages no receiver had taken are dropped; what was taken, and every report's copy, is kept"),
        true => format!("{name} has no message waiting to be taken: nothing dropped"),
    };
    let mut done = Done { lines: vec![line], ..Done::default() };
    done.fields.insert("user".into(), json!(name));
    done.fields.insert("purged".into(), json!(!wrote.is_empty()));
    Ok(done)
}

/// `hub.reports {after?}` (wsp-991): the messages people reported, each with
/// its envelope as the hub kept it, oldest first. `--json` is the hub's answer
/// as it spells it, `{"reports": […]}`.
fn reports(client: &mut Client, after: Option<&str>) -> Result<Done, Said> {
    let reports = client.hub_reports(after).map_err(say)?;
    let doc = json!({ "reports": reports });
    Ok(read(hub_admin::reports_lines(&reports), doc))
}

/// An admin's release of the lease on `row` (`lease.release {row, token,
/// workspace, admin: true}`): the token and workspace are read from the
/// admin's `state` (a lease the hub shows it, so of a workspace it is a
/// member of), `workspace` narrowing it where the row is leased in more than
/// one. The holder's work on the row is cut off as on an expiry.
fn lease_release(client: &mut Client, row: &str, workspace: Option<&str>) -> Result<Done, Said> {
    let (state, _, machines) = state(client)?;
    let found: Vec<Value> = hub_admin::leases(&state, &machines)
        .into_iter()
        .filter(|l| l["row"] == json!(row) && workspace.is_none_or(|w| l["workspace"] == json!(w)))
        .collect();
    let lease = match found.as_slice() {
        [one] => one.clone(),
        [] => {
            let mut said = Said::new(
                "not_found",
                format!("the hub shows you no lease on {row}{}: it is not held, or it is in a workspace you are not a member of (`wsp hub lease ls`)", workspace.map(|w| format!(" in {w}")).unwrap_or_default()),
            );
            said.fields.insert("row".into(), json!(row));
            return Err(said);
        }
        many => {
            let wss: Vec<&str> = many.iter().filter_map(|l| l["workspace"].as_str()).collect();
            let mut said = Said::new("ambiguous", format!("{row} is leased in {}: say which with --workspace", wss.join(" and ")));
            said.fields.insert("workspaces".into(), json!(wss));
            return Err(said);
        }
    };
    let ws = lease["workspace"].as_str().unwrap_or_default().to_string();
    let token = lease["token"].as_u64().unwrap_or_default();
    let holder = lease["holder"].as_str().unwrap_or_default().to_string();
    let on = lease["machine"]["name"].as_str().map(|m| format!(" on {m}")).unwrap_or_default();
    let who = holder.strip_prefix("person:").unwrap_or(&holder).to_string();
    if let Err(e) = client.lease_release_admin(&wsp_objects::WorkspaceId(format!("shared:{ws}")), &wsp_store_contract::RowId(row.to_string()), wsp_store_contract::Token(token)) {
        return Err(release_refused(e, row, &ws, token, &holder));
    }
    let mut done = Done {
        lines: vec![format!(
            "the lease on {row} in {ws} (held by {holder}{on}, token {token}) is released: {who}'s work on {row} is cut off as on an expiry, and anyone in {ws} may take the row"
        )],
        ..Done::default()
    };
    done.fields.extend([
        ("released".into(), json!(row)),
        ("workspace".into(), json!(ws)),
        ("holder".into(), json!(holder)),
        ("lease_token".into(), json!(token)),
        ("machine".into(), lease["machine"].clone()),
    ]);
    Ok(done)
}

/// An admin's release refused, in words: `stale` is the lease changed hands
/// since it was read; `forbidden` is a caller no admin, or a hub older than
/// an admin's release (it answers as to a holder's own release).
fn release_refused(e: Error, row: &str, ws: &str, token: u64, holder: &str) -> Said {
    let mut said = match e {
        Error::Refused(Refusal::Stale { current, .. }, _) => {
            let mut said = Said::new(
                "stale",
                format!("the lease on {row} in {ws} changed hands since it was read (its token is {} now, not {token}): read again (`wsp hub lease ls`) and release that one if you still mean to", current.0),
            );
            said.fields.insert("current".into(), json!(current.0));
            said
        }
        Error::Refused(Refusal::Forbidden { by }, _) => Said::new(
            "forbidden",
            format!(
                "forbidden: the hub would not let {} release {holder}'s lease on {row}: only a hub admin may, and a hub older than an admin's release refuses it to anyone but the holder",
                wsp_hub_protocol::principal::text(&by)
            ),
        ),
        Error::Refused(Refusal::NotFound { .. }, _) => {
            Said::new("not_found", format!("the hub holds no lease on {row} in {ws} any more (it ran out, or its holder let it go): read again (`wsp hub lease ls`)"))
        }
        other => say(other),
    };
    said.fields.extend([("row".into(), json!(row)), ("workspace".into(), json!(ws)), ("lease_token".into(), json!(token))]);
    said
}

/// A new token for `name`, then its live admin-issued tokens revoked after it
/// (issued first, so a failure never leaves a user with none). Its GitHub
/// logins' tokens (`gh-`) are kept: they are the GitHub login's, which
/// limits and expires them itself.
fn token_reissue(client: &mut Client, name: &str) -> Result<Done, Said> {
    let (st, _, _) = state(client)?;
    let live: Vec<&wsp_store_contract::Credential> = st.credentials.values().filter(|c| c.user.0 == name && c.state == IdentityState::Active).collect();
    let (github, issued): (Vec<_>, Vec<_>) = live.into_iter().partition(|c| hub_admin::method_of(&c.id.0) == "github");
    let token = issue(client, name)?;
    let (mut revoked, mut not_revoked) = (Vec::new(), Vec::new());
    for c in issued {
        match send(client, Command::HubTokenRevoke { id: c.id.clone() }) {
            Ok(_) => revoked.push(c.id.0.clone()),
            Err(why) => not_revoked.push((c.id.0.clone(), why)),
        }
    }
    let kept: Vec<String> = github.iter().map(|c| c.id.0.clone()).collect();
    let list = |ids: &[String]| if ids.is_empty() { "none".to_string() } else { ids.join(", ") };
    let mut lines = vec![format!("a new token for {name} ({})", token.id), format!("revoked (issued by an admin): {}", list(&revoked)), format!("kept (GitHub logins): {}", list(&kept))];
    for (id, why) in &not_revoked {
        lines.push(format!("not revoked: {id}: {why}"));
    }
    let mut done = Done { lines, token: Some(token), partial: !not_revoked.is_empty(), ..Done::default() };
    done.fields.insert("revoked".into(), json!(revoked));
    done.fields.insert("kept".into(), json!(kept));
    done.fields.insert("not_revoked".into(), json!(not_revoked.iter().map(|(id, why)| json!({ "id": id, "error": why.json()["error"] })).collect::<Vec<_>>()));
    Ok(done)
}

fn token_revoke(client: &mut Client, id: &str) -> Result<Done, Said> {
    let wrote = send(client, Command::HubTokenRevoke { id: TokenId(id.to_string()) })?;
    let line = if wrote.is_empty() { format!("token {id} was revoked already") } else { format!("token {id} revoked") };
    let mut done = Done { lines: vec![line], ..Done::default() };
    done.fields.insert("revoked".into(), json!(id));
    done.fields.insert("already".into(), json!(wrote.is_empty()));
    Ok(done)
}

fn workspace_add(client: &mut Client, name: &str) -> Result<Done, Said> {
    send(client, Command::HubWorkspaceAdd { name: SharedName(name.to_string()) })?;
    Ok(Done { lines: vec![format!("shared workspace {name} added")], ..Done::default() })
}

fn workspace_ls(client: &mut Client) -> Result<Done, Said> {
    let (state, at, _) = state(client)?;
    let me = hub_admin::person(client.by()).map(str::to_string);
    Ok(read(hub_admin::workspaces_lines(&state, me.as_deref()), json!({ "workspaces": hub_admin::workspaces(&state, me.as_deref()), "at": at.0 })))
}

fn member_set(client: &mut Client, workspace: &str, user: &str, member: bool) -> Result<Done, Said> {
    send(client, Command::HubMemberSet { workspace: SharedName(workspace.to_string()), user: UserName(user.to_string()), member })?;
    let what = if member { format!("{user} is a member of {workspace}") } else { format!("{user} is no member of {workspace}") };
    Ok(Done { lines: vec![what], ..Done::default() })
}

fn lease_ls(client: &mut Client) -> Result<Done, Said> {
    let (state, at, machines) = state(client)?;
    let me = hub_admin::person(client.by()).map(str::to_string);
    let doc = json!({ "leases": hub_admin::leases(&state, &machines), "not_shown": hub_admin::not_shown(&state, me.as_deref()), "at": at.0 });
    Ok(read(hub_admin::leases_lines(&state, &machines, me.as_deref()), doc))
}

/// The admin's snapshot: the hub (its instance name, who is asking, where its
/// trail starts), its people, workspaces and the leases it shows.
fn hub_state(client: &mut Client, url: &str) -> Result<Done, Said> {
    let (state, at, machines) = state(client)?;
    let horizon = hub_admin::horizon(client).map_err(say)?;
    // `hub.info`: a hub older than it answers `unsupported`, which is "the hub does not say", not a failure.
    let info = match client.hub_info() {
        Ok(info) => Some(info),
        Err(Error::Failed(f)) if f.code == Code::Unsupported => None,
        Err(e) => return Err(say(e)),
    };
    let me = hub_admin::person(client.by()).map(str::to_string);
    let mut hub = json!({
        "url": url,
        "server": client.server(),
        "by": wsp_hub_protocol::principal::text(client.by()),
        "admin": client.admin(),
        "at": at.0,
    });
    if let (Some(h), Value::Object(more)) = (hub.as_object_mut(), hub_admin::horizon_json(&horizon)) {
        h.extend(more);
    }
    hub["info"] = hub_admin::info_json(info.as_ref());
    let users = hub_admin::people(&state);
    let workspaces = hub_admin::workspaces(&state, me.as_deref());
    let leases = hub_admin::leases(&state, &machines);
    let not_shown = hub_admin::not_shown(&state, me.as_deref());
    let admins = state.users.values().filter(|u| u.admin && u.state == IdentityState::Active).count();
    let revoked = state.users.values().filter(|u| u.state == IdentityState::Revoked).count();
    let live: Vec<&str> = state.credentials.values().filter(|c| c.state == IdentityState::Active).map(|c| hub_admin::method_of(&c.id.0)).collect();
    let github = live.iter().filter(|m| **m == "github").count();
    let mine = workspaces.iter().filter(|w| w["member"] == json!(true)).count();
    let mut lines = vec![
        format!("hub         {} at {url}, as {}{}", client.server(), me.as_deref().unwrap_or("?"), if client.admin() == Some(true) { " (admin)" } else { "" }),
        format!("people      {} ({admins} active admin(s), {revoked} revoked)", users.len()),
        format!("tokens      {} live ({github} GitHub, {} issued)", live.len(), live.len() - github),
        format!("workspaces  {} (you are in {mine})", workspaces.len()),
        format!("leases      {} you can see", leases.len()),
    ];
    match (&horizon.first, horizon.pruned) {
        (Some((id, t)), pruned) => lines.push(format!(
            "trail       from event {} at {}{}",
            id.0,
            hub_admin::iso(*t),
            if pruned.is_some() { " (older events are pruned)" } else { "" }
        )),
        (None, _) => lines.push("trail       no event you can read".into()),
    }
    lines.extend(hub_admin::info_lines(info.as_ref()));
    if !not_shown.is_empty() {
        lines.push(format!("not shown to you (you are not a member): {}", not_shown.join(", ")));
    }
    Ok(read(lines, json!({ "hub": hub, "users": users, "workspaces": workspaces, "leases": leases, "not_shown": not_shown })))
}

/// `hub.stats`: how the hub itself is doing. `--json` is the hub's answer
/// whole, as it spells it; the text a short table ([`hub_admin::stats_lines`]).
/// A hub older than `hub.stats` answers `unsupported`, said as any admin
/// verb's refusal is (`{"error":{"code":"unsupported",…}}`).
fn hub_stats(client: &mut Client) -> Result<Done, Said> {
    let stats = client.hub_stats().map_err(say)?;
    let doc = serde_json::to_value(&stats).map_err(|e| Said::new("unexpected", format!("the hub's stats did not write as JSON: {e}")))?;
    Ok(read(hub_admin::stats_lines(&stats), doc))
}

/// What `wsp hub events` asks: after which id, how many the hub reads at
/// most, and which of them to keep.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventsAsk {
    pub from: u64,
    pub limit: Option<u32>,
    pub filter: Filter,
}

fn events(client: &mut Client, ask: &EventsAsk) -> Result<Done, Said> {
    let owners = match &ask.filter.person {
        Some(_) => hub_admin::owners(&state(client)?.0),
        None => Default::default(),
    };
    let page = hub_admin::events_page(client, EventId(ask.from), ask.limit).map_err(say)?;
    let kept: Vec<_> = page.events.iter().filter(|e| ask.filter.keeps(e, &owners)).collect();
    let more = page.head.is_some_and(|h| page.through < h);
    let next_from = match page.too_old {
        Some(oldest) => Some(oldest.0.saturating_sub(1)),
        None => more.then_some(page.through.0),
    };
    let mut lines: Vec<String> = kept.iter().map(|e| hub_admin::event_line(e)).collect();
    match (page.too_old, page.head) {
        (Some(oldest), _) => lines.push(format!(
            "the events after {} are past what the hub keeps: the oldest it keeps is event {}; read on with --from {}",
            ask.from,
            oldest.0,
            oldest.0.saturating_sub(1)
        )),
        (None, Some(head)) if more => {
            if kept.is_empty() {
                lines.push("no events in this page".into());
            }
            lines.push(format!("more after event {} (the hub's head is {}): --from {}", page.through.0, head.0, page.through.0))
        }
        (None, head) => {
            if kept.is_empty() {
                lines.push("no events".into());
            }
            lines.push(format!("through event {}, the hub's head", head.map_or(page.through.0, |h| h.0)));
        }
    }
    let doc = json!({
        "from": ask.from,
        "through": page.through.0,
        "head": page.head.map(|h| h.0),
        "more": more,
        "next_from": next_from,
        "too_old": page.too_old.map(|o| json!({ "oldest": o.0 })),
        "events": kept.iter().map(|e| hub_admin::event_json(e)).collect::<Vec<_>>(),
    });
    Ok(read(lines, doc))
}

fn read(lines: Vec<String>, doc: Value) -> Done {
    let fields = match doc {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    Done { lines, fields, read: true, ..Done::default() }
}

const USAGE: &str = "usage: wsp hub state | stats | user add <name> [--admin] [--no-token] | user ls | user revoke <name> | user admin <name> [--remove] | user mute-messaging <name> [--until T | --remove] | purge-messages <name> | reports [--after hr-N] | token <name> | token revoke <id> | workspace add <name> | workspace ls | member add|rm <workspace> <user> | lease ls | lease release <row> [--workspace W] | events [--from N] [--limit N] [--kind K] [--workspace W] [--person U] [--row R] [--since T]";

/// The flags a verb reads beside its words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opts {
    pub admin: bool,
    /// `user add <name> --no-token`: add the person, issue no token.
    pub no_token: bool,
    /// `user admin <name> --remove`: clear the flag.
    pub remove: bool,
    /// `lease release <row> --workspace W`.
    pub workspace: Option<String>,
    /// `user mute-messaging <name> --until T`: when the suspension ends, on the hub's clock.
    pub until: Option<wsp_store_contract::At>,
    /// `reports --after hr-N`.
    pub after: Option<String>,
    pub events: EventsAsk,
    /// The hub's URL, as the login names it, for `state`.
    pub url: String,
}

/// Runs the words after `hub` against `client`.
pub fn run_words(client: &mut Client, words: &[&str], opts: &Opts) -> Result<Done, Said> {
    match words {
        ["state"] => hub_state(client, &opts.url),
        ["stats"] => hub_stats(client),
        ["user", "add", name] => user_add(client, name, opts.admin, opts.no_token),
        ["user", "ls"] => user_ls(client),
        ["user", "revoke", name] => user_revoke(client, name),
        ["user", "admin", name] => user_admin(client, name, !opts.remove),
        ["user", "mute-messaging", name] => user_messaging(client, name, !opts.remove, opts.until),
        ["purge-messages", name] => purge_messages(client, name),
        ["reports"] => reports(client, opts.after.as_deref()),
        ["token", "revoke", id] => token_revoke(client, id),
        ["token", name] => token_reissue(client, name),
        ["workspace", "add", name] => workspace_add(client, name),
        ["workspace", "ls"] => workspace_ls(client),
        ["member", "add", ws, user] => member_set(client, ws, user, true),
        ["member", "rm", ws, user] => member_set(client, ws, user, false),
        ["lease", "ls"] => lease_ls(client),
        ["lease", "release", row] => lease_release(client, row, opts.workspace.as_deref()),
        ["events"] => events(client, &opts.events),
        _ => Err(Said::new("usage", USAGE)),
    }
}

/// The admin verbs this wsp has, each as its words are typed without its
/// operands, for `wsp hub status --json`'s `admin_verbs`: an app that runs
/// `wsp hub` through a closed list reads which of its acts this wsp can do
/// before it offers them, instead of finding a missing one by its usage line
/// (exit 2). Every one is [`known`] with its operands.
pub const ADMIN_VERBS: &[&str] = &[
    "state", "stats", "events", "user add", "user ls", "user revoke", "user admin", "token", "token revoke", "workspace add", "workspace ls", "member add", "member rm",
    "lease ls", "lease release", "user mute-messaging", "purge-messages", "reports",
];

/// A name a write would make that starts with `-`: wsp reads such a word as a
/// flag, so every verb after would need `--` to name it. The hub takes any
/// name up to its length limit; wsp makes none it could not name back.
fn flag_like(words: &[&str]) -> Option<String> {
    match words {
        ["user", "add", name] | ["workspace", "add", name] if name.starts_with('-') => {
            Some(format!("a name may not begin with `-` ({name}): wsp reads such a word as a flag"))
        }
        _ => None,
    }
}

/// The value flags `words` reads: each must take a word off the command line.
/// `--workspace -x` is `--workspace` with no value and a flag `-x`, and a
/// value flag with none would read as the word `true`.
fn value_flags(words: &[&str]) -> &'static [&'static str] {
    match words {
        ["lease", "release", _] => &["workspace"],
        ["user", "mute-messaging", _] => &["until"],
        ["reports"] => &["after"],
        ["events"] => &["from", "limit", "kind", "workspace", "person", "row", "since"],
        _ => &[],
    }
}

/// Whether the words name a verb of this module, checked before dialling.
fn known(words: &[&str]) -> bool {
    match words {
        // `wsp hub token revoke` with no id is a slip, not a new token for a user named `revoke`.
        ["token", "revoke"] => false,
        ["state"] | ["stats"] | ["user", "add", _] | ["user", "ls"] | ["user", "revoke", _] | ["user", "admin", _] | ["token", _] | ["token", "revoke", _] => true,
        ["workspace", "add", _] | ["workspace", "ls"] | ["member", "add" | "rm", _, _] | ["lease", "ls"] | ["lease", "release", _] | ["events"] => true,
        ["user", "mute-messaging", _] | ["purge-messages", _] | ["reports"] => true,
        _ => false,
    }
}

/// `--until`'s time on the hub's clock: a date or time as `--since` reads one,
/// or a span from `now_secs` on (`12h`: twelve hours from now). `None` for
/// anything else, or a time not in the future (the hub refuses one `invalid`).
pub fn until_of(s: &str, now_secs: i64) -> Option<wsp_store_contract::At> {
    let s = s.trim();
    let dated = s.len() >= 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-';
    let ms = match dated {
        true => hub_admin::parse_since(s, now_secs)?,
        // A span read as `--since` reads it lies before now; the same span after now is the time asked for.
        false => {
            let before = hub_admin::parse_since(s, now_secs)? as i64 / 1000;
            (now_secs + (now_secs - before)) as u64 * 1000
        }
    };
    (ms > now_secs as u64 * 1000).then_some(wsp_store_contract::At(ms))
}

/// `wsp hub events`' flags, read and checked before anything is dialled.
fn events_ask(args: &Args) -> Result<EventsAsk, String> {
    let mut ask = EventsAsk::default();
    if let Some(from) = args.get("from") {
        ask.from = from.parse().map_err(|_| format!("--from takes an event id, a whole number, not `{from}`"))?;
    }
    if let Some(limit) = args.get("limit") {
        let n: u32 = limit.parse().ok().filter(|n| (1..=MAX_EVENTS).contains(n)).ok_or_else(|| format!("--limit takes 1 to {MAX_EVENTS}, not `{limit}`"))?;
        ask.limit = Some(n);
    }
    ask.filter.kinds = args.each("kind");
    ask.filter.workspace = args.get("workspace");
    ask.filter.person = args.get("person");
    ask.filter.row = args.get("row");
    if let Some(since) = args.get("since") {
        let at = hub_admin::parse_since(&since, util::epoch_secs())
            .ok_or_else(|| format!("--since takes a time (2026-11-27, 2026-11-27T09:00:00Z) or a span (90s, 15m, 1h, 2d), not `{since}`"))?;
        ask.filter.since = Some(at);
    }
    Ok(ask)
}

/// What the verb prints. A write: its lines, then the token once and last;
/// `--json` `{"lines", "token": null | {"user", "id", "token"}, …its fields}`.
/// A read: its lines; `--json` its document.
pub fn render(done: &Done, json: bool, url: Option<&str>) -> String {
    if json {
        if done.read {
            return Value::Object(done.fields.clone()).to_string();
        }
        let mut doc = Map::new();
        doc.insert("lines".into(), json!(done.lines));
        doc.insert("token".into(), done.token.as_ref().map_or(Value::Null, |t| json!({ "user": t.user, "id": t.id, "token": t.token })));
        for (k, v) in &done.fields {
            doc.entry(k.clone()).or_insert_with(|| v.clone());
        }
        return Value::Object(doc).to_string();
    }
    let mut out = done.lines.join("\n");
    if let Some(t) = &done.token {
        out.push_str(&format!("\n\ntoken for {}, shown once and kept nowhere:\n\n  {}\n\n", t.user, t.token));
        match url {
            Some(url) => out.push_str(&format!("{} logs in with: wsp login {url}", t.user)),
            None => out.push_str(&format!("{} logs in with: wsp login <hub-url>", t.user)),
        }
    }
    out
}

pub fn run(_store: &Store, args: &Args) -> i32 {
    let words: Vec<&str> = args.rest.iter().map(String::as_str).collect();
    if !known(&words) {
        eprintln!("wsp: {USAGE}");
        return 2;
    }
    if let Some(flag) = value_flags(&words).iter().find(|f| args.given(f) && !args.valued.contains(**f)) {
        eprintln!("wsp: hub: --{flag} takes a value (a value that begins with `-` is read as a flag)");
        return 2;
    }
    let json = args.json();
    if let Some(why) = flag_like(&words) {
        let said = Said::new("invalid", why);
        eprintln!("wsp: hub: {said}");
        if json {
            println!("{}", said.json());
        }
        return 1;
    }
    let adding = words.starts_with(&["user", "add"]);
    let mut opts = Opts { admin: adding && args.has("admin"), no_token: adding && args.has("no-token"), ..Opts::default() };
    if words.starts_with(&["user", "admin"]) {
        opts.remove = args.has("remove");
    }
    if words.starts_with(&["user", "mute-messaging"]) {
        opts.remove = args.has("remove");
        if let Some(t) = args.get("until") {
            if opts.remove {
                eprintln!("wsp: hub user mute-messaging: --until and --remove do not go together: --remove lifts the suspension now");
                return 2;
            }
            match until_of(&t, util::epoch_secs()) {
                Some(at) => opts.until = Some(at),
                None => {
                    eprintln!("wsp: hub user mute-messaging: --until takes a time (2026-12-01, 2026-12-01T09:00:00Z) or a span from now (90m, 12h, 7d), not `{t}`");
                    return 2;
                }
            }
        }
    }
    if words == ["reports"] {
        opts.after = args.get("after");
    }
    if words.starts_with(&["lease", "release"]) {
        opts.workspace = args.get("workspace");
    }
    if words == ["events"] {
        match events_ask(args) {
            Ok(ask) => opts.events = ask,
            Err(why) => {
                eprintln!("wsp: hub events: {why}");
                return 2;
            }
        }
    }
    let fail = |said: Said| {
        eprintln!("wsp: hub: {said}");
        if json {
            println!("{}", said.json());
        }
        1
    };
    let mut client = match dial() {
        Ok(c) => c,
        Err(said) => return fail(said),
    };
    let url = hub_client::hub_url().ok();
    opts.url = url.clone().unwrap_or_default();
    match run_words(&mut client, &words, &opts) {
        Ok(done) => {
            println!("{}", render(&done, json, url.as_deref()));
            if done.partial { 1 } else { 0 }
        }
        Err(said) => fail(said),
    }
}

/// `wsp hub disable` / `wsp hub enable`: the switch, under the login there is.
pub fn switch(store: &Store, args: &Args, word: &str) -> i32 {
    let Some(home) = hub_client::hub_home().filter(|h| hub_client::hub_login_in(h).ok().flatten().is_some()) else {
        eprintln!("wsp: hub {word}: not logged in to a hub, so there is nothing to switch (`wsp login <hub-url>`)");
        return 1;
    };
    match word {
        "disable" if args.has("dry-run") => {
            println!("{}", preview_text(&crate::hub_switch::preview(store), true, args.json()));
            0
        }
        "disable" => {
            let done = crate::hub_switch::disable(store, &home);
            println!("{}", disabled_text(&done, args.json()));
            0
        }
        _ => {
            let done = crate::hub_switch::enable(store, &home);
            println!("{}", enabled_text(&done, args.json()));
            if done.still_parked.is_empty() { 0 } else { 1 }
        }
    }
}

/// What `wsp hub disable --dry-run` and `wsp logout --dry-run` print: what the
/// disable would do now (`logged_in` false: a logout with no login disables
/// nothing). JSON: `{"dry_run":true,"logged_in","off","park":[{"row","status"}],
/// "ending":[{"row","seat"}],"leases":[…],"unsent"}`.
pub fn preview_text(p: &crate::hub_switch::Preview, logged_in: bool, json: bool) -> String {
    if json {
        return json!({
            "dry_run": true, "logged_in": logged_in, "off": p.off,
            "park": p.park.iter().map(|(r, s)| json!({ "row": r, "status": s })).collect::<Vec<_>>(),
            "ending": p.ending.iter().map(|(r, s)| json!({ "row": r, "seat": s })).collect::<Vec<_>>(),
            "leases": p.leases, "unsent": p.unsent,
        })
        .to_string();
    }
    if !logged_in {
        return "dry run: not logged in, so nothing would be disabled".into();
    }
    let mut out = vec!["dry run: nothing is done".to_string()];
    if p.off {
        out.push("the hub connection is off already; what is left would be done again".into());
    }
    match p.park.is_empty() {
        true => out.push("would park: nothing".into()),
        false => out.push(format!("would park: {}", p.park.iter().map(|(r, s)| format!("{r} ({s})")).collect::<Vec<_>>().join(" "))),
    }
    for (row, seat) in &p.ending {
        out.push(format!("{row}: its agent on {seat} would end when its turn is over; its lease would go back then"));
    }
    if p.unsent > 0 {
        out.push(format!("would send first: {} journal entries", p.unsent));
    }
    match p.leases.is_empty() {
        true => out.push("would give back: no lease".into()),
        false => out.push(format!("would give back (if the hub answers): {}", p.leases.join(" "))),
    }
    out.join("\n")
}

/// What `wsp hub disable` (and `wsp logout`, which disables first) prints.
pub fn disabled_text(d: &crate::hub_switch::Disabled, json: bool) -> String {
    if json {
        let mut v = json!({
            "enabled": false, "was_off": d.was_off, "parked": d.parked, "unreachable": d.unreachable,
            "unsent": d.unsent, "released": d.released, "not_released": d.not_released,
            "ending": d.ending.iter().map(|(r, s)| json!({ "row": r, "seat": s })).collect::<Vec<_>>(),
            "not_ended": d.not_ended.iter().map(|(r, s, why)| json!({ "row": r, "seat": s, "why": why })).collect::<Vec<_>>(),
        });
        // Only where an agent seat was recorded, so a wsp with none says what it did.
        match &d.agent_seat {
            Some(Ok(seat)) => v["agent_seat"] = json!({ "seat": seat, "ending": true }),
            Some(Err(why)) => v["agent_seat"] = json!({ "ending": false, "why": why }),
            None => {}
        }
        return v.to_string();
    }
    let mut out = vec![if d.was_off { "the hub connection was off already; what was left is done again".to_string() } else { "hub connection disabled: no shared work is taken here".to_string() }];
    if !d.parked.is_empty() {
        out.push(format!("parked: {}", d.parked.join(" ")));
    }
    for (row, seat) in &d.ending {
        out.push(format!("{row}: its agent on {seat} ends when its turn is over (its tree is kept); the lease goes back then"));
    }
    for (row, seat, why) in &d.not_ended {
        out.push(format!("{row}: its agent on {seat} could not be set to end ({why}); end it with `wsp despawn --pane {seat} --keep-tree`"));
    }
    match &d.agent_seat {
        Some(Ok(seat)) => out.push(format!("your agent's seat {seat} ends when its turn is over; it is seated again once the connection is back")),
        Some(Err(why)) => out.push(format!("your agent's seat could not be set to end ({why}); the daemon tries again")),
        None => {}
    }
    match &d.unreachable {
        None => out.push(format!("journal flushed; {} lease(s) given back", d.released.len())),
        Some(why) => out.push(format!("the hub did not answer ({why}): the journal is kept and the leases run out on the hub")),
    }
    if d.unsent > 0 {
        out.push(format!("unsent: {} journal entries", d.unsent));
    }
    if !d.not_released.is_empty() {
        out.push(format!("not given back: {}", d.not_released.join(" ")));
    }
    out.push("the login is kept; `wsp hub enable` takes part again".into());
    out.join("\n")
}

fn enabled_text(e: &crate::hub_switch::Enabled, json: bool) -> String {
    if json {
        let still: Vec<_> = e.still_parked.iter().map(|(r, why)| json!({ "row": r, "why": why })).collect();
        let replay = e.replay.as_ref().map(|r| match r {
            Ok(()) => json!({ "ok": true }),
            Err(why) => json!({ "ok": false, "why": why }),
        });
        return json!({ "enabled": true, "was_on": e.was_on, "resumed": e.resumed, "still_parked": still, "replay": replay }).to_string();
    }
    let mut out = vec![if e.was_on { "the hub connection was on already".to_string() } else { "hub connection enabled: shared work is taken and synced again".to_string() }];
    if !e.resumed.is_empty() {
        out.push(format!(
            "resumed, their leases taken again: {} — no agent is started for them: each is ready to be started again (`wsp spawn <row>`), and a member of a list this wsp drives is reseated by the run once it has been without a seat for a while",
            e.resumed.join(" ")
        ));
    }
    for (row, why) in &e.still_parked {
        out.push(format!("still parked: {row}: {why}"));
    }
    match &e.replay {
        Some(Err(why)) => out.push(format!("the journal was not replayed: {why}; the sync worker tries again")),
        Some(Ok(())) => out.push("journal replayed".into()),
        None => out.push("the daemon's sync worker replays the journal".into()),
    }
    out.join("\n")
}

/// The help of the admin verbs, carried by `wsp hub`'s entry in `cmd_login`
/// (the one verb `hub`, whose `status` is the login's).
pub const HELP: &str = r##"  wsp hub state [--json]               the admin's snapshot: the hub's name, who asks,
                                       where its trail starts; people, workspaces, leases
  wsp hub stats [--json]               how the hub itself is doing (admin): connections,
                                       uptime, requests and refusals of the last hour,
                                       its database and disk, its last sweep
  wsp hub user add <name> [--admin]    a hub user and its token, printed once (admin, logged in);
                [--no-token]           with --no-token none: they log in with GitHub
  wsp hub user ls [--json]             the hub's people: role, state, token records
                                       (id, method, issued, revoked), workspaces
  wsp hub user revoke <name>           revoke a user and every token of its
  wsp hub user admin <name> [--remove] make an active user a hub admin, or not
                                       (--remove); never the last active admin
  wsp hub user mute-messaging <name>   stop a user's sends (admin), nothing else of
                [--until T | --remove] theirs: until T (a time, or a span from now),
                                       else until --remove lifts it
  wsp hub purge-messages <name>        drop the messages a user sent that no receiver
                                       has taken yet (admin); reports keep their copy
  wsp hub reports [--after hr-N]       the messages people reported (admin), each with
                [--json]               its envelope as the hub kept it, oldest first
  wsp hub token <name>                 a new token for a user; its admin-issued tokens
                                       revoked, its GitHub logins' kept
  wsp hub token revoke <id>            revoke one token record, by its id
  wsp hub workspace add <name>         a shared workspace
  wsp hub workspace ls [--json]        the shared workspaces and their members
  wsp hub member add|rm <ws> <user>    a user in a shared workspace, or out of it
  wsp hub lease ls [--json]            the leases the hub shows you (your workspaces'),
                                       with the machine each is held on
  wsp hub lease release <row>          release another's lease on a row, as an admin
                [--workspace W]        and a member of its workspace: the holder's work
                                       on the row is cut off as on an expiry
  wsp hub events [--from N] [--json]   the hub's trail, one page (at most 1000) after
                                       event N; --limit N, --kind K, --workspace W,
                                       --person U, --row R, --since T filter the page
  wsp hub disable                      stop taking shared work here, cleanly: shared
                                       rows in flight parked, the journal flushed,
                                       leases given back; the login is kept
  wsp hub disable --dry-run [--json]   what disable would park, end and give back,
                                       and the journal it would send; does nothing
  wsp hub enable                       take part again: parked rows resumed where
                                       their lease can be taken"##;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testhub::{Backend, Setup, TestHub};
    use wsp_objects::WorkspaceId;
    use wsp_store_contract::{Principal, RowId};

    /// A real hub with its first admin `root` (`testhub`); `None` when no hub is named.
    struct Hub {
        hub: TestHub,
        root: String,
    }

    impl Hub {
        fn start(_tag: &str) -> Option<Hub> {
            let hub = TestHub::start(Setup::default())?;
            let root = hub.admin_token().to_string();
            Some(Hub { hub, root })
        }

        fn dial(&self, token: &str) -> Result<Client, String> {
            self.hub.try_client(token, Duration::from_secs(5)).map_err(|e| e.to_string())
        }
    }

    fn token_of(done: &Done) -> String {
        done.token.as_ref().expect("a token was minted").token.clone()
    }

    /// The words, no flags.
    fn w(client: &mut Client, words: &[&str]) -> Result<Done, Said> {
        run_words(client, words, &Opts::default())
    }

    fn admin_add(client: &mut Client, name: &str) -> Done {
        run_words(client, &["user", "add", name], &Opts { admin: true, ..Opts::default() }).unwrap()
    }

    fn doc(done: &Done) -> Value {
        serde_json::from_str(&render(done, true, None)).unwrap()
    }

    #[test]
    fn the_admin_adds_a_user_a_workspace_and_a_member_and_the_users_token_logs_in() {
        let Some(hub) = Hub::start("flow") else { return };
        let mut root = hub.dial(&hub.root).expect("the first admin's token logs in");

        let added = w(&mut root, &["user", "add", "ed"]).unwrap();
        let ed = token_of(&added);
        assert_eq!(ed.len(), 64);
        w(&mut root, &["workspace", "add", "core"]).unwrap();
        w(&mut root, &["member", "add", "core", "ed"]).unwrap();
        w(&mut root, &["member", "rm", "core", "ed"]).unwrap();
        w(&mut root, &["member", "add", "core", "ed"]).unwrap();

        let ls = w(&mut root, &["user", "ls"]).unwrap().lines.join("\n");
        assert!(ls.contains("root") && ls.contains("admin"), "{ls}");
        assert!(ls.lines().any(|l| l.starts_with("ed") && l.contains("user") && l.contains("1 token") && l.contains("in core")), "{ls}");
        assert!(!ls.contains(&ed) && !ls.contains(&token::hash(&ed)), "no token or hash is listed: {ls}");

        // The new user's token logs in; it is no admin, so adding a user, and every read, is forbidden.
        let mut as_ed = hub.dial(&ed).expect("the new user's token logs in");
        for words in [&["user", "add", "mallory"][..], &["workspace", "add", "x"], &["user", "ls"], &["state"], &["events"], &["lease", "ls"], &["token", "revoke", "t-root-init"]] {
            let why = w(&mut as_ed, words).unwrap_err();
            assert_eq!(why.code, "forbidden", "{words:?}: {why:?}");
            assert_eq!(why.message, "forbidden: person:ed is not an admin of this hub", "{words:?}");
            assert_eq!(why.json()["error"]["by"], json!("person:ed"));
        }
    }

    /// `--no-token`: `hub.user.add` alone. The person is on the hub with no token record (they will log in with GitHub), the
    /// JSON's token is null, and `wsp hub token <name>` still issues one later.
    #[test]
    fn a_person_added_with_no_token_has_no_token_record_and_can_be_issued_one_later() {
        let Some(hub) = Hub::start("no-token") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        let added = run_words(&mut root, &["user", "add", "ed"], &Opts { no_token: true, ..Opts::default() }).unwrap();
        assert!(added.token.is_none());
        assert_eq!(doc(&added)["token"], Value::Null);
        assert_eq!(added.lines, ["user ed added, with no token: ed logs in with GitHub, or `wsp hub token ed` issues one"]);
        let users = doc(&w(&mut root, &["user", "ls"]).unwrap())["users"].clone();
        let ed = users.as_array().unwrap().iter().find(|u| u["name"] == "ed").cloned().unwrap();
        assert_eq!((ed["state"].clone(), ed["live_tokens"].clone(), ed["tokens"].clone()), (json!("active"), json!(0), json!([])));
        let again = w(&mut root, &["token", "ed"]).unwrap();
        assert_eq!(doc(&again)["revoked"], json!([]));
        hub.dial(&token_of(&again)).expect("the token issued later logs in");
        let admin = run_words(&mut root, &["user", "add", "fay"], &Opts { admin: true, no_token: true, ..Opts::default() }).unwrap();
        assert!(admin.token.is_none() && admin.lines[0].starts_with("admin user fay added, with no token"));
    }

    #[test]
    fn an_admin_flag_makes_an_admin_who_may_add_users() {
        let Some(hub) = Hub::start("admin-flag") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        let ann = token_of(&admin_add(&mut root, "ann"));
        let mut as_ann = hub.dial(&ann).unwrap();
        w(&mut as_ann, &["user", "add", "bo"]).expect("an admin adds a user");
    }

    /// `wsp hub token <name>` revokes the admin-issued tokens only: a GitHub
    /// login's (`gh-`) is kept, and the output names both.
    #[test]
    fn a_reissued_token_replaces_the_admin_issued_ones_and_keeps_the_github_logins() {
        let Some(hub) = Hub::start("reissue") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        let first = w(&mut root, &["user", "add", "ed"]).unwrap();
        let (old, old_id) = (token_of(&first), first.token.as_ref().unwrap().id.clone());
        assert!(old_id.starts_with("t-ed-"), "{old_id}");
        assert!(hub.dial(&old).is_ok());
        // A GitHub login's token record, as the hub's login writes it (`gh-<user>-<12 hex>`).
        let (_, hash) = token::mint();
        let gh = "gh-ed-0123456789ab".to_string();
        send(&mut root, Command::HubTokenIssue { id: TokenId(gh.clone()), user: UserName("ed".into()), hash }).unwrap();

        let done = w(&mut root, &["token", "ed"]).unwrap();
        let new = token_of(&done);
        assert_ne!(old, new);
        assert_eq!(done.fields["revoked"], json!([old_id]));
        assert_eq!(done.fields["kept"], json!([gh]));
        assert_eq!(done.lines[1], format!("revoked (issued by an admin): {old_id}"));
        assert_eq!(done.lines[2], format!("kept (GitHub logins): {gh}"));
        assert!(hub.dial(&old).is_err(), "the old token is revoked");
        assert!(hub.dial(&new).is_ok(), "the new one logs in");
        let (st, _, _) = state(&mut root).unwrap();
        assert_eq!(st.credentials[&TokenId(gh.clone())].state, IdentityState::Active, "the GitHub login's token is kept");

        w(&mut root, &["user", "revoke", "ed"]).unwrap();
        assert!(hub.dial(&new).is_err(), "a revoked user's tokens are revoked");
        let ls = w(&mut root, &["user", "ls"]).unwrap().lines.join("\n");
        assert!(ls.lines().any(|l| l.starts_with("ed") && l.contains("revoked") && l.contains("0 token")), "{ls}");
        let again = w(&mut root, &["user", "revoke", "ed"]).unwrap();
        assert_eq!(again.lines, vec!["user ed was revoked already".to_string()]);
    }

    #[test]
    fn one_token_is_revoked_by_its_record_id() {
        let Some(hub) = Hub::start("token-revoke") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        let added = w(&mut root, &["user", "add", "bo"]).unwrap();
        let (bo, id) = (token_of(&added), added.token.as_ref().unwrap().id.clone());
        let second = token_of(&w(&mut root, &["token", "bo"]).unwrap());
        let second_id = state(&mut root).unwrap().0.credentials.values().find(|c| c.user.0 == "bo" && c.state == IdentityState::Active).unwrap().id.0.clone();
        assert!(hub.dial(&bo).is_err());

        let done = w(&mut root, &["token", "revoke", &second_id]).unwrap();
        assert_eq!(done.lines, vec![format!("token {second_id} revoked")]);
        assert_eq!((doc(&done)["revoked"].clone(), doc(&done)["already"].clone(), doc(&done)["token"].clone()), (json!(second_id), json!(false), Value::Null));
        assert!(hub.dial(&second).is_err(), "the revoked token logs in no more");
        let again = w(&mut root, &["token", "revoke", &id]).unwrap();
        assert_eq!(again.lines, vec![format!("token {id} was revoked already")]);

        let why = w(&mut root, &["token", "revoke", "t-nobody-1"]).unwrap_err();
        assert_eq!((why.code.as_str(), why.message.as_str()), ("not_found", "the hub has no token record t-nobody-1"));
        assert_eq!(why.json(), json!({ "error": { "code": "not_found", "message": "the hub has no token record t-nobody-1", "subject": { "credential": "t-nobody-1" } } }));
    }

    #[test]
    fn the_hubs_refusals_are_sentences_with_their_fields() {
        let Some(hub) = Hub::start("refusals") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        let why = w(&mut root, &["user", "revoke", "root"]).unwrap_err();
        assert_eq!(why.message, "user root is the last active admin, so the hub refuses hub.user.revoke: make another user an admin first (`wsp hub user admin <name>`)");
        assert_eq!(why.json()["error"], json!({ "code": "illegal", "message": why.message, "subject": { "user": "root" }, "state": "the last active admin", "verb": "hub.user.revoke" }));
        let why = w(&mut root, &["user", "add", "root"]).unwrap_err();
        assert_eq!((why.code.as_str(), why.message.as_str()), ("invalid", "root is a name the hub has had; a name is never reused"));
        w(&mut root, &["workspace", "add", "team"]).unwrap();
        let why = w(&mut root, &["workspace", "add", "team"]).unwrap_err();
        assert_eq!(why.message, "shared workspace team exists");
        let why = w(&mut root, &["member", "add", "design", "root"]).unwrap_err();
        assert_eq!((why.code.as_str(), why.message.as_str()), ("not_found", "the hub has no shared workspace design"));
        w(&mut root, &["user", "add", "cy"]).unwrap();
        w(&mut root, &["user", "revoke", "cy"]).unwrap();
        let why = w(&mut root, &["member", "add", "team", "cy"]).unwrap_err();
        assert_eq!(why.message, "user cy is revoked, so the hub refuses hub.member.set");
        let why = w(&mut root, &["token", "cy"]).unwrap_err();
        assert_eq!(why.message, "user cy is revoked, so the hub refuses hub.token.issue");
    }

    /// The reads put the hub's state in fields: people with their token
    /// records and workspaces, the workspaces with their members, and the
    /// leases of the workspaces the admin is a member of only.
    #[test]
    fn the_reads_are_fields_and_follow_the_hubs_visibility() {
        let Some(hub) = Hub::start("reads") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        let ann = token_of(&admin_add(&mut root, "ann"));
        let mut a = hub.dial(&ann).unwrap();
        let bo = token_of(&w(&mut a, &["user", "add", "bo"]).unwrap());
        let cy = token_of(&w(&mut a, &["user", "add", "cy"]).unwrap());
        for (ws, user) in [("team", "ann"), ("team", "bo"), ("design", "cy")] {
            let _ = w(&mut a, &["workspace", "add", ws]);
            w(&mut a, &["member", "add", ws, user]).unwrap();
        }
        let team = WorkspaceId("shared:team".into());
        let design = WorkspaceId("shared:design".into());
        let (tok, _) = hub.hub.client(&bo).lease_take(&team, &RowId("wsp-1".into())).unwrap();
        hub.hub.client(&cy).lease_take(&design, &RowId("wsp-2".into())).unwrap();

        let users = doc(&w(&mut a, &["user", "ls"]).unwrap());
        let bo_row = users["users"].as_array().unwrap().iter().find(|u| u["name"] == "bo").unwrap().clone();
        assert_eq!((bo_row["role"].clone(), bo_row["state"].clone(), bo_row["workspaces"].clone()), (json!("user"), json!("active"), json!(["team"])));
        assert_eq!((bo_row["logs_in_with"].clone(), bo_row["live_tokens"].clone()), (json!(["issued"]), json!(1)));
        let t = &bo_row["tokens"][0];
        assert!(t["id"].as_str().unwrap().starts_with("t-bo-") && t["method"] == "issued" && t["state"] == "active" && t["revoked"].is_null(), "{t}");
        assert!(t["issued"].as_str().unwrap().ends_with('Z'), "{t}");
        assert!(!users.to_string().contains(&bo), "no token in a listing");

        let ws = doc(&w(&mut a, &["workspace", "ls"]).unwrap());
        assert_eq!(
            ws["workspaces"],
            json!([
                { "name": "design", "members": ["cy"], "member": false, "leases": null },
                { "name": "team", "members": ["ann", "bo"], "member": true, "leases": 1 },
            ])
        );

        let leases = doc(&w(&mut a, &["lease", "ls"]).unwrap());
        let l = &leases["leases"][0];
        assert_eq!(leases["leases"].as_array().unwrap().len(), 1, "design's lease is not shown to ann: {leases}");
        assert_eq!((l["workspace"].clone(), l["row"].clone(), l["holder"].clone(), l["token"].clone()), (json!("team"), json!("wsp-1"), json!("person:bo"), json!(tok.0)));
        // The machine the lease is held on, from the reply's `lease_machines` (the hub's b5c19f9).
        assert!(l["machine"]["id"].as_str().is_some_and(|id| id.starts_with("m-")) && l["machine"]["name"].is_string(), "{l}");
        assert_eq!(leases["not_shown"], json!(["design"]));
        let text = w(&mut a, &["lease", "ls"]).unwrap().lines.join("\n");
        assert!(text.contains("wsp-1") && text.contains("held by person:bo") && text.contains("not shown to you (you are not a member): design"), "{text}");

        let st = doc(&run_words(&mut a, &["state"], &Opts { url: "tcp://hub.example.com:7489".into(), ..Opts::default() }).unwrap());
        assert_eq!((st["hub"]["server"].clone(), st["hub"]["by"].clone(), st["hub"]["admin"].clone()), (json!("wsp-hub"), json!("person:ann"), json!(true)));
        assert_eq!((st["hub"]["pruned"].clone(), st["hub"]["oldest_event"]["id"].clone()), (json!(false), json!(1)));
        assert_eq!(st["users"].as_array().unwrap().len(), 4);
        assert_eq!(st["not_shown"], json!(["design"]));
        // `hub.info`, as fields: the instance, its retention, its login (none here), the usage of ann's workspaces only.
        let info = &st["hub"]["info"];
        assert_eq!((info["server"].clone(), info["protocol"].clone(), info["login"].clone()), (json!("wsp-hub"), json!(1), Value::Null));
        assert!(info["version"].is_string() && info["event_days"].is_u64() && info["lease_secs"].is_u64() && info["quotas"]["max_workspace_bytes"].is_u64(), "{info}");
        assert_eq!(info["usage"].as_array().unwrap().iter().map(|u| u["workspace"].clone()).collect::<Vec<_>>(), vec![json!("team")], "{info}");
        // A hub that does not say: every key null, not a failure.
        let none = hub_admin::info_json(None);
        assert!(none.as_object().unwrap().values().all(Value::is_null) && none.as_object().unwrap().contains_key("event_days"), "{none}");
    }

    /// `wsp hub stats` (`hub.stats`): an admin gets the hub's figures, its
    /// answer whole as the `--json` document; anyone else is `forbidden`, in
    /// the words every admin verb's refusal is.
    #[test]
    fn an_admin_gets_the_hubs_figures_and_anyone_else_is_forbidden() {
        let Some(hub) = Hub::start("stats") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        let bo = token_of(&w(&mut root, &["user", "add", "bo"]).unwrap());
        let mut as_bo = hub.dial(&bo).unwrap();
        let why = w(&mut as_bo, &["stats"]).unwrap_err();
        assert_eq!((why.code.as_str(), why.message.as_str()), ("forbidden", "forbidden: person:bo is not an admin of this hub"));
        assert_eq!(why.json()["error"]["by"], json!("person:bo"));

        let done = w(&mut root, &["stats"]).unwrap();
        let v = doc(&done);
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&v), ["connections", "database", "now", "refusals", "requests", "started_at", "sweep"], "{v}");
        assert_eq!(keys(&v["connections"]), ["max", "max_per_peer", "peers", "total"]);
        assert_eq!(keys(&v["requests"]), ["last_hour", "per_minute"]);
        assert_eq!(keys(&v["refusals"]), ["by_code", "last_hour"]);
        assert_eq!(keys(&v["database"]), ["bytes", "disk_bytes", "disk_free_bytes"]);
        assert_eq!(v["requests"]["per_minute"].as_array().unwrap().len(), 30);
        assert!(v["now"].as_str().unwrap().ends_with('Z') && v["started_at"].as_str().unwrap().ends_with('Z'), "{v}");
        let peers = v["connections"]["peers"].as_array().unwrap();
        assert!(peers.iter().any(|p| p["principal"] == "bo" && p["count"] == 1), "bo's open connection: {v}");
        assert!(peers.iter().any(|p| p["principal"] == "root"), "{v}");
        assert!(peers.iter().all(|p| p["machine"].is_string()), "the spoke's hello names its machine: {v}");
        assert!(v["refusals"]["by_code"].as_array().unwrap().iter().any(|c| c["code"] == "forbidden"), "bo's refusal is counted: {v}");
        assert!(v["database"]["bytes"].as_u64().unwrap() > 0);
        let text = done.lines.join("\n");
        assert!(text.starts_with("hub         up since ") && text.contains("\nrequests    ") && text.contains("\nrefusals    ") && text.contains("forbidden "), "{text}");
    }

    /// A hub older than `hub.stats` (a `wsp-hub` built before it,
    /// `WSP_HUB_OLDER_BIN`) answers it `unsupported`: said as every admin
    /// verb says a verb the hub does not run, with a code an app tells from a
    /// refusal, never as a failure of wsp's own.
    #[test]
    fn a_hub_older_than_stats_says_it_does_not_know_it() {
        let Some(older) = TestHub::start_older(Setup::default()) else { return };
        let mut root = older.try_client(older.admin_token(), Duration::from_secs(5)).unwrap();
        let why = w(&mut root, &["stats"]).unwrap_err();
        assert_eq!(why.code, "unsupported", "{why:?}");
        assert!(why.message.starts_with("the hub does not run this verb"), "{}", why.message);
        assert_eq!(why.json()["error"]["code"], json!("unsupported"));
        assert!(why.json()["error"]["text"].as_str().is_some_and(|t| t.contains("hub.stats")), "{}", why.json());
        // The same hub answers the admin verbs it has.
        assert!(w(&mut root, &["user", "ls"]).is_ok());
    }

    /// `wsp hub user admin <name> [--remove]` (`hub.user.admin`): set, repeat,
    /// clear, and every refusal in words; the last admin's tells the person to
    /// make another first. `whoami` says the flag now, on a connection that
    /// was open before it changed, and that is what `wsp hub status` keeps.
    #[test]
    fn an_admin_makes_and_unmakes_admins_and_the_last_one_stays() {
        let Some(hub) = Hub::start("admin-flag-verb") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        let bo = token_of(&w(&mut root, &["user", "add", "bo"]).unwrap());
        let mut as_bo = hub.dial(&bo).unwrap();
        assert_eq!(as_bo.admin(), Some(false));
        assert_eq!(w(&mut as_bo, &["state"]).unwrap_err().code, "forbidden");

        let made = w(&mut root, &["user", "admin", "bo"]).unwrap();
        assert_eq!(made.lines, vec!["bo is a hub admin now".to_string()]);
        assert_eq!(doc(&made), json!({ "lines": ["bo is a hub admin now"], "token": null, "user": "bo", "admin": true, "changed": true }));
        // The open connection: its welcome said no; `whoami` says yes now, and so do its reads.
        assert_eq!(as_bo.whoami().unwrap().2, Some(true));
        assert!(w(&mut as_bo, &["user", "ls"]).is_ok());
        let home = hub.hub.dir().join("bo-home");
        hub.hub.login(&home, "bo", &bo);
        let login = hub_client::hub_login_in(&home).unwrap().unwrap();
        hub_client::keep_admin(&home, &login.url, &Principal::Person("bo".into()), true);
        assert_eq!(hub_client::kept_admin(&home, &login), Some(true), "what `wsp hub status --json` says");
        assert_eq!(w(&mut root, &["user", "admin", "bo"]).unwrap().lines, vec!["bo was a hub admin already".to_string()]);

        let off = Opts { remove: true, ..Opts::default() };
        assert_eq!(run_words(&mut as_bo, &["user", "admin", "root"], &off).unwrap().lines, vec!["root is no hub admin now".to_string()]);
        assert_eq!(run_words(&mut as_bo, &["user", "admin", "root"], &off).unwrap().lines, vec!["root was no hub admin already".to_string()]);
        let why = run_words(&mut as_bo, &["user", "admin", "bo"], &off).unwrap_err();
        assert_eq!(why.code, "illegal");
        assert_eq!(why.message, "user bo is the last active admin, so the hub refuses hub.user.admin: make another user an admin first (`wsp hub user admin <name>`)");
        assert_eq!(why.json()["error"]["state"], json!("the last active admin"));
        // root is no admin now: forbidden at its next request, on the same connection.
        let why = w(&mut root, &["user", "admin", "root"]).unwrap_err();
        assert_eq!(why.message, "forbidden: person:root is not an admin of this hub");
        let why = w(&mut as_bo, &["user", "admin", "nobody"]).unwrap_err();
        assert_eq!((why.code.as_str(), why.message.as_str()), ("not_found", "the hub has no user nobody"));
        w(&mut as_bo, &["user", "add", "cy"]).unwrap();
        w(&mut as_bo, &["user", "revoke", "cy"]).unwrap();
        let why = w(&mut as_bo, &["user", "admin", "cy"]).unwrap_err();
        assert_eq!(why.message, "user cy is revoked, so the hub refuses hub.user.admin");
        // The trail names it.
        let ev = doc(&run_words(&mut as_bo, &["events"], &Opts { events: EventsAsk { filter: Filter { kinds: vec!["hub.user.admin_set".into()], ..Filter::default() }, ..EventsAsk::default() }, ..Opts::default() }).unwrap());
        assert_eq!(ev["events"].as_array().unwrap().iter().map(|e| (e["subject"]["user"].clone(), e["payload"]["admin"].clone())).collect::<Vec<_>>(), vec![(json!("bo"), json!(true)), (json!("root"), json!(false))]);
    }

    /// `wsp hub lease release <row>`: the token and workspace from the admin's
    /// read; released, then nothing to release; a workspace the admin is no
    /// member of shows it no lease; a token that changed hands is `stale`.
    #[test]
    fn an_admin_releases_anothers_lease_by_row() {
        let Some(hub) = Hub::start("admin-release") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        let tokens = hub.hub.seed(&["team"], &[("bo", &["team"]), ("cy", &[])]);
        w(&mut root, &["workspace", "add", "design"]).unwrap();
        w(&mut root, &["member", "add", "design", "cy"]).unwrap();
        let team = WorkspaceId("shared:team".into());
        let (tok, _) = hub.hub.client(&tokens["bo"]).lease_take(&team, &RowId("wsp-1".into())).unwrap();
        hub.hub.client(&tokens["cy"]).lease_take(&WorkspaceId("shared:design".into()), &RowId("wsp-2".into())).unwrap();

        let done = w(&mut root, &["lease", "release", "wsp-1"]).unwrap();
        let line = &done.lines[0];
        assert!(line.starts_with(&format!("the lease on wsp-1 in team (held by person:bo on ")), "{line}");
        assert!(line.ends_with(&format!(", token {}) is released: bo's work on wsp-1 is cut off as on an expiry, and anyone in team may take the row", tok.0)), "{line}");
        let v = doc(&done);
        assert_eq!((v["released"].clone(), v["workspace"].clone(), v["holder"].clone(), v["lease_token"].clone()), (json!("wsp-1"), json!("team"), json!("person:bo"), json!(tok.0)));
        assert!(v["machine"]["id"].is_string(), "{v}");
        assert!(hub.hub.lease_of("wsp-1").is_none(), "released on the hub");

        let why = w(&mut root, &["lease", "release", "wsp-1"]).unwrap_err();
        assert_eq!(why.code, "not_found");
        assert_eq!(why.message, "the hub shows you no lease on wsp-1: it is not held, or it is in a workspace you are not a member of (`wsp hub lease ls`)");
        let why = w(&mut root, &["lease", "release", "wsp-2"]).unwrap_err();
        assert_eq!(why.code, "not_found", "design is not root's: {why:?}");

        // Stale: the lease changed hands after it was read (the hub's answer, then wsp's words for it).
        let (again, _) = hub.hub.client(&tokens["bo"]).lease_take(&team, &RowId("wsp-1".into())).unwrap();
        let e = root.lease_release_admin(&team, &RowId("wsp-1".into()), tok).unwrap_err();
        assert!(matches!(&e, Error::Refused(Refusal::Stale { current, .. }, _) if *current == again), "{e:?}");
        let said = release_refused(e, "wsp-1", "team", tok.0, "person:bo");
        assert_eq!(said.code, "stale");
        assert_eq!(said.message, format!("the lease on wsp-1 in team changed hands since it was read (its token is {} now, not {}): read again (`wsp hub lease ls`) and release that one if you still mean to", again.0, tok.0));
        // A non-admin's admin release is forbidden, in words.
        let e = hub.hub.client(&tokens["cy"]).lease_release_admin(&team, &RowId("wsp-1".into()), again).unwrap_err();
        let said = release_refused(e, "wsp-1", "team", again.0, "person:bo");
        assert_eq!(said.code, "forbidden");
        assert!(said.message.starts_with("forbidden: the hub would not let person:cy release person:bo's lease on wsp-1"), "{}", said.message);
    }

    /// `wsp hub events` pages as the hub does, filters a page, and reads a
    /// start past what the hub keeps as data: `too_old` and where to read on.
    #[test]
    fn the_trail_pages_filters_and_says_the_horizon() {
        let Some(mut hub) = Hub::start("events") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        w(&mut root, &["workspace", "add", "team"]).unwrap();
        w(&mut root, &["member", "add", "team", "root"]).unwrap();
        let bo = token_of(&w(&mut root, &["user", "add", "bo"]).unwrap());
        w(&mut root, &["member", "add", "team", "bo"]).unwrap();
        hub.hub.client(&bo).lease_take(&WorkspaceId("shared:team".into()), &RowId("wsp-1".into())).unwrap();

        let all = |client: &mut Client, ask: EventsAsk| run_words(client, &["events"], &Opts { events: ask, ..Opts::default() }).unwrap();
        let page = doc(&all(&mut root, EventsAsk::default()));
        let kinds: Vec<&str> = page["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["hub.user.added", "hub.token.issued", "hub.workspace.added", "hub.member.set", "hub.user.added", "hub.token.issued", "hub.member.set", "lease.taken"]);
        assert_eq!((page["more"].clone(), page["next_from"].clone(), page["too_old"].clone()), (json!(false), Value::Null, Value::Null));
        let taken = page["events"][7].clone();
        assert_eq!((taken["principal"].clone(), taken["workspace"].clone(), taken["payload"]["row"].clone()), (json!("person:bo"), json!("team"), json!("wsp-1")));

        // Two at a time: the hub's own paging, `through` and `next_from` saying where to read on.
        let first = doc(&all(&mut root, EventsAsk { limit: Some(2), ..EventsAsk::default() }));
        assert_eq!((first["events"].as_array().unwrap().len(), first["through"].clone(), first["more"].clone(), first["next_from"].clone()), (2, json!(2), json!(true), json!(2)));
        let next = doc(&all(&mut root, EventsAsk { from: 2, limit: Some(2), ..EventsAsk::default() }));
        assert_eq!(next["events"][0]["id"], json!(3));

        let mut only = |f: Filter| doc(&all(&mut root, EventsAsk { filter: f, ..EventsAsk::default() }))["events"].as_array().unwrap().iter().map(|e| e["id"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(only(Filter { kinds: vec!["lease".into()], ..Filter::default() }), vec![8]);
        assert_eq!(only(Filter { person: Some("bo".into()), ..Filter::default() }), vec![5, 6, 7, 8]);
        assert_eq!(only(Filter { row: Some("wsp-1".into()), ..Filter::default() }), vec![8]);
        assert_eq!(only(Filter { workspace: Some("team".into()), ..Filter::default() }), vec![3, 4, 7, 8]);

        // Pruned as the hub's sweep prunes (its events and its prune mark), on a stopped hub's file.
        if !matches!(hub.hub.backend, Backend::Bin(_)) || std::process::Command::new("sqlite3").arg("-version").output().is_err() {
            return;
        }
        drop(root);
        hub.hub.stop();
        let db = hub.hub.dir().join("data").join("ledger.db");
        let out = std::process::Command::new("sqlite3")
            .arg(&db)
            .arg("DELETE FROM events WHERE id <= 4; INSERT INTO events_pruned (id, through) VALUES (1, 4) ON CONFLICT(id) DO UPDATE SET through = MAX(through, excluded.through);")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        hub.hub.restart();
        let mut root = hub.dial(&hub.root).unwrap();
        let old = all(&mut root, EventsAsk::default());
        let v = doc(&old);
        assert_eq!((v["too_old"].clone(), v["next_from"].clone(), v["events"].clone(), v["head"].clone()), (json!({ "oldest": 5 }), json!(4), json!([]), Value::Null));
        assert_eq!(old.lines, vec!["the events after 0 are past what the hub keeps: the oldest it keeps is event 5; read on with --from 4".to_string()]);
        assert_eq!(doc(&all(&mut root, EventsAsk { from: 4, ..EventsAsk::default() }))["events"][0]["id"], json!(5));
        let st = doc(&w(&mut root, &["state"]).unwrap());
        assert_eq!((st["hub"]["pruned"].clone(), st["hub"]["oldest_kept_id"].clone(), st["hub"]["oldest_event"]["id"].clone()), (json!(true), json!(5), json!(5)));
    }

    #[test]
    fn a_token_is_printed_once_and_a_listing_prints_none() {
        let minted = Minted { user: "ed".into(), id: "t-ed-1".into(), token: "ab".repeat(32) };
        let done = Done { lines: vec!["user ed added".into()], token: Some(minted), ..Done::default() };
        let text = render(&done, false, Some("tls://hub.example:7489"));
        assert_eq!(text.matches(&"ab".repeat(32)).count(), 1, "{text}");
        assert!(text.contains("wsp login tls://hub.example:7489"), "{text}");
        let json = render(&done, true, None);
        assert_eq!(json.matches(&"ab".repeat(32)).count(), 1, "{json}");
        let v: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["token"], json!({ "user": "ed", "id": "t-ed-1", "token": "ab".repeat(32) }), "the token is a field of its own");
        assert!(!v["lines"].to_string().contains(&"ab".repeat(32)));
        let none = render(&Done { lines: vec!["no users".into()], ..Done::default() }, false, None);
        assert_eq!(none, "no users");
    }

    /// Every refusal an admin verb can get reads as words, never Rust's debug form.
    #[test]
    fn a_refusal_is_a_sentence_not_rusts_debug_form() {
        use wsp_store_contract::{EventId, Subject};
        let cases = [
            (
                Refusal::Illegal { subject: Subject::User(UserName("bo".into())), state: "the last active admin".into(), verb: "hub.user.revoke".into() },
                "user bo is the last active admin, so the hub refuses hub.user.revoke: make another user an admin first (`wsp hub user admin <name>`)",
            ),
            (Refusal::Invalid { reason: "cy is a name the hub has had; a name is never reused".into() }, "cy is a name the hub has had; a name is never reused"),
            (Refusal::NotFound { subject: Subject::Workspace(SharedName("design".into())) }, "the hub has no shared workspace design"),
            (Refusal::NotFound { subject: Subject::Credential(TokenId("t-bo-1".into())) }, "the hub has no token record t-bo-1"),
            (Refusal::TooOld { oldest: EventId(41) }, "the events asked for are past what the hub keeps: the oldest it keeps is event 41"),
        ];
        for (r, want) in cases {
            let text = format!("{r:?}");
            assert_eq!(say(Error::Refused(r, text)).to_string(), want);
        }
    }

    #[test]
    fn the_words_are_checked_before_anything_is_dialled() {
        assert!(known(&["user", "add", "ed"]) && known(&["member", "rm", "core", "ed"]) && known(&["token", "ed"]));
        assert!(known(&["state"]) && known(&["stats"]) && known(&["events"]) && known(&["lease", "ls"]) && known(&["workspace", "ls"]) && known(&["token", "revoke", "t-ed-1"]));
        assert!(!known(&["user"]) && !known(&["member", "set", "a", "b"]) && !known(&[]) && !known(&["user", "add"]));
        assert!(!known(&["token", "revoke"]) && !known(&["workspace", "ls", "x"]) && !known(&["events", "x"]) && !known(&["stats", "x"]));
    }

    /// `admin_verbs` names only verbs this wsp runs: each, with an operand where it takes one, is `known`.
    #[test]
    fn every_admin_verb_listed_is_known() {
        fn operands(v: &'static str) -> Vec<&'static str> {
            let mut w: Vec<&str> = v.split(' ').collect();
            match v {
                "member add" | "member rm" => w.extend(["team", "ed"]),
                "user add" | "user revoke" | "user admin" | "token" | "token revoke" | "workspace add" | "lease release" | "user mute-messaging" | "purge-messages" => w.push("x1"),
                _ => {}
            }
            w
        }
        for v in ADMIN_VERBS {
            assert!(known(&operands(v)), "{v}");
        }
        for words in [&["state"][..], &["stats"], &["events"], &["user", "ls"], &["lease", "ls"], &["workspace", "ls"], &["reports"]] {
            assert!(ADMIN_VERBS.contains(&words.join(" ").as_str()), "{words:?}");
        }
    }

    /// `--until`: a time, or a span from now; never one not in the future.
    #[test]
    fn until_is_a_time_or_a_span_from_now() {
        let now = 1_764_400_000;
        assert_eq!(until_of("2h", now), Some(wsp_store_contract::At((now as u64 + 7200) * 1000)));
        assert_eq!(until_of("90m", now), Some(wsp_store_contract::At((now as u64 + 5400) * 1000)));
        assert_eq!(until_of("2030-01-01", now), Some(wsp_store_contract::At(util::epoch_of("2030-01-01") as u64 * 1000)));
        assert_eq!(until_of("2020-01-01", now), None, "in the past");
        assert_eq!(until_of("0s", now), None, "now is not after now");
        assert_eq!(until_of("yesterday", now), None);
    }

    /// A name wsp would make that it could only name back after `--`: refused before anything is dialled.
    #[test]
    fn a_name_that_begins_with_a_dash_is_not_made() {
        assert!(flag_like(&["user", "add", "-x"]).is_some_and(|w| w.contains("may not begin with `-`")));
        assert!(flag_like(&["workspace", "add", "--admin"]).is_some());
        assert!(flag_like(&["user", "add", "ed"]).is_none() && flag_like(&["user", "add", "e-d"]).is_none());
        // A name the hub has already (made another way) is named back with `--`: only the making is refused.
        assert!(flag_like(&["user", "revoke", "-x"]).is_none());
        let args = Args::parse(["hub", "user", "revoke", "--json", "--", "-x"].iter().map(|s| s.to_string()).collect());
        assert_eq!((args.rest.as_slice(), args.json()), (&["user".to_string(), "revoke".into(), "-x".into()][..], true));
    }

    #[test]
    fn a_value_flag_with_no_value_is_named() {
        let parse = |v: &[&str]| Args::parse(v.iter().map(|s| s.to_string()).collect());
        let a = parse(&["hub", "lease", "release", "r1", "--workspace", "-x"]);
        assert!(value_flags(&["lease", "release", "r1"]).iter().any(|f| a.given(f) && !a.valued.contains(*f)), "--workspace took no value");
        let b = parse(&["hub", "lease", "release", "r1", "--workspace", "team"]);
        assert!(!value_flags(&["lease", "release", "r1"]).iter().any(|f| b.given(f) && !b.valued.contains(*f)));
        let c = parse(&["hub", "events", "--person"]);
        assert!(value_flags(&["events"]).iter().any(|f| c.given(f) && !c.valued.contains(*f)));
    }

    /// A lookalike of a name the hub has had is refused in a sentence that shows both names escaped.
    #[test]
    fn a_lookalike_name_is_refused_with_both_names_shown() {
        let have = ["root", "ed"];
        for name in ["Ed", "Ed.", "\u{415}D", "e_d"] {
            let why = lookalike(name, have).unwrap_or_else(|| panic!("{name:?} is a lookalike of ed"));
            assert_eq!((why.code.as_str(), why.json()["error"]["like"].clone(), why.json()["error"]["name"].clone()), ("invalid", json!("ed"), json!(name)));
        }
        let why = lookalike("\u{415}D", have).unwrap();
        assert!(why.message.starts_with("\\u{415}D looks like ed, a name the hub has had (the same after case folding, with punctuation stripped, under Unicode's confusable skeleton)"), "{}", why.message);
        assert!(lookalike("r00t", have).is_some());
        assert!(lookalike("bo", have).is_none() && lookalike("ed", have).is_none());
    }

    /// At the hub: a lookalike of a user, a revoked one included, is refused and nothing is added.
    #[test]
    fn a_confusable_user_name_is_refused_at_add() {
        let Some(hub) = Hub::start("lookalike") else { return };
        let mut root = hub.dial(&hub.root).unwrap();
        w(&mut root, &["user", "add", "ed"]).unwrap();
        w(&mut root, &["user", "add", "cy"]).unwrap();
        w(&mut root, &["user", "revoke", "cy"]).unwrap();
        for name in ["Ed.", "\u{415}d", "CY"] {
            let why = w(&mut root, &["user", "add", name]).unwrap_err();
            assert_eq!(why.code, "invalid", "{name:?}: {why:?}");
            assert!(why.message.contains(" looks like "), "{}", why.message);
        }
        let users = doc(&w(&mut root, &["user", "ls"]).unwrap())["users"].clone();
        let names: Vec<&str> = users.as_array().unwrap().iter().filter_map(|u| u["name"].as_str()).collect();
        assert_eq!(names.len(), 3, "nothing more was added: {names:?}");
        w(&mut root, &["user", "add", "edna"]).expect("a name no one could take for another is added");
    }
}
