//! `wsp whoami` — who this process writes as (wsp-165).
//!
//! Outside a pane a caller is a person, and with an engineer's token a person
//! with a name: the hub the token is for answers `whoami` with the principal
//! the token names (`person:jesper`), and every record this process makes
//! then says which engineer made it. Without such a token the caller is the
//! literal `person`, as before, and nothing is dialled: [`engineer`] reads the
//! credential first, and a spoke with no login never opens a connection.
//!
//! The reading is made once per process and kept ([`engineer`]); a hub that
//! does not answer reads as no engineer, so a write is never held up by it.
//!
//! In the agent seat a process speaks as its person's agent, `agent:<user>`
//! ([`speaks_as`], wsp-874): the pane the agent seat's record names
//! ([`wsp_store::agent_seat`]), while that pane is alive, on a wsp logged in as
//! `<user>`. The login is what binds the agent to its person: the hub stamps
//! `agent:<user>` only for a send over that user's own login (decision d8).

use std::sync::OnceLock;

use wsp_store::agent_seat::AgentSeat;
use wsp_store_contract::{Principal, UserName};

use crate::base::args::Args;
use crate::store::Store;

/// The engineer this process is logged in as, if its credential is an
/// engineer token the hub knows: resolved once, through `whoami`.
pub fn engineer() -> Option<String> {
    static ENGINEER: OnceLock<Option<String>> = OnceLock::new();
    ENGINEER
        .get_or_init(|| match resolve() {
            crate::addon::WhoAmI::Known(by, _) => engineer_of(&by),
            _ => None,
        })
        .clone()
}

/// The name a principal gives a person: an engineer's, and nobody else's.
pub fn engineer_of(by: &Principal) -> Option<String> {
    match by {
        Principal::Person(name) if !name.is_empty() => Some(name.clone()),
        _ => None,
    }
}

/// The token a record's `by` names for a person at a shell: `person:<engineer>`, else `person`.
pub fn person() -> String {
    person_named(engineer().as_deref())
}

pub fn person_named(engineer: Option<&str>) -> String {
    match engineer {
        Some(name) => format!("person:{name}"),
        None => "person".into(),
    }
}

/// `line` as a person at a shell signs it into a log: `· <engineer>` at its end when one is logged in.
pub fn sign(line: String) -> String {
    match (crate::place::seat_from_env().is_none(), engineer()) {
        (true, Some(name)) => format!("{line} · {name}"),
        _ => line,
    }
}

/// Who the shared-work add-on says this process is, or why it cannot say.
fn resolve() -> crate::addon::WhoAmI {
    crate::addon::get().whoami()
}

/// What `wsp whoami` prints: `person:jesper (core: engineer)`.
pub fn describe(by: &Principal, server: &str) -> String {
    let kind = match by {
        Principal::Person(_) => "engineer",
        Principal::Seat(_) => "seat",
        Principal::Manager(_) => "manager",
        Principal::Executor(_) => "executor",
        Principal::Wsp(_) => "instance",
        Principal::Agent(_) => "agent",
    };
    format!("{} ({server}: {kind})", wsp_api::principal::text(by))
}

/// What `wsp whoami` prints, and its exit code: 0 for a principal the hub
/// named or no login at all; 1 for a login the hub refused or did not
/// answer, which says so rather than reading as no login.
pub fn whoami_said(said: &crate::addon::WhoAmI, json: bool) -> (String, i32) {
    use crate::addon::WhoAmI;
    if json {
        let v = match said {
            WhoAmI::Known(by, server) => serde_json::json!({ "by": wsp_api::principal::text(by), "server": server }),
            WhoAmI::NotLoggedIn => serde_json::json!({ "by": "person", "server": null }),
            WhoAmI::Refused(why) => serde_json::json!({ "by": "person", "server": null, "refused": why }),
            WhoAmI::Unanswered(why) => serde_json::json!({ "by": "person", "server": null, "unanswered": why }),
        };
        let code = if matches!(said, WhoAmI::Known(..) | WhoAmI::NotLoggedIn) { 0 } else { 1 };
        return (v.to_string(), code);
    }
    match said {
        WhoAmI::Known(by, server) => (describe(by, server), 0),
        WhoAmI::NotLoggedIn => ("person (not logged in to a hub)".into(), 0),
        WhoAmI::Refused(why) => (format!("person: {why}"), 1),
        WhoAmI::Unanswered(why) => (format!("person: logged in, but the hub did not answer: {why}"), 1),
    }
}

