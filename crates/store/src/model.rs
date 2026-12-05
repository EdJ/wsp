//! The durable entities. Everything here round-trips through Markdown +
//! frontmatter, so field names are the on-disk contract.

use std::collections::BTreeMap;

use crate::agent_kind;
use crate::fm::{self, Doc, Val};
use crate::util;
pub use wsp_store_contract::WorkspaceId;
pub use wsp_store_contract::{
    DEFAULT_LEASE, DEFAULT_POLICY, LINK_REQUIRED, MANUAL, PROJECT_PROSE, PROSE, SCHEMA, SECTIONS, WORKLIST_PROSE,
    WORKLIST_SECTIONS,
};

/// Where a task is, and — for the two that are not moving — *why* it is not.
///
/// `blocked` and `parked` are both stopped work and they are not the same
/// thing, which is the distinction this vocabulary went a long time without.
/// `blocked` is addressed to a person: a decision is owed, and until it is
/// given nobody can proceed. `parked` is addressed to nobody: it is a judgement
/// that the moment is wrong, and what it wants written down is the *trigger*
/// that should bring it back. Conflating them let the second kind rot —
/// render-045 sat red on the panel for a day, its three revisit conditions
/// all come true in the log, looking exactly like work that wanted an answer.
///
/// So they part everywhere the two readings differ: `blocked` is loud, first in
/// `rank`, counted in the panel footer and in `wip`'s list of work waiting on a
/// person; `parked` is quiet, last of the open statuses, dim wherever it draws,
/// and absent from every count of what wants attention. Both are open — `parked`
/// work is work, and a claim, a worktree and a suffix lookup all still find it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Inbox,
    Todo,
    Doing,
    Blocked,
    /// Deliberately not yet: nobody is owed anything, and the reason on it is a
    /// condition rather than a question.
    Parked,
    Review,
    Done,
}

impl Status {
    pub fn parse(s: &str) -> Option<Status> {
        match s.trim().to_ascii_lowercase().as_str() {
            "inbox" => Some(Status::Inbox),
            "todo" | "open" => Some(Status::Todo),
            "doing" | "wip" | "started" => Some(Status::Doing),
            "blocked" => Some(Status::Blocked),
            // `paused` and `later` because the thing has three names in the
            // wild and the store should not be the place you have to remember
            // which one it picked.
            "parked" | "park" | "paused" | "later" => Some(Status::Parked),
            "review" => Some(Status::Review),
            "done" | "closed" => Some(Status::Done),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Inbox => "inbox",
            Status::Todo => "todo",
            Status::Doing => "doing",
            Status::Blocked => "blocked",
            Status::Parked => "parked",
            Status::Review => "review",
            Status::Done => "done",
        }
    }
    pub fn is_open(&self) -> bool {
        !matches!(self, Status::Done)
    }
    /// Sort weight for listings: attention first.
    ///
    /// `parked` sorts below `inbox` and above `done` — the far end of the open
    /// work, which is the whole of what parking a task buys you. Unfiled work
    /// is still work somebody may pick up today; parked work is work somebody
    /// has already decided not to.
    pub fn rank(&self) -> u8 {
        match self {
            Status::Blocked => 0,
            Status::Review => 1,
            Status::Doing => 2,
            Status::Todo => 3,
            Status::Inbox => 4,
            Status::Parked => 5,
            Status::Done => 6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    High,
    Normal,
    Low,
}

impl Priority {
    pub fn parse(s: &str) -> Option<Priority> {
        match s.trim().to_ascii_lowercase().as_str() {
            "high" | "h" => Some(Priority::High),
            "normal" | "n" | "" => Some(Priority::Normal),
            "low" | "l" => Some(Priority::Low),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Priority::High => "high",
            Priority::Normal => "normal",
            Priority::Low => "low",
        }
    }
    pub fn rank(&self) -> u8 {
        match self {
            Priority::High => 0,
            Priority::Normal => 1,
            Priority::Low => 2,
        }
    }

    /// The one column a list gives this, wherever the list is drawn.
    ///
    /// Here rather than at each of the four places that draw it, because the
    /// two surfaces had already drifted once: `ls` marked `low` and `brief`
    /// did not, so the same task read as ordinary in one and deferred in the
    /// other. Colour is each surface's own — `Paint` in a terminal, `Style` in
    /// the panel — but the glyph is one fact.
    ///
    /// `normal` is a space, not nothing: the mark is a column that lines up
    /// down a list, and a column that closes up when there is nothing in it
    /// moves every title on the rows around it.
    pub const fn mark(&self) -> &'static str {
        match self {
            Priority::High => "!",
            Priority::Normal => " ",
            Priority::Low => "↓",
        }
    }

    /// The order one key steps through, for the panel.
    ///
    /// Three values and one key, so the order is the whole design: `high`
    /// comes off `normal` because raising something is what a person reaching
    /// for that key nearly always means, and `low` comes next so the rarer
    /// deliberate demotion needs a second press rather than a second key.
    /// `normal` last makes the cycle its own undo — hold the key and you come
    /// back to where you started, which is what saves a blind cycle from being
    /// a trap.
    pub fn cycled(&self) -> Priority {
        match self {
            Priority::Normal => Priority::High,
            Priority::High => Priority::Low,
            Priority::Low => Priority::Normal,
        }
    }
}

/// The workspace a record's front matter names: `shared:<name>`, and private
/// for a missing key or one that is not a workspace (nothing stored before
/// workspaces has the key).
fn workspace_of_doc(doc: &Doc) -> WorkspaceId {
    doc.opt("workspace").and_then(|w| w.trim().parse().ok()).unwrap_or_default()
}

/// Writes `workspace:` only for a shared record, so a private one renders as it
/// always has.
fn set_workspace(d: &mut Doc, w: &WorkspaceId) {
    if !w.is_private() {
        d.set_str("workspace", &w.to_string());
    }
}

/// The user a record's `for:` names, absent or blank being nobody.
fn for_of_doc(doc: &Doc) -> Option<String> {
    doc.opt("for").map(|u| u.trim().to_string()).filter(|u| !u.is_empty())
}

/// Writes `for:` only where a record is allocated, so one that is not renders
/// as it always has.
fn set_for(d: &mut Doc, u: &Option<String>) {
    if let Some(u) = u {
        d.set_str("for", u);
    }
}

#[derive(Debug, Clone, Default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub tags: Vec<String>,
    pub roots: Vec<String>,
    pub status: String,
    pub brief: String,
    /// The prefix this project's task ids carry, empty when it is just the
    /// slug. See [`Project::code`] for why it is stored empty rather than
    /// filled in.
    pub code_raw: String,
    /// A shell command run with a tree's root as its cwd just before wsp
    /// removes that tree (see [`crate::at_stop`]); empty when the project has
    /// none, and then nothing runs.
    pub at_stop: String,
    /// A shell command run in a member's tree when `wsp review` records its
    /// review (`wsp-592`), to stop the servers and watchers it started; empty
    /// when the project has none, and then nothing runs.
    pub at_review: String,
    /// How long a row sits at `review` before the run closes it, once it is
    /// landed, verified and owed nothing: hours as a number, or `off`. Empty
    /// is the default, 24 hours. `wsp review --auto-close off|<hours>`.
    pub auto_close: String,
    /// `light:` — the tags that mark this project's light rows (a retro, a plan,
    /// docs), space or comma separated (`wsp-601`). A row carrying one counts
    /// half a place under the seat's cap; a row carrying none counts a whole
    /// one. Empty is no light rows, which is every project before this. A
    /// group's `weight:` and a member's `weight <member>:` override it.
    pub light: String,
    /// `lands:` — `by-merge` where this project's work reaches its trunk only
    /// by a reviewer merging the row's PR (`wsp-350`, EdJ/wsp#6): no `wsp
    /// land`, no idle-seat land, and the row lands once its commits are on the
    /// remote's trunk. Empty is today's local land. A list's own `lands:`
    /// beats it ([`crate::lands`]).
    pub lands: String,
    /// `kind:` — `product` marks a node that only groups the projects under it
    /// (`wsp-721`); empty is an ordinary project, which is every project before
    /// this, so the schema is not bumped. A product holds no tasks by
    /// convention; nothing refuses one.
    pub kind: String,
    /// `auto_start:` — `on` where wsp starts a loose row by itself once every
    /// row it waits on (`wsp after`) has landed (wsp-853); empty is the default,
    /// and then it tells the project's governor instead.
    pub auto_start: String,
    /// `install_hold:` — a UTC stamp (`2026-12-11T16:29:00Z`) before which no
    /// governor installs wsp for this project (wsp-1085). A barrier that
    /// changed wsp's own code then says the install is owed and held, not
    /// "install now"; empty is no hold, which is every project before this.
    pub install_hold: String,
    /// Highest number this project has handed out — a hint, not the truth.
    ///
    /// [`crate::store::Store::alloc_task_id`] reads it to skip the directory
    /// scan and then settles the race with `O_EXCL` regardless, so a `seq` that
    /// is stale, missing, or wrong costs a scan and never a duplicate id. That
    /// is the whole reason it can live here, in a file two machines might both
    /// be writing, rather than under a lock.
    pub seq: usize,
    /// `workspace:` — `shared:<name>` where the record lives in a shared
    /// workspace (wsp-169); absent is private, and a private record is written
    /// without the key, so nothing stored before workspaces changes a byte.
    pub workspace: WorkspaceId,
    /// `remote:` — the git remote a shared row's landing pushes the trunk to
    /// (wsp-468), a name in the project's clone and never a URL; empty is
    /// [`DEFAULT_REMOTE`]. A private row lands on the local trunk only.
    pub remote_raw: String,
    pub body: String,
}

/// The remote a shared row lands through when the project names none.
pub const DEFAULT_REMOTE: &str = "origin";

impl Project {
    pub fn new(id: &str) -> Project {
        Project {
            id: id.to_string(),
            name: id.to_string(),
            status: "active".into(),
            ..Default::default()
        }
    }

    /// The prefix task ids in this project take: the code if one is set, and
    /// the slug otherwise.
    ///
    /// Defaulting here rather than at write time keeps "no code set" and "code
    /// set to the slug" the same state on disk. They behave identically, and a
    /// project that stored its slug in `code:` would silently stop tracking a
    /// slug that later changed — which is a thing that cannot happen today but
    /// is exactly what data-015 exists to make possible.
    pub fn code(&self) -> &str {
        if self.code_raw.is_empty() {
            &self.id
        } else {
            &self.code_raw
        }
    }

    pub fn from_doc(doc: &Doc, fallback_id: &str) -> Project {
        let id = doc.opt("id").unwrap_or_else(|| fallback_id.to_string());
        Project {
            name: doc.opt("name").unwrap_or_else(|| id.clone()),
            id,
            parent: doc.opt("parent"),
            tags: doc.list("tags"),
            roots: doc.list("roots"),
            status: doc.opt("status").unwrap_or_else(|| "active".into()),
            brief: doc.str("brief"),
            code_raw: doc.opt("code").unwrap_or_default(),
            at_stop: doc.opt("at_stop").unwrap_or_default(),
            at_review: doc.opt("at_review").unwrap_or_default(),
            auto_close: doc.opt("auto_close").unwrap_or_default(),
            light: doc.opt("light").unwrap_or_default(),
            lands: doc.opt("lands").map(|l| l.trim().to_string()).unwrap_or_default(),
            kind: doc.opt("kind").unwrap_or_default(),
            auto_start: doc.opt("auto_start").unwrap_or_default(),
            install_hold: doc.opt("install_hold").unwrap_or_default(),
            seq: doc.opt("seq").and_then(|s| s.parse().ok()).unwrap_or(0),
            workspace: workspace_of_doc(doc),
            remote_raw: doc.opt("remote").unwrap_or_default(),
            body: doc.body.clone(),
        }
    }

    /// The git remote a shared row's landing pushes to: `remote:`, or
    /// [`DEFAULT_REMOTE`].
    pub fn remote(&self) -> &str {
        match self.remote_raw.trim() {
            "" => DEFAULT_REMOTE,
            r => r,
        }
    }

    pub fn to_doc(&self) -> Doc {
        let mut d = Doc::default();
        d.set_str("id", &self.id);
        d.set_str("name", &self.name);
        d.set_str("parent", self.parent.as_deref().unwrap_or(""));
        d.set_list("tags", &self.tags);
        d.set_list("roots", &self.roots);
        d.set_str("status", &self.status);
        d.set_str("brief", &self.brief);
        d.set_str("code", &self.code_raw);
        // Only where there is one: nearly every project has none.
        if !self.at_stop.trim().is_empty() {
            d.set_str("at_stop", &self.at_stop);
        }
        if !self.at_review.trim().is_empty() {
            d.set_str("at_review", &self.at_review);
        }
        if !self.auto_close.trim().is_empty() {
            d.set_str("auto_close", &self.auto_close);
        }
        if !self.light.trim().is_empty() {
            d.set_str("light", &self.light);
        }
        if !self.lands.trim().is_empty() {
            d.set_str("lands", &self.lands);
        }
        if !self.kind.trim().is_empty() {
            d.set_str("kind", &self.kind);
        }
        if !self.auto_start.trim().is_empty() {
            d.set_str("auto_start", &self.auto_start);
        }
        if !self.install_hold.trim().is_empty() {
            d.set_str("install_hold", &self.install_hold);
        }
        if !self.remote_raw.trim().is_empty() {
            d.set_str("remote", &self.remote_raw);
        }
        d.set_str("seq", &self.seq.to_string());
        set_workspace(&mut d, &self.workspace);
        d.set_str("schema", SCHEMA);
        d.body = self.body.clone();
        d
    }

    /// Whether this node is a product, a grouping of projects.
    pub fn is_product(&self) -> bool {
        self.kind == "product"
    }

    /// The tags `light:` declares.
    pub fn light_tags(&self) -> Vec<String> {
        self.light.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).map(str::to_string).collect()
    }

    pub fn section(&self, name: &str) -> Option<String> {
        section_of(&self.body, name)
    }

    pub fn render(&self) -> String {
        fm::emit(&self.to_doc())
    }
}

/// Split a body into `(heading, text)`, with `""` for anything before the
/// first heading.
fn split_sections(body: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut name = String::new();
    let mut buf = String::new();
    for line in body.lines() {
        match line.strip_prefix("## ") {
            Some(h) => {
                if !name.is_empty() || !buf.trim().is_empty() {
                    out.push((name, buf.trim_end().to_string()));
                }
                name = h.trim().to_string();
                buf = String::new();
            }
            None => {
                buf.push_str(line);
                buf.push('\n');
            }
        }
    }
    if !name.is_empty() || !buf.trim().is_empty() {
        out.push((name, buf.trim_end().to_string()));
    }
    out
}

pub fn section_of(body: &str, name: &str) -> Option<String> {
    split_sections(body)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, t)| t)
        .filter(|t| !t.trim().is_empty())
}

/// Whether a body carries a `## <name>` heading at all, empty or not.
///
/// [`section_of`] cannot answer this — it reports an empty section as absent,
/// which is right for reading and wrong for writing an edit back. A heading the
/// buffer still shows with nothing under it means *clear this*; a heading the
/// buffer never carried means *this was not on screen, leave it alone*. Reading
/// both as "absent" is how a combined-buffer save wipes the section it was not
/// editing.
pub fn has_section(body: &str, name: &str) -> bool {
    split_sections(body).iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
}

/// Replace a section, or add it if absent. Sections are rewritten in the
/// canonical order and anything the schema does not know about is kept — the
/// body is the user's, and losing a heading nobody anticipated would be a
/// worse failure than any it prevents.
pub fn set_section_in(body: &mut String, name: &str, text: &str) {
    set_section_in_order(body, name, text, &SECTIONS);
}

/// [`set_section_in`] against a record's own set of sections.
///
/// The order is a parameter because a worklist's body is not a task's:
/// `## Groups` is its structure and belongs second, where [`SECTIONS`] would
/// file it as a heading it has never heard of and sort it after `Decisions`.
/// Everything else here is the same rule for the same reason, `Log` last
/// included, so the two do not drift — which is what a second copy of this
/// function would have bought.
pub fn set_section_in_order(body: &mut String, name: &str, text: &str, order: &[&str]) {
    let mut secs = split_sections(body);
    let text = demote_headings(text.trim_end());
    match secs.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        Some(slot) => slot.1 = text,
        None if !text.trim().is_empty() => secs.push((name.to_string(), text)),
        None => {}
    }
    secs.retain(|(n, t)| !(n.is_empty() && t.trim().is_empty()));

    // `Log` last, whatever else the body is carrying. Everything that appends
    // to it writes to the end of the body, so a heading sorted after it stops
    // being a heading in a file and starts being a hole: three log lines on
    // wsp-041 went under `## Not doing`, where nothing would ever read
    // them, and nothing failed while it happened. A heading the schema does not
    // know about is still kept — losing prose nobody anticipated would be a
    // worse failure — but it is kept *before* the log.
    let rank = |n: &str| -> usize {
        if n.is_empty() {
            return 0;
        }
        if n.eq_ignore_ascii_case("Log") {
            return order.len() + 1;
        }
        order
            .iter()
            .position(|s| s.eq_ignore_ascii_case(n))
            .map(|i| i + 1)
            .unwrap_or(order.len())
    };
    secs.sort_by_key(|(n, _)| rank(n));

    let mut out = String::new();
    for (n, t) in secs {
        if t.trim().is_empty() && !n.is_empty() {
            continue;
        }
        if !n.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("## {n}\n"));
        }
        out.push_str(t.trim_end());
        out.push('\n');
    }
    *body = out;
}

/// The `## ` headings a chunk of markdown carries, in the order it carries
/// them.
pub fn headings(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.strip_prefix("## "))
        .map(|h| h.trim().to_string())
        .collect()
}

/// The headings in a body that the schema does not know about.
///
/// What [`fold_stray_sections`] repairs, and what a writer is told it sent.
pub fn stray_sections(body: &str) -> Vec<String> {
    headings(body)
        .into_iter()
        .filter(|n| !SECTIONS.iter().any(|s| s.eq_ignore_ascii_case(n)))
        .collect()
}

