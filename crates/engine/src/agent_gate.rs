//! The agent seat's door (wsp-649; docs/personal-agents.md, Q1): every wsp verb
//! the agent seat runs on its person's own wsp passes here once, before the
//! verb, and is checked against the person's mandate by wsp-647's rule
//! (`wsp_machines::mandate`'s [`may_do`](rule::may_do) and
//! [`may_read`](rule::may_read)).
//!
//! **Who is checked.** Only a call that speaks as the agent seat,
//! `agent:<user>` as [`speaks_as`](crate::cmd_whoami::speaks_as) names it: the
//! recorded agent seat's pane, alive, on a wsp logged in as `<user>`
//! ([`agent_here`]). A person at their shell has no pane and is answered before
//! anything is read; a governor or a member seat is not the recorded pane. For
//! them [`door`] says nothing and the verb runs as it always did.
//!
//! **The table**, [`LINES`], keyed by a verb's first name in the registry:
//!
//! | verb | line |
//! |---|---|
//! | `show`, `ls`, `find`, `pending`, `who`, `whoami` | a read: allowed, and each record it shows passes `may_read`. `show <id>` of a refused row is refused; `ls` and `find` leave such a row out, and `show` a linked row's title ([`listable`]); `pending` leaves out a message `may_read` refuses ([`ask_listable`]) |
//! | `ask` | `ask <id>` of a hub message is a read of it; `ask withdraw <id>` is `ask.withdraw` (its sender read from the person's message records), `ask queue <id>` is `ask.queue`, `ask shown <id>` is `ask.shown`, `ask correct <id>` is `ask.raise` of the first one's kind, `ask --cancel <id>` is `ask.withdraw`; anything else raises, `ask.raise` |
//! | `tell` | `ask.raise` (a tell) |
//! | `reply`, `answer` | `ask.answer` |
//! | `spawn` | `seat.spawn` |
//! | `claim` | `row.claim` |
//! | `review`, `submit` | `row.review` |
//! | `land`, `verified` | `row.land` |
//! | `add` | `row.add` |
//! | `edit` | `row.edit` |
//! | `worklist` | `list.go` (every form: the agent does not drive a list) |
//! | `brief --session` | a read: the seat hook's brief at start (claude-code/wsp-session.sh). wsp-666 dials it as `agent:<user>` and the server leaves the private scope out there, so the door lets it through. Plain `brief` has no line |
//! | `report <HookEvent>` | the seat's harness reporting what the seat is doing (claude-code/wsp-session.sh), not the agent's act: let through. `report <message> "why"`, the hub safeguard, has no line |
//! | any other | **no line: refused**, the read-only verbs (`peek`, `timeline`, `wip`, ...) as much as the actions. A verb added later is refused for the agent until the row that builds it adds its line here (pa3's `wsp file` and `wsp notes`, pa4's `wsp vote`) |
//!
//! A verb that writes is asked of `may_do` with the contract command it maps
//! to; a refusal is `outside_mandate { why }` ([`OutsideMandate`]), printed as
//! `wsp: outside the mandate: <why>` with exit 1, and the verb never runs. A
//! second line ([`refusal`], wsp-652) repeats what the agent's order says to
//! do with one: `wsp ask queue` the question for its person and tell the
//! asker the why ([`refused_answer`]), so a refusal is never silence.
//!
//! **Every refusal is recorded** on the person's wsp, `mandate.refused { verb,
//! why }` by `agent:<user>` at its time (`agent_mandate::refused`), so the
//! person can read what their agent tried (`wsp agent said`, wsp-651). A row a
//! list leaves out is not a refusal and is not recorded.
//!
//! **Read at check time.** The mandate and the share marks are read from the
//! person's wsp on every call ([`check`]), so a change holds from the next
//! call without restarting the seat.

use std::cell::RefCell;
use std::collections::BTreeSet;

use wsp_machines::mandate::{self as rule, OutsideMandate, Record};
use wsp_store_contract::{
    AgentMandate, AskId, AskKind, Command, Fence, LeaseName, ListId, Principal, ProjectId, RowId, SeatId, SharedName,
    Subject, Token, UserName, Verdict, WorkspaceId,
};

use crate::base::args::Args;
use crate::model::Task;
use crate::store::Store;

/// What a call of a verb is, as the door reads it ([`LINES`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// A read the agent may run; `Some` is the one record it names directly,
    /// which must pass `may_read`. The records a list shows pass it one by one.
    Read(Option<Record>),
    /// A call that writes this command, asked of `may_do`.
    Writes(Command),
    /// The seat's harness reporting, not the agent's act.
    Harness,
    /// A form of the verb the door has no line for: refused.
    NoLine,
}

/// How the door reads a call of one verb.
pub type Map = fn(&Store, &Args) -> Act;

/// The door's table: each verb with a line, by its first name in the
/// registry. A verb not here is refused ([`check`]).
pub const LINES: &[(&str, Map)] = &[
    ("show", show),
    ("ls", read),
    ("find", read),
    ("pending", read),
    ("who", read),
    ("whoami", read),
    ("ask", ask),
    ("tell", tell),
    ("reply", answer),
    ("answer", answer),
    ("spawn", spawn),
    ("claim", claim),
    ("review", review),
    ("submit", review),
    ("land", land),
    ("verified", land),
    ("add", add),
    ("edit", edit),
    ("worklist", worklist),
    ("report", report),
    ("brief", brief),
];

/// `verb`'s line in [`LINES`], if it has one.
pub fn line(verb: &str) -> Option<Map> {
    LINES.iter().find(|(v, _)| *v == verb).map(|(_, m)| *m)
}

