//! What this spoke knows of its user's shared workspaces, so a filing into a
//! workspace the user is not a member of is refused when it is filed
//! ([`wsp_engine::addon::SharedWork::may_file_into`]), not only by the hub at
//! the next sync.
//!
//! **Where it comes from.** The state the hub's stream opens with names each
//! shared workspace's members, scoped to the user (the `state` verb is an
//! admin's, refused `forbidden` to anyone else). The sync worker reads it on
//! every turn that reaches the hub and keeps the user's workspaces in
//! `$WSP_STATE/hub/members.json` ([`Members`]), with the user it was read for
//! and when; a filing that finds no yes there asks the hub itself and keeps
//! what it says.
//!
//! **What a filing decides** ([`check`]):
//!
//! - kept, and a member: filed, with no dial. A membership revoked since the
//!   last answer is the hub's to refuse at the sync (a row is refused at once,
//!   since its id is the hub's to give);
//! - otherwise, connected and switched on: the hub is asked now, and its
//!   answer decides (and is kept);
//! - the hub not answering, or switched off (which dials nothing): what is
//!   kept decides, a refusal saying when the hub last said so;
//! - nothing kept for this user (never connected here) and no hub to ask: the
//!   filing goes ahead, provisional, and the hub refuses it at the first sync,
//!   as before. A membership granted while offline is not known here either
//!   until a turn reaches the hub.
//!
//! **Who the user shares a workspace with** (wsp-877): the same state names
//! every member, so the file keeps the other users of each workspace too
//! ([`Members::with`]), and `wsp who` ([`who`]) reads them from there, each as
//! that person's agent, the address `@<name>` reaches.
//!
//! **Whether the user is a hub admin** (wsp-1097): the opening state names no
//! user, so the same turn asks `whoami` (else reads the welcome), and the file
//! keeps whether the hub holds the user an active admin ([`Members::admin`];
//! false in a file written before, and where the hub says neither). `wsp knowledge init org` and `init <group>`
//! hand it to the knowledge machine's owner rule ([`Members::admins`]): the
//! spoke's store folds no hub user, and the hub stays the authority.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use wsp_engine::model::WorkspaceId;
use wsp_engine::store::Store;
use wsp_store_contract::UserName;

use crate::hub_client::{Client, Item};

/// `$WSP_STATE/hub/members.json`: the shared workspaces the hub last said
/// `user` is a member of, the other members of each (`with`, by workspace;
/// empty in a file written before wsp-877), whether the hub holds `user` an
/// active admin (`admin`; false in a file written before wsp-1097), and when
/// (epoch seconds).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Members {
    pub user: String,
    pub workspaces: BTreeSet<String>,
    pub with: BTreeMap<String, BTreeSet<String>>,
    pub admin: bool,
    pub at: i64,
}

fn path(store: &Store) -> std::path::PathBuf {
    store.state.join("hub").join("members.json")
}

impl Members {
    pub fn read(store: &Store) -> Option<Members> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path(store)).ok()?).ok()?;
        Some(Members {
            user: v["user"].as_str()?.to_string(),
            workspaces: v["workspaces"].as_array()?.iter().filter_map(|w| w.as_str().map(str::to_string)).collect(),
            with: v["with"]
                .as_object()
                .map(|o| {
                    o.iter()
                        .map(|(w, users)| {
                            let users = users.as_array().map(|a| a.iter().filter_map(|u| u.as_str().map(str::to_string)).collect()).unwrap_or_default();
                            (w.clone(), users)
                        })
                        .collect()
                })
                .unwrap_or_default(),
            admin: v["admin"].as_bool().unwrap_or(false),
            at: v["at"].as_i64().unwrap_or(0),
        })
    }

    /// The active hub admins this file names, for the knowledge owner rule
    /// (`wsp_machines::knowledge::Knowledge::owner_with`): its user where the
    /// hub last said they are one and `login` is that user, else none. A file
    /// kept for another login says nothing of this one.
    pub fn admins(&self, login: &str) -> BTreeSet<UserName> {
        match self.admin && self.user == login {
            true => [UserName(self.user.clone())].into(),
            false => BTreeSet::new(),
        }
    }

    pub fn write(&self, store: &Store) -> std::io::Result<()> {
        let path = path(store);
        let dir = path.parent().expect("under hub/");
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(".members.json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, json!({ "user": self.user, "workspaces": self.workspaces, "with": self.with, "admin": self.admin, "at": self.at }).to_string())?;
        std::fs::rename(&tmp, &path)
    }
}

