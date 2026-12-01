# wsp-store-contract

What the other components may name of the records without depending on a store (`docs/components.md` R2, cut
`c5`). A contract crate: types, traits and constants, no logic and no IO. Depends on `serde` (derive) and
`serde_json` (an event's payload), nothing in the workspace. `wsp-store` uses the constants; nothing uses the
state core's types yet (wsp-046): the conformance suite (wsp-047) and `wsp-store-sqlite` (step 1) will.

## Holds

- `src/lib.rs` — today's file store's constants (`SCHEMA`, the section lists, `DEFAULT_LEASE`, the policy words),
  unchanged; the modules below, re-exported at the root
- `src/id.rs` — 2.1's keys and 2.2's values: `EventId` (monotonic), `IdempotencyKey`, `Token` (per lease name),
  `Rev`, `At` (Unix ms), the ids (`RowId`, `ListId`, `GroupId`, `SeatId`, `OrderId`, `AskId`, `MachineName`,
  `LeaseName`, with `LeaseName::deliver(&SeatId)` naming `deliver:<seat>`, `ProjectId`, `RunKey`, and the hub's `UserName`, `TokenId` and `SharedName`: any string, text form the string itself; `WorkspaceId`, wsp-168; `KnowledgeScope` (`Workspace(WorkspaceId)` or `Org`), `DocId` and `DocVersion`, wsp-661), and `Principal` (person, seat, manager, executor, `wsp:<instance>`, and `agent:<person>`, wsp-872)
- `src/entity.rs` — 2.1's entities with section 3's states as enums: `Row`/`RowState` (3.3), `List`, `Group` and
  their shared `ListState` (3.4), `Seat`/`SeatState` (3.2), `Order`/`OrderState` (3.1), `Claim`, `Ask` (kind
  ask/note/flag/tell, with its two legs: `Deliver`, `Leg`, `answered_by`, `re`, wsp-872, and `corrects`, wsp-646), the agent's mandate (`AgentMandate`, `MayShare`, `ShareTopic`, `ProposalKind`, `Urgent`, `Sender`, `Quiet`, `QuietHours`, wsp-646, below), `Run`, `Machine`/`Transport`, `Lease`, and the hub's `User` and `Credential` with `IdentityState` (wsp-158); `State`, the whole domain as `snapshot()` returns it;
  `KnowledgeRepo` (wsp-661, below); `Entity`, one of row, list, seat, claim, order, ask, machine, whole, as `mirror` puts it (wsp-070). `Row`,
  `List`, `Group`, `Seat` and `Ask` carry `fields` (name → value), `Machine` its `facts`
- `src/event.rs` — `Event` (2.1: id, at, principal, kind, subject, payload), `EventKind` (the kinds section 3's
  machines write, by wire name: `seat.started`, `order.acknowledged`, ...), `Subject` (with `User` and `Credential`, and `Doc` with its text form `doc:<scope>/<id>` and `KnowledgeRepo`, wsp-661), the hub's four `hub.*` kinds, and `Draft` (an event
  before the backend stamps its id and moment); `mirror.put` and `mirror.gone` (step 1's, below)
- `src/command.rs` — `Command`, one variant per command verb of 4.2, tagged `verb` with `args` as 4.1's envelope
  carries them, `Mirror { put, gone }` (wire `mirror`, step 1's), and step 2's orders verbs (below); `Fence { lease, token }` (2.2) and `FENCED_VERBS`; `Applied` (the new events' ids); `Block`,
  `Verdict`, `ReleaseTo`
- `src/refusal.rs` — `Refusal`, tagged `code`: `stale` (a fence), `too_old` (4.3), `conflict` (a text rev, or a
  mandate's), `held`, `not_found`, `illegal` (a guard of section 3), `forbidden`, `invalid`, `outside_mandate`
  (`why`: a person's agent asked for what its mandate does not allow, wsp-646), and `unknown` for a newer
  peer's code; `Error` (refused, or the backend failed) and `Result`
- `src/domain.rs` — `Domain`: `decide` and `evolve`, the two signatures `apply` validates through (below)
- `src/store.rs` — 2.2's trait family: `Reads`, `Events` (`events_after`, `head`, `wait_for`), `Commands`
  (`apply`), `Leases`, `Claims`, `Texts`, and `Store`, all six, blanket-implemented; `RowFilter`, `SeatFilter`;
  `STORE_INSTANCE`; `Reads::wip_snapshot` (wsp-695: what `wip` draws) and the `WIP_BODIES` it leaves out (and the finished lists no seat sits on, wsp-783); the module docs' table of the events a store writes itself, and of `mirror`'s two
- `src/subscribe.rs` — 4.3: `Subscribe { from? }`, `Feed` (a snapshot, a piece of one, an event, a beat), `BEAT_SECS`,
  `MISSED_BEATS`, `SNAPSHOT_PART`, and `State::split`, `absorb` and `json_len` for a snapshot past one line (wsp-702)
- `tests/round_trip.rs` — every command, event kind, entity, entity state (with `Leg`), delivery and refusal round-tripped under its wire name,
  each table's coverage held by an exhaustive match; `FENCED_VERBS` held to the variants carrying `args.fence`; one
  `State` of every entity, with `fields`; frames from before the `fields` maps, and an `order.send` and `Order` from
  before `first` and `why`, decode; an `Ask` and an `ask.raise` from before the legs decode and keep their bytes;
  the agent's mandate in its pinned wire form, every `ShareTopic`, and an absent mandate reading as the empty one;
  `Ask.corrects`; a `KnowledgeScope`'s text, `DocId`, `DocVersion`, `KnowledgeRepo` and the knowledge commands in their wire form, and `Subject::Doc`'s text form read back for every scope and id; `LeaseName::deliver`'s spelling; a trivial `Store` and `Domain`

## Contract

Every change is a change to the contract (R5) and is a row of its own. A field added later is `#[serde(default)]`;
an event kind or refusal code added later decodes as `Unknown` on an older peer. No SQL, connection, transaction or
backend row type appears here (D1), and no tenant field: isolation is the instance (8.6).

**The traits are object-safe**, not generic: `&self` methods, no generic methods, nothing returns `Self`, so a
backend is held as `&dyn Store` or `Box<dyn Store>`, and a domain as `&dyn Domain`. The suite may still be generic
over `impl Store`. `Reads::claim` and `Claims::claim`, and `Leases::release` and `Claims::release`, share names as
2.2 writes them, so a caller holding a whole `Store` names the trait (`Claims::release(&s, row, token)`).

## Choices beyond section 2

- **Validation (wsp-043's decision (a), as recommended).** A backend's `apply` runs `Domain::decide` on its
  state, stamps the `Draft`s it returns with ids, its clock and the principal, and writes them in one atomic write;
  its state is the fold of `Domain::evolve`. `decide` takes the principal beside the command, since section 3's
  guards name who asks ("the requester holds the claim or is the person").
- `Principal` and `Subject` serialize in serde's derived form (`{"person":"ed"}`); the `person:ed` text form is a
  rendering, left to the API (step 1), since parsing it would be logic here.
- `ListState` is one enum for lists and groups, as 3.4's table is one column.
- `unblock` is `row.block` with `Block::Off`, and the verifier's holds/blocks is `row.land`'s `Verdict`, so the
  commands stay the 19 verbs of 4.2 (and `mirror`, and step 2's orders verbs, below). Executor reports of a seat
  (`started`) and a run's verdict are not commands yet; an order's (`delivered`, `acked`, `refused`, `done`) joined
  at step 2 (wsp-117, below).
- `Claims::claim` takes `Option<&Fence>`: 2.2 names a fence but not whose lease it is, and a person's claim has none.
- `Project` has no entity: rows carry a `ProjectId`, and the project's record stays in files (2.5).
- `Error::Backend` beside `Refusal`: a backend that cannot reach its file or server is no refusal, and is retried.

## The mirror: step 1's alone (wsp-070)

Step 1's store is a projection of today's truth (the files, and the managers' events the daemon folds), not the owner
of any state (docs/state-core.md section 7, step 1 as wsp-652 amends it). 4.2's verbs each carry section 3's guards, so
none can say "this entity is now X"; `Command::Mirror { put: Vec<Entity>, gone: Vec<Subject> }` says it, beside them
(expand). It is not fenced and not in `FENCED_VERBS`.

- **`decide` for `mirror` is the server's mirror domain** (`mirror::Mirror`, wsp-073): each `put` drafts `mirror.put`
  (subject the entity's, a `Claim`'s `Claim(row)`; payload the `Entity`), each `gone` drafts `mirror.gone` (payload
  `null`), and its `evolve` replaces or removes what they name. A machine put that moves only its liveness (its
  beat, `last_seen`, a beat's gauges) drafts `machine.beat` instead, payload the `Machine` (wsp-304), so a
  subscriber that wakes on entity events is not woken by heartbeats. `src/store.rs`'s table lists both.
- **A real domain refuses `mirror` as `illegal`.** `TestDomain` does (wsp-store-conformance), and so will
  `wsp-machines`: a domain that owns its entities is mirrored by nothing.
- **The `fields` maps** on `Seat`, `List`, `Group` and `Ask` (as `Row` has) carry what today's files say and the typed
  fields do not (a seat's role, the row a governor governs, its said or working word, a group's stop, a list's
  caption), so wip's json renders from `State` (wsp-076) without a typed field per key. Step 4 types the ones that stay.
- **Steps 2–4 remove it** as each machine takes its entities over; `mirror` and `Entity` go with the last.

## Orders: step 2's machine (wsp-117)

3.1's orders machine, as types only (R2); `wsp-machines` decides them, and nothing in the root crate names them yet.

- **`order.send { to, text, first }`**: `first` (default `false`) is the spawn's first work order, which goes out
  inside `seat.spawn` rather than through delivery. `Order` carries it as `first`, beside `why`, the last refusal's
  words, which wip draws; both are `#[serde(default)]`, so a frame from before them decodes.
- **`order.deliver { order, fence }`**: `queued` → `typed`, by the holder of `deliver:<seat>`
  (`LeaseName::deliver`). Fenced, so it is in `FENCED_VERBS`.
- **The executor's answers**: `order.delivered { order }`, `order.acked { order, turn_began }`,
  `order.refused { order, why, counts }` and `order.done { order }`. `counts: false` is a refusal that is no attempt
  (the seat was busy). Not fenced.
- **Who refuses them today**: `TestDomain` (`illegal`, naming the order, with its state) and the server's
  `mirror::Mirror` (`illegal`, state `mirrored`, as every verb but `mirror`).

## The hub's identity (wsp-158)

Multiplayer v1's users and tokens, as types only (R2); wsp-159's domain decides them, and nothing in the root crate
names them yet. Groups, roles and stewards are Later.

- **Commands**: `hub.user.add { name, admin }`, `hub.user.revoke { name }`, `hub.token.issue { id, user, hash }`,
  `hub.token.revoke { id }`. Events: `hub.user.added`, `hub.user.revoked`, `hub.token.issued`, `hub.token.revoked`.
  Subjects `User(UserName)` and `Credential(TokenId)`.
- **Entities**: `User { name, state, admin }` and `Credential { id, user, hash, state, issued, revoked }`, with
  `IdentityState` `active` or `revoked`. `hash` is the hex SHA-256 of the token; the token itself is never in a
  command, event or entity. `State` holds them as `users` and `credentials` (wsp-159); they are not in `Entity`.
- **No new refusals**: a second user of one name is `invalid`, and revoking a revoked token is an empty decision;
  both are wsp-159's to decide.
- **Who refuses them today**: `TestDomain` (`illegal`, naming the user or the token record, state `""`) and the
  server's `mirror::Mirror` (`illegal`, state `mirrored`).

## Workspaces (wsp-168)

Multiplayer v1's sync scopes, as types only (R2); wsp-159's domain decides the commands.

- **`WorkspaceId`**: `Private` (text `private`, the default) or `Shared(SharedName)` (text `shared:<name>`), on the wire
  as that string. A spoke has one private workspace, which needs no name because it never leaves the spoke.
- **Stamped**: `workspace` on `Row`, `List`, `Order`, `Ask`, `Event` and `Draft`. Absent reads `Private` (serde
  default) and a private one is written without the field, so what is stored today keeps its bytes. There is no
  `Project` record in the contract (a project is only `Subject::Project`), so none is stamped.
- **Commands and events**: `hub.workspace.add { name }`, `hub.member.set { workspace, user, member }`; events
  `hub.workspace.added`, `hub.member.set`. Subjects `Workspace(SharedName)` and `Member { workspace, user }`.
- **Entities**: `SharedWorkspace { name }` and `Member { workspace, user }`; not in `Entity` or `State` yet.
- **Who refuses them today**: `TestDomain` (`illegal`, state `""`) and `mirror::Mirror` (`illegal`, state `mirrored`).

## Personal agents: the agent and the two-leg message (wsp-872)

docs/personal-agents.md, "Agent to agent" and "Asynchronous by default", as types only (R2). The hub decides the legs, by
the table in "Phase 1 on the hub" (wsp-984, d8), and an end's record follows what it reports. Nothing parallel is
invented: the agent is one more principal, and a message is an `Ask`.

- **`Principal::Agent(UserName)`**: a person's agent, `{"agent": "ed"}` in serde's form, `agent:ed` in the API's text
  form. Not an entity: the person's own wsp records which of its seats is the agent and only that seat asks to speak
  as it (wsp-874), and the hub stamps `agent:<user>` only on that user's own login (wsp-984, d8). `UserName` is the
  hub's user name (wsp-560's `EngineerName` became it when that row was re-scoped).
- **`AskKind::Tell`**: an ask that wants no answer. `Ask.to` names the agent; `from` is the principal `apply` was called
  with, never an argument.
- **The legs on `Ask`**: `deliver: Deliver` (`when_active`, the default; `urgent`; `agent_only`; `{"by": <At>}`), `leg:
  Leg` (`delivered` to the agent's inbox, the default; `queued` for the person; `shown`; `answered`; `withdrawn`;
  `expired`), `answered_by: Option<Principal>` (the person, or their agent for them) and `re: Option<AskId>` (a thread).
  Each is `#[serde(default)]` and written only when not its default, so an ask stored before them decodes as
  `when_active`, `delivered`, and keeps its bytes. Assumed: `@Ed` always goes to Ed's agent, so every message to a
  person has both legs.
- **Commands**: `ask.raise` carries `to`, `deliver` and `re` (both default, and are left out when default);
  `ask.queue`, `ask.shown`, `ask.withdraw` and `ask.expire`, each `{ ask }`. Events `ask.queued`, `ask.shown`,
  `ask.withdrawn`, `ask.expired`, subject the ask, payload `null`. No guard here.
- **Who refuses them today**: `TestDomain` (`invalid`, as its other ask verbs) and the server's `mirror::Mirror`
  (`illegal`, state `mirrored`, subject the ask).

## Personal agents: the agent's mandate (wsp-646)

docs/personal-agents.md, "Acting as you" and "The mandate, as built", as types only (R2). wsp-654 writes the guards
and the mandate's home on the person's wsp, wsp-647 the rule that reads it, wsp-649 the door that refuses by it.

- **Two things are called a mandate, and only one is here.** `wsp mandate` (crates/engine/src/cmd_mandate.rs,
  `mandates.json`) is a *seat's standing direction*: which project an agent in a workspace may take work in without
  being asked, set by whoever directs that seat, keyed by agent id, and read by `wsp brief` and the resolve chain. The
  contract does not name it. `AgentMandate` is a *person's rules for their personal agent*: what `agent:<person>` may
  share, agree to and interrupt them for, set by that person alone, one per person, read by the rule that refuses the
  agent (`outside_mandate`). Its verb is `wsp agent mandate` (wsp-648). The first widens what a seat does unasked; the
  second only narrows what the agent may do, and never widens what the person may.
- **`AgentMandate { user, rev, may_share, may_agree, urgent, quiet, answer_while_active }`**, one per person. Every
  field but `user` is `#[serde(default)]` and its default is the closed one, so `{"user": "ed"}` is the empty mandate.
  `AgentMandate::empty(user)` builds it: a person with no mandate has that one (shares nothing private, agrees to
  nothing, interrupted by nobody). The one constructor here beside `LeaseName::deliver`, so the default has one home.
  - `rev: Rev`, stamped by the store that keeps it. `Rev` gained `Default` (the empty string): the revision of what
    was never set, which the empty mandate carries and a first `mandate.set` names as `seen`.
  - `may_share: MayShare { topics: BTreeSet<ShareTopic> }`. `ShareTopic` is `availability` (presence and quiet hours)
    or `working_on` (the titles of the person's rows in `doing`): derived when asked for, never stored. A topic from
    a newer writer reads `unknown`, which shares nothing. The shared workspaces the person is a member of are always
    shareable and are no field; a marked record is `share.mark`'s, below.
  - `may_agree: BTreeSet<ProposalKind>`: `ProposalKind` is any string (`information`, `schedule`); which kinds there
    are is phase 4's, and that `trunk`, `release` and `spend` are people-only is the tally's, whatever is listed.
  - `urgent: Urgent { from: BTreeSet<Sender>, kinds: BTreeSet<AskKind>, per_hour: u32 }`. `Sender` is
    `{"principal": <Principal>}` (exactly that one) or `{"user": <UserName>}` (the user as person or agent). A message
    interrupts only when its sender, its kind and the sender's count this hour all pass; all three default closed.
  - `quiet: Quiet { hours: Vec<QuietHours>, until: Option<At> }`, `QuietHours { from, to, zone }`: minutes after
    midnight (0 to 1439) on an IANA zone's clock, a `to` at or before `from` ending the next day. Nothing here reads a
    clock or checks a value.
  - `answer_while_active: bool`, `false` by default.
  - **May do is no field**: tell, ask, answer and vote are the whole set, a constant of wsp-647's rule.
- **Commands**: `mandate.set { mandate, seen }` (`seen` the revision the writer read; the store stamps the new one, so
  `mandate.rev` is not read) and `share.mark { subject, on }` (set or clear a share mark on a record: a row, `Subject::Row`, today; a note
  once phase 3 gives its `Note` a subject, wsp-882). Neither is fenced. Their guards (the person only, for their own; `conflict { current }` on
  a stale `seen`; a private record only) are wsp-654's.
- **Events**: `mandate.set` (subject `User(user)`, payload the `AgentMandate` as stored), `share.marked` (subject the
  record, payload `{"on"}`), `mandate.refused` (subject `User(user)`, by `agent:<user>`, payload `{"verb", "why"}`:
  wsp-649's record of a refusal). No new `Subject`: a mandate is about its user.
- **The refusal**: `outside_mandate { why }`, where `why` names the rule in words the agent seat's verbs print. Only
  `agent:<person>` is refused so. `wsp-api` spells it as the code `outside_mandate`; an older peer reads `unknown`.
- **Not in `State`, `Entity` or a snapshot.** The mandate and the marks are records of the person's private workspace
  on their own wsp (d7). `State` is what `snapshot()` and `subscribe` send, so a field there would be a path that
  sends them; there is none. wsp-654's module keeps them, and reads `AgentMandate::empty` where it finds none.
- **`Ask.corrects: Option<AskId>`**: the store's copy of the hub's `corrects` (wsp-1073 puts it on the hub's wire), for
  wsp-651's visible correction. `#[serde(default)]` and written only when set, so an ask stored before it keeps its
  bytes. Who may correct is the hub's guard (wsp-hub-006), not this record's. `ask.raise` does not carry it.
- **Who refuses the commands today**: `TestDomain` (`invalid`, as its ask verbs) and the server's `mirror::Mirror`
  (`illegal`, state `mirrored`, subject the mandate's user or the marked record).

## Knowledge: a scope's repo and a document as a subject (wsp-661)

docs/knowledge-layers.md, phase 1 (`kl1-files`), as types only (R2); the knowledge domain decides the commands, and
nothing in the root crate names them yet. Documents stay files in git (docs/state-core.md 2.5, option C: prose people
write stays Markdown); the store holds only where a scope's repo is and which commit it is at.

- **`KnowledgeScope`**: `Workspace(WorkspaceId)` or `Org`, its own type, so `WorkspaceId` (which has no org) is not
  changed (docs/knowledge-layers.md, assumption 1; the governor's direction on wsp-661). On the wire as a string:
  `private` and `shared:<name>`, a workspace's as `WorkspaceId` writes it, or `org`. **This text and wsp-knowledge's
  `Scope`'s (wsp-660) must agree**: that crate writes the same three and links no contract, and wsp-662's machines
  crate links only the contract, so only each crate's own test of its text holds them together. `private` names no person by
  design: a spoke's private workspace never leaves it, so one store holds one private scope.
- **`DocId`** (the front matter's `id`, any string) and **`DocVersion`** (its `version`, a bare `u64`; nothing here
  checks it is 1 or more).
- **`Subject::Doc { scope, id }`**: a document's event stream, where kl4 and kl5 write the knowledge log, in the
  store's one event table and under its principals (state-core 2.1). No second log. Its text form is
  `doc:<scope>/<id>` (`Subject::doc_text`, read back by `Subject::from_doc_text`), and it is total: in the scope a `%`
  is written `%25` and a `/` `%2F`, so the first `/` ends the scope whatever a group's name or the id holds.
- **`Subject::KnowledgeRepo(scope)`**: what the two commands and their events are about, a repo being keyed by its
  scope. Not in the packet's list; a command needs a subject to be refused under, and no other subject names a scope.
- **Entity**: `KnowledgeRepo { scope, root, head }`, `head` an `Option` (none before the first move). `State` holds
  them as `knowledge`, by scope, written only when not empty, so a snapshot from before it keeps its bytes. Not in
  `Entity`: the mirror puts none.
- **Commands**: `knowledge.repo.set { scope, root }` and `knowledge.moved { scope, head }`, neither fenced. Events of
  the same names, subject `KnowledgeRepo(scope)`: `knowledge.repo.set`'s payload the `KnowledgeRepo` as it is now,
  `knowledge.moved`'s `{"head"}`.
- **Who refuses them today**: `TestDomain` (`illegal`, state `""`) and the server's `mirror::Mirror` (`illegal`,
  state `mirrored`), each naming `KnowledgeRepo(scope)`. Only the knowledge domain accepts them.

## What a backend and a domain must agree on (wsp-065)

Found by wsp-047's MemStore; every backend picks these answers, or 2.3 case 6 (the snapshot is the fold) diverges.

- **The events a store writes itself.** `Leases`, `Claims` and `Texts::set_text` change the state with no command,
  so the backend writes their events in the same atomic step: `take` → `lease.taken` carrying the `Lease`;
  `release` → `lease.released`, payload `null`; `Claims::claim` → `claim.taken` carrying the `Claim`;
  `Claims::release` → `claim.released`, payload `null`; subjects `Lease(name)` and `Claim(row)`, by the holder.
  **`renew` writes `lease.taken` again** with the same token and the new `expires` (no `lease.renewed`): `evolve`
  reads `taken` as "the lease is now this", so `expires` stays in the fold. A claim's lease writes `claim.*` only.
  A call that changes nothing writes nothing. The table is in `src/store.rs`'s module docs.
- **`set_text`'s principal.** It takes none, so `text.set` (subject `Row(row)`, payload `{"section", "rev"}`) is by
  `Principal::Wsp(STORE_INSTANCE)`, `wsp:store`. The text stays out of the event and the state (2.5).
- **A command's fence.** No accessor (logic, R2): a fenced verb's fence is the argument named `fence`, and only a
  fenced verb has one, so a command is fenced when `args.fence` is present and not `null`. `FENCED_VERBS` lists
  them (`row.claim`, `row.review`, `row.land`, `seat.end`, `order.deliver`); `tests/round_trip.rs` holds the table
  to the variants, so a sixth fenced verb fails there until it is listed. `apply` checks the fence before `decide`.
- **Idempotency's first result.** The key is the identity: a repeated key returns the first `Applied`, even with a
  different command, which is not decided. A refusal is no result and records no key, so a retry decides again.
