//! `wsp-api`: the state core's API on the wire (docs/state-core.md sections 4
//! and 6): the envelope of 4.1, the verbs of 4.2, subscribe's frames (4.3),
//! `hello` and its token, where the server listens, a [`Principal`]'s text
//! form, and the [`Connection`] trait.
//!
//! A contract crate under `docs/components.md` R2: types, a trait and
//! constants, and no IO. It names nothing of the workspace but
//! `wsp-store-contract`, whose types (rows, seats, events, commands, refusals,
//! `Feed`) it carries. The hub's wire is no part of it: that is
//! `wsp-hub-protocol`, which the spoke speaks. Every change to this crate is a change to the contract
//! (R5): a row of its own. A field added later is `#[serde(default)]` so that
//! an older peer's frames still decode; a code added later decodes as
//! [`Code::Unknown`]; a change an older peer cannot decode bumps [`PROTOCOL`].
//!
//! **On the wire** a connection carries one [`Frame`] per line of JSON. A frame
//! is tagged by `type` (`hello`, `welcome`, `refused`, `request`, `reply`,
//! `feed`), with its fields beside the tag. A request is 4.1's envelope:
//!
//! ```text
//! {"type":"request","v":1,"id":7,"key":"…","by":"seat:cpd-3698","verb":"row.claim","args":{…}}
//! {"type":"reply","id":7,"ok":"applied","events":[412]}
//! {"type":"reply","id":8,"err":{"code":"unsupported","text":"…"},"events":[]}
//! ```
//!
//! **The order on a connection.** The client's first frame is [`Hello`],
//! answered [`Welcome`] or [`Refused`] (and then closed), as the manager's is
//! (agent-manager 3.3). After it the client sends [`Request`]s, each answered by
//! one [`Reply`] with the same `id`. After the reply to `subscribe`, the server
//! also sends the subscription's frames ([`Frame::Feed`], the contract's
//! [`Feed`]): a snapshot first when `from` was absent, then every event in
//! commit order, and a beat every [`BEAT_SECS`]. A connection holds at most one
//! subscription, so a feed frame names no request.
//!
//! **Where and with what.** One token per instance, in `$WSP_STATE/`[`TOKEN_FILE`]
//! (mode [`TOKEN_MODE`]). The server writes where it listens to
//! `$WSP_STATE/`[`LISTEN_FILE`] ([`Listen`]) and clients read it. That file
//! stands for 4.1's `api.sock`: per D19 the API is TCP on loopback and the
//! tailnet from the start, with no unix socket.

use serde::{Deserialize, Serialize};
use serde_json::Value;

mod conn;
pub mod principal;

#[cfg(any(test, feature = "test-support"))]
pub use conn::{pair, Memory};
pub use conn::{ConnError, Connection, MAX_LINE};

pub use wsp_store_contract::{
    Applied, Ask, AskKind, AskState, Command, Event, EventId, Feed, IdempotencyKey, KnowledgeScope, List,
    ListFilter, ListId, Machine, Order, OrderState, Principal, Reading, Refusal, Row, RowFilter, RowId, Seat,
    SeatFilter, SeatId, State, Subscribe, BEAT_SECS, MISSED_BEATS,
};

/// The protocol's version: the envelope's `v` and both sides' `protocol` in
/// [`Hello`] and [`Welcome`]. A change that an older peer cannot decode bumps
/// it; an additive field does not.
pub const PROTOCOL: u32 = 1;

/// The token's file under `$WSP_STATE`: one token per instance, which every
/// client's [`Hello`] carries.
pub const TOKEN_FILE: &str = "api.token";

/// The token file's mode.
pub const TOKEN_MODE: u32 = 0o600;

/// Where the server listens, under `$WSP_STATE`, as a [`Listen`]: written by the
/// server when it binds, read by clients. It stands for 4.1's `api.sock` (D19).
pub const LISTEN_FILE: &str = "api.json";

/// The most events one `events` reply carries; a request asking for more, or
/// for no bound, gets this many.
pub const MAX_EVENTS: u32 = 1000;

