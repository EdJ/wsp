# wsp-knowledge

The knowledge formats of `docs/knowledge-layers.md`, phase 1 (files only): what a document, a scope's Layer 1 and a
scope are as text, and the lint over them. Depends on `wsp-base` (`util::slugify`) and `serde_json` (a finding as
JSON), nothing else, and does no IO and reads no clock (`tests/layering.rs`): every function takes text and gives
values, so whoever calls it reads and writes the files. Nothing outside this crate names it yet; the rest of
`kl1-files` (the repo per scope, Layer 1 in a brief, the `wsp knowledge` verbs) reads these types.

## Holds

- `src/lib.rs` — the modules and the re-exports
- `src/doc.rs` — `Doc`: `parse`, `render`, `get`/`set`/`remove`/`keys`, `body`/`set_body`, a reader per known key
  (`id`, `title`, `scope`, `layer`, `date`, `version`, `summary`, `status`, `supersedes`, `superseded_by`; `KEYS`),
  `bump`; `Layer` (1 or 2), `Status` (`draft`, `accepted`, `superseded`); `sentences`
- `src/layer1.rs` — Layer 1's two files (`PREMISES`, `ROUTING`) and their budget (`PREMISES_WORDS` = 600,
  `CARD_ROWS` = 15); `words`; the routing `Card` and its `Route`s (`parse`, `render`), `Source` (a document or a
  live `wsp` read), `Authority` (`org`, `group`, `personal`, `live`)
- `src/lint.rs` — `lint(&[File]) -> Vec<Finding>`, `Rule` and its six names, `Finding::json`
- `src/scope.rs` — `Scope`: `Private`, `Group(name)`, `Org`, with `Display` and `FromStr`
- `tests/format.rs` — a document and a card round-trip, an unknown key kept, each finding on a fixture that breaks
  that one rule, the budget's edges (600 and 601 words, 15 and 16 rows)

## Contract

- **Pure.** No `std` IO, no clock, no environment (`tests/layering.rs`). `lint` is handed each file's path and text.
- **A document is kept as written.** `Doc::parse(t).render() == t` for every text `t`, and `Doc::parse(&d.render())
  == d` for every `Doc`. The front matter's lines are held verbatim, so an unknown key, a comment and a blank line
  survive, and `set` rewrites one line (or adds one) and no other. kl5's provenance keys need no migration.
- **Front matter** is what lies between a first line `---` and the next line `---` (LF line ends). A line is a field
  when it is `key: value` with the key at the line's start; a value is one line, bare or quoted (`"…"` with `\\`,
  `\"`, `\n`, `\r`; `'…'` with `''`). There are no lists. A text without front matter is a document with no keys
  whose body is the whole text.
- **Readers are strict, `get` is not.** `date()` is `Some` only for `2026-11-19` or `2026-11-19T08:30:00Z`,
  `version()` only for a whole number from 1 up, `layer()` for `1` or `2`, `status()` for its three words, `scope()`
  for a scope. `get(key)` gives what is written.
- **A version only rises**: `bump` adds one (1 where there was none). `set("version", …)` is the raw door.
- **A card is the first table in a text** whose second line is the `| --- |` line; each line after is a row of four
  cells as written, trimmed. A short row's missing cells are empty, cells past the fourth are dropped, `\|` is a
  `|`. `Card::render` writes the table alone; a `routing.md` is a `Doc` whose body holds it.
- **A row is live** when its authority is `live` or its source is a `wsp` command.
- **A scope is the contract's workspace, as text, or the org.** `private` and `shared:<name>` are
  `wsp-store-contract`'s `WorkspaceId` forms, parsed here and not linked; any string is a name, as there. `org` is
  this crate's alone, and the contract's `WorkspaceId` does not have it.

## The lint

Six findings, each named by `Rule::name`. Files are of one scope when their `scope` key reads the same.

| finding | the file |
|---|---|
| `undated` | has no `date`, or one that is no date |
| `unversioned` | has no `version`, or one that is no whole number from 1 up |
| `no_summary` | has no `summary`, or one of more than two sentences |
| `duplicate_id` | has the id of a file before it in the same scope (ids compared as slugs) |
| `over_budget` | is `premises.md` with over 600 words in its body, or `routing.md` with over 15 rows; `over` says how far |
| `live_stored` | is no Layer 1 file and its id is a topic a live row of its scope's card names |

The first three hold for every file, `premises.md` and `routing.md` included. A file is one of those two by its
name, whatever directory it is in.

## Choices the row left open

- **`no_summary` covers a summary of more than two sentences.** The format allows two at most and the row names six
  findings, so the long one is told under this name, with the count in `detail`. A sentence ends at `.`, `?` or `!`
  before whitespace and anything but a lower-case letter, so `e.g. this` ends none.
- **A word** is a whitespace-separated piece with a letter or a digit in it: `#`, `-` and `|` are no words. The
  budget counts the body, not the front matter.
- **A live row names a topic two ways**: its kind of question, as a slug, and the document in its source cell where
  that is one. A stored document with either as its id is `live_stored`.
- **The private scope has no name**, as the contract's private workspace has none. The row was written against
  `private:<engineer>` and `group:<group>`, which the contract did not land.

## Tests

`cargo test -p wsp-knowledge` (8 tests, under a second).
