//! Where a new record lands (wsp-172): `wsp add`, `wsp worklist new` and
//! `wsp project add` file into the caller's workspace.
//!
//! Private unless `--workspace shared:<name>` or `$WSP_WORKSPACE` says
//! otherwise (the flag first). A shared workspace needs the shared-work add-on
//! to say yes ([`crate::addon::SharedWork::may_file_shared`]: the spoke asks
//! for a login, `~/.config/wsp/hubs.json` or `$WSP_HUB_TOKEN`); with none, a
//! shared workspace is refused and everything is private. A child (sub-task,
//! leg, piece) takes its parent's workspace, whatever the flag says. Moving a
//! record that exists is `wsp publish` (wsp-185), never a flag on an edit: no
//! edit verb reads `--workspace`.
//!
//! # Derived work stays shared (wsp-1226)
//!
//! A record made *from* shared work is shared work (the person's rule,
//! 2026-12-09). Three derivations exist, and each reads its workspace from the
//! thing it came from, never from the caller's default:
//!
//! - a sub-task (`--parent`) and a follow-up (`--from`) take their origin's
//!   workspace, in [`of_new`] (`beside`);
//! - a timing retro of a list, and every defect or question it files, take the
//!   workspace its *members* stand in ([`of_members`]). The list's own
//!   `workspace` field is not read: a list is made before it has a member and
//!   `worklist new` has no member to ask, so the field would say private for
//!   a list of seven shared rows (bridge-m0). The members are the shared work;
//!   they are read when the retro starts, so a list that changed shape is read
//!   as it ended;
//! - `wsp doctor` names the open private rows whose origin is shared
//!   ([`private_but_derived`]), with the `wsp publish` line for each.
//!
//! The person can still say otherwise: `--workspace private` on `wsp retro
//! start` or `wsp retro file` keeps that record private, and the row's log says
//! it was the person's word.
//!
//! This is core, not the add-on's: the workspace is a field of every record,
//! and it is core that stamps it on a new one and keeps a child where its
//! parent is, so a private record stays private whether or not an add-on is
//! there. The add-on is asked two things: whether shared may be filed at all
//! (a login), then whether into this workspace (a member of it, as far as the
//! add-on knows: [`crate::addon::SharedWork::may_file_into`]).

use crate::model::WorkspaceId;
use crate::store::Store;

/// The environment variable that names the default workspace.
pub const ENV: &str = "WSP_WORKSPACE";

/// The workspace a new record is filed in. `parent` is the workspace of the
/// record's parent, when it has one: it decides, and the flag is not read.
pub fn of_new(store: &Store, flag: Option<&str>, parent: Option<&WorkspaceId>) -> Result<WorkspaceId, String> {
    if let Some(p) = parent {
        return Ok(p.clone());
    }
    let env = std::env::var(ENV).ok();
    let addon = crate::addon::get();
    resolve(flag, env.as_deref(), || addon.may_file_shared(store), |ws| addon.may_file_into(store, ws))
}

/// [`of_new`] without a parent, with the flag, the environment's value, the
/// login check and the membership check given, so a test sets no
/// process-wide state.
pub fn resolve(
    flag: Option<&str>,
    env: Option<&str>,
    logged_in: impl FnOnce() -> Result<(), String>,
    member: impl FnOnce(&WorkspaceId) -> Result<(), String>,
) -> Result<WorkspaceId, String> {
    let (said, from) = match flag {
        Some(f) => (f.trim(), "--workspace"),
        None => match env.map(str::trim).filter(|e| !e.is_empty()) {
            Some(e) => (e, ENV),
            None => return Ok(WorkspaceId::Private),
        },
    };
    let ws: WorkspaceId = said
        .parse()
        .map_err(|_| format!("{from} `{said}` is not a workspace: it is `private` or `shared:<name>`"))?;
    if ws.is_private() {
        return Ok(ws);
    }
    if let Err(why) = logged_in() {
        return Err(format!(
            "cannot file into {ws}: {why}\n     `wsp login` first, or leave {from} off to file it private"
        ));
    }
    if let Err(why) = member(&ws) {
        return Err(format!("cannot file into {ws}: {why}\n     or leave {from} off to file it private"));
    }
    Ok(ws)
}

/// A workspace read off a list's members, with the sentence that says why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Derived {
    pub workspace: WorkspaceId,
    pub why: String,
}

/// The workspace most of `spaces` are in, counting only the shared ones: a
/// list is private only when no member is shared. A tie goes to the workspace
/// met first.
pub fn majority(spaces: &[WorkspaceId]) -> Derived {
    let mut count: Vec<(&WorkspaceId, usize)> = Vec::new();
    for ws in spaces.iter().filter(|w| !w.is_private()) {
        match count.iter_mut().find(|(w, _)| *w == ws) {
            Some((_, n)) => *n += 1,
            None => count.push((ws, 1)),
        }
    }
    let Some(top) = count.iter().map(|(_, n)| *n).max() else {
        return Derived { workspace: WorkspaceId::Private, why: "no member is in a shared workspace".into() };
    };
    let (ws, n) = count.into_iter().find(|(_, n)| *n == top).expect("a maximum is one of the counts");
    let why = if n == spaces.len() {
        format!("all {n} members are in {ws}")
    } else {
        format!("{n} of {} members are in {ws}, the workspace most are in", spaces.len())
    };
    Derived { workspace: ws.clone(), why }
}