/// The most bytes of events one `events` reply carries, counted as each
/// event's compact JSON: half of [`MAX_LINE`], so the page and its envelope
/// stay one line a carrier reads. A page stops before the event that would
/// pass it (wsp-378: 1000 events of today's log were 19.4 MB), but always
/// carries its first event, so paging moves on; the reply's `through` says
/// where it stopped.
pub const MAX_EVENTS_BYTES: usize = MAX_LINE / 2;

/// The read verbs of 4.2 and `subscribe`, as [`Verb`] names them on the wire,
/// and the knowledge reads (wsp-664: `knowledge.list`, `knowledge.read`,
/// `knowledge.load`, `knowledge.grep`).
pub const READ_VERBS: &[&str] = &[
    "state",
    "row",
    "rows",
    "list",
    "lists",
    "seat",
    "seats",
    "orders",
    "asks",
    "machines",
    "events",
    "subscribe",
    "wip",
    "throttle",
    "spend",
    "show",
    "readings",
    "whoami",
    "knowledge.list",
    "knowledge.read",
    "knowledge.load",
    "knowledge.grep",
];

/// The command verbs, as the contract's [`Command`] names them on the wire: the
/// 19 of 4.2, step 1's `mirror`, and step 2's orders machine (`order.deliver`
/// and the executor's answers, wsp-117), the hub's identity verbs (wsp-158), and
/// an ask's legs (wsp-872: `ask.queue`, `ask.shown`, `ask.withdraw`, `ask.expire`), and the agent's mandate
/// (wsp-646: `mandate.set`, `share.mark`), and a scope's knowledge repo (wsp-661:
/// `knowledge.repo.set`, `knowledge.moved`). A server that does not run one yet answers
/// it [`Code::Unsupported`]; a verb in neither table is unknown to this build.
pub const COMMAND_VERBS: &[&str] = &[
    "row.add",
    "row.edit",
    "row.claim",
    "row.review",
    "row.block",
    "row.park",
    "row.land",
    "list.go",
    "list.hold",
    "list.release",
    "seat.spawn",
    "seat.end",
    "seat.despawn",
    "order.send",
    "order.cancel",
    "ask.raise",
    "ask.answer",
    "ask.ack",
    "machine.set",
    "mirror",
    "order.deliver",
    "order.delivered",
    "order.acked",
    "order.refused",
    "order.done",
    "hub.user.add",
    "hub.user.revoke",
    "hub.token.issue",
    "hub.token.revoke",
    "hub.workspace.add",
    "hub.member.set",
    "hub.user.admin",
    "ask.queue",
    "ask.shown",
    "ask.withdraw",
    "ask.expire",
    "mandate.set",
    "share.mark",
    "knowledge.repo.set",
    "knowledge.moved",
];

// ---------------------------------------------------------------- identities

/// A request id, picked by the client and echoed on the reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReqId(pub u64);

/// The instance's API token (the contents of [`TOKEN_FILE`]). A client's
/// [`Hello`] must carry it. Its `Debug` does not print it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ApiToken(pub String);

impl std::fmt::Debug for ApiToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiToken(..)")
    }
}

/// [`LISTEN_FILE`]'s contents: every address the server listens on
/// (`host:port`), loopback first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listen {
    pub addrs: Vec<String>,
}

// ---------------------------------------------------------------- the frame

/// One line on a connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Frame {
    /// Client → server, first on every connection.
    Hello(Hello),
    /// Server → client: the hello was accepted.
    Welcome(Welcome),
    /// Server → client: the hello (or a frame before it) was refused; the
    /// connection closes after this.
    Refused(Refused),
    /// Client → server: one verb.
    Request(Request),
    /// Server → client: the answer to the request with its `id`.
    Reply(Reply),
    /// Server → client: one frame of the connection's subscription.
    Feed(Feed),
}

// ---------------------------------------------------------------- hello

/// `hello { token, by, client, protocol }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    /// The instance's token. A connection without the right one is refused
    /// [`Code::Unauthorised`] and closed.
    pub token: ApiToken,
    /// Who the connection acts for, in the text form; every request's `by` is
    /// checked against it (4.1).
    #[serde(with = "principal")]
    pub by: Principal,
    /// What is calling, for the server's log (`wsp 0.1.0`, `web-chrome`).
    pub client: String,
    /// [`PROTOCOL`] as the client was built.
    pub protocol: u32,
}