/// Demote `## ` headings inside a section's own text to `###`.
///
/// The payload handed to [`set_section_in`] is the *inside* of one section, so
/// a `## ` line in it is not a heading in that section — it is a sibling
/// section, and that is how it comes back out of [`split_sections`] next time
/// the file is read. A long brief written into `--overview` therefore came
/// apart into six top-level sections, and because `split_sections` rightly
/// keeps every heading it does not recognise, rewriting the same brief added a
/// second copy of all of them rather than replacing them.
///
/// Demoting rather than refusing, because `## ` is simply what you type when
/// you are writing a section of prose, and the person writing it is thinking
/// about the content and not about this parser. Knowing about the defect was
/// not enough to avoid it: the agent that filed it hit it again the same day.
/// The prose and its structure both survive; only the level changes.
///
/// Fenced code is not special-cased, deliberately. `split_sections` does not
/// look at fences either, so demoting exactly what it would read as a heading
/// is what keeps a body round-tripping — a rule that disagreed with the parser
/// would leave the damage it is here to prevent.
pub fn demote_headings(text: &str) -> String {
    if !text.lines().any(|l| l.starts_with("## ")) {
        return text.to_string();
    }
    let mut out = String::new();
    for line in text.lines() {
        if line.starts_with("## ") {
            out.push('#');
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// Fold headings the schema does not know about back into the prose they were
/// written as part of, and put `Log` back last. `None` when there is nothing
/// to repair.
///
/// For bodies written before [`set_section_in`] demoted them. There is no other
/// way back out: no command deletes a section it does not know about, so a task
/// damaged this way could only be repaired through `--raw` and an editor.
///
/// Which section a stray belonged to is not recoverable from the file — the
/// canonical sort has already moved it — so it is read off document order, and
/// only from the two sections a payload is ever written into. A stray sitting
/// after `Decisions` or `Log` is there because the sort put it there, not
/// because anyone wrote it there, and the brief it came from was the last
/// `Overview` or `Details` above it.
pub fn fold_stray_sections(body: &str) -> Option<String> {
    if stray_sections(body).is_empty() {
        return None;
    }
    let secs = split_sections(body);
    let known = |n: &str| SECTIONS.iter().any(|s| s.eq_ignore_ascii_case(n));
    let last = secs.len() - 1;
    let logged_before_end = secs
        .iter()
        .position(|(n, _)| n.eq_ignore_ascii_case("Log"))
        .is_some_and(|i| i < last);

    let mut kept: Vec<(String, String)> = Vec::new();
    let mut host: Option<usize> = None;
    for (i, (name, text)) in secs.into_iter().enumerate() {
        if name.is_empty() || known(&name) {
            kept.push((name.clone(), text));
            if ["Overview", "Details"].iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                host = Some(kept.len() - 1);
            }
            continue;
        }
        // Only the last section can have swallowed log lines: `Task::log`
        // appends to the end of the body, and only ever the end.
        let (text, dated) = match i == last && logged_before_end {
            true => peel_trailing_dated(&text),
            false => (text, Vec::new()),
        };
        if !dated.is_empty() {
            if let Some(log) = kept.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case("Log")) {
                log.1 = format!("{}\n{}", log.1.trim_end(), dated.join("\n"));
            }
        }
        // Blank lines off the front, and not a character more: the first line
        // of a section is as often an indented block as it is a sentence, and
        // `trim` would quietly unindent it.
        let folded = format!("### {name}\n\n{}", text.trim_start_matches('\n').trim_end());
        match host {
            Some(h) => {
                let into = &mut kept[h].1;
                *into = format!("{}\n\n{folded}", into.trim_end());
            }
            None => {
                kept.insert(0, ("Overview".to_string(), folded));
                host = Some(0);
            }
        }
    }

    let mut out = String::new();
    for (name, text) in kept {
        set_section_in(&mut out, &name, &text);
    }
    Some(out)
}

/// Split off the run of dated entries at the end of a section's text.
///
/// Everything that appends to the log writes `- <date> …` at the end of the
/// body, so when a stray heading was sorted after `## Log` the entries written
/// since are exactly that: dated lines, at the end, under prose that is not
/// dated. That is enough to give them back.
///
/// Both stamp shapes count — see [`util::is_stamp`]. A body that a stray
/// heading has been swallowing entries from will have some of each in it, and
/// recognising only the newer ones would fold half a log back and leave half.
fn peel_trailing_dated(text: &str) -> (String, Vec<String>) {
    let dated = |l: &str| match l.trim().strip_prefix("- ").and_then(|r| r.split_once(' ')) {
        Some((d, _)) => util::is_stamp(d),
        None => false,
    };
    let mut lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::new();
    while let Some(l) = lines.last() {
        if l.trim().is_empty() {
            lines.pop();
        } else if dated(l) {
            out.push(l.trim().to_string());
            lines.pop();
        } else {
            break;
        }
    }
    out.reverse();
    (lines.join("\n").trim_end().to_string(), out)
}

/// True when any written section carries anything — what the tree uses to mark
/// a row as having something worth reading on it.
///
/// `Decisions` counts. A row whose only prose is a decision is precisely the
/// row you want the mark on: somebody settled something here, and the next
/// person to pick it up needs to know before they start rather than after.
/// `Log` does not — every task acquires one by being worked, so it would mark
/// everything and therefore nothing.
pub fn has_prose(body: &str) -> bool {
    PROSE.iter().any(|s| section_of(body, s).is_some())
}

/// Append a dated line under `## <section>`, adding the section if it is not
/// there. Written through [`set_section_in`], so the body comes back in
/// canonical order however out of order it was.
///
/// The stamp is the *instant*, in UTC, and not the date. This is the single
/// writer for both `## Log` and `## Decisions`, and it used to bake
/// `util::today_ymd()` — a UTC date — into text that is then stored and read
/// back as written. Everything recorded in the hours between local midnight and
/// UTC midnight was therefore filed on yesterday: four decisions taken at 01:15
/// CEST came back stamped `2026-08-16`, next to prose that said 2026-08-17.
///
/// Storing the instant is what makes that a rendering question again. The date
/// a reader sees is computed where it is shown, by [`util::local_ymd`], from a
/// record that still knows what hour it was. Lines written before this change
/// cannot be recovered — the hour was thrown away at the point of writing — so
/// they stand as they are and every reader here takes both shapes.
pub fn append_dated(body: &mut String, section: &str, line: &str) {
    append_dated_in_order(body, section, line, &SECTIONS);
}

/// [`append_dated`] against a record's own set of sections. See
/// [`set_section_in_order`] for why the order is a parameter — a worklist that
/// logged through the task order would have its `## Groups` re-filed under
/// every note written on it.
pub fn append_dated_in_order(body: &mut String, section: &str, line: &str, order: &[&str]) {
    let mut text = section_of(body, section).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!("- {} {}\n", util::now_iso(), line));
    set_section_in_order(body, section, &text, order);
}

/// A stored body as it is shown: every stamp written by [`append_dated`]
/// replaced by the date it falls on in the reader's own zone.
///
/// For the paths that print or draw a body whole rather than going through
/// [`decisions`] — `wsp show`, `wsp project show`, the detail pane's log. They
/// have no structure to hang a conversion on, so the conversion is by shape:
/// a bullet whose first word is a `…T…Z` instant. Nothing else writes that at
/// the head of a list item, and a bare date — every line in the store older
/// than this — passes through untouched, which is what makes this safe to run
/// over a whole body rather than over two named sections.
///
/// Display only. The editors deliberately do **not** call it: `wsp edit
/// --decisions` puts the section in a buffer and writes back what comes out, so
/// localising on the way in would launder every instant in it into a date and
/// lose the hour for good — the exact damage this change exists to undo.
pub fn localise_dates(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    for line in body.lines() {
        let stamp = line
            .trim_start()
            .strip_prefix("- ")
            .and_then(|r| r.split_once(' '))
            .map(|(d, _)| d)
            .filter(|d| d.len() == 20 && util::is_stamp(d));
        match stamp {
            Some(d) => {
                let (a, b) = line.split_once(d).unwrap_or((line, ""));
                out.push_str(a);
                out.push_str(&util::local_ymd(d));
                out.push_str(b);
            }
            None => out.push_str(line),
        }
        out.push('\n');
    }
    if !body.ends_with('\n') {
        out.pop();
    }
    out
}

/// One entry of `## Decisions`, taken apart.
///
/// The stored line is `- <instant> (<id>[ supersedes <id>…]) <text>`, and the
/// parenthesised head is the identity this type exists for. Before it there was
/// none: entries are dated bullets, several share a date, and a later entry
/// therefore had no way to name the earlier one it replaces. The index in
/// `project show` prints the first sentence of each entry — the rule — so a
/// superseded entry stated the *wrong* rule with the correction some lines
/// below and nothing joining them. The link has to be in the record, not
/// worked out by the reader.
///
/// Stored in the line rather than beside it, because the line is what is
/// committed, what `--decisions` prints as written, and what somebody reads in
/// the file with no wsp to hand. A sidecar would be a second truth to keep.
///
/// The head is parsed strictly — `d` and digits, then optionally the literal
/// `supersedes` and more of the same — so a decision that merely opens with a
/// parenthesis is text, not a malformed head.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decision {
    /// The date it was taken, in the reader's zone. See [`decisions`].
    pub when: String,
    /// The instant it was taken, as stored (`2026-11-15T18:05:11Z`), or the
    /// bare date of an entry that has no more. What a reader that compares
    /// decisions with the log's own stamps needs, which `when` cannot give.
    pub at: String,
    /// `d4`, or empty for an entry written before ids existed and not yet
    /// touched by [`append_decision`].
    pub id: String,
    /// Ids this entry replaces. Almost always one.
    pub supersedes: Vec<String>,
    /// The decision itself, with the head taken off.
    pub text: String,
}

/// Is this an id we minted — `d` and at least one digit, nothing else?
fn is_decision_id(s: &str) -> bool {
    matches!(s.strip_prefix('d'), Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `d4` → `4`, for the max-so-far scan. Anything else → `None`.
fn id_number(s: &str) -> Option<u32> {
    s.strip_prefix('d').and_then(|n| n.parse().ok())
}

/// Read `<id>` back to the shape it is stored in, from whatever was typed:
/// `d4` and `4` are the same reference, and refusing the second would be a
/// rule with nothing behind it.
pub fn decision_ref(s: &str) -> Option<String> {
    let n: u32 = s.trim().trim_start_matches('d').parse().ok()?;
    Some(format!("d{n}"))
}

/// Split `(d4 supersedes d1) text` into its head and its text. Returns `None`
/// when there is no head, which is every line written before ids and every
/// line somebody wrote by hand.
fn split_head(s: &str) -> Option<(String, Vec<String>, &str)> {
    let (inner, rest) = s.strip_prefix('(')?.split_once(')')?;
    let mut words = inner.split_whitespace();
    let id = words.next().filter(|w| is_decision_id(w))?.to_string();
    let supersedes: Vec<String> = match words.next() {
        None => Vec::new(),
        Some("supersedes") => {
            let ids: Vec<String> = words.map(|w| w.to_string()).collect();
            if ids.is_empty() || !ids.iter().all(|w| is_decision_id(w)) {
                return None;
            }
            ids
        }
        Some(_) => return None,
    };
    Some((id, supersedes, rest.trim_start()))
}

/// The `## Decisions` entries, oldest first and taken apart. See [`Decision`].
///
/// The one parser: [`decisions`] is this with the head thrown away, so a caller
/// that only wants the sentence cannot see a stale second copy of the format.
/// `model::PROSE` is in this file for the same reason, and the comment on it
/// says what the third list cost.
pub fn decisions_of(body: &str) -> Vec<Decision> {
    section_of(body, "Decisions")
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().trim_start_matches("- ").trim().to_string())
        .filter(|l| !l.is_empty())
        .map(|l| {
            let (at, when, rest) = match l.split_once(' ') {
                Some((d, rest)) if util::is_stamp(d) => (d.to_string(), util::local_ymd(d), rest.trim()),
                _ => (String::new(), String::new(), l.as_str()),
            };
            match split_head(rest) {
                Some((id, supersedes, text)) => Decision {
                    when,
                    at,
                    id,
                    supersedes,
                    text: text.to_string(),
                },
                None => Decision { when, at, text: rest.to_string(), ..Default::default() },
            }
        })
        .collect()
}

/// For each entry, the id of the entry that superseded it, if any — the
/// back-reference, which is the direction every reader needs and the one the
/// record does not store. Parallel to `all`.
///
/// The last superseder wins, and an entry that supersedes something already
/// superseded does not undo the mark: both lines are struck, which is the
/// truth. Self-reference is ignored rather than refused; the writer will not
/// produce it and a hand-edit that does should not make the block unreadable.
pub fn supersessions(all: &[Decision]) -> Vec<Option<String>> {
    all.iter()
        .map(|d| {
            if d.id.is_empty() {
                return None;
            }
            all.iter()
                .filter(|o| o.id != d.id && o.supersedes.iter().any(|s| *s == d.id))
                .next_back()
                .map(|o| o.id.clone())
        })
        .collect()
}

/// The entries that still bind: everything [`decisions_of`] returns that
/// nothing later replaced.
///
/// For the abridged views — the brief prints the four most recent as the rules
/// in force, and a rule that was withdrawn is not one of them. `project show`
/// deliberately does *not* use this: it is the place you go to read the record,
/// and a record with the withdrawn entries quietly removed is the tidied
/// conclusion the append-only rule exists to prevent.
pub fn live_decisions(body: &str) -> Vec<Decision> {
    let all = decisions_of(body);
    let over = supersessions(&all);
    all.into_iter().zip(over).filter(|(_, o)| o.is_none()).map(|(d, _)| d).collect()
}

/// Write ids onto the entries that have none, in place, and say whether
/// anything changed.
///
/// Called by [`append_decision`], so a file gets numbered the first time a
/// decision is taken on it after this shipped. That is the one edit to an
/// existing decision line this code makes, and it is defensible where a
/// rewrite of the text would not be: it adds the handle and changes not one
/// word of what was decided, it lands in the same commit as a decision the
/// author is making anyway, and it is the only thing that makes `--supersedes`
/// usable against the entries already in the store. The alternative — numbering
/// by position at read time — is an id that moves when a line above it is
/// edited away, which is a reference that silently points at the wrong
/// decision.
///
/// Conservative on purpose: the id is inserted after the stamp and nothing else
/// on the line is touched, so a bullet somebody wrote by hand comes back in the
/// shape they wrote it.
pub fn number_decisions(body: &mut String) -> bool {
    let Some(text) = section_of(body, "Decisions") else {
        return false;
    };
    let mut next = next_decision_number(&text);
    let mut changed = false;
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let bare = line.trim().trim_start_matches("- ").trim();
        let rest = match bare.split_once(' ') {
            Some((d, r)) if util::is_stamp(d) => r.trim_start(),
            _ => bare,
        };
        if bare.is_empty() || split_head(rest).is_some() {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        // Split at the text, wherever it starts, and put the head in front of
        // it: whatever came before — the bullet, the stamp — is copied across
        // untouched.
        let at = line.len() - rest.len();
        out.push_str(&line[..at]);
        out.push_str(&format!("(d{next}) "));
        out.push_str(rest);
        out.push('\n');
        next += 1;
        changed = true;
    }
    if changed {
        set_section_in(body, "Decisions", &out);
    }
    changed
}

/// One past the highest id in a `## Decisions` section, which is the next one
/// to hand out. Reads the ids rather than counting the lines, so an entry
/// deleted by hand does not hand its id to something else.
fn next_decision_number(text: &str) -> u32 {
    text.lines()
        .filter_map(|l| {
            let bare = l.trim().trim_start_matches("- ").trim();
            let rest = match bare.split_once(' ') {
                Some((d, r)) if util::is_stamp(d) => r.trim_start(),
                _ => bare,
            };
            split_head(rest).and_then(|(id, _, _)| id_number(&id))
        })
        .max()
        .map_or(1, |n| n + 1)
}

/// Append a decision with an identity, and return the id it was given.
///
/// Two writers for one section would be two formats within the month, so this
/// is [`append_dated`] with a head on the front rather than a second path to
/// the file.
///
/// Nothing checks that `supersedes` names entries that exist — the caller does,
/// where it can say what is there instead. A duplicate id could only come from
/// two agents deciding on the same file at once, which is a lost update that
/// would already have cost one of the decisions entirely.
pub fn append_decision(body: &mut String, text: &str, supersedes: &[String]) -> String {
    number_decisions(body);
    let id = format!("d{}", next_decision_number(&section_of(body, "Decisions").unwrap_or_default()));
    let head = if supersedes.is_empty() {
        id.clone()
    } else {
        format!("{id} supersedes {}", supersedes.join(" "))
    };
    append_dated(body, "Decisions", &format!("({head}) {text}"));
    id
}

/// The `## Decisions` entries, oldest first, as `(date, text)`.
///
/// Split here rather than in the renderers: every one of them wants to dim the
/// date, or truncate the text to a width, or both, and a caller handed a whole
/// line would have to take it apart again to do either. Same bargain as
/// `worked_line` — the record goes in, the sentence comes out where it is
/// shown.
///
/// A line with no leading date is not dropped. It comes back with an empty
/// date, because a decision somebody wrote by hand is still a decision and
/// losing it to a formatting rule would be the worst thing this could do.
///
/// The date comes back **local**, and this split is why the conversion belongs
/// here rather than in the writers: the record keeps the instant it was taken
/// at, and the one place that already takes a stored line apart for display is
/// the one place that has to put it back together in the reader's calendar.
///
/// The identity head comes off with the date — a caller that wants the sentence
/// wants the sentence, and `(d4 supersedes d1)` in front of it would be four
/// tokens of bookkeeping in the brief. [`decisions_of`] is the same parse with
/// the head kept, and this is written in terms of it so there is one format.
pub fn decisions(body: &str) -> Vec<(String, String)> {
    decisions_of(body).into_iter().map(|d| (d.when, d.text)).collect()
}

#[derive(Debug, Clone, Default)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub tags: Vec<String>,
    pub status_raw: String,
    pub priority_raw: String,
    pub parent: Option<String>,
    /// `found_by:` — the row this one was found while doing: a **follow-up**,
    /// and never a sub-task (`wsp-345`). [`Self::parent`] is a row's own
    /// done-when, and `wsp done` refuses a parent with open sub-tasks; this
    /// records where the work came from and holds nothing open. Written by
    /// `wsp add --from <id>`. Optional in the front matter, as `after` is.
    pub found_by: Option<String>,
    /// `after:` — the tasks this one rests on: a **wait**, and never
    /// provenance. Who made a task is [`Self::parent`]; this says which
    /// finished work it needs before it starts. Read by the run to hold a
    /// member behind a member of its own group (`wsp-256`, compound
    /// `docs/ux-design.md` §19.8), and set, with its refusals, in
    /// [`crate::after`].
    ///
    /// On the task rather than on a list's membership, against the
    /// recommendation, because Ed asked for it there (compound-425 d6 Q-9):
    /// one edge, read by every list that holds both ends. The price is that a
    /// list ordering the two ends the other way refuses the edge.
    ///
    /// Optional in the front matter, as `caption` is, and with its cost: a
    /// wsp from before this drops it on its next write of the task, so the
    /// edge holds only once `wsp install` has followed the land.
    pub after: Vec<String>,
    pub created: String,
    pub updated: String,
    pub refs: Vec<String>,
    /// The line a glance reads, when somebody wrote one — `wsp caption`,
    /// `wsp add --caption`. Absent is not blank: [`crate::caption::of_task`]
    /// derives one from the title, and every reader goes through it.
    ///
    /// Optional in the front matter, so the schema stays 1. A wsp from before
    /// this reads past it and **drops it on its next write** of the task, since
    /// `to_doc` writes the fields it knows; `wsp install` after the land is
    /// what keeps an authored caption.
    pub caption: Option<String>,
    /// `workspace:` — `shared:<name>` where the record lives in a shared
    /// workspace (wsp-169); absent is private, and a private record is written
    /// without the key, so nothing stored before workspaces changes a byte.
    pub workspace: WorkspaceId,
    /// `for:` — the user this record is allocated to (`wsp allocate`), where
    /// it is shared; absent is nobody, and nothing is written for it.
    pub for_user: Option<String>,
    pub body: String,
}

/// A task without its prose: every front-matter field, and the names of the
/// `##` sections its body has — what `wsp ls`, `next` and the like read, and
/// what the store's persisted index holds (`wsp-320`, the design in that
/// row's Details).
///
/// **A type of its own, not a [`Task`] with an empty body**, so that no reader
/// can mistake "not read" for "empty": a function that needs the prose has to
/// ask for the task, and the compiler says so. [`TaskHead::bodiless`] is the
/// one crossing back, for readers that take `&[Task]` and read front matter
/// alone, and its name says what it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskHead {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub tags: Vec<String>,
    pub status_raw: String,
    pub priority_raw: String,
    pub parent: Option<String>,
    /// As [`Task::found_by`].
    pub found_by: Option<String>,
    pub after: Vec<String>,
    pub created: String,
    pub updated: String,
    pub refs: Vec<String>,
    pub caption: Option<String>,
    /// As [`Task::workspace`].
    pub workspace: WorkspaceId,
    /// As [`Task::for_user`].
    pub for_user: Option<String>,
    /// The body's `## ` headings, in order, so a reader can tell which tasks
    /// carry a `## Verification` or a `## Legs` without opening any of them.
    pub sections: Vec<String>,
}

impl TaskHead {
    pub fn of(t: &Task) -> TaskHead {
        TaskHead {
            id: t.id.clone(),
            title: t.title.clone(),
            project: t.project.clone(),
            tags: t.tags.clone(),
            status_raw: t.status_raw.clone(),
            priority_raw: t.priority_raw.clone(),
            parent: t.parent.clone(),
            found_by: t.found_by.clone(),
            after: t.after.clone(),
            created: t.created.clone(),
            updated: t.updated.clone(),
            refs: t.refs.clone(),
            caption: t.caption.clone(),
            workspace: t.workspace.clone(),
            for_user: t.for_user.clone(),
            sections: t
                .body
                .lines()
                .filter_map(|l| l.strip_prefix("## "))
                .map(|h| h.trim().to_string())
                .collect(),
        }
    }

    pub fn status(&self) -> Status {
        Status::parse(&self.status_raw).unwrap_or(Status::Todo)
    }

    pub fn priority(&self) -> Priority {
        Priority::parse(&self.priority_raw).unwrap_or(Priority::Normal)
    }

    /// Whether the body has a `## <name>` heading — matched as
    /// [`section_of`] matches it, without regard to case.
    pub fn has_section(&self, name: &str) -> bool {
        self.sections.iter().any(|s| s.eq_ignore_ascii_case(name))
    }

    /// This head as a [`Task`] whose body is empty because it **was not read**.
    ///
    /// Only for a reader that takes `&[Task]` and reads front matter alone —
    /// `ls`'s rows, `next`'s choosing, a parent's counts — and never for one
    /// that reads a section, a log or a note: that reader must ask the store
    /// for the task. The name is the warning, at every call.
    pub fn bodiless(&self) -> Task {
        Task {
            id: self.id.clone(),
            title: self.title.clone(),
            project: self.project.clone(),
            tags: self.tags.clone(),
            status_raw: self.status_raw.clone(),
            priority_raw: self.priority_raw.clone(),
            parent: self.parent.clone(),
            found_by: self.found_by.clone(),
            after: self.after.clone(),
            created: self.created.clone(),
            updated: self.updated.clone(),
            refs: self.refs.clone(),
            caption: self.caption.clone(),
            workspace: self.workspace.clone(),
            for_user: self.for_user.clone(),
            body: String::new(),
        }
    }