/// The agent this process speaks as, if it is the agent seat: `None` at once
/// outside a pane, so a person's shell reads nothing here.
pub fn agent_here(store: &Store) -> Option<UserName> {
    let pane = crate::place::seat_from_env()?;
    let record = wsp_store::agent_seat::read(store)?;
    let login = crate::address::logged_in_user();
    match crate::cmd_whoami::speaks_as(Some(&record), Some(pane.as_str()), login.as_deref().map(str::trim), crate::cmd_whoami::pane_alive) {
        Some(Principal::Agent(u)) => Some(u),
        _ => None,
    }
}

/// The door, called once by the root before it dispatches `verb` (the
/// registry's first name for the word typed): `None` lets the verb run;
/// `Some(1)` is a refusal, said on stderr and recorded. Only the agent seat is
/// checked ([`agent_here`]).
pub fn door(store: &Store, args: &Args, verb: &str) -> Option<i32> {
    let agent = agent_here(store)?;
    match gate(store, args, verb, &agent) {
        Ok(()) => None,
        Err(o) => {
            eprintln!("{}", refusal(&agent, &o));
            Some(1)
        }
    }
}

/// What the door prints on a refusal (wsp-652): the rule's why, then the two
/// things the agent's order tells it to do with one, so a refusal never ends
/// in silence: queue the question for its person, and tell the asker why.
pub fn refusal(agent: &UserName, o: &OutsideMandate) -> String {
    let person = person_name(agent);
    format!(
        "wsp: {o}\n\
         wsp: a refusal is never silence — if a message asked for this, do both: \
         `wsp ask queue <id> --why \"{why}\"` hands it to {person}, then \
         `wsp tell agent:<asker> --re <id> \"{answer}\"` tells the asker why \
         (<asker> is the user in the message's sender line)",
        why = o.why,
        answer = refused_answer(agent, &o.why),
    )
}

/// The agent's answer to an asker it was refused for (wsp-652): wsp's why and
/// that its person is asked. It names no sender: the hub labels the message
/// as the agent's from its stamp, so it never reads as the person's own.
pub fn refused_answer(agent: &UserName, why: &str) -> String {
    format!("That is outside my mandate: {why}. I have asked {}.", person_name(agent))
}

/// The person's name as a message reads it (`ed` is `Ed`), from the
/// principal's text as the sender line has it.
pub fn person_name(agent: &UserName) -> String {
    let line = crate::sender::line(&Principal::Person(agent.0.clone()));
    line.split(" (").next().unwrap_or(&line).to_string()
}

/// [`check`], with a refusal recorded as `mandate.refused` on the person's wsp.
pub fn gate(store: &Store, args: &Args, verb: &str, agent: &UserName) -> Result<(), OutsideMandate> {
    let r = check(store, args, verb, agent);
    if let Err(o) = &r {
        if let Err(e) = crate::agent_mandate::refused(store, agent, &called(args, verb), &o.why) {
            eprintln!("wsp: the refusal was not recorded: {e}");
        }
    }
    r
}

/// Whether `agent:<agent>` may run `verb` as `args` gives it, under the mandate
/// the person's wsp holds now. A read that is allowed sets the lens a list
/// reads ([`listable`]) for the rest of this call.
pub fn check(store: &Store, args: &Args, verb: &str, agent: &UserName) -> Result<(), OutsideMandate> {
    let mandate = crate::agent_mandate::mandate(store, agent);
    match line(verb).map(|m| m(store, args)).unwrap_or(Act::NoLine) {
        Act::Harness => Ok(()),
        Act::NoLine => Err(OutsideMandate { why: no_line(&called(args, verb)) }),
        Act::Writes(cmd) => rule::may_do(agent, &mandate, |id| sender_of(store, agent, id), &cmd),
        Act::Read(record) => {
            if let Some(r) = &record {
                rule::may_read(agent, &mandate, r)?;
            }
            Lens::install(Lens::read(store, agent, mandate));
            Ok(())
        }
    }
}

/// The why of a verb with no line in the door.
fn no_line(called: &str) -> String {
    format!(
        "`wsp {called}` has no line in the agent seat's door: an agent may read with show, ls, find, pending, who, \
         whoami and ask <id>, and raise, answer, queue and withdraw its messages; the rest stays its person's"
    )
}

/// The verb as the record names it: `ask withdraw` where the first word is a
/// sub-verb the door reads, else the verb alone.
fn called(args: &Args, verb: &str) -> String {
    let first = args.rest.first().map(|s| s.trim()).unwrap_or_default();
    let sub = match verb {
        "ask" => ["withdraw", "queue", "shown", "correct"].contains(&first),
        "worklist" | "agent" | "hub" | "share" | "piece" | "knowledge" | "leg" | "mandate" => {
            !first.is_empty() && first.len() <= 24 && first.chars().all(|c| c.is_ascii_lowercase() || c == '-')
        }
        _ => false,
    };
    if sub {
        format!("{verb} {first}")
    } else {
        verb.to_string()
    }
}

/// Who sent message `id`, from the person's message records: a message this
/// wsp sent is the hub's stamp on it, else the agent's where the agent seat
/// sent it and the person's otherwise; one it received is the hub's stamp.
fn sender_of(store: &Store, agent: &UserName, id: &AskId) -> Option<Principal> {
    use crate::cmd_message::{hub_record, HubBox, HubFacts};
    let (b, _, rec) = hub_record(store, &id.0)?;
    let stamped = HubFacts::of(&rec).by;
    match b {
        HubBox::Sent => stamped.or_else(|| {
            Some(match rec.get("as_agent").and_then(|v| v.as_bool()).unwrap_or(false) {
                true => Principal::Agent(agent.clone()),
                false => Principal::Person(agent.0.clone()),
            })
        }),
        HubBox::Received => stamped,
    }
}