/// The shared workspaces (`shared:<name>`) the user `client` is welcomed as
/// is a member of: the state the hub's stream opens with, which it scopes to
/// the user (the hub's `state` verb is an admin's); `Err` where it does not
/// say within the dial's wait.
pub fn of_hub(client: &mut Client) -> Result<Members, String> {
    let user = wsp_engine::door::user_of(client.by());
    let admin = admin_now(client);
    let mut feed = client.subscribe(None);
    let state = match feed.next_within(WAIT) {
        Some(Item::State { state, .. }) => state,
        _ => return Err(feed.why_silent().map(|w| w.to_string()).unwrap_or_else(|| "the hub's stream did not open with its state".into())),
    };
    let me = UserName(user.clone());
    let mine: Vec<_> = state.members.iter().filter(|(w, users)| users.contains(&me) && state.workspaces.contains_key(*w)).collect();
    let workspaces = mine.iter().map(|(w, _)| format!("shared:{}", w.0)).collect();
    let with = mine
        .iter()
        .map(|(w, users)| (format!("shared:{}", w.0), users.iter().filter(|u| **u != me).map(|u| u.0.clone()).collect()))
        .collect();
    Ok(Members { user, workspaces, with, admin, at: wsp_engine::util::epoch_secs() })
}

/// Whether the hub holds the connection's user an active admin now: `whoami`'s
/// `admin`, read at the request, else what its welcome said at the hello. The
/// opening state names no user (scoped, it carries no identity), so it is not
/// read for this. A hub that says neither is taken to say no: the owner rule
/// fails closed.
fn admin_now(client: &mut Client) -> bool {
    client.whoami().ok().and_then(|(_, _, admin)| admin).or(client.admin()).unwrap_or(false)
}

/// How long the stream's opening state is waited for (the worker's dial wait).
const WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// The hub's answer now, kept; `None` where it did not give one.
pub fn refresh(store: &Store, client: &mut Client) -> Option<Members> {
    let m = of_hub(client).ok()?;
    let _ = m.write(store);
    Some(m)
}

/// Whether `user` may file into `ws`, from what is kept and, where that does
/// not say yes, from the hub when `ask` reaches it (see the module's doc).
pub fn check(store: &Store, ws: &WorkspaceId, user: &str, ask: impl FnOnce() -> Option<Client>) -> Result<(), String> {
    if ws.is_private() {
        return Ok(());
    }
    let name = ws.to_string();
    let kept = Members::read(store).filter(|m| m.user == user);
    if kept.as_ref().is_some_and(|m| m.workspaces.contains(&name)) {
        return Ok(());
    }
    let (known, fresh) = match ask().and_then(|mut c| refresh(store, &mut c)).filter(|m| m.user == user) {
        Some(m) => (Some(m), true),
        None => (kept, false),
    };
    let Some(m) = known else { return Ok(()) };
    if m.workspaces.contains(&name) {
        return Ok(());
    }
    let bare = name.strip_prefix("shared:").unwrap_or(&name);
    let when = match fresh {
        true => String::new(),
        false => format!(" (as the hub last said, {})", wsp_engine::util::iso_at(m.at)),
    };
    Err(format!("{user} is not a member of {name} on the hub{when}; an admin adds one with `wsp hub member add {bare} {user}`"))
}

// ── `wsp who` (wsp-877) ─────────────────────────────────────────────────────

/// The users `m.user` shares a shared workspace with, each with the
/// workspaces they share, by name.
pub fn others(m: &Members) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (w, users) in m.with.iter().filter(|(w, _)| m.workspaces.contains(*w)) {
        for u in users.iter().filter(|u| **u != m.user) {
            out.entry(u.clone()).or_default().insert(w.clone());
        }
    }
    out
}

/// `wsp who [--json]`: the users the caller shares a shared workspace with,
/// each as that person's agent (the sender line, wsp-992) and the address
/// that reaches it. Read from what the worker keeps (`members.json`); where
/// nothing is kept for this login (no turn has reached the hub yet), the hub
/// is asked once, as a filing asks it, and its answer kept.
pub fn who(store: &Store, args: &wsp_engine::base::args::Args) -> i32 {
    let Some(user) = wsp_engine::address::logged_in_user() else {
        eprintln!("wsp: not logged in to a hub, so nobody shares a workspace with you — `wsp login` first");
        return 1;
    };
    let kept = Members::read(store).filter(|m| m.user == user && !(m.with.is_empty() && !m.workspaces.is_empty()));
    let m = match kept {
        Some(m) => m,
        None => {
            let asked = match crate::hub_switch::off(store) {
                true => None,
                false => crate::hub_client::hub_home().and_then(|h| crate::cmd_publish::dial(&h).ok()).and_then(|mut c| refresh(store, &mut c)),
            };
            match asked.filter(|m| m.user == user) {
                Some(m) => m,
                None => {
                    eprintln!("wsp: nothing is known here yet of whom {user} shares a workspace with, and the hub did not say — `wsp hub status`");
                    return 1;
                }
            }
        }
    };
    let people = others(&m);
    let line = |u: &str| wsp_engine::sender::line(&wsp_store_contract::Principal::Agent(UserName(u.to_string())));
    if args.json() {
        let rows: Vec<Value> = people
            .iter()
            .map(|(u, ws)| json!({ "user": u, "agent": format!("agent:{u}"), "name": line(u), "address": format!("@{u}"), "workspaces": ws }))
            .collect();
        println!("{}", json!({ "user": user, "at": wsp_engine::util::iso_at(m.at), "people": rows }));
        return 0;
    }
    if people.is_empty() {
        println!("{user} shares no shared workspace with anyone (as the hub said, {})", wsp_engine::util::iso_at(m.at));
        return 0;
    }
    for (u, ws) in &people {
        let ws: Vec<&str> = ws.iter().map(|w| w.strip_prefix("shared:").unwrap_or(w)).collect();
        println!("{}  @{u} · shares {}", line(u), ws.join(", "));
    }
    println!("{}", wsp_engine::util::Paint::new().dim(&format!("as the hub said, {} · `wsp tell @<name>` reaches one", wsp_engine::util::iso_at(m.at))));
    0
}