    /// The form the persisted index keeps it in.
    pub fn to_json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({
            "id": self.id, "title": self.title, "project": self.project, "tags": self.tags,
            "status": self.status_raw, "priority": self.priority_raw, "parent": self.parent,
            "after": self.after, "created": self.created, "updated": self.updated,
            "refs": self.refs, "caption": self.caption, "sections": self.sections,
        });
        // Only where shared, as the file does: an entry written before
        // workspaces reads the same as one written after for a private row.
        if !self.workspace.is_private() {
            v["workspace"] = serde_json::Value::String(self.workspace.to_string());
        }
        if let Some(u) = &self.for_user {
            v["for"] = serde_json::Value::String(u.clone());
        }
        // Only where there is one, so an index written before `wsp-345`
        // reads the same.
        if let Some(f) = &self.found_by {
            v["found_by"] = serde_json::Value::String(f.clone());
        }
        v
    }

    /// Read back from [`TaskHead::to_json`]; `None` for anything that is not
    /// exactly that shape, which the index reads as an entry to rebuild.
    pub fn from_json(v: &serde_json::Value) -> Option<TaskHead> {
        let s = |k: &str| v.get(k)?.as_str().map(str::to_string);
        let opt = |k: &str| -> Option<Option<String>> {
            match v.get(k)? {
                serde_json::Value::Null => Some(None),
                serde_json::Value::String(x) => Some(Some(x.clone())),
                _ => None,
            }
        };
        let list = |k: &str| -> Option<Vec<String>> {
            v.get(k)?.as_array()?.iter().map(|x| x.as_str().map(str::to_string)).collect()
        };
        Some(TaskHead {
            id: s("id")?,
            title: s("title")?,
            project: opt("project")?,
            tags: list("tags")?,
            status_raw: s("status")?,
            priority_raw: s("priority")?,
            parent: opt("parent")?,
            found_by: s("found_by"),
            after: list("after")?,
            created: s("created")?,
            updated: s("updated")?,
            refs: list("refs")?,
            caption: opt("caption")?,
            workspace: s("workspace").and_then(|w| w.parse().ok()).unwrap_or_default(),
            for_user: s("for"),
            sections: list("sections")?,
        })
    }
}

thread_local! {
    static TASK_PARSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many task records this thread has built from a parsed file
/// ([`Task::from_doc`]), ever. A test reads it before and after a pass to hold
/// that a pass over a store nobody touched parses nothing (`wsp-763`).
pub fn task_parses() -> u64 {
    TASK_PARSES.with(|n| n.get())
}

impl Task {
    pub fn new(title: &str, id: &str) -> Task {
        let now = util::now_iso();
        Task {
            id: id.to_string(),
            title: title.to_string(),
            status_raw: "todo".into(),
            priority_raw: "normal".into(),
            created: now.clone(),
            updated: now,
            ..Default::default()
        }
    }

    pub fn status(&self) -> Status {
        Status::parse(&self.status_raw).unwrap_or(Status::Todo)
    }

    pub fn priority(&self) -> Priority {
        Priority::parse(&self.priority_raw).unwrap_or(Priority::Normal)
    }

    pub fn set_status(&mut self, s: Status) {
        self.status_raw = s.as_str().to_string();
        self.touch();
    }

    pub fn touch(&mut self) {
        self.updated = util::now_iso();
    }

    /// Append a timestamped line under a `## Log` heading.
    ///
    /// Through [`append_dated`] rather than by writing to the end of the body,
    /// which is the same thing only while `Log` is last. In a body carrying a
    /// heading the schema does not know about it was not, and every entry
    /// written went under that heading instead — a log that had stopped being
    /// the log without anything failing.
    pub fn log(&mut self, line: &str) {
        crate::log::append(self, line);
    }

    /// The question a `wsp block` left behind, if it can still be found.
    ///
    /// `block` records it as a `blocked: …` line in the task's log. The last one
    /// wins — a task blocked twice is waiting on the second question. The date
    /// is stepped over rather than matched, because [`Task::log`] is what writes
    /// it; anything that is not `- <stamp> blocked: …` is somebody else's log
    /// line and is not treated as one.
    pub fn blocked_question(&self) -> Option<String> {
        self.section("Log")?.lines().rev().find_map(|l| {
            let (_stamp, rest) = l.trim().strip_prefix("- ")?.split_once(' ')?;
            let q = rest.strip_prefix("blocked:")?.trim();
            (!q.is_empty()).then(|| q.to_string())
        })
    }

    /// The paths the row's own words name — its overview and its packet — that
    /// read as files of a repository: a `/` in them and an extension, or `.rs`.
    /// Relative only; a URL, `..`, `~` or an absolute path is somewhere else.
    /// What a multi-root project picks the row's root by (`Index::root_for`).
    pub fn named_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in ["Overview", "Packet"] {
            paths_in(&self.section(name).unwrap_or_default(), &mut out);
        }
        out
    }

    /// The words of the overview and packet that read as a place on disk, a
    /// directory (`crates/ledger`) as much as a file, relative or absolute.
    /// Which of them exist is the reader's to say (`Index::root_holding`):
    /// they show a row is its own project's, never that it is another's.
    pub fn named_places(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in ["Overview", "Packet"] {
            for word in self.section(name).unwrap_or_default().split_whitespace() {
                let w = bare_word(word).trim_end_matches('/');
                if w.contains('/') && !w.contains("://") && !w.split('/').any(|s| s == "..") && !out.iter().any(|o| o == w) {
                    out.push(w.to_string());
                }
            }
        }
        out
    }

    /// The text under `## <name>`, heading excluded.
    pub fn section(&self, name: &str) -> Option<String> {
        section_of(&self.body, name)
    }

    /// Whether a half-remembered phrase is anywhere in this task: its title,
    /// its id, or its prose.
    ///
    /// The prose is not an extra — it is where most of what distinguishes one
    /// task from another lives. Titles here run to a clause; the paragraph
    /// under `## Overview` is what says which reverb, which pane, which of the
    /// four things called "sync". A search over titles alone would answer
    /// confidently and wrongly, which is worse than not searching.
    ///
    /// One phrase, matched whole, rather than words matched separately.
    /// `wsp find tuning table` means the two words in that order, which is how
    /// a phrase you half-remember comes back to you. Splitting them would make
    /// this a query language with an implied `AND` nobody typed, and the word
    /// Ed used was "basic".
    ///
    /// Case-folded ASCII-only, like the tag picker: the store's vocabulary is
    /// English and a `to_lowercase` per task per keystroke is the panel's live
    /// filter paying for Turkish dotless i.
    pub fn matches(&self, needle: &str) -> bool {
        let n = needle.trim().to_ascii_lowercase();
        if n.is_empty() {
            return true;
        }
        self.title.to_ascii_lowercase().contains(&n)
            || self.id.to_ascii_lowercase().contains(&n)
            || self.body.to_ascii_lowercase().contains(&n)
    }

    /// The prose that put this row in the list, for a hit whose title does not
    /// say why it is one.
    ///
    /// A list of titles that match nothing you typed is a list you have to open
    /// one by one. This is the sentence the search actually landed in, which is
    /// usually the whole of the answer to "which of these is the one".
    ///
    /// A window around the match rather than the head of the line, and that is
    /// the whole of what is fiddly here. Prose in this store is hard-wrapped at
    /// about eighty columns, so the phrase is as likely to be at the end of the
    /// line as the start — printing the first seventy characters cut off the
    /// word the reader typed on four of the first five hits it was tried on.
    /// The window slides just far enough, and only to a space, so it opens on a
    /// word rather than mid-syllable.
    ///
    /// Through [`localise_dates`] because a hit can land in the log, and a
    /// window forty characters wide that opens with twenty of stored stamp is
    /// the search failing at the one job described above. One copy of the body
    /// per task searched, which is nothing beside the scan that found it.
    pub fn prose_line(&self, needle: &str, width: usize) -> Option<String> {
        let n = needle.trim().to_ascii_lowercase();
        if n.is_empty() {
            return None;
        }
        let body = localise_dates(&self.body);
        let line = body
            .lines()
            .map(|l| l.trim_start_matches(['#', '-', '*', ' ']).trim_end())
            .find(|l| l.to_ascii_lowercase().contains(&n))?;

        let chars: Vec<char> = line.chars().collect();
        if chars.len() <= width {
            return Some(line.to_string());
        }
        // Where the match sits, in characters rather than bytes: the window is
        // measured in what a terminal draws.
        let at = line.to_ascii_lowercase().find(&n).unwrap_or(0);
        let at = line[..at].chars().count();
        // Room for the match and a little of what leads into it. `end` first,
        // so a match near the end of the line pulls the window rather than
        // being clipped by it.
        let end = (at + n.chars().count() + width / 3).min(chars.len());
        let mut start = end.saturating_sub(width);
        if start > 0 {
            // To the next space, so the snippet opens on a whole word.
            start += chars[start..at.max(start)].iter().position(|c| *c == ' ').map_or(0, |i| i + 1);
        }
        let mut out = String::new();
        if start > 0 {
            out.push('…');
        }
        out.extend(chars[start..end].iter());
        if end < chars.len() {
            out.push('…');
        }
        Some(out)
    }

    pub fn from_doc(doc: &Doc, fallback_id: &str) -> Task {
        TASK_PARSES.with(|n| n.set(n.get() + 1));
        Task {
            id: doc.opt("id").unwrap_or_else(|| fallback_id.to_string()),
            title: doc.str("title"),
            project: doc.opt("project"),
            tags: doc.list("tags"),
            status_raw: doc.opt("status").unwrap_or_else(|| "todo".into()),
            priority_raw: doc.opt("priority").unwrap_or_else(|| "normal".into()),
            parent: doc.opt("parent"),
            found_by: doc.opt("found_by").filter(|f| !f.trim().is_empty()),
            after: doc.list("after"),
            created: doc.str("created"),
            updated: doc.str("updated"),
            refs: doc.list("refs"),
            caption: doc.opt("caption"),
            workspace: workspace_of_doc(doc),
            for_user: for_of_doc(doc),
            body: doc.body.clone(),
        }
    }

    pub fn to_doc(&self) -> Doc {
        let mut d = Doc::default();
        d.set_str("id", &self.id);
        d.set_str("title", &self.title);
        d.set_str("project", self.project.as_deref().unwrap_or(""));
        d.set_list("tags", &self.tags);
        d.set_str("status", &self.status_raw);
        d.set_str("priority", &self.priority_raw);
        if let Some(p) = &self.parent {
            d.set_str("parent", p);
        }
        if let Some(f) = &self.found_by {
            d.set_str("found_by", f);
        }
        // Only where there is one, as `parent`: nearly every task has none,
        // and an empty line in each of them is noise in every diff of the store.
        if !self.after.is_empty() {
            d.set_list("after", &self.after);
        }
        d.set_str("created", &self.created);
        d.set_str("updated", &self.updated);
        d.set(fm_key_refs(), Val::L(self.refs.clone()));
        if let Some(c) = self.caption.as_deref().filter(|c| !c.trim().is_empty()) {
            d.set_str("caption", c);
        }
        set_workspace(&mut d, &self.workspace);
        set_for(&mut d, &self.for_user);
        d.set_str("schema", SCHEMA);
        d.body = self.body.clone();
        d
    }

    pub fn render(&self) -> String {
        fm::emit(&self.to_doc())
    }

    pub fn json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({
            "id": self.id,
            "title": self.title,
            "project": self.project,
            "tags": self.tags,
            "status": self.status().as_str(),
            "priority": self.priority().as_str(),
            "parent": self.parent,
            "after": self.after,
            "created": self.created,
            "updated": self.updated,
            "refs": self.refs,
            "caption": crate::caption::of_task(self).json(),
        });
        // Only on a follow-up, so every other row's JSON is what it was.
        if let Some(f) = &self.found_by {
            v["found_by"] = serde_json::Value::String(f.clone());
        }
        v
    }
}

fn fm_key_refs() -> &'static str {
    "refs"
}

/// A machine wsp can run agents on — an executor, reached over SSH from the
/// seat you are sitting at.
///
/// Durable and committed, one file per machine exactly as a project is,
/// because which machines exist is a fact about the setup rather than about
/// this afternoon. What is *live* about a machine — reachable, last seen,
/// which socket the daemon forwarded it to — is state and lives in
/// `machines.json`, so a machine that has gone away is still a row with a
/// last-seen on it rather than a hole in the list.
///
/// [`Machine::ssh`] is a `Host` alias out of `~/.ssh/config` and never an
/// address. wsp does not parse ssh config, does not learn a hostname and has
/// no idea a tailnet exists; that ignorance is the seam Tailscale plugs into,
/// and keeping it is why "make a machine reachable" is somebody else's problem
/// and not a wsp feature.
#[derive(Debug, Clone, Default)]
pub struct Machine {
    /// The file stem, and the suffix on a host-qualified id: `w0:p3@mb2`.
    pub name: String,
    /// A `Host` alias, not a hostname. See the struct docs.
    pub ssh: String,
    /// Where this machine's backend listens, in whatever words that backend
    /// uses. [`crate::place`]'s term, and opaque here for the same reason a
    /// [`crate::place::Seat`] is: nothing in the model reads it, and the
    /// adapter is the only thing entitled to know what it means. For backend it
    /// is an absolute path *on that machine* — what `ssh -L <here>:<there>`
    /// forwards — and for a backend reached over TCP it would be a host and a
    /// port without anything here changing.
    ///
    /// Written down rather than discovered, because `ssh -L` does not expand
    /// `~` on the remote side and asking the far machine for its `$HOME` would
    /// put a blocking round trip — to a machine that may be down — inside the
    /// daemon's tick.
    ///
    /// Empty means *the backend's own default*, and the backend supplies it:
    /// `place_backend::mirrored_socket` is backend's, the mirrored-path assumption
    /// that is right while paths mirror and is exactly what a Linux executor
    /// breaks. It used to be defaulted here, which put a `crate::backend` call in
    /// the file that is meant to be nothing but durable entities (robustness-019).
    pub backend_at: String,
    /// Where trees and per-row state live on the far side
    /// (`docs/remote-agents.md` section 6): `<exec_dir>/trees/<row>`, the
    /// machine's Claude token at `<exec_dir>/claude-token`. Written down, not
    /// discovered, for `backend_at`'s reason. Empty until somebody says.
    pub exec_dir: String,
    /// The far `compound-sup`, as a path on that machine (a non-interactive ssh
    /// has a short `PATH`). Empty means the bare name.
    pub sup_at: String,
    /// `darwin` | `linux`, and whatever comes next. Free text: nothing branches
    /// on it yet, and a machine you cannot describe is still a machine.
    pub os: String,
    pub arch: String,
    /// `active` | `retired`. A retired machine is not deleted, because the
    /// agents that ran on it are in the log and a row with a last-seen reads
    /// better than a missing one.
    pub status: String,
    /// How many agents may be working on this machine at once. `None` is no
    /// number, which is what every machine has until somebody sets one.
    ///
    /// **It is here rather than on the worklist that wants it**, and that is
    /// the decision (`wsp-092` d2), not an accident of where the field fitted.
    /// Three reasons, all of them things that have already happened:
    ///
    /// 1. It is a fact about the *machine*. The `batch` and `fork` governors
    ///    were told *4 local, 4 remote, shared between two* by hand, and then
    ///    had to renegotiate it between themselves because nothing held it.
    ///    Two worklists each holding a number neither can honour is that same
    ///    renegotiation with a file behind it.
    /// 2. [`crate::sharing`] already measured what is scarce here and it is
    ///    not agents — *"four agents thinking cost nothing, and four agents
    ///    building is what saturates"* — and what it measured, it measured
    ///    per machine.
    /// 3. `data-018` is open and is exactly this question. A copy on the
    ///    worklist would be the second place it lives, which is the failure
    ///    the whole worklist design exists to stop.
    ///
    /// **What it does not do, said here so it is not assumed.** This counts
    /// agents, and `data-018` measured that the thing worth counting is
    /// *builds*: three heavy builds started independently on 2026-08-19 —
    /// two governors and one agent each deciding correctly, none able to see
    /// the other two — and `wsp spawn` began failing while it lasted. A cap
    /// on agents would not have stopped that, because the three were within
    /// any agent count anybody would have set. (The load averages recorded
    /// against that incident are load averages and not CPU: processes blocked
    /// on I/O are in them, every agent was still making progress, and the
    /// figure should not be requoted as saturation.) So this field is *where
    /// the number lives*, not the answer — the missing half is a governor
    /// being able to ask "may I build now" and be told no, and it stays open
    /// on `data-018`.
    ///
    /// The seat has no record here — see [`valid_machine_name`]'s caller in
    /// `cmd_machine::add` — so its own number lives in `seat.md`
    /// ([`crate::store::Store::seat_cap`], `wsp-231`), and that is the one the
    /// run honours: [`crate::room`] counts the seat's working agents against
    /// it. Every reader takes the cap as an [`Option<usize>`] rather than a
    /// [`Machine`] for that reason.
    pub agents: Option<usize>,
    /// How long a far seat may go unheard before its agent is held, in seconds
    /// (`docs/remote-agents.md` section 3). `None` is [`DEFAULT_LEASE`]; read it
    /// through [`Machine::lease_secs`]. Short, because the daemon's beat keeps it
    /// alive every [`crate::far::beat_every`]: a lease is how long a dead link is
    /// tolerated, not how long the agent may work.
    pub lease: Option<u32>,
    /// What a far seat does when the link is gone. Only `required` exists: the
    /// agent acts only while it can talk back. Empty is `required`. It is the
    /// field version 2 widens (section 4) and is a field now so that widening
    /// is a new word and not a new record shape.
    pub link: String,
    pub added: String,
    pub body: String,
}

/// What `link=` may be set to, or the sentence that says why not.
pub fn valid_link(word: &str) -> Result<(), String> {
    match word {
        LINK_REQUIRED => Ok(()),
        other => Err(format!(
            "link `{other}` is not a link mode — the only one is `required` (an agent acts only while it can talk back to the seat); the others are version 2 and are not built"
        )),
    }
}

/// The characters a machine name may use, and why it is not just a filename.
///
/// The name is the `@mb2` suffix on a host-qualified id, so anything that
/// could be mistaken for part of an id makes routing ambiguous: `@` would
/// nest, `:` is already *inside* a pane id — `w0:p3` is one id, not two — and
/// whitespace would split an argument on its way to `ssh`. Lowercase
/// alphanumerics, `-` and `_`, and nothing else.
///
/// Rejected rather than slugified, unlike a project slug. A project slug is
/// typed once and read by people; a machine name is typed into `--on` and
/// pasted out of an id, and silently answering to a different name than the
/// one you gave is how you end up with two machines you believe are one.
pub fn valid_machine_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("a machine needs a name".into());
    }
    if let Some(bad) = name.chars().find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-' || *c == '_')) {
        return Err(match bad {
            '@' => "`@` separates a machine from an id (w0:p3@mb2) and cannot be in the name".into(),
            ':' => "`:` is already inside a pane id (w0:p3 is one id) and cannot be in the name".into(),
            c if c.is_ascii_uppercase() => format!("`{c}`: machine names are lowercase"),
            c => format!("`{c}`: machine names are lowercase letters, digits, `-` and `_`"),
        });
    }
    Ok(())
}

impl Machine {
    pub fn new(name: &str, ssh: &str) -> Machine {
        Machine {
            name: name.to_string(),
            ssh: ssh.to_string(),
            status: "active".into(),
            added: util::now_iso(),
            ..Default::default()
        }
    }

    pub fn from_doc(doc: &Doc, fallback_name: &str) -> Machine {
        let name = doc.opt("name").unwrap_or_else(|| fallback_name.to_string());
        Machine {
            // An `ssh` that was never written defaults to the name, which is
            // the case where the `Host` alias and the machine are called the
            // same thing — the common one, and the one worth not having to say
            // twice.
            ssh: doc.opt("ssh").unwrap_or_else(|| name.clone()),
            name,
            // No default, and no reading of the old `backend_sock` key either: a
            // fallback here would be this file naming a backend again, which is
            // the whole of what robustness-019 was about. Nothing on disk carries
            // the old key — the field was a day old and no store had a machines
            // directory in it — so the migration is a rename and not a read.
            backend_at: doc.str("backend_at"),
            exec_dir: doc.str("exec_dir"),
            sup_at: doc.str("sup_at"),
            os: doc.str("os"),
            arch: doc.str("arch"),
            status: doc.opt("status").unwrap_or_else(|| "active".into()),
            // Absent, empty and unreadable all mean *no cap*, which is the
            // state every machine is in until somebody decides a number. A
            // default here would be this file inventing a policy, and a
            // rejected file would be a hand-edit that stops the daemon
            // reaching a machine over a typo in a field nothing dials.
            agents: doc.opt("agents").and_then(|v| v.trim().parse().ok()).filter(|n| *n > 0),
            // Unreadable is the default, for `agents`' reason.
            lease: doc.opt("lease").and_then(|v| v.trim().parse().ok()).filter(|n| *n > 0),
            link: doc.str("link"),
            added: doc.str("added"),
            body: doc.body.clone(),
        }
    }

    /// The lease in seconds: what is set, or [`DEFAULT_LEASE`].
    pub fn lease_secs(&self) -> u32 {
        self.lease.unwrap_or(DEFAULT_LEASE)
    }