/// `welcome { server, protocol, head, by }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// The instance the server serves (the name in `wsp:<instance>`).
    pub server: String,
    /// [`PROTOCOL`] as the server was built.
    pub protocol: u32,
    /// The id of the last committed event.
    pub head: EventId,
    /// Who the connection is, in the text form: every request's `by` must be
    /// it. The hello's `by` on a server that trusts it; on the hub (wsp-161)
    /// the principal the hello's token names, whatever `by` the hello sent.
    /// Absent from a server older than it (an additive field).
    #[serde(default, with = "principal::optional", skip_serializing_if = "Option::is_none")]
    pub by: Option<Principal>,
}

/// `refused { code, text }`: the answer to a hello the server will not take
/// ([`Code::Unauthorised`], [`Code::Protocol`]) or to a first frame that is no
/// hello ([`Code::Malformed`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    pub code: Code,
    #[serde(default)]
    pub text: String,
}

// ---------------------------------------------------------------- requests

/// 4.1's envelope: `{ v, id, key?, by, verb, args }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// [`PROTOCOL`].
    pub v: u32,
    pub id: ReqId,
    /// The idempotency key, on commands only: a retry after a lost reply sends
    /// the same key and gets the first result (2.2). A command without one is
    /// refused [`Code::Invalid`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<IdempotencyKey>,
    /// Who asks, in the text form (`seat:cpd-3698`); checked against the
    /// connection's hello.
    #[serde(with = "principal")]
    pub by: Principal,
    /// The verb and its `args`.
    #[serde(flatten)]
    pub call: Call,
}

/// What a request asks: `verb` and `args`, beside the envelope's fields.
///
/// Decoded in this order: a read verb ([`Verb`]), then a command ([`Command`]),
/// then [`Call::Unknown`], which keeps the request's `id` readable so the
/// server can answer it: [`Code::Malformed`] when the verb is in
/// [`READ_VERBS`] or [`COMMAND_VERBS`] (its `args` did not fit), and
/// [`Code::Unsupported`] when it is in none (a hub's verb among them).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Call {
    Verb(Verb),
    Command(Command),
    Unknown {
        verb: String,
        #[serde(default)]
        args: Value,
    },
}