/// Who `pane` speaks as on a wsp logged in as `user`, whose agent seat is
/// `record`: `agent:<user>` for the recorded pane while `alive` says it is,
/// and nothing for anything else.
///
/// Pure: the caller reads the record, the pane it is in (`None` outside a
/// seat), the login and the backend. Nothing a pane says about itself beyond
/// which pane it is reaches this: an env variable, a seat kind or an argument
/// claiming to be the agent has nowhere to go, so a pane that is not the
/// recorded one is never the agent. A person's command outside a seat has no
/// pane and is never the agent; with no login there is nobody to be the agent
/// of. wsp-876 reads this for the sending pane when it fills `Outgoing`.
pub fn speaks_as(record: Option<&AgentSeat>, pane: Option<&str>, user: Option<&str>, alive: impl Fn(&str) -> bool) -> Option<Principal> {
    let record = record.filter(|r| !r.pane.is_empty())?;
    let pane = pane.filter(|p| !p.is_empty())?;
    let user = user.filter(|u| !u.is_empty())?;
    (pane == record.pane && alive(pane)).then(|| Principal::Agent(UserName(user.to_string())))
}

/// Whether the backend has an agent running in `pane`. A pane it cannot read,
/// or one whose agent has gone, is not alive: an identity fails closed.
pub(crate) fn pane_alive(pane: &str) -> bool {
    use crate::place::State;
    matches!(
        crate::cycle::seats().state(pane),
        Some(State::Starting | State::Idle | State::Working | State::Blocked)
    )
}

/// The agent this process speaks as, given what the hub said: the login's
/// person, the agent seat's record and the pane this process is in.
fn agent_here(store: &Store, said: &crate::addon::WhoAmI) -> Option<Principal> {
    let crate::addon::WhoAmI::Known(by, _) = said else { return None };
    let user = engineer_of(by)?;
    let pane = crate::place::seat_from_env()?;
    let record = wsp_store::agent_seat::read(store)?;
    speaks_as(Some(&record), Some(pane.as_str()), Some(&user), pane_alive)
}

/// [`whoami_said`], answered as `agent` where this process [`speaks_as`] its
/// person's agent: the hub's answer with the agent in place of the person.
pub fn whoami_as(said: &crate::addon::WhoAmI, agent: Option<&Principal>, json: bool) -> (String, i32) {
    use crate::addon::WhoAmI;
    match (said, agent) {
        (WhoAmI::Known(_, server), Some(agent)) => whoami_said(&WhoAmI::Known(agent.clone(), server.clone()), json),
        _ => whoami_said(said, json),
    }
}

/// `wsp whoami`: the principal the hub holds this process as, `person` when it
/// is not logged in, and why not when a login is there and was not answered.
/// In the agent seat it is `agent:<user>` ([`speaks_as`]).
pub fn whoami(store: &Store, args: &Args) -> i32 {
    let said = resolve();
    let agent = agent_here(store, &said);
    let (text, code) = whoami_as(&said, agent.as_ref(), args.json());
    match code {
        0 => println!("{text}"),
        _ => eprintln!("wsp: whoami: {text}"),
    }
    code
}