/// The workspace a record derived from list `w` is filed in: [`majority`] of
/// its members' (live or archived; a member that is gone counts for nothing).
pub fn of_members(store: &Store, w: &crate::model::Worklist) -> Derived {
    let archive = std::cell::OnceCell::new();
    let spaces: Vec<WorkspaceId> = w
        .groups()
        .iter()
        .flat_map(|g| g.members.iter())
        .filter_map(|m| {
            store
                .task(m)
                .or_else(|| archive.get_or_init(|| store.archived_tasks()).iter().rev().find(|t| &t.id == m).cloned())
        })
        .map(|t| t.workspace)
        .collect();
    majority(&spaces)
}

/// [`of_members`], unless the person said `--workspace <flag>`: that is read
/// as [`resolve`] reads it, but only to say `private` (or name a workspace) —
/// the membership checks belong to a record filed by hand, not to a derivation
/// that follows what its members already are.
pub fn derived(store: &Store, w: &crate::model::Worklist, flag: Option<&str>) -> Result<Derived, String> {
    match flag.map(str::trim).filter(|f| !f.is_empty()) {
        None => Ok(of_members(store, w)),
        Some(f) => {
            let ws: WorkspaceId = f.parse().map_err(|_| format!("--workspace `{f}` is not a workspace: it is `private` or `shared:<name>`"))?;
            Ok(Derived { why: format!("--workspace {ws} said so"), workspace: ws })
        }
    }
}