    pub fn to_doc(&self) -> Doc {
        let mut d = Doc::default();
        d.set_str("name", &self.name);
        d.set_str("ssh", &self.ssh);
        d.set_str("backend_at", &self.backend_at);
        // Only when there is one, like `agents`: records written before these
        // existed stay byte-for-byte what they were.
        if !self.exec_dir.is_empty() {
            d.set_str("exec_dir", &self.exec_dir);
        }
        if !self.sup_at.is_empty() {
            d.set_str("sup_at", &self.sup_at);
        }
        d.set_str("os", &self.os);
        d.set_str("arch", &self.arch);
        d.set_str("status", &self.status);
        // Written only when there is one, unlike the fields above it: an
        // `agents:` on every machine file would say "somebody thought about
        // this and chose no limit" about records written before the field
        // existed.
        if let Some(n) = self.agents {
            d.set_str("agents", &n.to_string());
        }
        // Both only when set, like `agents`.
        if let Some(n) = self.lease {
            d.set_str("lease", &n.to_string());
        }
        if !self.link.is_empty() {
            d.set_str("link", &self.link);
        }
        d.set_str("added", &self.added);
        d.set_str("schema", SCHEMA);
        d.body = self.body.clone();
        d
    }

    pub fn is_active(&self) -> bool {
        self.status != "retired"
    }

    pub fn render(&self) -> String {
        fm::emit(&self.to_doc())
    }
}

// ---- worklists --------------------------------------------------------
//
// Every item below carried `#[allow(dead_code)]` while its callers were still
// a group away. The record was built one group ahead of the verbs that read it
// — `worklist` group 1 against groups 2 to 5 — deliberately, because everything
// after this types against these shapes and a shape changed later is four
// rebuilds. `cmd_worklist` is the caller, and the markers came off with it, one
// item at a time rather than as a blanket allow over the record that would go
// on hiding a genuinely dead function years from now.
//
// None is left. The last two named `wsp worklist next` and `go|hold|done` as
// the callers they were waiting for, and both have landed — which is the whole
// discipline working: a marker with no named caller is a dead item nobody has
// admitted to yet, and a marker whose caller arrives comes off with it.

/// Where a worklist is, and it is the only state the file holds.
///
/// Four words, all of them a *decision* somebody took: to start it, to stop
/// starting things, to be finished with it. Where the run is up to is not here
/// and is never written — the position is the first group not finished, read
/// off the tasks and off git, and a status you can compute cannot go stale.
/// The `batch` handbook is the evidence: its written table disagreed with what
/// was actually happening inside an hour, while the membership stayed true.
///
/// `held` and `done` are not the same stop. `held` is this run halted with
/// groups still ahead of it; `done` is somebody saying there is nothing left
/// to want from it. Collapsing them would lose the only distinction a reader
/// looking at a stalled list actually needs.
///
/// **`parked` is a third stop, and it is a person's rather than a barrier's.**
/// `wsp-173`: native-window was paused by Ed's word on 2026-10-05 and the only
/// verb there was `hold`, which told its seat the run "was held at its
/// barrier" — nobody had checked that barrier — and whose only way back is
/// `go`, which on a list standing at a barrier *passes* it. That is what
/// happened to wsp-process group 3 the same day: a governor meant to resume and
/// passed the group unchecked. So a pause has its own word and its own way
/// back, `resume`, which returns the list to `running` and records nothing on
/// any group; the position is derived, so the barrier it stood at is still the
/// one standing there, still owed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorklistStatus {
    Draft,
    Running,
    Held,
    Parked,
    Done,
}

impl WorklistStatus {
    pub fn parse(s: &str) -> Option<WorklistStatus> {
        match s.trim().to_ascii_lowercase().as_str() {
            // The words of wsp-382's six statuses fold onto the five this
            // enum has: `init` is the draft, `planned` is a draft somebody
            // has planned (the stored word is kept — see
            // [`Worklist::list_status`]), `executing` is the run, and
            // `complete`/`cancelled` are the run being over.
            "draft" | "init" | "planned" => Some(WorklistStatus::Draft),
            "running" | "executing" => Some(WorklistStatus::Running),
            "held" | "hold" => Some(WorklistStatus::Held),
            // The task vocabulary's spellings, because `parked` is the task
            // status this one matches and somebody will type either.
            "parked" | "park" | "paused" | "pause" => Some(WorklistStatus::Parked),
            "done" | "closed" | "complete" | "cancelled" | "canceled" => Some(WorklistStatus::Done),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            WorklistStatus::Draft => "draft",
            WorklistStatus::Running => "running",
            WorklistStatus::Held => "held",
            WorklistStatus::Parked => "parked",
            WorklistStatus::Done => "done",
        }
    }

    /// Running is the state everything else keys on: a task may be in at most
    /// one *running* worklist, routing tries a running worklist's seat first,
    /// and only a running list has a barrier to wait at. Draft, held and done
    /// lists are plans, and a task may be in as many of those as somebody
    /// cares to plan it into.
    ///
    /// The editing verbs deliberately do not use it — their question is whether
    /// the run has *begun*, and `held` freezes a group exactly as `running`
    /// does, so `!= Draft` is the honest test there and this would have been
    /// the convenient wrong one. `worklist::passed_by_running` is the caller
    /// that wants it read literally, and the seat routing will be the next.
    pub fn is_running(&self) -> bool {
        *self == WorklistStatus::Running
    }
}

/// One group in the queue: what may run at the same time, and what has to be
/// read before the barrier behind it opens.
///
/// **The ordinal is not here**, because the ordinal is the position: it is the
/// index in the queue, rewritten on every write, and a group reference
/// (`--group 3`) is typed and used inside a minute. Storing a stable id would
/// buy a handle nothing keeps. What it costs is that a log line saying "group
/// 3 passed" reads wrong once a group is inserted above it, which is why the
/// log names the *members*.
///
/// Mutual exclusion is not a field either, and that is the concept this shape
/// removes: two tasks that touch the same file must not be in one group, which
/// is advice about how to compose a group rather than machinery. It is what
/// produced zero land-time conflicts across fifteen agents, and it needs no
/// primitive to keep saying so.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Group {
    /// `id:` — the group's name for good, `wsp-254`: given when the group is
    /// made, never given to another, and unchanged by a group put in ahead of
    /// it. The ordinal is a position and is not one: compound-370's follow-up
    /// made gpui-migration's planned group 4 into group 5, so a selection
    /// saved as group 4 named the wrong group a minute later.
    ///
    /// `None` only between a parse and [`Worklist::groups`], which numbers
    /// what the file does not, and on a group a verb has just built, which
    /// [`Worklist::set_groups`] numbers on the way out. See [`number`].
    ///
    /// **A wsp from before this reads the line as more members**, the hazard
    /// [`Self::member_agents`] documents.
    pub id: Option<u32>,
    /// Task ids, referenced and not owned: a member stays in whatever project
    /// it lives in, which is the whole point of a worklist sitting outside
    /// one. The `batch` moved 26 tasks into a project and back out again for
    /// want of this.
    pub members: Vec<String>,
    /// `caption:` — the group's line for a glance, empty where nobody wrote
    /// one and [`crate::caption::of_group`] names it by its members. One line
    /// and never wrapped: [`crate::caption::LIMIT`] fits the column, and a
    /// continuation would be read back as more members.
    ///
    /// **A wsp from before this reads the line as more members**, the hazard
    /// [`Self::member_agents`] documents: `caption:` and every word after it
    /// would become ids. `wsp install` after the land, before a caption is
    /// written on a list an older binary still runs.
    pub caption: String,
    /// `xN`: a cap on *the work*, not a budget — "only two of these at once,
    /// they sit near each other". Absent means as many as the machine allows,
    /// which is what every group in all three hand-run lists actually wanted.
    /// The agent budget is a fact about the machine and lives there; the
    /// effective number is the smaller of the two.
    pub cap: Option<usize>,
    /// The prose read at the barrier after this group, empty where there is
    /// none. Not a predicate: `fork`'s real rule was *"if any of the three
    /// goes badly, flag and stop rather than push through"*, which no boolean
    /// expresses. What wsp contributes is the obligation to write a sentence,
    /// not the judgement in it.
    ///
    /// A start condition on the next group is this, read at the same barrier
    /// by the same reader, which is why there is one field and not two.
    pub stop: String,
    /// The sentence somebody wrote to pass the barrier after this group, empty
    /// until they have. Written by `wsp worklist go` and by nothing else.
    ///
    /// **This is written state on a record whose whole design is that its
    /// position is derived, and it belongs here for the same reason `status`
    /// does: it is a decision, not a computation.** The position is arithmetic
    /// over the tasks and over git and can never go stale; a verdict is a
    /// judgement about prose — *"if any of the three goes badly, flag and stop
    /// rather than push through"* — which nothing can recompute and nothing
    /// else records. `wsp worklist next` has to know whether it was given
    /// before it will name the next group, so it has to be readable back.
    ///
    /// Beside [`Self::stop`] rather than in the log, because the two are one
    /// exchange: the stop condition is the question and this is the answer to
    /// it, and an answer filed away from its question is one a reader has to
    /// reassemble. It also survives renumbering, which a log line naming an
    /// ordinal would not — it travels with the group, and the ordinal is only
    /// ever a position.
    ///
    /// Barrier *zero* has no group to carry one, and needs none: the start
    /// condition for group 1 is the worklist's own `## Overview`, and the
    /// decision to pass it is the list's `status` moving off `draft`. One
    /// written fact per barrier, and no barrier with two.
    pub verdict: String,
    /// `verdict-caption:` — the verdict's tail, the reason a glance reads
    /// after the `passed` wsp puts in front (`wsp-241`). Written with
    /// [`Self::verdict`] and never alone; empty on every verdict written
    /// before captions, which reads as its date and length instead.
    ///
    /// A line of its own rather than a clause inside `verdict:`, which is a
    /// paragraph that wraps: a caption is one line and is read without it.
    /// An older binary reads the line as members, as it does `caption:`.
    pub verdict_caption: String,
    /// What each member put on the trunk, recorded by `wsp worklist go` at the
    /// moment it passed the barrier — one entry per member, in member order:
    /// the merge commit, the files that land touched, and [`Landed::commit`]
    /// of `None` where the reflog could not place it at all.
    ///
    /// **Written state on a derived record, and it passes the same test
    /// `verdict` does, for a different reason.** A verdict is written because
    /// a judgement is not a computation. This is a *fact*, but its evidence is
    /// destroyed by the act that makes it due: the association between a
    /// member and its commits is the branch name, and `go` deletes the branch
    /// — through the sweep — in the same call that writes this. What survives
    /// is the trunk's local reflog: machine-local, carried by no clone, gone
    /// at gc. After the barrier there is nothing durable left to compute it
    /// from, so it is recorded at the one moment it is in hand. The commits
    /// themselves are permanent; *which member wrote which* was not, until
    /// this field.
    ///
    /// Beside the verdict rather than in the log, for the same reason the
    /// verdict is: the two are one exchange with the barrier, they travel with
    /// the group across renumbering, and a fact filed away from the group it
    /// belongs to is one a reader has to reassemble.
    pub landed: Vec<Landed>,
    /// `agent:` — who runs this group, and whether wsp runs it at all. Empty
    /// is a group run by hand, which is every group written before `wsp-134`;
    /// otherwise a [`Policy`], and wsp itself spawns the members, a verifier
    /// per member, and the agent that checks the barrier, all on this one
    /// policy. See `crate::cycle`.
    ///
    /// One line for all three and not a verifier's line beside the members',
    /// because the override it exists to carry is a floor on the whole group
    /// — group 16 of ux-revamp ran on opencode *only* — and a floor written
    /// twice is a floor one of whose copies is eventually forgotten.
    ///
    /// Set when the group is created (`wsp worklist add --agent`), and
    /// inherited from the group before it when nothing is said, so a list
    /// that runs on opencode goes on running on opencode.
    pub agent: String,
    /// `agent <member>: …` — a member that runs on something other than the
    /// group's line, keyed by member id. `wsp-150`.
    ///
    /// The group's line stays the default and the floor this carries is an
    /// exception to it, not a second floor: one claude member beside opencode
    /// ones used to need a group of its own, which cost a barrier and made two
    /// pieces of work that touch nothing in common wait on each other. The
    /// member's verifier runs on the member's line too — `wsp-134` d1 (C), a
    /// verifier on the kind the work ran on — and the barrier check, which
    /// reads the group as a whole, on the group's.
    ///
    /// Whether wsp runs the group at all is still the group's line alone: a
    /// member's line under a `manual` group is kept and does nothing until the
    /// group is turned on.
    ///
    /// **A wsp from before this reads these lines as more members**, since
    /// every line it does not know folds into whatever block it is in, and no
    /// spelling escapes that. Seen on 2026-10-04: an old binary took
    /// `demo-002:` for a member, title-matched it to that member's verifier,
    /// and started a verifier on the verifier. `wsp install` after the land is
    /// what makes a list carrying one safe to run.
    pub member_agents: BTreeMap<String, String>,
    /// Every check of the barrier after this group, oldest first: `wsp-230`'s
    /// record of a check that has no row. See [`crate::barrier`].
    pub checks: Vec<crate::checks::Check>,
    /// `stop-checks:` — the mechanical part of the stop condition: commands
    /// whose exit code is the answer, one item each in the form of a project's
    /// `## Checks` (`name (limit): command`). wsp runs them with the barrier's
    /// suite, and a stop with no prose beside them needs no agent to read it
    /// (`wsp-326`).
    ///
    /// **A wsp from before this reads the lines as more members**, the hazard
    /// [`Self::member_agents`] documents: `wsp install` after the land, before
    /// a list carrying one is run by an older binary.
    pub stop_checks: Vec<String>,
    /// `kind:` — what the group is for (`contract`, `components`, `wiring`,
    /// `insitu`), empty where nobody said. The barrier's scope follows it
    /// (`wsp-431`, [`crate::scope`]): empty runs the full suite as ever.
    ///
    /// **A wsp from before this reads the line as more members**, the hazard
    /// [`Self::member_agents`] documents: `wsp install` before a list carrying
    /// one is run by an older binary.
    pub kind: String,
    /// `together:` — the group's members must be seated at once, so the list
    /// does not start until the group's whole width and one more are free
    /// (`wsp-584`). Absent is the default: a planned list starts when one place
    /// is free and the members start as places free, up to `xN`.
    ///
    /// **A wsp from before this reads the line as more members**, the hazard
    /// [`Self::member_agents`] documents.
    pub together: bool,
    /// `weight:` — `light` or `heavy`, what every member of the group counts as
    /// under the seat's cap (`wsp-601`), beating the project's `light:`. Empty
    /// is the project's say. A light row counts half a place.
    ///
    /// **A wsp from before this reads the line as more members**, the hazard
    /// [`Self::member_agents`] documents.
    pub weight: String,
    /// `weight <member>: light|heavy` — one member's own, beating the group's.
    /// The same hazard.
    pub member_weights: BTreeMap<String, String>,
}

/// Whether a `weight:` word says light (`Some(true)`), heavy (`Some(false)`),
/// or nothing a cap can use.
pub fn weight_word(word: &str) -> Option<bool> {
    match word.trim() {
        "light" => Some(true),
        "heavy" => Some(false),
        _ => None,
    }
}

impl Group {
    /// What the list says of `member`'s weight: its own line, else the group's.
    /// `Some(true)` is light, `Some(false)` is heavy, `None` leaves it to the
    /// project's declaration.
    pub fn light_for(&self, member: &str) -> Option<bool> {
        self.member_weights.get(member).and_then(|w| weight_word(w)).or_else(|| weight_word(&self.weight))
    }
}

/// Who a group runs on: the kind, and optionally the model and the effort,
/// written `agent: <kind> [<model>] [<effort>]`.
///
/// `manual` is a policy that says *wsp does not run this group*, spelled out
/// so a list can turn the loop off for one group without deleting the line
/// the next group would otherwise inherit an automatic policy past.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub kind: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// Whether a word is one of the five efforts — the closed set a tier is
/// read by, since model names are open-ended.
///
/// Kept public as the fixed-answer half; kind-aware callers use
/// `agent_kind::efforts_of(kind)` instead.
#[allow(dead_code)]
pub fn is_effort(word: &str) -> bool {
    matches!(word, "low" | "medium" | "high" | "xhigh" | "max")
}

impl Policy {
    /// The line as written, or `None` for a group wsp does not run: empty,
    /// or [`MANUAL`].
    ///
    /// Effort is recognised by its word, and anything else after the kind is
    /// the model — model names are open-ended (`opencode/…-free`, `opus[1m]`)
    /// and the efforts are five words, so the closed set is the one to match.
    pub fn parse(line: &str) -> Option<Policy> {
        let mut toks = line.split_whitespace();
        let kind = toks.next()?;
        if kind == MANUAL {
            return None;
        }
        let mut p = Policy { kind: kind.to_string(), model: None, effort: None };
        let efforts = agent_kind::efforts_of(kind);
        let is_effort = |t: &str| efforts.contains(&t);
        for t in toks {
            match is_effort(t) {
                true => p.effort = Some(t.to_string()),
                false => p.model = Some(t.to_string()),
            }
        }
        Some(p)
    }

    /// The flags `wsp spawn` takes for this policy, after `--agent`.
    /// The policy as a verification entry records what a pass ran on:
    /// `claude`, `claude opus`, `claude opus/high`.
    pub fn label(&self) -> String {
        let mut out = self.kind.clone();
        if let Some(m) = &self.model {
            out.push(' ');
            out.push_str(m);
        }
        if let Some(e) = &self.effort {
            out.push_str(if self.model.is_some() { "/" } else { " " });
            out.push_str(e);
        }
        out
    }

    /// The inverse of [`Policy::label`]: what a verification pass or a barrier
    /// check records it ran on, read back into its three halves for `wip`
    /// (`wsp-248`).
    ///
    /// Not [`Policy::parse`], whose line keeps the effort a word of its own:
    /// `label` joins it to the model with `/`, and an opencode model has `/`
    /// in it already (`openrouter/some-model`). So the effort is taken off
    /// the last `/` only when what follows is one of the five words, which
    /// leaves a slashed model with no effort whole. A space-separated effort
    /// is read too — it is what `parse` writes, and a hand-made entry would.
    pub fn of_label(label: &str) -> Option<Policy> {
        let mut toks = label.split_whitespace();
        let mut p = Policy { kind: toks.next()?.to_string(), model: None, effort: None };
        let efforts = agent_kind::efforts_of(&p.kind);
        let is_effort = |t: &str| efforts.contains(&t);
        for t in toks {
            match t.rsplit_once('/') {
                _ if is_effort(t) => p.effort = Some(t.to_string()),
                Some((m, e)) if is_effort(e) => {
                    p.model = Some(m.to_string());
                    p.effort = Some(e.to_string());
                }
                _ => p.model = Some(t.to_string()),
            }
        }
        Some(p)
    }

    pub fn spawn_flags(&self) -> Vec<String> {
        let mut out = vec!["--kind".to_string(), self.kind.clone()];
        if let Some(m) = &self.model {
            out.push("--model".into());
            out.push(m.clone());
        }
        if let Some(e) = &self.effort {
            out.push("--effort".into());
            out.push(e.clone());
        }
        out
    }
}

impl Group {
    /// The policy wsp runs this group on, or `None` when it is run by hand.
    pub fn policy(&self) -> Option<Policy> {
        Policy::parse(&self.agent)
    }

    /// The policy wsp starts `member` on, and verifies it on: its own line
    /// where it has one, the group's otherwise, and `None` when the group is
    /// run by hand. A member's line that reads as no policy — `manual`
    /// written by hand — falls back to the group's rather than leaving a hole
    /// in a group wsp is running, since nothing would ever spawn it and the
    /// barrier behind it would wait for ever.
    pub fn policy_for(&self, member: &str) -> Option<Policy> {
        let group = self.policy()?;
        Some(self.member_agents.get(member).and_then(|a| Policy::parse(a)).unwrap_or(group))
    }
}

/// One member's landing, as [`Group::landed`] holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landed {
    pub member: String,
    /// The trunk value this member's newest land put there, full hash — the
    /// durable copy is read months later, and a short hash is a guess about
    /// what else the repository will grow. `None` where the reflog does not
    /// place the member: nobody knows what it put on the trunk, which is said
    /// rather than smoothed over into an empty file list.
    pub commit: Option<String>,
    pub files: Vec<String>,
    /// The member put nothing on the trunk, by its own account (`wsp-777`):
    /// its row's newest submission said "nothing to land" — a measure, an
    /// install, an investigation. `commit` is `None` here too, and this is
    /// what tells it apart from a member nobody could place. Written `@-`.
    pub no_commit: bool,
}

impl Landed {
    /// Whether the record says what this member put on the trunk: a commit, or
    /// nothing by its own account. What a placed count counts.
    pub fn accounted(&self) -> bool {
        self.commit.is_some() || self.no_commit
    }
}