// ── The lines ──────────────────────────────────────────────────────────────

/// Positional `n`, trimmed, or empty.
fn nth(args: &Args, n: usize) -> String {
    args.rest.get(n).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// A flag's value, without marking it read (the verb's own reading of its
/// flags is what `misheard` counts).
fn flag(args: &Args, name: &str) -> Option<String> {
    args.flags.get(name).and_then(|v| v.first().cloned())
}

/// No lease is read here: the rule refuses by verb, before any fence matters.
fn unfenced(row: &str) -> Fence {
    Fence { lease: LeaseName(format!("row:{row}")), token: Token(0) }
}

fn row_of(args: &Args) -> RowId {
    RowId(nth(args, 0))
}

fn read(_: &Store, _: &Args) -> Act {
    Act::Read(None)
}

/// `show <needle>`: a direct read of the row the needle names by id,
/// resolved as `show` resolves it: the needle is that row's id or an id it was
/// renamed from ([`names_by_id`]), live or archived. A piece id (`<row>-<n>`)
/// is a direct read of its row when the row half names the row so. Those
/// `may_read` refuses are refused with the why.
///
/// Any other needle is a search, as `find` is: a title match, and a suffix
/// (`show 5`), pass as a read of nothing, and `show` names only the rows the
/// lens lets through ([`lensed_found`]), so a search that finds only private
/// rows is "no such task", with no title, no id and no refusal. A suffix
/// reveals only an id, but it is judged as a search all the same: the agent
/// learns no private row's id it did not already write out whole.
///
/// A piece's row half is judged the same way: `utf-8-1` (a title word) or
/// `web-7-1` (a suffix of `acme-web-7`), whose row half finds a private row
/// only by title or suffix, passes as a read of nothing, and `pieces::addressed` resolves that half through the same lens,
/// so it names no row and `show` says "no such task `utf-8-1`".
fn show(store: &Store, args: &Args) -> Act {
    let id = nth(args, 0);
    let marks = crate::agent_mandate::marked(store);
    let resolved = |needle: &str| match store.resolve_task(needle) {
        crate::store::Found::One(t) | crate::store::Found::Archived(t, _) if names_by_id(store, needle, &t) => {
            Some(record_of_task(&t, &|ws| member(store, ws), &marks))
        }
        _ => None,
    };
    // A piece's row when its row half names it by id; a title or suffix half
    // is a search, which `addressed` resolves through the lens.
    let piece = crate::store::split_piece_id(&id).and_then(|(row, _)| resolved(row));
    Act::Read(piece.or_else(|| resolved(&id)))
}

/// Whether `needle` names `t` by id: its id, or an id it was renamed from
/// (`Store::renamed_ids`). A title or suffix match is a search, not a name.
pub fn names_by_id(store: &Store, needle: &str, t: &Task) -> bool {
    t.id == needle || store.renamed_ids().get(needle).is_some_and(|now| *now == t.id)
}

fn ask(store: &Store, args: &Args) -> Act {
    let first = nth(args, 0);
    let second = || AskId(nth(args, 1));
    if args.flags.contains_key("cancel") {
        return Act::Writes(Command::AskWithdraw { ask: AskId(first) });
    }
    match first.as_str() {
        "withdraw" => Act::Writes(Command::AskWithdraw { ask: second() }),
        "queue" => Act::Writes(Command::AskQueue { ask: second() }),
        "shown" => Act::Writes(Command::AskShown { ask: second() }),
        // A correction is a new message of the first one's kind (wsp-651).
        "correct" => {
            let kind = crate::cmd_message::hub_record(store, &second().0).map(|(_, _, r)| crate::cmd_message::HubFacts::of(&r).kind);
            Act::Writes(Command::AskRaise { kind: kind.unwrap_or(AskKind::Tell), to: None, about: None, text: args.text(2), deliver: Default::default(), re: None })
        }
        _ => {
            if args.text(1).trim().is_empty() && !args.flags.contains_key("from") {
                if let Some((b, id, rec)) = crate::cmd_message::hub_record(store, &first) {
                    return Act::Read(Some(record_of_message(store, b, &id, &rec)));
                }
            }
            Act::Writes(raise(AskKind::Ask, args))
        }
    }
}

fn raise(kind: AskKind, args: &Args) -> Command {
    Command::AskRaise { kind, to: None, about: None, text: args.text(1), deliver: Default::default(), re: None }
}

fn tell(_: &Store, args: &Args) -> Act {
    Act::Writes(raise(AskKind::Tell, args))
}

fn answer(_: &Store, args: &Args) -> Act {
    Act::Writes(Command::AskAnswer { ask: AskId(nth(args, 0)), text: args.text(1) })
}

fn spawn(_: &Store, args: &Args) -> Act {
    let row = nth(args, 0);
    Act::Writes(Command::SeatSpawn {
        row: (!row.is_empty()).then_some(RowId(row)),
        attempt: 0,
        machine: None,
        kind: flag(args, "kind").unwrap_or_default(),
        model: flag(args, "model"),
    })
}

fn claim(_: &Store, args: &Args) -> Act {
    let row = row_of(args);
    let seat = SeatId(crate::place::seat_from_env().map(|s| s.to_string()).unwrap_or_default());
    Act::Writes(Command::RowClaim { fence: unfenced(&row.0), row, seat })
}

fn review(_: &Store, args: &Args) -> Act {
    let row = row_of(args);
    Act::Writes(Command::RowReview { fence: unfenced(&row.0), row, commit: String::new() })
}

fn land(_: &Store, args: &Args) -> Act {
    let row = row_of(args);
    Act::Writes(Command::RowLand { fence: unfenced(&row.0), row, verdict: Verdict::Holds { commit: String::new() } })
}

fn add(_: &Store, args: &Args) -> Act {
    Act::Writes(Command::RowAdd { project: ProjectId(flag(args, "project").unwrap_or_default()), title: args.text(0), fields: Default::default() })
}

fn edit(_: &Store, args: &Args) -> Act {
    Act::Writes(Command::RowEdit { row: row_of(args), title: None, fields: Default::default() })
}

fn worklist(_: &Store, args: &Args) -> Act {
    let list = args.rest.iter().skip(1).chain(args.rest.first()).next().cloned().unwrap_or_default();
    Act::Writes(Command::ListGo { list: ListId(list) })
}

/// `wsp report <HookEvent>` (one word, as Claude Code names its hooks:
/// `PreToolUse`, `Stop`) is the seat's harness; any other form is the hub
/// safeguard, `report <message> "why"`, which has no line.
fn report(_: &Store, args: &Args) -> Act {
    let hook = |w: &str| w.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && w.chars().all(|c| c.is_ascii_alphabetic());
    match args.rest.as_slice() {
        [w] if hook(w) => Act::Harness,
        _ => Act::NoLine,
    }
}

/// `brief --session`, the seat hook's brief at start, is a read; plain `brief`
/// has no line.
fn brief(_: &Store, args: &Args) -> Act {
    match args.flags.contains_key("session") {
        true => Act::Read(None),
        false => Act::NoLine,
    }
}

// ── Records ────────────────────────────────────────────────────────────────

/// Whether the person is a member of `shared:<ws>`, as far as the add-on knows.
fn member(store: &Store, ws: &SharedName) -> bool {
    crate::addon::get().may_file_into(store, &WorkspaceId::Shared(ws.clone())).is_ok()
}

/// A row as `may_read` takes it.
pub fn record_of_task(t: &Task, member: &dyn Fn(&SharedName) -> bool, marks: &BTreeSet<Subject>) -> Record {
    let subject = Subject::Row(RowId(t.id.clone()));
    match &t.workspace {
        WorkspaceId::Shared(ws) => Record::Shared { workspace: ws.clone(), member: member(ws), subject },
        WorkspaceId::Private => Record::Private { marked: marks.contains(&subject), subject },
    }
}

/// A hub message kept here as `may_read` takes it: who sent it, whom it is to.
fn record_of_message(store: &Store, b: crate::cmd_message::HubBox, id: &str, rec: &serde_json::Value) -> Record {
    let agent = UserName(crate::address::logged_in_user().unwrap_or_default().trim().to_string());
    message_record(store, &agent, b, id, rec)
}

/// [`record_of_message`] for `agent`, as the lens knows it.
fn message_record(store: &Store, agent: &UserName, b: crate::cmd_message::HubBox, id: &str, rec: &serde_json::Value) -> Record {
    let ask = AskId(id.to_string());
    let from = sender_of(store, agent, &ask).unwrap_or(Principal::Person(agent.0.clone()));
    let to = match b {
        crate::cmd_message::HubBox::Received => {
            rec.get("to").and_then(|v| v.as_str()).and_then(|s| wsp_api::principal::parse(s).ok())
        }
        crate::cmd_message::HubBox::Sent => None,
    };
    Record::Ask { id: ask, from, to, marked: crate::agent_mandate::is_marked(store, &Subject::Ask(AskId(id.to_string()))) }
}

// ── The lens a list reads ──────────────────────────────────────────────────

/// What a list may show the agent: the mandate and marks read for this call
/// and the shared workspaces its person is a member of.
#[derive(Clone, Debug)]
pub struct Lens {
    agent: UserName,
    mandate: AgentMandate,
    marks: BTreeSet<Subject>,
    members: BTreeSet<SharedName>,
}

thread_local! {
    static LENS: RefCell<Option<Lens>> = const { RefCell::new(None) };
}

impl Lens {
    /// The lens for `agent` on `store` under `mandate`, read now.
    pub fn read(store: &Store, agent: &UserName, mandate: AgentMandate) -> Lens {
        let shared: BTreeSet<SharedName> = store
            .task_heads()
            .into_iter()
            .filter_map(|h| match h.workspace {
                WorkspaceId::Shared(ws) => Some(ws),
                WorkspaceId::Private => None,
            })
            .collect();
        let members = shared.into_iter().filter(|ws| member(store, ws)).collect();
        Lens { agent: agent.clone(), mandate, marks: crate::agent_mandate::marked(store), members }
    }

    /// The shared workspaces held here whose records the agent may read: its
    /// person is a member (the agent's order lists them, wsp-652).
    pub fn members(&self) -> &BTreeSet<SharedName> {
        &self.members
    }

    /// Whether `t` passes `may_read` under this lens.
    pub fn may(&self, t: &Task) -> bool {
        let r = record_of_task(t, &|ws| self.members.contains(ws), &self.marks);
        rule::may_read(&self.agent, &self.mandate, &r).is_ok()
    }

    /// Make `lens` the one [`listable`] reads on this thread, for the rest of
    /// the call.
    pub fn install(lens: Lens) {
        LENS.with(|l| *l.borrow_mut() = Some(lens));
    }

    /// Take the lens away (a test that runs another call on its thread).
    pub fn clear() {
        LENS.with(|l| *l.borrow_mut() = None);
    }
}

/// Whether a list (`ls`, `find`) may show `t` in this call: always, unless the
/// door let an agent's read through, and then only a row `may_read` allows.
pub fn listable(t: &Task) -> bool {
    LENS.with(|l| l.borrow().as_ref().is_none_or(|lens| lens.may(t)))
}

/// Whether a list of messages (`pending`) may show message `id`, kept in box
/// `b` as `rec`, in this call: always, unless the door let an agent's read
/// through, and then only one `may_read` allows (its own, one to it, or one
/// the person marked shareable).
pub fn ask_listable(store: &Store, b: crate::cmd_message::HubBox, id: &str, rec: &serde_json::Value) -> bool {
    LENS.with(|l| {
        l.borrow().as_ref().is_none_or(|lens| {
            let r = message_record(store, &lens.agent, b, id, rec);
            let marked = lens.marks.contains(&Subject::Ask(AskId(id.to_string())));
            let r = match r {
                Record::Ask { id, from, to, .. } => Record::Ask { id, from, to, marked },
                other => other,
            };
            rule::may_read(&lens.agent, &lens.mandate, &r).is_ok()
        })
    })
}

/// What `needle` resolved to, as an agent's read may see it: a needle that
/// names several rows names only those [`listable`] lets through, so no
/// candidate's title reaches the agent that `may_read` refuses (one left is
/// that row; none, nothing). A search (no [`names_by_id`]) that finds one row
/// [`listable`] refuses found nothing, as `find` leaves it out: the door
/// refused the rows named by id before the verb ran. Any other answer, and any
/// call without the lens, is as it was.
pub fn lensed_found(store: &Store, needle: &str, found: crate::store::Found) -> crate::store::Found {
    use crate::store::Found;
    match found {
        Found::One(t) | Found::Archived(t, _) if lensed() && !listable(&t) && !names_by_id(store, needle, &t) => Found::Nothing,
        Found::Ambiguous(ts) if lensed() => {
            let mut kept: Vec<Task> = ts.into_iter().filter(listable).collect();
            match kept.len() {
                0 => Found::Nothing,
                1 => Found::One(Box::new(kept.remove(0))),
                _ => Found::Ambiguous(kept),
            }
        }
        other => other,
    }
}

/// Whether this call reads through an agent's lens: a list that would read
/// around [`listable`] (the daemon's `ls --json --all`) reads the files instead.
pub fn lensed() -> bool {
    LENS.with(|l| l.borrow().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::store;
    use wsp_store_contract::{EventKind, ShareTopic};

    fn ed() -> UserName {
        UserName("ed".into())
    }

    fn person() -> Principal {
        Principal::Person("ed".into())
    }

    fn args(argv: &[&str]) -> Args {
        Args::parse(argv.iter().map(|s| s.to_string()).collect())
    }

    fn row(s: &Store, id: &str, workspace: WorkspaceId) {
        let mut t = Task::new("a private plan", id);
        t.workspace = workspace;
        s.save_task(&t).unwrap();
    }

    fn refusals(s: &Store) -> Vec<wsp_store_contract::Event> {
        crate::agent_mandate::said(s).into_iter().filter(|e| e.kind == EventKind::MandateRefused).collect()
    }

    /// The agent's `wsp ls`, as its rows: the lens [`check`] set, read by `keep`.
    fn agent_ls(s: &Store) -> Vec<String> {
        let a = args(&["ls", "--all"]);
        check(s, &a, "ls", &ed()).unwrap();
        let shown = s.tasks().into_iter().filter(listable).map(|t| t.id).collect();
        Lens::clear();
        shown
    }

    fn full() -> AgentMandate {
        let mut m = AgentMandate::empty(ed());
        m.may_share.topics = BTreeSet::from([ShareTopic::Availability, ShareTopic::WorkingOn]);
        m.may_agree = BTreeSet::from([wsp_store_contract::ProposalKind("schedule".into())]);
        m
    }

    #[test]
    fn a_private_row_is_refused_with_why_read_once_marked_and_left_out_of_ls_once_cleared() {
        let s = store("gate-private");
        row(&s, "wsp-1", WorkspaceId::Private);
        row(&s, "wsp-2", WorkspaceId::Shared(SharedName("acme".into())));

        // Under the empty mandate: `wsp show wsp-1` is refused, with the why.
        let err = gate(&s, &args(&["show", "wsp-1"]), "show", &ed()).unwrap_err();
        assert_eq!(err.why, "row wsp-1 is private to ed and not marked shareable");
        assert_eq!(err.to_string(), "outside the mandate: row wsp-1 is private to ed and not marked shareable");
        Lens::clear();
        assert_eq!(agent_ls(&s), vec!["wsp-2".to_string()], "a list leaves the private row out");

        // The person marks it shareable: the next call reads it.
        let r = Subject::Row(RowId("wsp-1".into()));
        crate::agent_mandate::mark(&s, &ed(), &person(), r.clone(), true).unwrap();
        assert_eq!(gate(&s, &args(&["show", "wsp-1"]), "show", &ed()), Ok(()));
        Lens::clear();
        assert_eq!(agent_ls(&s), vec!["wsp-1".to_string(), "wsp-2".to_string()]);

        // The mark cleared: gone from `wsp ls` again, and refused to `show`.
        crate::agent_mandate::mark(&s, &ed(), &person(), r, false).unwrap();
        assert_eq!(agent_ls(&s), vec!["wsp-2".to_string()]);
        assert!(gate(&s, &args(&["show", "wsp-1"]), "show", &ed()).is_err());

        // Two refusals, two records: by the agent, of `show`, with the why.
        let log = refusals(&s);
        assert_eq!(log.len(), 2);
        for e in &log {
            assert_eq!(e.principal, Principal::Agent(ed()));
            assert_eq!(e.subject, Subject::User(ed()));
            assert_eq!(e.payload["verb"], "show");
            assert_eq!(e.payload["why"], "row wsp-1 is private to ed and not marked shareable");
            assert!(e.at.0 > 0);
        }
    }

    #[test]
    fn spawn_claim_land_start_and_worklist_are_refused_under_any_mandate() {
        let s = store("gate-refused");
        row(&s, "wsp-1", WorkspaceId::Private);
        let calls: &[(&str, &[&str], &str)] = &[
            ("spawn", &["spawn", "wsp-1"], "an agent may not start a seat"),
            ("claim", &["claim", "wsp-1"], "an agent may not claim a row"),
            ("land", &["land", "wsp-1"], "an agent may not land a row"),
            ("start", &["start", "wsp-1"], "`wsp start` has no line in the agent seat's door"),
            ("worklist", &["worklist", "go", "pa2"], "an agent may not drive a list"),
            ("worklist", &["worklist", "ls"], "an agent may not drive a list"),
        ];
        let mut n = 0;
        for mandate in [AgentMandate::empty(ed()), full()] {
            let rev = crate::agent_mandate::mandate(&s, &ed()).rev;
            crate::agent_mandate::set(&s, &ed(), &person(), mandate, rev).unwrap();
            for (verb, argv, why) in calls {
                let err = gate(&s, &args(argv), verb, &ed()).unwrap_err();
                assert!(err.why.starts_with(why), "{verb}: {}", err.why);
                n += 1;
                assert_eq!(refusals(&s).len(), n, "{verb}: one record per refusal");
            }
        }
        let log = refusals(&s);
        assert_eq!(log[3].payload["verb"], "start");
        assert_eq!(log[4].payload["verb"], "worklist go");
    }

    #[test]
    fn a_verb_with_no_line_is_refused_and_recorded() {
        let s = store("gate-noline");
        for (verb, argv) in [("peek", vec!["peek", "cpd-1"]), ("timeline", vec!["timeline"]), ("wip", vec!["wip"]), ("vote", vec!["vote", "p-1"])] {
            let err = gate(&s, &args(&argv), verb, &ed()).unwrap_err();
            assert!(err.why.contains(&format!("`wsp {verb}` has no line")), "{}", err.why);
        }
        // The hub safeguard form of `report` has no line; the harness's hook form passes.
        assert!(gate(&s, &args(&["report", "m-1", "spam"]), "report", &ed()).is_err());
        assert_eq!(gate(&s, &args(&["report", "PreToolUse"]), "report", &ed()), Ok(()));
        assert_eq!(refusals(&s).len(), 5);
    }

    #[test]
    fn the_agent_tells_answers_and_reads_and_none_of_it_is_recorded() {
        let s = store("gate-allowed");
        for (verb, argv) in [
            ("tell", vec!["tell", "@bo", "hello"]),
            ("ask", vec!["ask", "@bo", "lunch?"]),
            ("reply", vec!["reply", "m-1", "yes"]),
            ("ask", vec!["ask", "queue", "m-1"]),
            ("pending", vec!["pending"]),
            ("whoami", vec!["whoami"]),
            ("ls", vec!["ls"]),
            ("brief", vec!["brief", "--session"]),
        ] {
            assert_eq!(gate(&s, &args(&argv), verb, &ed()), Ok(()), "{verb}");
            Lens::clear();
        }
        assert!(refusals(&s).is_empty());
    }

    /// `show` resolves its needle in the door as the verb does (the second
    /// block): an archived private row, with or without `--json`, and a piece
    /// id of a private row are refused with the why, each recorded.
    #[test]
    fn show_of_an_archived_private_row_or_its_piece_is_refused() {
        let s = store("gate-show-archived");
        row(&s, "wsp-1", WorkspaceId::Private);
        row(&s, "wsp-5", WorkspaceId::Private);
        s.archive_task(&s.find_task("wsp-5").unwrap()).unwrap();
        assert!(matches!(s.resolve_task("wsp-5"), crate::store::Found::Archived(..)), "the row is archived");
        for (argv, row) in [
            (vec!["show", "wsp-5"], "wsp-5"),
            (vec!["show", "wsp-5", "--json"], "wsp-5"),
            (vec!["show", "wsp-1-2"], "wsp-1"),
            (vec!["show", "wsp-5-1"], "wsp-5"),
        ] {
            let err = gate(&s, &args(&argv), "show", &ed()).unwrap_err();
            assert_eq!(err.why, format!("row {row} is private to ed and not marked shareable"), "{argv:?}");
            Lens::clear();
        }
        assert_eq!(refusals(&s).len(), 4);
        // Marked, the archived row reads.
        crate::agent_mandate::mark(&s, &ed(), &person(), Subject::Row(RowId("wsp-5".into())), true).unwrap();
        assert_eq!(gate(&s, &args(&["show", "wsp-5"]), "show", &ed()), Ok(()));
        Lens::clear();
    }

    /// A needle that names a private and a shared row: the door lets the read
    /// through, and `show` (by `cmd_task::show_json`, its real path) names only
    /// the row the agent may read; the private title is never printed. The
    /// person, with no lens, is told the needle is ambiguous, both titles named.
    #[test]
    fn an_ambiguous_show_names_no_private_row_to_the_agent() {
        let s = store("gate-show-ambiguous");
        let file = |id: &str, title: &str, ws: WorkspaceId| {
            let mut t = Task::new(title, id);
            t.workspace = ws;
            s.save_task(&t).unwrap();
        };
        file("wsp-1", "the secret salary plan", WorkspaceId::Private);
        file("wsp-2", "the secret team offsite", WorkspaceId::Shared(SharedName("acme".into())));
        file("wsp-3", "the secret bonus plan", WorkspaceId::Private);

        Lens::clear();
        let why = crate::cmd_task::show_json(&s, "secret").unwrap_err();
        assert!(why.contains("salary") && why.contains("offsite"), "the person sees every candidate: {why}");

        let a = args(&["show", "secret"]);
        assert_eq!(gate(&s, &a, "show", &ed()), Ok(()));
        let v = crate::cmd_task::show_json(&s, "secret").unwrap();
        assert_eq!(v["id"], "wsp-2", "the one readable candidate: {v}");
        Lens::clear();

        // Two private rows only: nothing the agent may read, so nothing named.
        check(&s, &args(&["show", "plan"]), "show", &ed()).unwrap();
        let why = crate::cmd_task::show_json(&s, "plan").unwrap_err();
        assert!(!why.contains("salary") && !why.contains("bonus") && !why.contains("wsp-1"), "{why}");
        assert_eq!(why, "wsp: no such task `plan`");
        Lens::clear();
        assert!(refusals(&s).is_empty(), "a candidate left out is no refusal");
    }

    /// A title needle that finds one private row is a search, not a read of
    /// it (the fourth block): `show salary`, as text and as `--json`, is "no
    /// such task" with neither the row's title nor its id, and no refusal is
    /// recorded. So is a suffix (`show 1`). The row named by its id, or by an
    /// id it was renamed from, is still refused with the why; the person, with
    /// no lens, still finds the row by its title.
    #[test]
    fn a_title_search_that_finds_one_private_row_finds_nothing() {
        let s = store("gate-show-one-title");
        let mut t = Task::new("the salary review", "wsp-1");
        t.workspace = WorkspaceId::Private;
        s.save_task(&t).unwrap();
        let mut t = Task::new("the team offsite", "wsp-2");
        t.workspace = WorkspaceId::Shared(SharedName("acme".into()));
        s.save_task(&t).unwrap();
        assert!(matches!(s.resolve_task("salary"), crate::store::Found::One(..)), "one row's title holds the word");

        Lens::clear();
        assert_eq!(crate::cmd_task::show_json(&s, "salary").unwrap()["id"], "wsp-1", "the person finds it");

        for needle in ["salary", "1"] {
            for argv in [vec!["show", needle], vec!["show", needle, "--json"]] {
                let a = args(&argv);
                assert_eq!(gate(&s, &a, "show", &ed()), Ok(()), "{argv:?} is a search");
                let why = crate::cmd_task::show_json(&s, needle).unwrap_err();
                assert_eq!(why, format!("wsp: no such task `{needle}`"), "{argv:?}");
                assert!(!why.contains("review") && !why.contains("wsp-1"), "{why}");
                assert_eq!(crate::cmd_task::show(&s, &a), 1, "{argv:?}: `show` prints nothing of the row");
                Lens::clear();
            }
        }
        assert!(refusals(&s).is_empty(), "a search that finds nothing readable is no refusal");

        // A readable row found by its title is still that row.
        assert_eq!(gate(&s, &args(&["show", "offsite"]), "show", &ed()), Ok(()));
        assert_eq!(crate::cmd_task::show_json(&s, "offsite").unwrap()["id"], "wsp-2");
        Lens::clear();

        // Named by id it is a direct read, refused with the why, and recorded.
        let err = gate(&s, &args(&["show", "wsp-1"]), "show", &ed()).unwrap_err();
        assert_eq!(err.why, "row wsp-1 is private to ed and not marked shareable");
        Lens::clear();
        assert_eq!(refusals(&s).len(), 1);
    }

    /// A piece needle whose row half finds a private row only by title is a
    /// search too (the fifth block): `show utf-8-1`, as text and as `--json`,
    /// is "no such task" with neither the row's id nor its title, and no
    /// refusal is recorded; so is a suffix half (`show web-7-1`, row
    /// `acme-web-7`). The person, with
    /// no lens, is told the row has no such piece; `show wsp-1-1` from the
    /// agent is still refused with the why.
    #[test]
    fn a_piece_needle_whose_row_half_is_a_title_word_finds_nothing() {
        let s = store("gate-show-piece-title");
        let mut t = Task::new("fix utf-8 decoding", "wsp-1");
        t.workspace = WorkspaceId::Private;
        s.save_task(&t).unwrap();
        assert!(matches!(s.resolve_task("utf-8"), crate::store::Found::One(..)), "one row's title holds the word");
        let mut t = Task::new("the payroll export", "acme-web-7");
        t.workspace = WorkspaceId::Private;
        s.save_task(&t).unwrap();
        assert!(matches!(s.resolve_task("web-7"), crate::store::Found::One(..)), "the half is a suffix of one id");
        assert!(crate::store::split_piece_id("web-7-1").is_some(), "and the needle is a piece id");

        Lens::clear();
        assert_eq!(crate::cmd_task::show_json(&s, "utf-8-1").unwrap_err(), "wsp: wsp-1 has no piece 1", "the person's answer");

        for needle in ["utf-8-1", "web-7-1"] {
            for argv in [vec!["show", needle], vec!["show", needle, "--json"]] {
                let a = args(&argv);
                assert_eq!(gate(&s, &a, "show", &ed()), Ok(()), "{argv:?} is a search");
                let why = crate::cmd_task::show_json(&s, needle).unwrap_err();
                assert_eq!(why, format!("wsp: no such task `{needle}`"), "{argv:?}");
                assert!(!["decoding", "payroll", "wsp-1", "acme-web-7"].iter().any(|w| why.contains(w)), "{why}");
                assert_eq!(crate::cmd_task::show(&s, &a), 1, "{argv:?}: `show` prints nothing of the row");
                Lens::clear();
            }
        }
        assert!(refusals(&s).is_empty(), "a search that finds nothing readable is no refusal");

        let err = gate(&s, &args(&["show", "wsp-1-1"]), "show", &ed()).unwrap_err();
        assert_eq!(err.why, "row wsp-1 is private to ed and not marked shareable");
        Lens::clear();
        assert_eq!(refusals(&s).len(), 1);
    }

    /// The seat hook's `brief --session` is a read; plain `brief` has no line.
    #[test]
    fn the_seat_hooks_brief_passes_and_plain_brief_has_no_line() {
        let s = store("gate-brief");
        assert_eq!(gate(&s, &args(&["brief", "--session"]), "brief", &ed()), Ok(()));
        Lens::clear();
        let err = gate(&s, &args(&["brief"]), "brief", &ed()).unwrap_err();
        assert!(err.why.contains("`wsp brief` has no line"), "{}", err.why);
        assert_eq!(refusals(&s).len(), 1);
    }

    /// `pending` under the agent's lens, by `cmd_message`'s own selection:
    /// a message to the agent and one it sent are listed; one to another
    /// agent, and one the hub stamped as the person's, are left out until the
    /// person marks them shareable. The person, with no lens, sees all four.
    #[test]
    fn pending_leaves_out_a_message_the_mandate_does_not_let_the_agent_read() {
        use crate::cmd_message::{pending_sent, pending_waiting};
        use wsp_store_contract::Leg;
        let s = store("gate-pending");
        let hub = s.state.join("hub");
        std::fs::create_dir_all(&hub).unwrap();
        let msg = |to: &str, by: &str, at: i64| serde_json::json!({ "to": to, "by": by, "leg": "delivered", "kind": "ask", "text": "lunch?", "at": at, "as_agent": true });
        let inbox = serde_json::json!({ "m-1": msg("agent:ed", "person:bo", 1), "m-2": msg("agent:bo", "person:bo", 2) });
        let sent = serde_json::json!({ "s-1": msg("person:bo", "agent:ed", 3), "s-2": msg("person:bo", "person:ed", 4) });
        std::fs::write(hub.join("inbox.json"), inbox.to_string()).unwrap();
        std::fs::write(hub.join("sent.json"), sent.to_string()).unwrap();
        let ids = |v: Vec<(String, serde_json::Value)>| v.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        let listed = |s: &Store| {
            check(s, &args(&["pending"]), "pending", &ed()).unwrap();
            let both = (ids(pending_waiting(s, &[Leg::Delivered])), ids(pending_sent(s, true, None)));
            Lens::clear();
            both
        };

        Lens::clear();
        assert_eq!(ids(pending_waiting(&s, &[Leg::Delivered])), ["m-1", "m-2"]);
        assert_eq!(ids(pending_sent(&s, true, None)), ["s-1", "s-2"]);

        assert_eq!(listed(&s), (vec!["m-1".to_string()], vec!["s-1".to_string()]));

        for id in ["m-2", "s-2"] {
            crate::agent_mandate::mark(&s, &ed(), &person(), Subject::Ask(AskId(id.into())), true).unwrap();
        }
        assert_eq!(listed(&s), (vec!["m-1".to_string(), "m-2".to_string()], vec!["s-1".to_string(), "s-2".to_string()]));
        assert!(refusals(&s).is_empty(), "a message a list leaves out is no refusal");
    }

    /// `ask withdraw` reads the message's sender from the person's records: one
    /// this wsp has no record of is refused.
    #[test]
    fn an_agent_withdraws_no_message_this_wsp_has_no_record_of() {
        let s = store("gate-withdraw");
        let err = gate(&s, &args(&["ask", "withdraw", "m-9"]), "ask", &ed()).unwrap_err();
        assert!(err.why.contains("this wsp has no message m-9"), "{}", err.why);
        assert_eq!(refusals(&s)[0].payload["verb"], "ask withdraw");
    }

    /// The person at their shell has no pane, so the door reads nothing and the
    /// verb runs as before; no lens is set, so a list shows every row.
    #[test]
    fn a_person_at_their_shell_passes_the_door_untouched() {
        let s = store("gate-person");
        row(&s, "wsp-1", WorkspaceId::Private);
        if crate::place::seat_from_env().is_none() {
            assert_eq!(door(&s, &args(&["show", "wsp-1"]), "show"), None);
            assert_eq!(door(&s, &args(&["spawn", "wsp-1"]), "spawn"), None);
        }
        assert!(!lensed());
        assert!(s.tasks().iter().all(listable));
        assert!(refusals(&s).is_empty());
    }
}