pub const VERBS: &[crate::verbs::Verb] = &[crate::verbs::Verb {
    names: &["whoami"],
    run: whoami,
    help: &[crate::verbs::Help {
        section: crate::verbs::Section::Tasks,
        order: 366,
        text: r##"  wsp whoami                        who the hub says you are (person:<engineer>)"##,
    }],
}];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_the_hub_names_is_an_engineer_and_no_other_principal_is() {
        assert_eq!(engineer_of(&Principal::Person("jesper".into())).as_deref(), Some("jesper"));
        assert_eq!(engineer_of(&Principal::Person(String::new())), None);
        assert_eq!(engineer_of(&Principal::Wsp("hub".into())), None);
    }

    #[test]
    fn the_token_is_person_alone_without_an_engineer_and_person_colon_name_with_one() {
        assert_eq!(person_named(None), "person");
        assert_eq!(person_named(Some("jesper")), "person:jesper");
        assert_eq!(engineer(), None, "a test never dials");
        assert_eq!(person(), "person");
    }

    /// A login the hub refused, or did not answer, is not "not logged in":
    /// it says so and exits 1.
    #[test]
    fn whoami_says_a_refused_or_unanswered_login_and_exits_one() {
        use crate::addon::WhoAmI;
        assert_eq!(whoami_said(&WhoAmI::NotLoggedIn, false), ("person (not logged in to a hub)".to_string(), 0));
        let (text, code) = whoami_said(&WhoAmI::Refused("the hub refused this login: revoked — `wsp login` again".into()), false);
        assert_eq!(code, 1);
        assert!(text.contains("refused this login") && text.contains("wsp login") && !text.contains("not logged in"), "{text}");
        let (text, code) = whoami_said(&WhoAmI::Unanswered("nothing answered".into()), true);
        assert_eq!(code, 1);
        assert!(text.contains("\"unanswered\""), "{text}");
        let (text, code) = whoami_said(&WhoAmI::Known(Principal::Person("ann".into()), "hub".into()), false);
        assert_eq!((text.as_str(), code), ("person:ann (hub: engineer)", 0));
    }

    fn recorded(pane: &str) -> AgentSeat {
        AgentSeat { pane: pane.into(), since: "2026-11-28T10:00:00Z".into(), profile: None }
    }

    fn agent(user: &str) -> Option<Principal> {
        Some(Principal::Agent(UserName(user.into())))
    }

    #[test]
    fn the_recorded_live_pane_speaks_as_its_persons_agent() {
        let rec = recorded("cpd-7");
        assert_eq!(speaks_as(Some(&rec), Some("cpd-7"), Some("jesper"), |_| true), agent("jesper"));
    }

    #[test]
    fn another_pane_is_not_the_agent() {
        let rec = recorded("cpd-7");
        assert_eq!(speaks_as(Some(&rec), Some("cpd-8"), Some("jesper"), |_| true), None);
        assert_eq!(speaks_as(None, Some("cpd-7"), Some("jesper"), |_| true), None, "no agent seat recorded");
    }

    /// A claim is not believed. [`speaks_as`] takes no env, kind or argument,
    /// so whatever a pane's environment or seat kind says, all that reaches it
    /// is which pane it is; a pane id that spells the claim is still not the
    /// recorded one, and the backend saying it is alive does not help it.
    #[test]
    fn a_pane_that_claims_to_be_the_agent_is_not_believed() {
        let rec = recorded("cpd-7");
        for claimed in ["cpd-8", "agent", "agent:jesper", "jesper", "primary:jesper"] {
            assert_eq!(speaks_as(Some(&rec), Some(claimed), Some("jesper"), |_| true), None, "{claimed}");
        }
    }

    #[test]
    fn a_recorded_pane_that_has_ended_is_not_the_agent() {
        let rec = recorded("cpd-7");
        assert_eq!(speaks_as(Some(&rec), Some("cpd-7"), Some("jesper"), |p| p != "cpd-7"), None);
    }

    #[test]
    fn a_person_outside_a_seat_is_never_the_agent() {
        let rec = recorded("cpd-7");
        assert_eq!(speaks_as(Some(&rec), None, Some("jesper"), |_| true), None);
        assert_eq!(speaks_as(Some(&rec), Some(""), Some("jesper"), |_| true), None);
    }

    #[test]
    fn a_wsp_with_no_login_has_no_agent() {
        let rec = recorded("cpd-7");
        assert_eq!(speaks_as(Some(&rec), Some("cpd-7"), None, |_| true), None);
        assert_eq!(speaks_as(Some(&rec), Some("cpd-7"), Some(""), |_| true), None);
    }

    /// `wsp whoami` from the recorded pane prints `agent:<user>`; everywhere
    /// else it answers as the hub said.
    #[test]
    fn whoami_in_the_agent_seat_prints_the_agent() {
        use crate::addon::WhoAmI;
        let said = WhoAmI::Known(Principal::Person("jesper".into()), "hub".into());
        let rec = recorded("cpd-7");
        let here = speaks_as(Some(&rec), Some("cpd-7"), engineer_of(&Principal::Person("jesper".into())).as_deref(), |_| true);
        assert_eq!(whoami_as(&said, here.as_ref(), false), ("agent:jesper (hub: agent)".to_string(), 0));
        let (text, code) = whoami_as(&said, here.as_ref(), true);
        assert_eq!(code, 0);
        assert!(text.contains("\"agent:jesper\""), "{text}");
        let elsewhere = speaks_as(Some(&rec), Some("cpd-8"), Some("jesper"), |_| true);
        assert_eq!(whoami_as(&said, elsewhere.as_ref(), false), ("person:jesper (hub: engineer)".to_string(), 0));
        assert_eq!(whoami_as(&WhoAmI::NotLoggedIn, agent("jesper").as_ref(), false).0, "person (not logged in to a hub)");
    }

    #[test]
    fn whoami_reads_as_the_principal_and_what_it_is() {
        assert_eq!(describe(&Principal::Person("jesper".into()), "core"), "person:jesper (core: engineer)");
    }
}