/// The read verbs of 4.2 and `subscribe` (4.3), tagged by `verb`, with their
/// `args`. A verb with no arguments ([`NoArgs`]) reads `args` left out,
/// `null` or `{}`; any other verb needs its `args`, `{}` when every one has a
/// default (a filter, `subscribe`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verb", content = "args", rename_all = "snake_case")]
pub enum Verb {
    /// The whole domain and the id it is consistent at.
    State(#[serde(default)] NoArgs),
    Row {
        row: RowId,
    },
    /// Rows the filter keeps; each as its head, without its text, where
    /// `heads` (wsp-743).
    Rows(#[serde(default)] RowFilter),
    List {
        list: ListId,
    },
    /// Every list; each without its text where `heads` (wsp-743). `args` may
    /// be left out, `null` or `{}`, as before the filter.
    Lists(#[serde(default)] ListFilter),
    Seat {
        seat: SeatId,
    },
    Seats(#[serde(default)] SeatFilter),
    /// Orders, of one seat when `seat` is named, in any of `states` (all when
    /// empty).
    Orders {
        #[serde(default)]
        seat: Option<SeatId>,
        #[serde(default)]
        states: Vec<OrderState>,
    },
    /// Asks, notes and flags of any of `kinds` in any of `states` (all when
    /// empty).
    Asks {
        #[serde(default)]
        kinds: Vec<AskKind>,
        #[serde(default)]
        states: Vec<AskState>,
    },
    Machines(#[serde(default)] NoArgs),
    /// Events with ids greater than `from`, in commit order, at most `limit`
    /// and never more than [`MAX_EVENTS`] nor [`MAX_EVENTS_BYTES`] of them;
    /// the answer's `through` is where the page stopped. Refused `too_old` when `from` is
    /// before what retention keeps (4.3).
    Events {
        from: EventId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    /// `subscribe { from? }` (4.3): from an id, every event after it; absent,
    /// a snapshot first. Answered [`Answer::Subscribed`], then the feed.
    Subscribe(#[serde(default)] Subscribe),
    /// What `wip` draws of `state` (wsp-695), as the store's
    /// `Reads::wip_snapshot` says: open rows whole, the rest as heads, lists
    /// whole but finished ones no seat still sits on without their text, only
    /// raised asks, the seats and claims. Finished lists no seat sits on are
    /// left out (wsp-783). A cut too long for one line under [`MAX_LINE`] is
    /// answered in parts ([`WipArgs`]); [`Answer::Wip`]'s `parts` says so.
    Wip(#[serde(default)] WipArgs),
    /// `wsp throttle --json`'s document: this machine's build throttle and
    /// the readings it acts on (wsp-307). Answered [`Answer::Throttle`].
    Throttle(#[serde(default)] NoArgs),
    /// `wsp spend --json`'s document: the last 30 days' tokens and cost
    /// (wsp-307). Answered [`Answer::Spend`].
    Spend(#[serde(default)] NoArgs),
    /// `wsp show <id> --json`'s document: a row's record, or a piece's entry
    /// when `id` names one, as the CLI resolves it (wsp-307). Answered
    /// [`Answer::Show`], or `not_found` when the CLI would say there is none.
    Show {
        id: String,
    },
    /// The readings named, every one when `names` is empty (wsp-743): what
    /// the daemon works out and no entity carries, by name, as the store's
    /// `Readings` keeps them. Answered [`Answer::Readings`].
    Readings {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        names: Vec<String>,
    },
    /// Who this connection is (wsp-165): the principal the server holds it as,
    /// and the instance it is on. On a hub the principal is what the hello's
    /// token names; groups and roles are not in v1. Answered [`Answer::Whoami`].
    Whoami(#[serde(default)] NoArgs),
    /// `knowledge.list { scope? }` (wsp-664): the documents at the head of
    /// each knowledge scope the connection's principal may read, or of the
    /// one `scope` names. Which scopes it may read the server works out from
    /// the connection, never from the request: `scope` narrows within them
    /// and never widens, and a scope it may not read is `not_found`.
    /// Answered [`Answer::KnowledgeList`], each document without its text.
    #[serde(rename = "knowledge.list")]
    KnowledgeList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<KnowledgeScope>,
    },
    /// `knowledge.read { doc, at?, scope? }`: one document whole, `doc` a
    /// path under its scope's root (with or without `.md`) or its id, found
    /// in the readable scopes in order (private, the groups', the org's) or in
    /// `scope` alone. `at` is a version (a whole number) or a commit; absent,
    /// the head. Answered [`Answer::KnowledgeRead`]; a document in no scope
    /// the principal may read is `not_found`.
    #[serde(rename = "knowledge.read")]
    KnowledgeRead {
        doc: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<KnowledgeScope>,
    },
    /// `knowledge.load { scope, layer }`: a layer (`1` or `2`) of one
    /// readable scope whole, with its token estimate. Answered
    /// [`Answer::KnowledgeLoad`].
    #[serde(rename = "knowledge.load")]
    KnowledgeLoad {
        scope: KnowledgeScope,
        layer: u8,
    },
    /// `knowledge.grep { pattern, scope? }`: the documents' lines at the head
    /// that match `pattern` (git's basic regex), over the readable scopes or
    /// the one `scope` names. Answered [`Answer::KnowledgeGrep`].
    #[serde(rename = "knowledge.grep")]
    KnowledgeGrep {
        pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<KnowledgeScope>,
    },
}

/// The `args` of a verb that takes none: written `{}`, and read from `{}`,
/// `null` or no `args` at all. Fields a newer peer adds are ignored, as any
/// struct's are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct NoArgs {}

impl<'de> Deserialize<'de> for NoArgs {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Nothing;
        impl<'de> serde::de::Visitor<'de> for Nothing {
            type Value = NoArgs;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("no arguments: none, null or {}")
            }
            fn visit_none<E>(self) -> Result<NoArgs, E> {
                Ok(NoArgs {})
            }
            fn visit_unit<E>(self) -> Result<NoArgs, E> {
                Ok(NoArgs {})
            }
            fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<NoArgs, D::Error> {
                d.deserialize_any(Nothing)
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut m: M) -> Result<NoArgs, M::Error> {
                while m
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(NoArgs {})
            }
        }
        // `deserialize_option`, so that `args` left out (serde's missing
        // field) reads as none rather than failing.
        d.deserialize_option(Nothing)
    }
}

/// `wip { at?, part? }` (wsp-783). Asked with neither, the reply is the cut
/// at the server's head: whole where it fits a line, else its first part,
/// whose [`Answer::Wip`] says how many `parts` there are. The rest are asked
/// one by one with `at` (that reply's) and `part` (1 up to `parts - 1`), and
/// the cut is the parts [`absorbed`](wsp_store_contract::State::absorb) in
/// order. A part of a cut the server no longer holds is refused
/// [`Code::Stale`]: ask again with neither. Read from `{}`, `null` or no
/// `args` at all, as `NoArgs` was before it; left out of the wire when unset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct WipArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<EventId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<u32>,
}

impl<'de> Deserialize<'de> for WipArgs {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Given {
            #[serde(default)]
            at: Option<EventId>,
            #[serde(default)]
            part: Option<u32>,
        }
        // Through `Option`, so that `null` and `args` left out read as the default.
        Ok(Option::<Given>::deserialize(d)?.map(|g| WipArgs { at: g.at, part: g.part }).unwrap_or_default())
    }
}

// ---------------------------------------------------------------- replies

/// 4.1's reply: `{ id, ok | err, events }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    /// The request's id.
    pub id: ReqId,
    /// `ok` with the answer, or `err` with why not.
    #[serde(flatten)]
    pub outcome: Outcome,
    /// The ids of the events the request wrote, in commit order; empty for a
    /// read and for a refusal.
    #[serde(default)]
    pub events: Vec<EventId>,
}

/// `ok` or `err`, beside a reply's other fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(Answer),
    Err(Failure),
}

/// What `ok` carries: one answer per verb, tagged by its name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// `state`: the snapshot and the id it is consistent at.
    State {
        state: State,
        at: EventId,
    },
    /// `row`: the row, or `null` when there is none.
    Row(Option<Row>),
    Rows(Vec<Row>),
    List(Option<List>),
    Lists(Vec<List>),
    Seat(Option<Seat>),
    Seats(Vec<Seat>),
    Orders(Vec<Order>),
    Asks(Vec<Ask>),
    Machines(Vec<Machine>),
    /// `events`: the events, and the head when they were read, so a reader
    /// knows whether to ask again from the last.
    Events {
        events: Vec<Event>,
        head: EventId,
        /// Where the page stopped: the id of its last event, or the request's
        /// `from` when it carries none. The next page is asked from it, so a
        /// page cut by [`MAX_EVENTS_BYTES`] before `limit` loses nothing.
        /// Absent from an older server, which never cut by bytes: 0.
        #[serde(default)]
        through: EventId,
    },
    /// `subscribe`: the feed follows on this connection.
    Subscribed,
    /// A command: it was applied, and its events are the reply's `events`.
    Applied,
    /// `wip`: the part of the snapshot `wip` draws, and the id it is
    /// consistent at.
    Wip {
        state: State,
        at: EventId,
        /// How many parts the cut at `at` is in, on each of them, when it is
        /// more than one (wsp-783): `state` is then the part asked, and
        /// [`WipArgs`] says how to ask the others. Left out of the wire for a
        /// cut that fits one line, so that reply is the bytes it always was.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parts: Option<u32>,
    },
    /// `throttle`: the document `wsp throttle --json` prints, the same value,
    /// so that printed pretty it is the same bytes.
    Throttle(Value),
    /// `spend`: the document `wsp spend --json` prints.
    Spend(Value),
    /// `show`: the document `wsp show <id> --json` prints.
    Show(Value),
    /// `readings`: each reading asked for that there is, by name.
    Readings(std::collections::BTreeMap<String, Reading>),
    /// `whoami`: who the connection is, in the text form, and the instance.
    Whoami {
        #[serde(with = "principal")]
        by: Principal,
        server: String,
    },
    /// `knowledge.list`: each readable document, its text left out.
    #[serde(rename = "knowledge.list")]
    KnowledgeList(Vec<KnowledgeDoc>),
    /// `knowledge.read`: the document, with its text.
    #[serde(rename = "knowledge.read")]
    KnowledgeRead(KnowledgeDoc),
    /// `knowledge.load`: the layer's documents, each with its text; the
    /// estimate (characters / 4, over every document) and whether it fits a
    /// context (under the server's 200,000).
    #[serde(rename = "knowledge.load")]
    KnowledgeLoad {
        docs: Vec<KnowledgeDoc>,
        tokens: u64,
        fits: bool,
    },
    /// `knowledge.grep`: each matching line of a document.
    #[serde(rename = "knowledge.grep")]
    KnowledgeGrep(Vec<KnowledgeHit>),
}

// ---------------------------------------------------------------- knowledge

/// What every item of a `knowledge.*` reply carries (wsp-664,
/// docs/knowledge-layers.md "Every hit carries its metadata"): the scope it
/// was read in, its front matter's `layer`, `date`, `version` and `status`
/// (so a `draft` and a `superseded` one are seen), and the commit it was
/// read at. Each field is written, `null` where the document does not say it
/// (or the repo has no commit yet, for `head`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeMeta {
    pub scope: KnowledgeScope,
    pub layer: Option<u8>,
    pub date: Option<String>,
    pub version: Option<u64>,
    /// `draft`, `accepted` or `superseded`.
    pub status: Option<String>,
    pub head: Option<String>,
}

/// A document in a `knowledge.*` reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeDoc {
    /// Its path under its scope's root.
    pub path: String,
    /// Its front matter's `id`.
    #[serde(default)]
    pub id: Option<String>,
    pub meta: KnowledgeMeta,
    /// Its whole text: in `knowledge.read` and `knowledge.load`, not in `knowledge.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// A line `knowledge.grep` found, with its document's metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeHit {
    pub path: String,
    /// From 1.
    pub line: u64,
    pub text: String,
    pub meta: KnowledgeMeta,
}

/// What `err` carries: `{ code, text }` (4.1), and the contract's refusal
/// whole when the code is one (so `too_old`'s `oldest` is read, not parsed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub code: Code,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Refusal>,
}