/// What `wsp doctor` says of an open private row that came from shared work:
/// one line per row, naming the origin and the `wsp publish` that moves it.
/// The origins are the row's parent, the row it was found from, and (for a
/// retro row) the list it is the retro of.
pub fn private_but_derived(store: &Store, tasks: &[crate::model::Task]) -> Vec<String> {
    let shared_of = |id: &str| -> Option<WorkspaceId> {
        tasks.iter().find(|t| t.id == id).map(|t| t.workspace.clone()).filter(|w| !w.is_private())
    };
    let lists = store.worklists();
    let mut out = Vec::new();
    for t in tasks.iter().filter(|t| t.workspace.is_private() && t.status() != crate::model::Status::Done) {
        let mut origin: Option<(String, WorkspaceId)> = None;
        for (what, id) in [("parent", t.parent.as_deref()), ("found from", t.found_by.as_deref())] {
            if let Some((id, ws)) = id.and_then(|id| shared_of(id).map(|ws| (id, ws))) {
                origin = Some((format!("{what} {id}"), ws));
                break;
            }
        }
        if origin.is_none() {
            if let Some(l) = lists.iter().find(|l| l.retro.as_ref().is_some_and(|(_, r)| r == &t.id)) {
                let d = of_members(store, l);
                if !d.workspace.is_private() {
                    origin = Some((format!("the retro of {} ({})", l.id, d.why), d.workspace));
                }
            }
        }
        if let Some((from, ws)) = origin {
            out.push(format!("{} is private but comes from shared work ({from}) — `wsp publish {} --to {ws}`", t.id, t.id));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out() -> Result<(), String> {
        Err("not logged in".into())
    }

    fn member(_: &WorkspaceId) -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn a_workspace_the_user_is_not_a_member_of_is_refused_after_the_login() {
        let not = |ws: &WorkspaceId| Err(format!("ann is not a member of {ws}"));
        let why = resolve(Some("shared:core"), None, || Ok(()), not).unwrap_err();
        assert!(why.starts_with("cannot file into shared:core: ann is not a member of shared:core"), "{why}");
        assert!(why.contains("leave --workspace off") && !why.contains("wsp login"), "{why}");
        // The login is asked first, and private asks neither.
        let why = resolve(Some("shared:core"), None, out, not).unwrap_err();
        assert!(why.contains("wsp login"), "{why}");
        assert_eq!(resolve(Some("private"), None, out, not), Ok(WorkspaceId::Private));
    }

    #[test]
    fn nothing_said_is_private_and_asks_no_login() {
        assert_eq!(resolve(None, None, out, member), Ok(WorkspaceId::Private));
        assert_eq!(resolve(None, Some("  "), out, member), Ok(WorkspaceId::Private));
        assert_eq!(resolve(Some("private"), None, out, member), Ok(WorkspaceId::Private));
    }

    #[test]
    fn shared_while_logged_out_is_refused_naming_login() {
        let why = resolve(Some("shared:core"), None, out, member).unwrap_err();
        assert!(why.contains("wsp login") && why.contains("shared:core"), "{why}");
        let why = resolve(None, Some("shared:core"), out, member).unwrap_err();
        assert!(why.contains("wsp login") && why.contains(ENV), "{why}");
    }

    #[test]
    fn shared_while_logged_in_is_shared_and_the_flag_beats_the_environment() {
        let ws = resolve(Some("shared:core"), Some("shared:other"), || Ok(()), member).unwrap();
        assert_eq!(ws.to_string(), "shared:core");
        let ws = resolve(None, Some("shared:other"), || Ok(()), member).unwrap();
        assert_eq!(ws.to_string(), "shared:other");
        assert_eq!(resolve(Some("private"), Some("shared:other"), out, member), Ok(WorkspaceId::Private));
    }

    #[test]
    fn a_word_that_is_no_workspace_is_refused() {
        assert!(resolve(Some("core"), None, || Ok(()), member).is_err());
        assert!(resolve(Some("true"), None, || Ok(()), member).is_err());
    }

    #[test]
    fn a_child_takes_its_parents_workspace_whatever_the_flag_says() {
        let (_env, store) = crate::testkit::isolated_store("record-workspace-child");
        let shared: WorkspaceId = "shared:core".parse().unwrap();
        assert_eq!(of_new(&store, Some("private"), Some(&shared)), Ok(shared.clone()));
        assert_eq!(of_new(&store, Some("shared:core"), Some(&WorkspaceId::Private)), Ok(WorkspaceId::Private));
    }

    /// With no add-on on the thread a shared workspace is refused, naming the
    /// login, and nothing said is private still.
    #[test]
    fn with_no_addon_shared_is_refused_and_private_is_private() {
        let (_env, store) = crate::testkit::isolated_store("record-workspace-standalone");
        let _standalone = crate::addon::scoped(std::sync::Arc::new(crate::addon::Standalone));
        let why = of_new(&store, Some("shared:core"), None).unwrap_err();
        assert!(why.contains("wsp login") && why.contains("shared:core"), "{why}");
        assert_eq!(of_new(&store, Some("private"), None), Ok(WorkspaceId::Private));
    }

    fn ws(s: &str) -> WorkspaceId {
        s.parse().unwrap()
    }

    #[test]
    fn the_majority_counts_shared_workspaces_and_is_private_only_with_no_shared_member() {
        assert_eq!(majority(&[ws("private"), ws("private")]).workspace, WorkspaceId::Private);
        assert_eq!(majority(&[]).workspace, WorkspaceId::Private);
        let d = majority(&[ws("shared:a"), ws("shared:a")]);
        assert_eq!((d.workspace.to_string().as_str(), d.why.as_str()), ("shared:a", "all 2 members are in shared:a"));
        // One shared among privates is still shared work; a tie goes to the first met.
        assert_eq!(majority(&[ws("private"), ws("private"), ws("shared:b")]).workspace, ws("shared:b"));
        assert_eq!(majority(&[ws("shared:a"), ws("shared:b")]).workspace, ws("shared:a"));
        assert_eq!(majority(&[ws("shared:a"), ws("shared:b"), ws("shared:b")]).workspace, ws("shared:b"));
    }

    #[test]
    fn a_sub_task_and_a_follow_up_still_take_their_origins_workspace() {
        let (_env, store) = crate::testkit::isolated_store("record-workspace-derived");
        let core = ws("shared:core");
        assert_eq!(of_new(&store, None, Some(&core)), Ok(core));
    }

    #[test]
    fn doctor_names_a_private_row_whose_origin_is_shared_with_the_publish_line() {
        let (_env, store) = crate::testkit::isolated_store("record-workspace-doctor");
        let mut origin = crate::model::Task::new("origin", "o-1");
        origin.workspace = ws("shared:core");
        // (A private sub-task of a shared row cannot be saved: the store refuses it.)
        let child = crate::model::Task::new("child", "o-2");
        let mut found = crate::model::Task::new("found", "o-3");
        found.found_by = Some("o-1".into());
        let retro = crate::model::Task::new("Timing retro of l", "o-4");
        let alone = crate::model::Task::new("alone", "o-5");
        for t in [&origin, &found, &retro, &alone] {
            store.save_task(t).unwrap();
        }
        let mut l = crate::model::Worklist::new("l", "L");
        l.body = "## Groups\n\n- 1  o-1\n".into();
        l.retro = Some(("now".into(), "o-4".into()));
        store.save_worklist(&l).unwrap();
        let lines = private_but_derived(&store, &store.tasks());
        assert_eq!(lines.len(), 2, "{lines:?}");
        let _ = child;
        assert!(lines.iter().any(|l| l.starts_with("o-3 ") && l.contains("found from o-1") && l.contains("wsp publish o-3 --to shared:core")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("o-4 ") && l.contains("the retro of l")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.starts_with("o-5 ")), "{lines:?}");
    }
}