impl Group {
    /// How many of this group may actually be running at once: **the smaller
    /// of the group's `xN` and the machine's cap**, and `None` when neither
    /// side states one — start the whole group, which is what every group in
    /// all three hand-run lists wanted.
    ///
    /// The two numbers are different claims and that is why the smaller wins
    /// rather than either overriding. `xN` is a cap on *the work* — "only two
    /// of these at once, they sit near each other" — and it is asked for by
    /// whoever composed the group. [`Machine::agents`] is what the box will
    /// bear, and it is not negotiable by a list: two worklists running at
    /// once have nothing to settle between them because neither can exceed
    /// it, which is the renegotiation-by-hand that d2 is about.
    ///
    /// What that costs, stated so it is chosen rather than discovered: **"run
    /// this list hard tonight" has no expression on the list.** The only way
    /// to run one worklist harder is to raise the machine, which raises it for
    /// everything on the machine. That is the right trade while one laptop is
    /// the whole estate, and it is the thing to revisit when a worklist is
    /// running on an executor nobody is sitting at.
    ///
    /// The machine's cap is passed in rather than read from a [`Machine`]
    /// because the machine everything runs on today — the seat — has no
    /// machine record to read it off. See [`Machine::agents`].
    ///
    /// `wsp worklist next` passes the seat's number, against this group's own
    /// work in flight. The run does not: it passes `None` here and holds the
    /// seat's number across every list, in [`crate::room`] (`wsp-231`), since
    /// a group's `xN` counts its own members and the seat counts everything.
    pub fn parallelism(&self, machine_cap: Option<usize>) -> Option<usize> {
        match (self.cap, machine_cap) {
            (Some(group), Some(machine)) => Some(group.min(machine)),
            (group, machine) => group.or(machine),
        }
    }
}

/// The column a group's prose wraps at, leader included — chosen so a group
/// and its prose sit inside 80 whichever label carries them, because this is a
/// file people read and hand-edit ahead of the work.
const PROSE_WIDTH: usize = 78;

/// The `## Groups` section, parsed. Line order is the queue.
///
/// The written ordinal is *ignored*: it is a rendering of the position, so a
/// hand-edit that inserts a group in the middle without renumbering still
/// means what it looks like it means. [`render_groups`] puts the numbers back.
///
/// Forgiving in the two ways a hand-edit is actually wrong. A group line with
/// no ordinal is a group; indented lines before any `stop:` are more members,
/// because seven ids do not always fit on one line and somebody will wrap
/// them. What it is not forgiving about is prose: this section *is* the
/// structure — that is the whole reason it is safe in the body where the
/// `batch` handbook's table was not — so anything in it that is not a group
/// does not survive the next write, and there is nowhere in it for a comment
/// to live.
pub fn parse_groups(text: &str) -> Vec<Group> {
    let cap_of = |t: &str| -> Option<usize> {
        // `x` and `×` both, because the design wrote one and the keyboard has
        // the other, and being told your cap is a task id is a poor way to
        // learn which.
        let n = t.strip_prefix('x').or_else(|| t.strip_prefix('X')).or_else(|| t.strip_prefix('×'))?;
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        n.parse().ok()
    };

    // What an indented line under a group continues. Three prose blocks now
    // hang off a group, so "am I inside the stop condition" is no longer a
    // bool: a wrapped `verdict:` would otherwise land in the middle of the
    // `stop:` it answers, and a wrapped file list the same distance from its
    // own member.
    enum Cont {
        Members,
        Stop,
        Verdict,
        Landed,
        Checks,
        StopChecks,
    }

    let mut out: Vec<Group> = Vec::new();
    let mut cont = Cont::Members;
    // How far in the label of the prose block being read sits. A line indented
    // past it is that block's continuation **whatever it starts with**, and
    // that is checked before any first word is: `wsp-232`, where a verdict
    // quoting a bullet list wrapped so a continuation began `- Keystrokes`,
    // and the next read made group 11 of every word after it. A first word
    // means structure only on a line at or left of the label. [`block`]
    // writes every continuation at the leader's width, which is always past
    // the label; a hand-wrapped stop at the label's own indent still joins
    // through the `else` below, as it did before.
    let mut label_indent = 0;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if let Some(last) = out.last_mut().filter(|_| indent > label_indent) {
            match cont {
                Cont::Stop => {
                    join(&mut last.stop, trimmed);
                    continue;
                }
                Cont::Verdict => {
                    join(&mut last.verdict, trimmed);
                    continue;
                }
                Cont::Landed => {
                    landed_push(&mut last.landed, trimmed);
                    continue;
                }
                Cont::Checks => {
                    crate::checks::push(&mut last.checks, trimmed);
                    continue;
                }
                Cont::StopChecks => {
                    stop_check_push(&mut last.stop_checks, trimmed);
                    continue;
                }
                Cont::Members => {}
            }
        }
        if let Some(rest) = trimmed.strip_prefix("- ") {
            let mut g = Group::default();
            let mut toks = rest.split_whitespace().peekable();
            // The ordinal, if it is written. Unambiguous: a member is
            // `<project>-NNN` and never bare digits.
            if toks.peek().is_some_and(|t| t.bytes().all(|b| b.is_ascii_digit())) {
                toks.next();
            }
            if let Some(n) = toks.peek().and_then(|t| cap_of(t)) {
                g.cap = Some(n);
                toks.next();
            }
            g.members = toks.map(|t| t.to_string()).collect();
            out.push(g);
            cont = Cont::Members;
            continue;
        }
        let Some(last) = out.last_mut() else { continue };
        if let Some(rest) = trimmed.strip_prefix("stop:") {
            last.stop = rest.trim().to_string();
            cont = Cont::Stop;
            label_indent = indent;
        } else if let Some(rest) = trimmed.strip_prefix("verdict:") {
            last.verdict = rest.trim().to_string();
            cont = Cont::Verdict;
            label_indent = indent;
        } else if let Some(rest) = trimmed.strip_prefix("id:") {
            // Never a member: an id is `<project>-NNN`, and no task is named
            // with a colon. A value that is not a number is dropped rather
            // than read as two members, and the group is numbered afresh.
            last.id = rest.trim().parse().ok();
            cont = Cont::Members;
        } else if let Some(rest) = trimmed.strip_prefix("caption:") {
            last.caption = rest.trim().to_string();
            cont = Cont::Members;
        } else if let Some(rest) = trimmed.strip_prefix("verdict-caption:") {
            last.verdict_caption = rest.trim().to_string();
            cont = Cont::Members;
        } else if let Some(rest) = trimmed.strip_prefix("kind:") {
            last.kind = rest.trim().to_string();
            cont = Cont::Members;
        } else if trimmed == "together:" || trimmed.strip_prefix("together:").is_some_and(|r| r.trim() == "yes") {
            last.together = true;
            cont = Cont::Members;
        } else if let Some(rest) = trimmed.strip_prefix("weight:") {
            last.weight = rest.trim().to_string();
            cont = Cont::Members;
        } else if let Some((member, word)) = member_weight(trimmed, &last.members) {
            last.member_weights.insert(member, word);
            cont = Cont::Members;
        } else if let Some(rest) = trimmed.strip_prefix("agent:") {
            // One line, never wrapped: a policy is three words.
            last.agent = rest.trim().to_string();
            cont = Cont::Members;
        } else if let Some((member, line)) = member_agent(trimmed, &last.members) {
            last.member_agents.insert(member, line);
            cont = Cont::Members;
        } else if let Some(rest) = trimmed.strip_prefix("landed:") {
            last.landed.clear();
            landed_push(&mut last.landed, rest);
            cont = Cont::Landed;
            label_indent = indent;
        } else if let Some(rest) = trimmed.strip_prefix("checks:") {
            last.checks.clear();
            crate::checks::push(&mut last.checks, rest);
            cont = Cont::Checks;
            label_indent = indent;
        } else if let Some(rest) = trimmed.strip_prefix("stop-checks:") {
            last.stop_checks.clear();
            stop_check_push(&mut last.stop_checks, rest);
            cont = Cont::StopChecks;
            label_indent = indent;
        } else {
            match cont {
                Cont::Stop => join(&mut last.stop, trimmed),
                Cont::Verdict => join(&mut last.verdict, trimmed),
                Cont::Landed => landed_push(&mut last.landed, trimmed),
                Cont::Checks => crate::checks::push(&mut last.checks, trimmed),
                Cont::StopChecks => stop_check_push(&mut last.stop_checks, trimmed),
                Cont::Members => {
                    last.members.extend(trimmed.split_whitespace().map(|t| t.to_string()))
                }
            }
        }
    }
    out
}

/// `agent <member>: <policy>`, when `<member>` is one of the group's.
///
/// The membership check is what keeps this from eating prose: a wrapped stop
/// condition can start a line with the word "agent" and carry a colon later,
/// and only a line naming an id already in the group's member list is read as
/// a member's line. Member lines are always above it, so the list is complete
/// by the time one is read.
fn member_agent(line: &str, members: &[String]) -> Option<(String, String)> {
    let (member, policy) = line.strip_prefix("agent ")?.split_once(':')?;
    let member = member.trim();
    members.iter().any(|m| m == member).then(|| (member.to_string(), policy.trim().to_string()))
}

/// `weight <member>: light|heavy`, for a member of the group.
fn member_weight(line: &str, members: &[String]) -> Option<(String, String)> {
    let (member, word) = line.strip_prefix("weight ")?.split_once(':')?;
    let member = member.trim();
    members.iter().any(|m| m == member).then(|| (member.to_string(), word.trim().to_string()))
}

/// One token stream of a `landed:` block, folded into entries already read.
///
/// The grammar is tokens, because the payload is ids, hashes and paths and all
/// three are whitespace-free: `<member>@<hash>` starts an entry — `@?` for the
/// member the reflog could not place, `@-` for one that landed no commit by its
/// own account — every token after it until the next
/// entry is one of that member's files, and `·` separates entries for the
/// human reading the file. A continuation line is the same walker run again,
/// which is what makes wrapping free.
fn landed_push(acc: &mut Vec<Landed>, text: &str) {
    for tok in text.split_whitespace() {
        if tok == "·" {
            continue;
        }
        match tok.split_once('@') {
            Some((member, commit)) => acc.push(Landed {
                member: member.to_string(),
                commit: (commit != "?" && commit != "-").then(|| commit.to_string()),
                files: Vec::new(),
                no_commit: commit == "-",
            }),
            None => {
                if let Some(last) = acc.last_mut() {
                    last.files.push(tok.to_string());
                }
            }
        }
    }
}

/// A [`Group::landed`] block as the file holds it: the inverse of
/// [`landed_push`]. Empty writes nothing, like any other block.
fn landed_text(landed: &[Landed]) -> String {
    let mut out = String::new();
    for e in landed {
        if !out.is_empty() {
            out.push_str(" · ");
        }
        out.push_str(&e.member);
        out.push('@');
        out.push_str(e.commit.as_deref().unwrap_or(if e.no_commit { "-" } else { "?" }));
        for f in &e.files {
            out.push(' ');
            out.push_str(f);
        }
    }
    out
}

/// The items of a stop-checks list written as text: `- item` to a line.
pub fn parse_stop_checks(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    for line in text.lines() {
        stop_check_push(&mut items, line);
    }
    items
}

/// One line of a `stop-checks:` block: `- item` starts an item, and anything
/// else continues the one before it.
fn stop_check_push(items: &mut Vec<String>, line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    match line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        Some(item) => items.push(item.trim().to_string()),
        None => match items.last_mut() {
            Some(last) => join(last, line),
            None => items.push(line.to_string()),
        },
    }
}

/// A wrapped line, put back onto the paragraph it was broken out of.
fn join(text: &mut String, line: &str) {
    if !text.is_empty() {
        text.push(' ');
    }
    text.push_str(line);
}

/// The `## Groups` section, written. The inverse of [`parse_groups`], and the
/// pair round-trips: the ordinals are the positions, `xN` is emitted in ASCII
/// whatever it was read as, and a `stop` that wraps comes back as the one
/// paragraph it was.
pub fn render_groups(groups: &[Group]) -> String {
    let mut out = String::new();
    for (i, g) in groups.iter().enumerate() {
        out.push_str(&format!("- {}", i + 1));
        if let Some(n) = g.cap {
            out.push_str(&format!("  x{n}"));
        }
        for m in &g.members {
            out.push_str("  ");
            out.push_str(m);
        }
        out.push('\n');
        if let Some(id) = g.id {
            out.push_str(&format!("  id: {id}\n"));
        }
        if !g.caption.trim().is_empty() {
            out.push_str(&format!("  caption: {}\n", g.caption.trim()));
        }
        if !g.kind.trim().is_empty() {
            out.push_str(&format!("  kind: {}\n", g.kind.trim()));
        }
        if g.together {
            out.push_str("  together: yes\n");
        }
        if !g.weight.trim().is_empty() {
            out.push_str(&format!("  weight: {}\n", g.weight.trim()));
        }
        for m in &g.members {
            if let Some(w) = g.member_weights.get(m).filter(|w| !w.trim().is_empty()) {
                out.push_str(&format!("  weight {m}: {}\n", w.trim()));
            }
        }
        block(&mut out, "agent", &g.agent);
        // In member order, and only for members still in the group: a line
        // left behind by a member that was removed is dropped on the next
        // write rather than kept for an id nothing will start. Never wrapped,
        // because a continuation of it would be read back as more members.
        for m in &g.members {
            if let Some(a) = g.member_agents.get(m).filter(|a| !a.trim().is_empty()) {
                out.push_str(&format!("  agent {m}: {}\n", a.trim()));
            }
        }
        block(&mut out, "stop", &g.stop);
        if !g.stop_checks.is_empty() {
            // One item to a line, never re-wrapped: a command's spacing is
            // part of it.
            out.push_str("  stop-checks:\n");
            for item in &g.stop_checks {
                out.push_str(&format!("      - {}\n", item.trim()));
            }
        }
        block(&mut out, "verdict", &g.verdict);
        // Never wrapped: a caption is refused past sixty at the verb.
        if !g.verdict_caption.trim().is_empty() {
            out.push_str(&format!("  verdict-caption: {}\n", g.verdict_caption.trim()));
        }
        block(&mut out, "checks", &crate::checks::text(&g.checks));
        block(&mut out, "landed", &landed_text(&g.landed));
    }
    out
}

/// Give every group without an id one, and return the highest id given.
///
/// **A list from before ids is numbered by position**, once: with nothing
/// written and nothing ever made, the ordinal is the only name a reader has
/// used for each group, so it becomes the id, and the next write keeps it.
/// That is what keeps a saved `g:gpui-migration/13` pointing at group 13.
///
/// Otherwise a group with no id — one a verb has just built, or a line typed
/// into the file by hand — takes the next number past both the highest id
/// on the list and `made`, the list's count of every id it has given out. So
/// an id freed by a removal is not given again. A repeated id is a copied
/// block, and the second copy is numbered afresh.
pub fn number(groups: &mut [Group], made: u32) -> u32 {
    if made == 0 && groups.iter().all(|g| g.id.is_none()) {
        for (i, g) in groups.iter_mut().enumerate() {
            g.id = Some(i as u32 + 1);
        }
        return groups.len() as u32;
    }
    let mut next = groups.iter().filter_map(|g| g.id).max().unwrap_or(0).max(made);
    let mut seen = std::collections::BTreeSet::new();
    for g in groups.iter_mut() {
        match g.id {
            Some(id) if seen.insert(id) => {}
            _ => {
                next += 1;
                g.id = Some(next);
                seen.insert(next);
            }
        }
    }
    next
}

/// One of a group's prose blocks, wrapped to the column its continuations
/// carry. Empty writes nothing, which is what makes an unanswered barrier and
/// a group with no stop condition look the same in the file: absent.
fn block(out: &mut String, label: &str, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    let leader = format!("  {label}: ");
    let indent = " ".repeat(leader.chars().count());
    for (n, line) in util::wrap(text.trim(), PROSE_WIDTH - leader.chars().count()).iter().enumerate()
    {
        if line.is_empty() {
            continue;
        }
        out.push_str(if n == 0 { &leader } else { &indent });
        out.push_str(line);
        out.push('\n');
    }
}

/// A queue of groups of task references, run in order, with a barrier between
/// each group and the next.
///
/// Durable and committed, one file per list beside `tasks/`, `projects/` and
/// `machines/`, because a worklist is a **plan** and the history of a plan is
/// worth having. The seat running it is not: that goes in `governors.json`
/// with the others, on the same rule — the hierarchy is committed and the
/// agent standing in it is not.
///
/// It sits **outside** the projects its members live in and **references**
/// them. A project is backlog organisation; a worklist is a set of tasks to be
/// picked up, in a specific order. The `batch` ran as a project because that
/// was the only thing that could hold a set, and it cost 26 tasks a move into
/// it and a move back out.
///
/// Frontmatter is scalars, which is all `fm` takes, and the groups are in
/// the body: a list of groups is richer than `key: scalar`, so this is forced
/// rather than chosen. It is safe there for the reason `## Decisions` is safe
/// and the `batch` handbook was not — that table described a structure held
/// somewhere else and went stale within the hour, and this section *is* the
/// structure, so it has nothing to disagree with.
#[derive(Debug, Clone, Default)]
pub struct Worklist {
    /// The slug, and the file stem. It shares a key space with project ids,
    /// because `governors.json` is keyed on one and a worklist takes a seat of
    /// its own — see `Store::scope_taken`, which is where that is enforced.
    pub id: String,
    pub title: String,
    /// As [`Task::caption`]: authored, or derived from the title by
    /// [`crate::caption::of_worklist`].
    pub caption: Option<String>,
    pub status_raw: String,
    pub created: String,
    /// `groups_made:` — how many group ids this list has given out, so a
    /// removed group's id is never given to the next one. `0` on a list
    /// from before ids. See [`number`].
    pub groups_made: u32,
    /// `project:` — the list's home: the project whose governor its own seat
    /// answers to (`wsp-263`). Stated with `-p` on `new` or `edit --project`;
    /// when it is not, [`crate::worklist::home`] reads one off the members and
    /// then off `made_in`. A list still *references* its members wherever
    /// they live — a home is where its seat stands, not where its work is.
    pub project: Option<String>,
    /// `made_in:` — the project the seat that ran `new` stood in, written when
    /// no `-p` was given. The last of the three answers to "where does this
    /// list stand", after the stated one and the members' own, because at
    /// `new` there are no members to ask and later there may be.
    pub made_in: Option<String>,
    /// `outputs:` — what the list hands back (`wsp-375`): comma-separated
    /// `name:kind:source` entries, `-name` for a default taken off, and `off`
    /// for a list with no outputs at all. Absent is the two defaults, `work`
    /// and `effort`. Read by [`crate::cmd_report`].
    pub outputs: Option<String>,
    /// `planned:` — when the list was last set `planned` (`wsp-382`), which is
    /// the queue's tie-break between two lists of one priority. Absent on a
    /// list never planned.
    pub planned: Option<String>,
    /// `prio:` — `high` or `low`; absent is `normal` (`wsp-383`). The queue's
    /// first key, ahead of when a list was planned.
    pub prio: Option<String>,
    /// `after:` — the slugs of the lists that must all be complete before this
    /// one may start (`wsp-383`, several in `wsp-734`). Stored as one line,
    /// comma-separated; a line with one slug is what every list had before.
    pub after: Vec<String>,
    /// `alone:` — `on` or `off` where a hand said, absent where nobody did and
    /// the project's default stands (`wsp-383`).
    pub alone: Option<bool>,
    /// `lands:` — `by-merge` or `direct` where a hand said, beating the
    /// project's `lands:` for this list's members (`wsp-350`); absent is the
    /// project's say. `Some(true)` is by merge. See [`crate::lands`].
    pub lands: Option<bool>,
    /// `no_retro:` — `on` where the list was run with `--no-retro` (`wsp-472`):
    /// no timing retro when it clears.
    pub no_retro: bool,
    /// `retro_at:` / `retro_seat:` — when the retro for this list's clear ran,
    /// and the seat that ran it, so one clear is one retro (`wsp-472`).
    pub retro: Option<(String, String)>,
    /// `held_until:` — while the list is held, the time before which nothing is
    /// owed by anybody: a hold whose remaining condition is a day (`wsp-095`).
    /// Written by `wsp worklist hold --until` and read only while held.
    pub held_until: Option<String>,
    /// `held_on:` — while the list is held, the rows it waits on: nothing is
    /// owed by the person until they are done (`wsp-095`). `hold --on`.
    pub held_on: Vec<String>,
    /// `held_for:` — while the list is held, the person's act that is owed once
    /// the time and the rows above have come, in words (`wsp-095`). `hold --for`.
    pub held_for: Option<String>,
    /// `workspace:` — `shared:<name>` where the record lives in a shared
    /// workspace (wsp-169); absent is private, and a private record is written
    /// without the key, so nothing stored before workspaces changes a byte.
    pub workspace: WorkspaceId,
    /// `for:` — the user this record is allocated to (`wsp allocate`), where
    /// it is shared; absent is nobody, and nothing is written for it.
    pub for_user: Option<String>,
    pub body: String,
}