/// An error's code. The first eight are the contract's [`Refusal`] codes,
/// spelled as its `code` tag; the rest are the API's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    // The contract's refusals.
    Stale,
    TooOld,
    Conflict,
    Held,
    NotFound,
    Illegal,
    Forbidden,
    Invalid,
    /// A person's agent asked for what its mandate does not allow (wsp-646);
    /// the refusal's `why` names the rule, and the agent seat's verbs print
    /// it. Added after the eight above: an older peer reads it as
    /// [`Code::Unknown`].
    OutsideMandate,
    // The API's own.
    /// A line or a request that did not decode, a known verb whose `args` did
    /// not fit, or a frame out of order (a request before the hello).
    Malformed,
    /// The hello's token was wrong; the connection closes after this.
    Unauthorised,
    /// The peer speaks a [`PROTOCOL`] (or a `v`) this server does not.
    Protocol,
    /// A verb this server does not run: a command at step 1, or a verb it does
    /// not know.
    Unsupported,
    /// The store failed (the contract's `Error::Backend`); a retry may pass.
    Backend,
    /// The reply would be a line longer than [`MAX_LINE`], which the client
    /// could not read (wsp-377): nothing was sent in its place but this. The
    /// text says how long it was and how to ask for less (`rows` pages with
    /// `after` and `limit`, or takes `heads`). A retry of the same request
    /// fails the same way.
    TooLarge,
    /// A code this build does not know, from a newer peer.
    #[serde(other)]
    Unknown,
}
