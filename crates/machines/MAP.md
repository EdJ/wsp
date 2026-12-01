# wsp-machines

The state core's machines (`docs/state-core.md` section 3), each a pure `Domain` (`decide`, `evolve`) over the
contract's types: section 6's crate. Depends on `wsp-store-contract` and `serde_json` (an event's payload), nothing
else, and does no IO and reads no clock (`tests/layering.rs`). The hub's identity machine and its tokens left with
the old in-tree hub: they are the hub's, in its own repository. Step 2 brings the orders machine (wsp-118); seats,
rows and lists come with steps 3 and 4. wsp-server composes `Orders` with its `Mirror` (wsp-121); wsp-engine's
`agent_mandate` calls `mandate::decide` (wsp-654); the agent seat's door (wsp-649) calls `mandate::may_do` and
`mandate::may_read` (wsp-647). wsp-server composes `Knowledge` beside them (wsp-662).

## Holds

- `src/lib.rs` — the modules, and the re-exports `Knowledge`, `Orders`, `ATTEMPTS`
- `src/mandate.rs` — the agent mandate's own guards (wsp-654): `mandate::decide(held, workspace_of, cmd, by)` for
  `mandate.set` (only `person:<user>`, for their own; a `seen` that is not the held `rev` is `conflict { current }`;
  the next `rev` minted by `next_rev`) and `share.mark` (only that person, on a row or note of the private
  workspace; a shared record `invalid` with why, an absent one `not_found`), and `mandate::owns`. Pure functions,
  not a `Domain`: the mandate lives on its person's wsp, in no `State`, so the held mandate and the workspace
  lookup are handed in (wsp-engine's `agent_mandate` keeps them). Beside them the agent's rule (wsp-647), what
  `agent:<user>` may do and read: `may_do(agent, mandate, sender_of, cmd)` by the verb's line in `LINES` (`line`):
  `ask.raise`, `ask.answer`, `ask.queue` allowed, `ask.withdraw` on a message the agent sent, named refusals for
  `seat.spawn`, `row.claim|review|land|add|edit`, `list.*`, `hub.*`, `mandate.set`, `share.mark`, and every verb
  with no line refused (deny by default); `may_read(agent, mandate, record)` over a `Record` (a shared workspace's,
  readable to a member; a message or note, readable when the agent's or marked; the mandate; a topic, when turned
  on; any other private record, when marked). Both refuse with `OutsideMandate { why }`, which converts into
  `Refusal::OutsideMandate`; another person's agent is refused everything
- `tests/mandate.rs` — what each verb drafts, and every refusal in one table, each exact and drafting nothing
- `tests/agent_rule.rs` — every command of the contract under the empty and a full mandate, allowed or refused with
  its exact `why` (exhaustive over `Command`, so a new verb does not compile there without its line), a verb with
  no line refused, `ask.withdraw` on its own message only, and every read case in a second table
- `src/knowledge.rs` — `Knowledge` (wsp-662): who may set a scope's knowledge repo and who moves its head, the
  table in its module docs. `knowledge.repo.set` from the scope's owner (a person for `private`; an active hub
  admin for `shared:<name>`, standing for the group's lead, which multiplayer has not built, and for `org`), else
  `illegal { knowledge_repo, "not_owner" }` (`NOT_OWNER`); `knowledge.moved` from `wsp:<instance>` alone, else
  `illegal { knowledge_repo, "not_instance" }` (`NOT_INSTANCE`), and `not_found` with no repo; blank root or head
  `invalid`; the same root or head again an empty decision. `evolve` folds both into `State::knowledge`; a new
  root clears the head. `Knowledge::owns` and `Knowledge::owner` for a server's routing and reads;
  `Knowledge::owner_with` and `Knowledge::kept` read `Admins` kept outside the store (wsp-1097: a spoke's
  members.json `admin`, as the hub last said) beside `State::users`
- `tests/knowledge_guards.rs` — one case per row of that table: each legal command's one event and its fold, each
  refusal exact and drafting nothing, each repeat drafting nothing
- `src/orders.rs` — `Orders`, 3.1's machine: `Orders::owns(&Command)` (the seven `order.*` verbs, so a server
  routes them), `decide` with the table in its module docs, and `evolve`, which folds the `order.*` events and
  `lease.taken`/`lease.released` (`order.deliver`'s guard reads the lease). `ATTEMPTS` (3), the counted refusals
  before `failed`. Order ids are `<seat>-o<n>`, minted from the state
- `tests/orders.rs` — one test per transition of 3.1; every illegal transition in one table, each refused with
  its exact `Refusal` and nothing written (the stand-in for conformance case 9, below); each answer applied twice
  deciding nothing the second time. `Log` there is a backend's `apply` in memory: decide, stamp, fold

## Contract

- **Pure.** `decide` reads only the `State`, the command and the principal; `evolve` only the state and the
  event. A refusal drafts nothing. No `std::fs`, `std::net`, `std::process`, `std::time` or the like
  (`tests/layering.rs`).
- **The contract's refusals only** (R5: a new code is a contract row). 3.1's "no seat" is `not_found { seat }` or
  `illegal { seat, "gone", verb }`; "busy" and "not ready" are `illegal { seat, <its state>, "order.deliver" }`;
  every other illegal transition is `illegal { order, <its state>, verb }`. `order.deliver`'s fence is checked
  here too: `invalid` (another lease), `not_found` (lease), `held`, `stale`.
- **A repeat answer is an empty decision**, not a refusal: the delivery worker and the manager fold may both
  report one. `delivered` on `delivered`/`acknowledged`/`done`, `acked` on `acknowledged`/`done`, `done` on
  `done`, and `refused` on `queued`/`failed` with the same words as the order's last refusal.
- **`mirror` is refused `illegal`, state `owned`**, as the contract's MAP.md says a real domain refuses it; any
  other verb not `owns`'s is `invalid`.

## Choices beyond 3.1

- `order.cancel` on a `cancelled` order is `illegal` (no transition; case 9 refuses it so too). `failed` may be
  cancelled.
- `order.deliver` checks the order's state before the fence and the seat, so a delivery that lost its race reads
  `illegal { order, "typed" }`, not a lease refusal.
- The refusal at the cap writes `order.failed` alone (`{why, attempts}`), not `order.refused` then `order.failed`.

## Case 9

`store-conformance`'s `case_machine_guards` builds its store with `TestDomain` (`Harness::fresh`), so it cannot run
against `Orders` without a change to the suite. `tests/orders.rs`'s
`illegal_transitions_are_refused_with_their_name_and_write_nothing` stands in for it: the same guarantee (exact
named refusal, the head and the state unchanged), through `Log`.