/// The lists a stored `after:` names: split on commas and whitespace, empty
/// words and repeats dropped, in the order written.
pub fn split_after(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in raw.split(|c: char| c == ',' || c.is_whitespace()).map(str::trim).filter(|w| !w.is_empty()) {
        if !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

impl Worklist {
    pub fn new(id: &str, title: &str) -> Worklist {
        Worklist {
            id: id.to_string(),
            title: title.to_string(),
            caption: None,
            status_raw: WorklistStatus::Draft.as_str().to_string(),
            created: util::now_iso(),
            groups_made: 0,
            workspace: WorkspaceId::Private,
            for_user: None,
            project: None,
            made_in: None,
            outputs: None,
            planned: None,
            prio: None,
            after: Vec::new(),
            alone: None,
            lands: None,
            no_retro: false,
            retro: None,
            held_until: None,
            held_on: Vec::new(),
            held_for: None,
            body: String::new(),
        }
    }

    /// Stored raw and parsed on the way out, as a task's status is: a word on
    /// disk that this build does not know is a word to show somebody, not one
    /// to launder into `draft` on the next write.
    pub fn status(&self) -> WorklistStatus {
        WorklistStatus::parse(&self.status_raw).unwrap_or(WorklistStatus::Draft)
    }

    /// Still waiting for its caller, which is `go`, `hold`, `park`, `resume`
    /// and `done` — the verbs that take the decision this field records. Composing a list
    /// never moves it: `new` writes `draft` and every editing verb leaves it
    /// alone, which is the point of the status holding only what somebody
    /// decided.
    pub fn set_status(&mut self, s: WorklistStatus) {
        // A hold's wait is the hold's: it goes when the list stops being held.
        if s != WorklistStatus::Held {
            self.held_until = None;
            self.held_on.clear();
            self.held_for = None;
        }
        self.status_raw = s.as_str().to_string();
    }

    /// The stored word, lowered: what [`Worklist::list_status`] reads, since
    /// `planned` and `cancelled` are stored words that [`Worklist::status`]
    /// folds onto `draft` and `done`.
    fn stored_word(&self) -> String {
        self.status_raw.trim().to_ascii_lowercase()
    }

    /// `planned` is stored as itself and read by every old caller as a draft:
    /// a planned list has started nothing.
    pub fn is_planned(&self) -> bool {
        self.stored_word() == "planned"
    }

    /// `cancelled` is stored as itself and read by every old caller as `done`:
    /// the run is over and nothing is left to want from it.
    pub fn is_cancelled(&self) -> bool {
        matches!(self.stored_word().as_str(), "cancelled" | "canceled")
    }

    /// `wsp worklist status … planned`: the stored word, and when.
    pub fn set_planned(&mut self) {
        self.status_raw = "planned".into();
        self.planned = Some(util::now_iso());
    }

    /// `wsp worklist status … cancelled`.
    pub fn set_cancelled(&mut self) {
        self.status_raw = "cancelled".into();
    }

    pub fn from_doc(doc: &Doc, fallback_id: &str) -> Worklist {
        let id = doc.opt("id").unwrap_or_else(|| fallback_id.to_string());
        Worklist {
            title: doc.opt("title").unwrap_or_else(|| id.clone()),
            caption: doc.opt("caption"),
            id,
            status_raw: doc.opt("status").unwrap_or_else(|| "draft".into()),
            created: doc.str("created"),
            groups_made: doc.opt("groups_made").and_then(|n| n.trim().parse().ok()).unwrap_or(0),
            project: doc.opt("project").filter(|p| !p.trim().is_empty()),
            made_in: doc.opt("made_in").filter(|p| !p.trim().is_empty()),
            outputs: doc.opt("outputs").filter(|p| !p.trim().is_empty()),
            planned: doc.opt("planned").filter(|p| !p.trim().is_empty()),
            prio: doc.opt("prio").map(|p| p.trim().to_ascii_lowercase()).filter(|p| matches!(p.as_str(), "high" | "low")),
            after: doc.opt("after").map(|p| split_after(&p)).unwrap_or_default(),
            alone: doc.opt("alone").and_then(|a| match a.trim().to_ascii_lowercase().as_str() {
                "on" | "true" | "yes" => Some(true),
                "off" | "false" | "no" => Some(false),
                _ => None,
            }),
            lands: doc.opt("lands").and_then(|l| crate::lands::word(&l)),
            no_retro: doc.opt("no_retro").is_some_and(|a| matches!(a.trim().to_ascii_lowercase().as_str(), "on" | "true" | "yes")),
            retro: doc.opt("retro_at").filter(|a| !a.trim().is_empty()).map(|at| (at.trim().to_string(), doc.opt("retro_seat").unwrap_or_default().trim().to_string())),
            held_until: doc.opt("held_until").map(|a| a.trim().to_string()).filter(|a| !a.is_empty()),
            held_on: doc.list("held_on"),
            held_for: doc.opt("held_for").map(|a| a.trim().to_string()).filter(|a| !a.is_empty()),
            workspace: workspace_of_doc(doc),
            for_user: for_of_doc(doc),
            body: doc.body.clone(),
        }
    }

    pub fn to_doc(&self) -> Doc {
        let mut d = Doc::default();
        d.set_str("id", &self.id);
        d.set_str("title", &self.title);
        d.set_str("status", &self.status_raw);
        d.set_str("created", &self.created);
        if let Some(c) = self.caption.as_deref().filter(|c| !c.trim().is_empty()) {
            d.set_str("caption", c);
        }
        if self.groups_made > 0 {
            d.set_str("groups_made", &self.groups_made.to_string());
        }
        if let Some(p) = &self.project {
            d.set_str("project", p);
        }
        if let Some(p) = &self.made_in {
            d.set_str("made_in", p);
        }
        if let Some(o) = &self.outputs {
            d.set_str("outputs", o);
        }
        if let Some(p) = &self.planned {
            d.set_str("planned", p);
        }
        if let Some(p) = &self.prio {
            d.set_str("prio", p);
        }
        if !self.after.is_empty() {
            d.set_str("after", &self.after.join(", "));
        }
        if let Some(a) = self.alone {
            d.set_str("alone", if a { "on" } else { "off" });
        }
        if let Some(m) = self.lands {
            d.set_str("lands", if m { crate::lands::BY_MERGE } else { crate::lands::DIRECT });
        }
        if self.no_retro {
            d.set_str("no_retro", "on");
        }
        if let Some((at, seat)) = &self.retro {
            d.set_str("retro_at", at);
            d.set_str("retro_seat", seat);
        }
        if let Some(u) = &self.held_until {
            d.set_str("held_until", u);
        }
        if !self.held_on.is_empty() {
            d.set_list("held_on", &self.held_on);
        }
        if let Some(f) = &self.held_for {
            d.set_str("held_for", f);
        }
        set_workspace(&mut d, &self.workspace);
        set_for(&mut d, &self.for_user);
        d.set_str("schema", SCHEMA);
        d.body = self.body.clone();
        d
    }

    /// The queue. Read out of the body every time rather than held beside it,
    /// so there is one copy of the membership and a hand-edit ahead of the
    /// work is simply read.
    ///
    /// **Parsed once per distinct body** (`wsp-665`). It is asked of every list
    /// by every phase of the daemon's tick and by each row of the sweeps that
    /// look a row up among the lists: 29,000 parses in one auto-close pass over
    /// 166 rows and 175 lists, 25 of the pass's 34 s in a debug build. The
    /// answer is a function of the body and the number the groups were last
    /// made at, so that pair is the key; a list edited is another body and
    /// parses again. Bounded, and per thread, so there is nothing to lock and
    /// nothing a long-lived process can grow without end.
    pub fn groups(&self) -> Vec<Group> {
        use std::hash::{Hash, Hasher};
        thread_local! {
            static PARSED: std::cell::RefCell<std::collections::HashMap<u64, Vec<Group>>> = Default::default();
        }
        const KEPT: usize = 1024;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.body.hash(&mut h);
        self.groups_made.hash(&mut h);
        let key = h.finish();
        if let Some(hit) = PARSED.with(|c| c.borrow().get(&key).cloned()) {
            return hit;
        }
        let mut groups = parse_groups(&self.section("Groups").unwrap_or_default());
        number(&mut groups, self.groups_made);
        PARSED.with(|c| {
            let mut c = c.borrow_mut();
            if c.len() >= KEPT {
                c.clear();
            }
            c.insert(key, groups.clone());
        });
        groups
    }

    /// Whether wsp runs any of this list: a group with an `agent:` line that
    /// is not [`MANUAL`]. Such a list answers for itself, from a post of its
    /// own, and never from its project's — see `crate::cycle::the_chain`.
    pub fn runs_itself(&self) -> bool {
        self.groups().iter().any(|g| g.policy().is_some())
    }

    /// Write the queue back, renumbering it. Whether an edit is *allowed* is
    /// not asked here: the edit window falls out of the derived position — a
    /// group at or behind it is frozen — and that is the verbs' question, at
    /// the moment a person can be told which group is running.
    pub fn set_groups(&mut self, groups: &[Group]) {
        let mut groups = groups.to_vec();
        self.groups_made = self.groups_made.max(number(&mut groups, self.groups_made));
        set_section_in_order(&mut self.body, "Groups", &render_groups(&groups), &WORKLIST_SECTIONS);
    }

    /// The text under `## <name>`, heading excluded.
    pub fn section(&self, name: &str) -> Option<String> {
        section_of(&self.body, name)
    }

    /// Append a timestamped line under `## Log`, in this record's own section
    /// order — see [`append_dated_in_order`].
    pub fn log(&mut self, line: &str) {
        crate::log::append_to_list(self, line);
    }

    pub fn render(&self) -> String {
        fm::emit(&self.to_doc())
    }
}

/// How many barriers the run has passed: the groups up to the last one carrying
/// a verdict. The ask that was raised at a barrier is over when its ordinal is
/// at or below this; `worklist` stands its position on it.
pub fn crossed(groups: &[Group]) -> usize {
    groups.iter().rposition(|g| !g.verdict.trim().is_empty()).map_or(0, |i| i + 1)
}

pub fn project_of(t: &Task) -> Option<String> {
    t.project.clone().filter(|p| !p.is_empty()).or_else(|| t.id.rsplit_once('-').map(|(p, _)| p.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `wsp-665`: the groups are parsed once per distinct body, and a list
    /// edited, or numbered further, is read again and says what it now says.
    #[test]
    fn groups_are_remembered_per_body_and_an_edit_is_another_body() {
        let mut w = Worklist::new("l", "a list");
        w.set_groups(&[Group { members: vec!["p-001".into()], ..Default::default() }]);
        let first = w.groups();
        assert_eq!(first, w.groups(), "the same body says the same, from the memo");
        assert_eq!(first.len(), 1);
        w.set_groups(&[
            Group { members: vec!["p-001".into()], ..Default::default() },
            Group { members: vec!["p-002".into()], ..Default::default() },
        ]);
        assert_eq!(w.groups().len(), 2, "an edited body is read again");
        let mut other = w.clone();
        other.set_groups(&[Group { members: vec!["p-009".into()], ..Default::default() }]);
        assert_eq!(w.groups().len(), 2, "and one list's memo is not another's");
        assert_eq!(other.groups()[0].members, ["p-009"]);
    }


    /// `wsp-240`: a caption survives the file both ways — in a task's and a
    /// worklist's front matter, and as a group's `caption:` line, which is
    /// read as the caption and not as more members — and absent is written as
    /// absent, so a file nobody captioned does not change shape.
    #[test]
    fn a_caption_round_trips_through_a_task_a_worklist_and_a_group() {
        let mut t = Task::new("A title", "c-1");
        assert!(!t.render().contains("caption:"), "absent is not written");
        t.caption = Some("Close the gaps: six of them".into());
        let back = Task::from_doc(&fm::parse(&t.render()), "c-1");
        assert_eq!(back.caption.as_deref(), Some("Close the gaps: six of them"));
        assert_eq!(back.json()["caption"], serde_json::json!({ "text": "Close the gaps: six of them", "from": "authored" }));

        let mut w = Worklist::new("wl", "A list");
        w.caption = Some("Move the chrome".into());
        let groups = vec![
            Group { id: Some(1), members: vec!["c-1".into(), "c-2".into()], caption: "Three spikes".into(), stop: "flag and stop".into(), ..Default::default() },
            Group { id: Some(2), members: vec!["c-3".into()], ..Default::default() },
        ];
        w.set_groups(&groups);
        let back = Worklist::from_doc(&fm::parse(&w.render()), "wl");
        assert_eq!(back.caption.as_deref(), Some("Move the chrome"));
        assert_eq!(back.groups(), groups);
        assert!(back.section("Groups").unwrap().contains("  caption: Three spikes\n"));
    }

    /// `for:` is written only where a row or a list is allocated, read back as
    /// the user, and rides the head the index keeps; a record without it renders
    /// as it always has.
    #[test]
    fn for_round_trips_and_is_written_only_when_set() {
        let mut t = Task::new("A title", "f-1");
        assert!(!t.render().contains("for:"));
        t.for_user = Some("ed".into());
        let back = Task::from_doc(&fm::parse(&t.render()), "f-1");
        assert_eq!(back.for_user.as_deref(), Some("ed"));
        let head = TaskHead::of(&t);
        assert_eq!(TaskHead::from_json(&head.to_json()), Some(head.clone()));
        assert_eq!(head.bodiless().for_user.as_deref(), Some("ed"));

        let mut w = Worklist::new("wl", "A list");
        assert!(!w.render().contains("for:"));
        w.for_user = Some("jesper".into());
        assert_eq!(Worklist::from_doc(&fm::parse(&w.render()), "wl").for_user.as_deref(), Some("jesper"));
    }

    /// `found_by:` (`wsp-345`) is written only on a follow-up, read back, rides
    /// the head the index keeps and the row's JSON, and is not a parent; a row
    /// without it renders, and prints as JSON, as it always has.
    #[test]
    fn found_by_round_trips_is_written_only_when_set_and_is_not_a_parent() {
        let mut t = Task::new("A title", "f-2");
        assert!(!t.render().contains("found_by:"));
        assert!(t.json().get("found_by").is_none());
        assert!(TaskHead::of(&t).to_json().get("found_by").is_none(), "an index entry from before reads the same");
        t.found_by = Some("f-1".into());
        let back = Task::from_doc(&fm::parse(&t.render()), "f-2");
        assert_eq!(back.found_by.as_deref(), Some("f-1"));
        assert!(back.parent.is_none());
        assert_eq!(back.json()["found_by"], "f-1");
        let head = TaskHead::of(&t);
        assert_eq!(TaskHead::from_json(&head.to_json()), Some(head.clone()));
        assert_eq!(head.bodiless().found_by.as_deref(), Some("f-1"));
    }

    /// The distinction the vocabulary went without: `blocked` and `parked` are
    /// both stopped and they ask for opposite things. This pins the three
    /// facts every surface reads off the enum — that they are separate values,
    /// that `parked` is still open work, and that it sorts to the far end of
    /// the open statuses where nothing looking for something to do will find
    /// it first.
    #[test]
    fn parked_is_open_work_that_sorts_out_of_the_way() {
        assert_ne!(Status::parse("parked"), Status::parse("blocked"));
        assert_eq!(Status::parse("parked"), Some(Status::Parked));
        // Three names in the wild, one status. `wsp ls -s paused` is a
        // question somebody will ask, and being told there is no such status
        // teaches nothing.
        for spelling in ["park", "paused", "later", "PARKED", " parked "] {
            assert_eq!(Status::parse(spelling), Some(Status::Parked), "{spelling}");
        }
        assert_eq!(Status::Parked.as_str(), "parked", "the on-disk word");

        assert!(Status::Parked.is_open(), "parked work is unfinished work");
        assert!(
            Status::Parked.rank() > Status::Inbox.rank(),
            "below even unfiled work: nobody has decided not to do that yet"
        );
        assert!(Status::Parked.rank() < Status::Done.rank(), "and above what is over");
        assert!(
            Status::Blocked.rank() < Status::Parked.rank(),
            "blocked is first because somebody owes it an answer; parked is last because nobody does"
        );
    }

    /// The reason a search over titles alone would have been a waste of the
    /// afternoon: the title says "basic search" and everything that tells you
    /// which search, and why, is in the paragraph under it.
    #[test]
    fn a_word_only_the_prose_holds_still_finds_the_task() {
        let mut t = Task::new("basic search", "wsp-032");
        t.body = "## Overview\nEd is struggling to find issues in a list of\n\
literally hundreds.\n"
            .into();

        assert!(t.matches("hundreds"), "the prose is searched, not only the title");
        assert!(t.matches("BASIC"), "case is not something anyone remembers");
        assert!(t.matches("wsp-032"), "the id is searchable — it is on the row you read");
        assert!(!t.matches("kalimba"));
        // Two words are one phrase in that order, not two searches joined by an
        // `AND` nobody typed.
        assert!(t.matches("find issues"));
        assert!(!t.matches("issues find"));
        // An empty needle is not a filter. The panel holds one while `/` is
        // open and nothing has been typed yet, and the tree must be whole.
        assert!(t.matches("  "));
    }

    /// Prose here is hard-wrapped at about eighty columns, so the word you
    /// typed is as likely to be at the end of its line as the start. A snippet
    /// taken from the head of the line cut the match off four hits out of five
    /// — a second line under the row that does not contain the search term
    /// reads as the wrong task, which is exactly the doubt this is meant to
    /// settle.
    #[test]
    fn the_snippet_shows_the_word_you_typed() {
        let mut t = Task::new("One working tree per agent", "robustness-010");
        t.body = "## Overview\nThe tree is reset to HEAD and patched with that agent's own diff \
before each build, with a persistent CARGO_TARGET_DIR beside it.\n"
            .into();

        let snip = t.prose_line("persistent", 40).expect("a line to show");
        assert!(snip.contains("persistent"), "the snippet lost the match: {snip:?}");
        assert!(snip.chars().count() <= 42, "one line, not the paragraph: {snip:?}");
        assert!(snip.starts_with('…'), "a window that has slid says so: {snip:?}");
        assert!(!snip.contains("  "), "it opens on a word: {snip:?}");

        // A line that fits is left alone — no ellipsis on either end, and no
        // window arithmetic to get wrong.
        let mut short = Task::new("t", "x-001");
        short.body = "## Overview\nthe tail is right\n".into();
        assert_eq!(short.prose_line("tail", 40).as_deref(), Some("the tail is right"));
        assert_eq!(short.prose_line("nothing here", 40), None);
    }

    #[test]
    fn a_decision_lands_in_its_own_section_before_the_log() {
        let mut b = String::from("## Overview\nwhat this is\n\n## Log\n- 2026-08-14 claimed\n");
        append_dated(&mut b, "Decisions", "we are not doing worktrees yet");
        let heads: Vec<&str> = b.lines().filter(|l| l.starts_with("## ")).collect();
        assert_eq!(heads, ["## Overview", "## Decisions", "## Log"], "canonical order");
        // Log stays last, which is what lets Task::log go on appending to the end.
        assert!(b.trim_end().ends_with("- 2026-08-14 claimed"));
    }

    #[test]
    fn decisions_come_back_as_date_and_text() {
        let mut b = String::new();
        append_dated(&mut b, "Decisions", "render and data are separate sub-projects");
        let got = decisions(&b);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0.len(), 10, "a yyyy-mm-dd date");
        assert_eq!(got[0].1, "render and data are separate sub-projects");
    }

    /// The defect this whole shape exists for: `project show` abridges each
    /// decision to its first sentence, so an entry a later one supersedes
    /// states the withdrawn rule with nothing saying so. The link has to be in
    /// the record, which means the earlier entry needs a name.
    #[test]
    fn a_decision_can_name_the_one_it_supersedes() {
        let mut b = String::new();
        let first = append_decision(&mut b, "the store commits with git add -A", &[]);
        let second =
            append_decision(&mut b, "the commit is scoped to the paths a command wrote", &[first.clone()]);
        assert_eq!((first.as_str(), second.as_str()), ("d1", "d2"), "ids in the order taken");

        let all = decisions_of(&b);
        assert_eq!(all[1].supersedes, vec!["d1"]);
        assert_eq!(all[0].text, "the store commits with git add -A", "the head is not the text");
        assert_eq!(
            supersessions(&all),
            vec![Some("d2".to_string()), None],
            "the back-reference is what a reader needs, and only the renderer can work it out"
        );
        assert_eq!(live_decisions(&b).len(), 1, "one rule binds, and it is the later one");
        assert_eq!(live_decisions(&b)[0].id, "d2");
    }

    /// A decision taken before ids existed is still a decision, and the point
    /// of `--supersedes` is naming exactly those. So the first write after this
    /// shipped hands them their ids, and nothing else about the line moves.
    #[test]
    fn entries_written_before_ids_get_one_when_the_next_decision_is_taken() {
        let mut b = String::from(
            "## Decisions\n- 2026-08-15 an uncommitted file in ~/wsp is not yours\n\
             - 2026-08-16T09:00:00Z measure it, do not assume it\n",
        );
        let id = append_decision(&mut b, "the commit is scoped to what a command wrote", &["d1".into()]);
        assert_eq!(id, "d3");
        let all = decisions_of(&b);
        let ids: Vec<&str> = all.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["d1", "d2", "d3"], "numbered oldest first");
        assert_eq!(all[0].text, "an uncommitted file in ~/wsp is not yours", "text untouched");
        assert_eq!(all[0].when, "2026-08-15", "and so is a bare date from before instants");
        assert_eq!(supersessions(&all)[0], Some("d3".to_string()));
    }

    /// The head is `(d4 …)` and nothing else is. A decision that happens to
    /// open with a parenthesis is prose, and reading it as an identity would
    /// lose the front of the sentence.
    #[test]
    fn a_leading_parenthesis_is_not_an_identity() {
        let b = String::from(
            "## Decisions\n- 2026-08-15 (provisionally) we ship the smaller half first\n\
             - 2026-08-16 (see wsp-012) and then the rest\n",
        );
        let all = decisions_of(&b);
        assert_eq!(all[0].text, "(provisionally) we ship the smaller half first");
        assert_eq!(all[1].text, "(see wsp-012) and then the rest");
        assert!(all.iter().all(|d| d.id.is_empty()), "no head, so no id");
    }

    /// Ids are read back, not counted. An entry deleted by hand must not hand
    /// its number to the next decision, or a `supersedes` written yesterday
    /// starts pointing at something written today.
    #[test]
    fn a_deleted_entry_does_not_hand_its_id_on() {
        let mut b = String::from("## Decisions\n- 2026-08-15T09:00:00Z (d7) the one that is left\n");
        assert_eq!(append_decision(&mut b, "and the next", &[]), "d8");
    }

    /// `d4` and `4` are the same reference. The strictness that matters is on
    /// what goes *into* the file.
    #[test]
    fn a_reference_is_taken_in_either_shape_and_stored_in_one() {
        assert_eq!(decision_ref("4").as_deref(), Some("d4"));
        assert_eq!(decision_ref(" d4 ").as_deref(), Some("d4"));
        assert_eq!(decision_ref("d4x"), None);
        assert_eq!(decision_ref(""), None);
    }

    /// The hour is the whole fix. A dated line used to store a UTC *date*, so
    /// a decision taken at 01:15 CEST was filed on the previous day and there
    /// was nothing left in the record to tell anyone otherwise. Storing the
    /// instant is what makes the date a rendering question again.
    #[test]
    fn a_dated_line_stores_the_instant_it_was_written_at() {
        let mut b = String::new();
        append_dated(&mut b, "Log", "claimed by pane w3K:p1");
        let stored = section_of(&b, "Log").expect("a log");
        let stamp = stored.trim().trim_start_matches("- ").split(' ').next().unwrap();
        assert_eq!(stamp.len(), 20, "a date, not an instant, and the hour is gone: {stored:?}");
        assert!(util::is_stamp(stamp) && stamp.ends_with('Z'), "{stored:?}");
    }

    /// The two halves of the same rule, on one body: what was written today
    /// carries an instant and is converted; what was written before this
    /// landed carries a date and is left alone, because there is no hour in it
    /// to convert from and inventing one would be worse than the bug.
    #[test]
    fn a_body_is_shown_with_dates_in_it_whatever_shape_it_was_stored_in() {
        let body = "## Overview\nwhat this is\n\n\
                    ## Log\n- 2026-08-14 claimed by pane w2:p1\n\
                    - 2026-08-16T23:15:00Z blocked: which offset source\n";
        let shown = localise_dates(body);
        assert!(shown.contains("- 2026-08-14 claimed"), "an old line is not touched: {shown}");
        assert!(!shown.contains('Z'), "no stored stamp reaches a reader: {shown}");
        assert!(
            shown.contains(&format!("- {} blocked:", util::local_ymd("2026-08-16T23:15:00Z"))),
            "the new line reads in the reader's own calendar: {shown}"
        );
        assert_eq!(shown.lines().count(), body.lines().count(), "line for line");
    }

    /// Prose is prose. The conversion is by shape, over a whole body, so the
    /// thing it must never do is rewrite something that only looks like a
    /// stamp — or lose the text either side of one it does convert.
    #[test]
    fn text_that_is_not_a_stored_stamp_goes_out_as_written() {
        for s in [
            "## Overview\n- 2026-08-16 is when we noticed\n",
            "- not a date at all\n",
            "the instant 2026-08-16T23:15:00Z appears mid-sentence\n",
            "",
        ] {
            assert_eq!(localise_dates(s), s, "rewritten and it should not have been");
        }
    }

    #[test]
    fn they_accumulate_oldest_first() {
        let mut b = String::new();
        append_dated(&mut b, "Decisions", "first");
        append_dated(&mut b, "Decisions", "second");
        let texts: Vec<String> = decisions(&b).into_iter().map(|(_, t)| t).collect();
        assert_eq!(texts, ["first", "second"]);
    }

    /// Somebody will write one by hand. Losing it to a formatting rule would be
    /// the worst thing this code could do.
    #[test]
    fn an_undated_line_is_kept_rather_than_dropped() {
        let b = String::from("## Decisions\n- no date on this one\nnor a bullet here\n");
        let got = decisions(&b);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], (String::new(), "no date on this one".to_string()));
        assert_eq!(got[1], (String::new(), "nor a bullet here".to_string()));
    }

    #[test]
    fn no_decisions_is_an_empty_list_not_an_empty_entry() {
        assert!(decisions("## Overview\nsomething\n").is_empty());
        assert!(decisions("").is_empty());
    }

    /// The mark in the tree means "something is written here". A decision is
    /// exactly that; a log is not, since every task grows one by being worked.
    #[test]
    fn a_decision_alone_marks_a_row_as_written_on() {
        assert!(has_prose("## Decisions\n- 2026-08-15 settled\n"));
        assert!(!has_prose("## Log\n- 2026-08-15 claimed\n"));
    }

    /// The distinction a combined-buffer save turns on. `section_of` reports an
    /// emptied section as absent, which is right for reading and would, on the
    /// way back, delete a section that was never on screen.
    #[test]
    fn an_emptied_section_is_present_even_though_it_reads_as_absent() {
        let b = "## Overview\nkept\n\n## Details\n\n";
        assert_eq!(section_of(b, "Details"), None, "empty reads as absent");
        assert!(has_section(b, "Details"), "…but the heading is still there");
        assert!(!has_section(b, "Decisions"), "and one never written is not");
    }

    /// A machine name is not a filename. It is the `@mb2` on the end of a pane
    /// id, so the two characters that already mean something inside an id have
    /// to be refused rather than tidied away — and refused with a message that
    /// says which one, because "invalid name" tells you nothing you can act on.
    #[test]
    fn a_machine_name_may_not_contain_what_an_id_already_uses() {
        assert!(valid_machine_name("mb2").is_ok());
        assert!(valid_machine_name("linux-box_2").is_ok());

        assert!(valid_machine_name("w0:p3@mb2").unwrap_err().contains(':'), "the colon is caught first");
        assert!(valid_machine_name("mb2@home").unwrap_err().contains('@'));
        assert!(valid_machine_name("MB2").unwrap_err().contains("lowercase"));
        assert!(valid_machine_name("mb 2").is_err(), "whitespace would split an ssh argument");
        assert!(valid_machine_name("").is_err());
    }

    /// The alias and the machine are usually called the same thing, and a
    /// record written before `ssh` existed as a field must not come back with
    /// nothing to dial.
    #[test]
    fn a_machine_with_no_ssh_alias_answers_to_its_own_name() {
        let m = Machine::from_doc(&fm::parse("---\nname: mb2\n---\n"), "mb2");
        assert_eq!(m.ssh, "mb2");
        assert_eq!(m.status, "active", "and is active until something says otherwise");

        let round = Machine::from_doc(&fm::parse(&Machine::new("mb2", "mac-mini").render()), "ignored");
        assert_eq!(round.ssh, "mac-mini", "an alias that was given is kept");
        assert_eq!(round.name, "mb2");
    }

    /// The cap is a number somebody decided, so "nobody has decided" has to
    /// survive the file. Absent, empty and zero all come back as no cap —
    /// zero because a record that said `agents: 0` would be read as either
    /// "no limit" or "run nothing here" depending on who was reading it, and
    /// the command refuses to write one for the same reason.
    #[test]
    fn a_machine_with_no_agent_cap_is_not_a_machine_capped_at_none() {
        let none = Machine::from_doc(&fm::parse("---\nname: mb2\n---\n"), "mb2");
        assert_eq!(none.agents, None, "a record written before the field is uncapped");
        assert!(!none.render().contains("agents"), "and does not gain a line saying so");

        for text in ["---\nname: mb2\nagents:\n---\n", "---\nname: mb2\nagents: 0\n---\n", "---\nname: mb2\nagents: four\n---\n"] {
            assert_eq!(Machine::from_doc(&fm::parse(text), "mb2").agents, None, "{text}");
        }

        let mut m = Machine::new("mb2", "mb2");
        m.agents = Some(4);
        let round = Machine::from_doc(&fm::parse(&m.render()), "ignored");
        assert_eq!(round.agents, Some(4), "a number that was decided round-trips");
    }

    /// The rule d2 turns on, in all four of its states. A group asks and the
    /// machine grants: neither number overrides the other, because they are
    /// different claims — `xN` is a cap on the work, the machine's is what the
    /// box will bear — and the smaller is the only answer that honours both.
    #[test]
    fn the_number_that_may_run_is_the_smaller_of_what_the_group_asks_and_the_machine_allows() {
        let uncapped = Group { members: vec!["a-001".into()], ..Default::default() };
        let asked = Group { cap: Some(2), ..uncapped.clone() };

        assert_eq!(uncapped.parallelism(None), None, "nobody stated a number: run the group");
        assert_eq!(uncapped.parallelism(Some(4)), Some(4), "the machine alone still binds it");
        assert_eq!(asked.parallelism(None), Some(2), "so does the group alone");
        assert_eq!(asked.parallelism(Some(4)), Some(2), "a group may ask for fewer than it is allowed");
        assert_eq!(
            Group { cap: Some(6), ..uncapped }.parallelism(Some(4)),
            Some(4),
            "and may not ask for more — this is the renegotiation d2 removes",
        );
    }

    /// The defect this file was fixed for. A brief with its own `## ` headings
    /// is one section's text, and storing it verbatim makes it six.
    #[test]
    fn a_headings_payload_stays_one_section_however_often_it_is_written() {
        let brief = "what this is\n\n## The shape\n\nlike so\n\n## Open\n\nnot yet";
        let mut b = String::new();
        set_section_in(&mut b, "Overview", brief);
        assert_eq!(headings(&b), ["Overview"], "one section, not three");
        assert!(b.contains("### The shape"), "the structure is kept, one level down");

        // Rewriting the same brief replaces it. Before, the second write left
        // the sections of the first behind and added its own on the end.
        let once = b.clone();
        set_section_in(&mut b, "Overview", brief);
        assert_eq!(b, once, "no second copy");
    }

    /// Everything that appends to the log writes to the end of the body, so a
    /// heading sorted after it silently takes the entries.
    #[test]
    fn the_log_stays_last_whatever_else_the_body_carries() {
        let mut b = String::from("## Overview\nwhat this is\n\n## Not doing\nthe other thing\n");
        append_dated(&mut b, "Log", "claimed");
        assert_eq!(headings(&b).last().unwrap(), "Log");

        // And an entry lands in it even when it arrives out of order.
        let mut t = Task::new("t", "t-1");
        t.body = String::from("## Overview\nwhat this is\n\n## Log\n- 2026-08-15 claimed\n\n## Not doing\nthe other thing\n");
        t.log("blocked");
        assert!(section_of(&t.body, "Log").unwrap().contains("blocked"));
        assert!(!section_of(&t.body, "Not doing").unwrap().contains("blocked"));
    }

    /// The repair. Which section a stray belonged to is read off document
    /// order, from the sections a payload is written into — `Details` here.
    #[test]
    fn a_stray_section_folds_back_into_the_prose_above_it() {
        let b = "## Overview\nshort\n\n## Details\nthe question\n\n## Answer\nno\n\n## Log\n- 2026-08-15 claimed\n";
        let got = fold_stray_sections(b).expect("something to fold");
        assert_eq!(headings(&got), ["Overview", "Details", "Log"]);
        assert!(section_of(&got, "Details").unwrap().contains("### Answer"));
        assert!(section_of(&got, "Overview").unwrap().trim() == "short", "not the nearest, the right one");
        assert!(fold_stray_sections(&got).is_none(), "and it is idempotent");
    }

    /// A stray sorted after `## Log` is there because the sort put it there, so
    /// it belongs to `Overview` — and the dated lines appended into it since
    /// belong back in the log.
    #[test]
    fn entries_swallowed_by_a_displaced_heading_come_back() {
        // One of each shape, which is what a body that has been swallowing
        // entries across this change actually looks like. Recognising only the
        // newer stamp would fold half a log back and leave half behind.
        let b = "## Overview\nthe brief\n\n## Log\n- 2026-08-15 claimed\n\n## The shape\nlike so\n- 2026-08-16 → todo\n- 2026-08-17T09:04:00Z → doing\n";
        let got = fold_stray_sections(b).expect("something to fold");
        assert_eq!(headings(&got), ["Overview", "Log"]);
        let log = section_of(&got, "Log").unwrap();
        assert!(log.contains("2026-08-15 claimed") && log.contains("2026-08-16 → todo"));
        assert!(log.contains("2026-08-17T09:04:00Z → doing"), "the instant-stamped entry too: {log}");
        let overview = section_of(&got, "Overview").unwrap();
        assert!(overview.contains("### The shape") && overview.contains("like so"));
        assert!(!overview.contains("→ todo"), "the entry is not left in the prose as well");
    }

    /// `Log` is append-only and belongs to `wsp note`, so it is not offered to
    /// an editor. Everything else in the vocabulary is, and the lists must not
    /// drift — `edit_prose` naming its own pair is what let `--decisions` fall
    /// through and overwrite `Overview`.
    ///
    /// A project's list is the whole body minus the log; a task's is that minus
    /// `Handbook`, which is the one section only a project has. Stated as two
    /// assertions over `SECTIONS` rather than two literals, so adding a section
    /// cannot leave one of them behind.
    #[test]
    fn the_editable_sections_are_the_body_minus_the_log() {
        let editable: Vec<&str> = SECTIONS.iter().copied().filter(|s| *s != "Log").collect();
        assert_eq!(PROJECT_PROSE.to_vec(), editable);
        assert_eq!(
            PROSE.to_vec(),
            editable.iter().copied().filter(|s| *s != "Handbook").collect::<Vec<_>>(),
        );
        assert!(!PROSE.contains(&"Log") && !PROJECT_PROSE.contains(&"Log"));
        // Order is the order a body is written in, so the two agree wherever
        // they overlap — a section list that sorted differently would rewrite
        // every body it touched.
        assert!(PROSE.iter().all(|s| PROJECT_PROSE.contains(s)));
    }

    // ---- the worklist record ---------------------------------------------

    /// The format, exactly as it is written in a file somebody hand-edits, and
    /// back out again. The line format is the shape everything downstream types
    /// against, so this asserts the reading of a written file rather than the
    /// symmetry of two functions written together.
    #[test]
    fn a_group_line_says_what_may_run_at_once_and_what_to_read_before_going_on() {
        let written = "\
- 1  robustness-069
  stop: this changes how spawn behaves for every agent after it. If it does
        not land clean, stop — the whole night's spawning depends on it.
- 2  render-071  render-022  data-006
- 3  x2  render-041  render-068  render-072
";
        let gs = parse_groups(written);
        assert_eq!(gs.len(), 3, "three lines, three groups");
        assert_eq!(gs[0].members, ["robustness-069"]);
        assert_eq!(gs[0].cap, None, "no cap is as many as the machine allows");
        assert!(
            gs[0].stop.starts_with("this changes how spawn behaves")
                && gs[0].stop.ends_with("depends on it."),
            "the wrapped prose is one paragraph again: {:?}",
            gs[0].stop,
        );
        assert_eq!(gs[1].members.len(), 3);
        assert_eq!(gs[2].cap, Some(2), "`x2` is a cap on the work");
        assert_eq!(gs[2].members, ["render-041", "render-068", "render-072"]);

        // Round trip. What the file said comes back as what the file said,
        // which is what makes the body safe to hold the structure in.
        assert_eq!(render_groups(&gs), written);
        assert_eq!(parse_groups(&render_groups(&gs)), gs);
    }

    /// `kind:` is a line of the group's own, beside its caption, and round-trips.
    #[test]
    fn a_groups_kind_is_its_own_line_and_round_trips() {
        let text = "- 1  a-1\n  kind: components\n  caption: c\n- 2  a-2\n";
        let gs = parse_groups(text);
        assert_eq!(gs[0].kind, "components");
        assert_eq!(gs[0].members, vec!["a-1"], "not a member");
        assert!(gs[1].kind.is_empty());
        let mut w = Worklist::new("l", "t");
        w.set_groups(&gs);
        assert_eq!(w.groups()[0].kind, "components");
        assert!(w.groups()[1].kind.is_empty());
    }

    /// `weight:` and `weight <member>:` are lines of the group's own and round-trip.
    #[test]
    fn a_groups_weights_are_their_own_lines_and_round_trip() {
        let gs = parse_groups("- 1  a-1  a-2\n  weight: light\n  weight a-2: heavy\n- 2  a-3\n");
        assert_eq!(gs[0].weight, "light");
        assert_eq!(gs[0].light_for("a-1"), Some(true));
        assert_eq!(gs[0].light_for("a-2"), Some(false), "the member's line beats the group's");
        assert_eq!(gs[1].light_for("a-3"), None);
        let again = parse_groups(&render_groups(&gs));
        assert_eq!(again[0].member_weights.get("a-2").map(String::as_str), Some("heavy"));
        assert_eq!(again[0].weight, "light");
        assert_eq!(again[0].members, vec!["a-1", "a-2"], "no weight line is read as a member");
    }

    /// `together:` is a line of the group's own and round-trips.
    #[test]
    fn a_groups_together_is_its_own_line_and_round_trips() {
        let gs = parse_groups("- 1  x3  a-1  a-2\n  together: yes\n- 2  a-3\n");
        assert!(gs[0].together && !gs[1].together);
        assert_eq!(gs[0].members, vec!["a-1", "a-2"]);
        assert_eq!(parse_groups(&render_groups(&gs)), gs);
    }

    /// `stop-checks:` is one item to a line, beside the stop and not in it, and
    /// a command's own spacing and colons survive a round trip; a wrapped item
    /// is the one item, and the next group is not made of its words.
    #[test]
    fn stop_checks_sit_beside_the_stop_and_round_trip_one_item_to_a_line() {
        let written = "\
- 1  a-1  a-2
  id: 1
  stop: the cost line stays under five dollars
  stop-checks:
      - suite (20m): cargo test --lib
      - doc: grep -c 'pilot' docs/pilot.md   # two  spaces
  verdict: passes
- 2  a-3
  id: 2
";
        let gs = parse_groups(written);
        assert_eq!(gs.len(), 2);
        assert_eq!(gs[0].stop, "the cost line stays under five dollars");
        assert_eq!(gs[0].stop_checks, vec!["suite (20m): cargo test --lib", "doc: grep -c 'pilot' docs/pilot.md   # two  spaces"]);
        assert_eq!(gs[0].verdict, "passes", "the block ends where the next label begins");
        assert!(gs[1].stop_checks.is_empty());
        assert_eq!(render_groups(&gs), written);

        let wrapped = "- 1  a-1\n  stop-checks: - one: sh a.sh\n      - two: sh b.sh\n        --strict\n- 2  a-2\n";
        let gs = parse_groups(wrapped);
        assert_eq!(gs.len(), 2, "a continuation is not a group");
        assert_eq!(gs[0].stop_checks, vec!["one: sh a.sh", "two: sh b.sh --strict"]);
        assert_eq!(parse_stop_checks("- a: x\n- b: y\n"), vec!["a: x", "b: y"]);
    }

    /// The ordinal is a rendering of the position, not an id. So the queue is
    /// line order, a hand-edit that inserts a group without renumbering means
    /// what it looks like it means, and the next write puts the numbers right.
    #[test]
    fn the_ordinal_is_the_position_and_is_rewritten_rather_than_trusted() {
        let gs = parse_groups("- 9  a-001\n- 1  b-002\n- c-003\n");
        assert_eq!(gs.len(), 3);
        assert_eq!(gs[0].members, ["a-001"], "line order is the queue");
        assert_eq!(gs[2].members, ["c-003"], "and a line with no ordinal is still a group");
        assert_eq!(render_groups(&gs), "- 1  a-001\n- 2  b-002\n- 3  c-003\n");
    }

    /// `×` is what the design wrote and `x` is what the keyboard has, so both
    /// read and one is written. Being told your cap is a task id would be a
    /// poor way to learn which.
    #[test]
    fn a_cap_is_read_in_either_of_the_two_ways_it_gets_typed() {
        for line in ["- 1  ×2  a-001  a-002", "- 1  x2  a-001  a-002", "- 1  X2  a-001  a-002"] {
            let gs = parse_groups(line);
            assert_eq!(gs[0].cap, Some(2), "{line}");
            assert_eq!(gs[0].members, ["a-001", "a-002"], "{line}");
        }
        assert_eq!(render_groups(&parse_groups("- 1  ×2  a-001")), "- 1  x2  a-001\n");
    }

    /// Seven ids do not always fit on a line, and somebody will wrap them.
    /// `wsp-134`: a group's policy survives the file, and `manual` and no
    /// line at all both mean a group wsp does not run.
    #[test]
    fn a_groups_agent_line_round_trips_and_reads_as_a_policy() {
        let text = "- 1  a-1  a-2\n  agent: claude opus high\n  stop: look\n- 2  a-3\n  agent: manual\n- 3  a-4\n";
        let groups = parse_groups(text);
        assert_eq!(groups[0].agent, "claude opus high");
        assert_eq!(groups[0].members, vec!["a-1", "a-2"], "the line is not a member");
        assert_eq!(parse_groups(&render_groups(&groups)), groups);
        let p = groups[0].policy().unwrap();
        assert_eq!((p.kind.as_str(), p.model.as_deref(), p.effort.as_deref()), ("claude", Some("opus"), Some("high")));
        assert_eq!(p.spawn_flags(), vec!["--kind", "claude", "--model", "opus", "--effort", "high"]);
        assert!(groups[1].policy().is_none() && groups[2].policy().is_none());
    }

    /// `wsp-254`: a group's id survives the file, is never read as a member,
    /// and is not the ordinal once a group has gone in ahead of it.
    #[test]
    fn a_groups_id_round_trips_and_is_not_a_member() {
        let text = "- 1  a-1\n  id: 4\n- 2  a-2  a-3\n  id: 2\n  stop: look\n";
        let groups = parse_groups(text);
        assert_eq!((groups[0].id, groups[1].id), (Some(4), Some(2)));
        assert_eq!(groups[1].members, vec!["a-2", "a-3"], "the line is not a member");
        assert_eq!(parse_groups(&render_groups(&groups)), groups);
    }

    /// A list from before ids is numbered by position, which is the name its
    /// readers already used for each group, and the next write keeps it; a
    /// group put in after that takes a number nobody has had.
    #[test]
    fn a_list_from_before_ids_is_numbered_where_it_stands_and_keeps_it() {
        let mut w = Worklist::new("l", "l");
        set_section_in_order(&mut w.body, "Groups", "- 1  a-1\n- 2  a-2\n- 3  a-3\n", &WORKLIST_SECTIONS);
        let mut groups = w.groups();
        assert_eq!(groups.iter().map(|g| g.id).collect::<Vec<_>>(), [Some(1), Some(2), Some(3)]);
        groups.insert(1, Group { members: vec!["a-9".into()], ..Group::default() });
        w.set_groups(&groups);
        let back = Worklist::from_doc(&fm::parse(&w.render()), "l");
        let ids: Vec<_> = back.groups().iter().map(|g| (g.members[0].clone(), g.id)).collect();
        assert_eq!(ids, [("a-1".into(), Some(1)), ("a-9".into(), Some(4)), ("a-2".into(), Some(2)), ("a-3".into(), Some(3))]);
        assert_eq!(back.groups_made, 4);
    }

    /// An id freed by a removal is not given again: a saved selection that
    /// named the removed group must not come to name its successor.
    #[test]
    fn an_id_a_removed_group_had_is_never_given_again() {
        let mut w = Worklist::new("l", "l");
        w.set_groups(&[
            Group { members: vec!["a-1".into()], ..Group::default() },
            Group { members: vec!["a-2".into()], ..Group::default() },
        ]);
        let mut groups = w.groups();
        groups.pop();
        w.set_groups(&groups);
        let back = Worklist::from_doc(&fm::parse(&w.render()), "l");
        let mut groups = back.groups();
        groups.push(Group { members: vec!["a-3".into()], ..Group::default() });
        assert_eq!(number(&mut groups, back.groups_made), 3);
        assert_eq!(groups[1].id, Some(3), "not 2, which group 2 had");
    }

    /// `wsp-150`: one member on claude beside opencode ones, in one group.
    #[test]
    fn a_members_own_agent_line_overrides_the_groups_for_that_member_alone() {
        let text = "- 1  a-1  a-2\n  agent: opencode m-free\n  agent a-2: claude opus high\n  stop: look\n";
        let groups = parse_groups(text);
        let g = &groups[0];
        assert_eq!(g.members, vec!["a-1", "a-2"], "the member's line is not a member");
        assert_eq!(render_groups(&groups), text, "and it round-trips where it was written");
        assert_eq!(g.policy_for("a-1").unwrap().kind, "opencode", "a member with no line runs on the group's");
        let own = g.policy_for("a-2").unwrap();
        assert_eq!((own.kind.as_str(), own.model.as_deref()), ("claude", Some("opus")));
        assert_eq!(g.policy().unwrap().kind, "opencode", "the group's line is untouched by it");

        let mut manual = g.clone();
        manual.agent = MANUAL.into();
        assert!(manual.policy_for("a-2").is_none(), "whether wsp runs the group at all is the group's line");
    }

    /// Prose that happens to begin with the word is prose: only a line naming
    /// one of the group's own members is a member's line.
    #[test]
    fn a_stop_line_that_begins_with_agent_is_not_read_as_a_members_line() {
        let text = "- 1  a-1\n  stop: if the\n  agent that ran a-9: stalls, flag it\n";
        let g = &parse_groups(text)[0];
        assert!(g.member_agents.is_empty());
        assert_eq!(g.stop, "if the agent that ran a-9: stalls, flag it");
        assert_eq!(g.members, vec!["a-1"]);
    }

    /// `wsp-232`, the shape of the verdict that did it: a barrier's verdict
    /// quoting a bullet list, wrapped by the renderer so a continuation line
    /// began `- Keystrokes`. Read back, that line was a new group 11 whose
    /// members were every word after it — two of them real task ids.
    #[test]
    fn a_verdict_whose_wrap_starts_a_line_with_a_bullet_is_still_one_verdict() {
        let mut g = parse_groups("- 1  a-1\n- 2  a-2  a-3\n");
        // Group 10's verdict on gpui-migration, verbatim up to the line that
        // broke, so the wrap falls where it fell.
        g[0].verdict = "2026-10-07T20:06:57Z PASSES. Checked at trunk tip 5b0a6d7 (all seven members, \
                        no rebase pending). Ran once, at load 4-10: `scripts/lanes.sh gate` 110 tests, 0 \
                        failed (includes gpui goldens and `host-gpui --test control`); `scripts/lanes.sh \
                        slow` 73 tests, 0 failed (includes `host-gpui --test two_terminals`). Every \
                        member's verifier holds; 346 and 347 were blocked once and fixed, and the re-reads \
                        hold. No two members undid each other: the shared files (app.rs, chrome.rs, \
                        door.rs, window.rs, gpui.md) all build and test together. Stop condition, clause \
                        by clause: - Popups, fields, drag, tooltips, control socket on gpui: met (354, \
                        346, 347, 356, 348). Every popup golden asserts its popup from the snapshot. - \
                        Keystrokes in a field never reach an accelerator (compound-085): met. Imgui-era \
                        rows: - a-196 (hand cursor): close or supersede it. Carry into group 2: a-3."
            .into();
        let written = render_groups(&g);
        assert!(
            written.lines().any(|l| l.trim_start().starts_with("- ") && l.starts_with(' ')),
            "the fixture has to wrap a bullet to a line start, or it proves nothing: {written}"
        );
        let read = parse_groups(&written);
        assert_eq!(read.len(), 2, "no group made of prose: {written}");
        assert_eq!(read, g, "and the verdict comes back whole, its bullets in it");
    }

    /// The same failure, for every word that means structure at a line start:
    /// in a stop or a verdict, a continuation is the block's whatever word it
    /// begins with, so a sentence that wraps onto `stop:` does not replace the
    /// stop and one that wraps onto `landed:` does not invent a landing.
    #[test]
    fn prose_that_wraps_onto_a_structural_word_round_trips_as_prose() {
        for word in ["- 9 a-7", "stop:", "verdict:", "agent:", "agent a-1:", "landed: a-1@abc", "- a-2"] {
            let head = word.split(' ').next().unwrap();
            for block in ["stop", "verdict"] {
                // However much filler it takes to wrap `word` onto a line of
                // its own, so the fixture does not depend on the column.
                let wrapped = (1..70).find_map(|n| {
                    let mut g = parse_groups("- 1  a-1\n- 2  a-2\n");
                    let prose = format!("{} {word} the rest", "x".repeat(n));
                    match block {
                        "stop" => g[0].stop = prose,
                        _ => g[0].verdict = prose,
                    }
                    let written = render_groups(&g);
                    let lands = written.lines().any(|l| l.starts_with("        ") && l.trim_start().starts_with(head));
                    lands.then_some((g, written))
                });
                let (g, written) = wrapped.unwrap_or_else(|| panic!("`{word}` never wrapped to a line start in a {block}"));
                assert_eq!(parse_groups(&written), g, "`{word}` wrapped to a line start of a {block}: {written}");
            }
        }
    }

    /// A removed member's line goes with it on the next write rather than
    /// waiting for an id nothing will start.
    #[test]
    fn a_member_line_for_an_id_no_longer_in_the_group_is_not_written() {
        let mut g = parse_groups("- 1  a-1  a-2\n  agent: claude\n  agent a-2: opencode\n").remove(0);
        g.members.retain(|m| m != "a-2");
        assert_eq!(render_groups(&[g]), "- 1  a-1\n  agent: claude\n");
    }

    /// Members before a `stop:` continue; everything after it is the prose.
    #[test]
    fn a_hand_wrapped_group_is_read_as_the_one_group_it_looks_like() {
        let gs = parse_groups(
            "- 2  render-071  render-022  data-006\n     wsp-043  render-057\n  stop: look at the diff\n        before going on\n",
        );
        assert_eq!(gs.len(), 1);
        assert_eq!(gs[0].members.len(), 5, "the continuation is more members");
        assert_eq!(gs[0].stop, "look at the diff before going on");
    }

    /// A worklist is a file, and the file is the record: four scalars and the
    /// groups in the body, because `fm` takes `key: scalar` and a list of
    /// groups is richer than that.
    #[test]
    fn a_worklist_round_trips_through_the_markdown_it_is_stored_as() {
        let mut w = Worklist::new("batch", "Overnight batch");
        w.set_status(WorklistStatus::Running);
        w.set_groups(&[
            Group { members: vec!["robustness-069".into()], cap: None, stop: "stop rather than push through".into(), ..Group::default() },
            Group { members: vec!["render-041".into(), "render-068".into()], cap: Some(2), ..Group::default() },
        ]);
        w.log("group robustness-069 passed");

        let got = Worklist::from_doc(&fm::parse(&w.render()), "batch");
        assert_eq!(got.id, "batch");
        assert_eq!(got.title, "Overnight batch");
        assert_eq!(got.status(), WorklistStatus::Running);
        assert_eq!(got.groups(), w.groups(), "the queue survives the disk");
        assert_eq!(got.groups()[1].cap, Some(2));
        assert!(got.section("Log").unwrap().contains("robustness-069 passed"));
    }

    /// `after:` holds several lists (`wsp-734`), and a file with one slug, the
    /// only thing written before, reads as a list of one.
    #[test]
    fn a_worklists_after_reads_one_slug_or_several_and_writes_them_back() {
        let read = |after: &str| {
            let mut w = Worklist::new("c", "C");
            w.after = split_after(after);
            Worklist::from_doc(&fm::parse(&w.render()), "c").after
        };
        assert_eq!(read("a"), ["a"], "an old single value reads the same");
        assert_eq!(read("a, b"), ["a", "b"]);
        assert_eq!(read("a,b  c,a"), ["a", "b", "c"], "commas or spaces, a repeat once");
        assert!(read("").is_empty() && read(" , ").is_empty());
        let one = Worklist::from_doc(&fm::parse("---\ntitle: C\nafter: solo\n---\n"), "c");
        assert_eq!(one.after, ["solo"]);
        assert!(one.render().contains("after: solo"), "one slug is written as it always was");
    }

    /// A group carries two blocks of prose and they are one exchange: `stop:`
    /// is the question read at the barrier behind the group, `verdict:` is the
    /// answer somebody wrote to pass it. Both wrap on the way out and both come
    /// back as the one paragraph they were, and — this is the part that could
    /// go wrong — a wrapped `verdict:` does not land inside the `stop:` above
    /// it, which is what `## Groups` being parsed line by line costs.
    #[test]
    fn a_verdict_and_the_stop_condition_it_answers_round_trip_side_by_side() {
        let stop = "if any of the three goes badly, flag and stop rather than push \
                    through — the whole night's spawning depends on it landing clean";
        let verdict = "2026-08-19T21:04:00Z all three landed and the trunk built; \
                       nothing else in the tree moved while they were out";
        let mut w = Worklist::new("batch", "Overnight batch");
        w.set_groups(&[
            Group {
                members: vec!["robustness-069".into()],
                cap: None,
                stop: stop.into(),
                verdict: verdict.into(),
                ..Group::default()
            },
            Group { members: vec!["render-041".into()], ..Group::default() },
        ]);

        let got = Worklist::from_doc(&fm::parse(&w.render()), "batch").groups();
        assert_eq!(got[0].stop, stop, "wrapped on the way out and joined on the way back");
        assert_eq!(got[0].verdict, verdict, "and the answer did not land inside the question");
        assert_eq!(got[0].members, ["robustness-069"], "nor either of them among the members");
        assert_eq!(got[1].verdict, "", "a barrier nobody has passed writes nothing at all");
    }

    /// What each member landed survives the disk, wrapped like any other block
    /// and read back as the same entries — including the member nobody could
    /// place, which is said as `?` rather than dropped. A file list wrapping
    /// across lines must not become files of the wrong member, which is what
    /// `## Groups` being parsed line by line puts at stake here.
    #[test]
    fn what_a_group_landed_round_trips_through_the_record() {
        let mut w = Worklist::new("batch", "Overnight batch");
        w.set_groups(&[Group {
            members: vec!["wl-001".into(), "wl-002".into(), "wl-003".into(), "wl-004".into()],
            verdict: "2026-08-23T09:00:00Z clean".into(),
            landed: vec![
                Landed { member: "wl-001".into(), commit: Some("e3f1c2a".into()), files: vec!["src/x.rs".into(), "src/y.rs".into()], no_commit: false },
                Landed { member: "wl-002".into(), commit: Some("9b02dde".into()), files: Vec::new(), no_commit: false },
                Landed { member: "wl-003".into(), commit: None, files: Vec::new(), no_commit: false },
                Landed { member: "wl-004".into(), commit: None, files: Vec::new(), no_commit: true },
            ],
            ..Group::default()
        }]);

        let written = render_groups(w.groups().as_slice());
        assert!(written.contains("landed:"), "{written}");
        let got = Worklist::from_doc(&fm::parse(&w.render()), "batch").groups();
        assert_eq!(got[0].landed, w.groups()[0].landed, "the whole mapping comes back");
        assert_eq!(got[0].landed[2].commit, None, "unplaced is a state, not an absence");
        assert!(written.contains("wl-004@-"), "no commit is its own word, not `?`: {written}");
        assert!(got[0].landed[3].no_commit && !got[0].landed[2].no_commit, "and it reads back as itself");
        assert_eq!(got[0].landed[1].files.len(), 0, "placed and empty is different from unplaced");

        // A long file list wraps on write; the continuation belongs to the
        // member it was written under, not to whichever one reads first.
        let many: Vec<String> = (0..12).map(|i| format!("src/dir{i}/file{i}.rs")).collect();
        w.set_groups(&[Group {
            members: vec!["wl-001".into()],
            landed: vec![Landed { member: "wl-001".into(), commit: Some("e3f1c2a".into()), files: many, no_commit: false }],
            ..Group::default()
        }]);
        let got = Worklist::from_doc(&fm::parse(&w.render()), "batch").groups();
        assert_eq!(got[0].landed[0].files.len(), 12, "all twelve survive the wrap: {}", render_groups(w.groups().as_slice()));
    }

    /// `## Groups` is the file's structure and belongs second, above the
    /// history that accumulates under it. A worklist logged through the task
    /// section order would have its groups re-filed after `## Decisions` by
    /// every note written on it — the same defect that put three log entries
    /// under a heading nothing would ever read.
    #[test]
    fn writing_a_worklists_log_does_not_move_its_groups() {
        let mut w = Worklist::new("batch", "Overnight batch");
        set_section_in_order(&mut w.body, "Overview", "what this night is for", &WORKLIST_SECTIONS);
        w.set_groups(&[Group { members: vec!["a-001".into()], ..Default::default() }]);
        set_section_in_order(&mut w.body, "Decisions", "- 2026-08-19 a thing", &WORKLIST_SECTIONS);
        w.log("started");
        w.log("group a-001 passed");

        assert_eq!(headings(&w.body), ["Overview", "Groups", "Decisions", "Log"]);
        assert_eq!(w.groups().len(), 1, "and the queue is still readable: {}", w.body);
        assert_eq!(w.section("Log").unwrap().lines().count(), 2);
    }

    /// The only state the file holds is the one somebody decides. `running` is
    /// what everything else keys on, and a word this build does not know is
    /// shown rather than laundered into `draft` on the next write.
    #[test]
    fn a_worklists_status_is_a_decision_and_nothing_about_where_it_is_up_to() {
        assert!(WorklistStatus::parse("running").unwrap().is_running());
        assert!(!WorklistStatus::parse("held").unwrap().is_running());
        assert!(!WorklistStatus::parse("paused").unwrap().is_running(), "a pause starts nothing");
        assert_eq!(WorklistStatus::parse("paused"), Some(WorklistStatus::Parked));
        assert_ne!(WorklistStatus::Parked, WorklistStatus::Held, "a person's pause is not a barrier's no");
        assert_eq!(WorklistStatus::Parked.as_str(), "parked", "the on-disk word, matching tasks");
        assert_eq!(WorklistStatus::parse("draft"), Some(WorklistStatus::Draft));
        assert_eq!(WorklistStatus::parse("finished"), None);

        let mut w = Worklist::new("batch", "Overnight batch");
        assert_eq!(w.status(), WorklistStatus::Draft, "a new list has not been started");
        w.status_raw = "abandoned".into();
        assert_eq!(w.status(), WorklistStatus::Draft, "an unknown word reads as the default");
        assert!(w.render().contains("status: abandoned"), "and is still on disk to be seen");
    }

    /// `wsp-248`: what a pass or a check records it ran on reads back into the
    /// policy that wrote it, for every shape `label` has — the effort alone,
    /// and a model with its own `/` and no effort, which must not lose its
    /// last segment to the effort.
    #[test]
    fn a_policy_label_reads_back_into_the_policy_that_wrote_it() {
        for (kind, model, effort) in [
            ("claude", None, None),
            ("claude", Some("opus[1m]"), None),
            ("claude", Some("opus"), Some("high")),
            ("claude", None, Some("low")),
            ("opencode", Some("openrouter/some-model"), None),
            ("pi", Some("openrouter/some-model"), Some("max")),
        ] {
            let p = Policy { kind: kind.into(), model: model.map(String::from), effort: effort.map(String::from) };
            assert_eq!(Policy::of_label(&p.label()), Some(p.clone()), "{}", p.label());
        }
        assert_eq!(Policy::of_label(""), None);
    }

    /// pi's efforts include `off` and `minimal`, which the old fixed list
    /// did not know. A pi line with `minimal` must parse that as the
    /// effort, not as the model; a pi label with `off` must split it off
    /// the model rather than reading it as part of it.
    #[test]
    fn a_pi_policy_parses_its_own_efforts() {
        let p = Policy::parse("pi local/qwen3.8-27b minimal").unwrap();
        assert_eq!(p.model.as_deref(), Some("local/qwen3.8-27b"));
        assert_eq!(p.effort.as_deref(), Some("minimal"));

        let p = Policy::parse("pi local/qwen3.8-27b off").unwrap();
        assert_eq!(p.model.as_deref(), Some("local/qwen3.8-27b"));
        assert_eq!(p.effort.as_deref(), Some("off"));

        let p = Policy::of_label("pi local/qwen3.8-27b/off").unwrap();
        assert_eq!(p.model.as_deref(), Some("local/qwen3.8-27b"));
        assert_eq!(p.effort.as_deref(), Some("off"));
    }

    /// Claude lines must parse exactly as before — `high` is still an
    /// effort, and `opus` is still a model. The existing round-trip test
    /// covers label→of_label→label for the closed set; this one asserts
    /// that `parse` still reads claude's five words as efforts.
    #[test]
    fn a_claude_policy_still_reads_its_five_efforts() {
        let p = Policy::parse("claude opus high").unwrap();
        assert_eq!(p.model.as_deref(), Some("opus"));
        assert_eq!(p.effort.as_deref(), Some("high"));
        let p = Policy::parse("claude high").unwrap();
        assert_eq!(p.model.as_deref(), None);
        assert_eq!(p.effort.as_deref(), Some("high"));
    }
}

/// A word of prose without the punctuation around it.
fn bare_word(word: &str) -> &str {
    word.trim_end_matches(|c: char| "`\"'()[],;:*.".contains(c))
        .trim_start_matches(|c: char| "`\"'()[],;:*".contains(c))
}

/// The words of `text` that read as files of a repository (see
/// [`Task::named_paths`]), added to `out` once each.
pub fn paths_in(text: &str, out: &mut Vec<String>) {
    for word in text.split_whitespace() {
        let w = bare_word(word);
        let last = w.rsplit('/').next().unwrap_or("");
        let ext = last.rsplit_once('.').is_some_and(|(stem, e)| !stem.is_empty() && !e.is_empty());
        let looks = (w.contains('/') && ext) || w.ends_with(".rs");
        if looks && !w.contains("://") && !w.starts_with("..") && !w.starts_with('/') && !w.starts_with('~') && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
}