/// `who`, registered by the spoke as `login` and `hub` are.
pub const VERBS: &[wsp_engine::verbs::Verb] = &[wsp_engine::verbs::Verb {
    names: &["who"],
    run: who,
    help: &[wsp_engine::verbs::Help {
        section: wsp_engine::verbs::Section::Plumbing,
        order: 362,
        text: r##"  wsp who [--json]                  whom you share a shared workspace with on
                                    the hub, each as their agent, `@<name>`"##,
    }],
}];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_names_the_other_members_of_the_users_workspaces_once_each() {
        let m = Members {
            user: "jesper".into(),
            workspaces: ["shared:mp".to_string(), "shared:core".to_string()].into(),
            with: [
                ("shared:mp".to_string(), ["ed".to_string(), "ann".to_string()].into()),
                ("shared:core".to_string(), ["ed".to_string()].into()),
                ("shared:gone".to_string(), ["zed".to_string()].into()),
            ]
            .into(),
            admin: false,
            at: 1,
        };
        let o = others(&m);
        assert_eq!(o.keys().cloned().collect::<Vec<_>>(), vec!["ann", "ed"]);
        assert_eq!(o["ed"].len(), 2);
    }

    fn kept(store: &Store, user: &str, ws: &[&str]) {
        Members { user: user.into(), workspaces: ws.iter().map(|w| w.to_string()).collect(), at: 1_800_000_000, ..Members::default() }.write(store).unwrap();
    }

    /// wsp-1097: what a real hub's opening state says of the user's own
    /// record is kept as `admin`, and only for the user it was read for.
    #[test]
    fn members_keeps_whether_the_hub_holds_the_user_an_admin() {
        use crate::testhub::{Setup, TestHub};
        use wsp_hub_protocol::IdentityCommand;
        let Some(hub) = TestHub::start(Setup::default()) else { return };
        let tokens = hub.seed_members(&["team"], &["ann", "bo"]);
        hub.apply(IdentityCommand::HubUserAdmin { name: UserName("ann".into()), admin: true });
        let ann = of_hub(&mut hub.client(&tokens["ann"])).unwrap();
        assert!(ann.admin, "{ann:?}");
        assert_eq!(ann.admins("ann"), [UserName("ann".into())].into());
        assert!(ann.admins("bo").is_empty(), "another login's file names no admin");
        let bo = of_hub(&mut hub.client(&tokens["bo"])).unwrap();
        assert!(!bo.admin, "{bo:?}");
        assert!(bo.admins("bo").is_empty());
        // Kept as written, and read back.
        let (_env, store) = crate::testkit::isolated_store("members-admin");
        ann.write(&store).unwrap();
        assert_eq!(Members::read(&store).map(|m| m.admin), Some(true));
    }

    #[test]
    fn members_what_is_kept_decides_where_the_hub_cannot_be_asked() {
        let (_env, store) = crate::testkit::isolated_store("members-kept");
        let team: WorkspaceId = "shared:team".parse().unwrap();
        let other: WorkspaceId = "shared:other".parse().unwrap();
        // Nothing kept, no hub: unknown, so yes.
        assert_eq!(check(&store, &other, "ann", || None), Ok(()));
        kept(&store, "ann", &["shared:team"]);
        assert_eq!(check(&store, &team, "ann", || panic!("a member is not asked again")), Ok(()));
        let why = check(&store, &other, "ann", || None).unwrap_err();
        assert!(why.starts_with("ann is not a member of shared:other on the hub (as the hub last said, 2027-01-15T08:00:00Z)"), "{why}");
        assert!(why.ends_with("`wsp hub member add other ann`"), "{why}");
        // Kept for another user (a new login): nothing known of this one.
        assert_eq!(check(&store, &other, "bo", || None), Ok(()));
        assert_eq!(check(&store, &WorkspaceId::Private, "ann", || panic!("private asks nothing")), Ok(()));
        assert_eq!(Members::read(&store).map(|m| m.at), Some(1_800_000_000));
    }
}
