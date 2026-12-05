# Planning a worklist: one seam, one group

## The rule (wsp-068)

Rows on the same seam (a function, a file region or a code path) never share a
group. Put them in consecutive groups, or make them one row with legs. Members
run side by side only when the planner names disjoint files for each, and every
row's overview names the seam and the files it touches. The project handbook
states the same rule.

Two members of one group that edit one file both start from the same trunk.
The first to land is fine. The second is sent back on a rebase conflict, and
its seat does the work again on the new trunk.

## The check (wsp-859)

`wsp worklist add <list> <row>… --group N`, `wsp worklist add <list> <a> <b>…`
(a new group of several rows) and `wsp worklist mv <list> <row> --group N` each
compare every row joining the group with every member already in it, and with
each other. A pair that names a file in common gets:

- a warning on stderr, naming the group, both rows and the file, with the
  `wsp after <second> <first>` that chains the pair inside the group (wsp-1165,
  below) and the `wsp worklist mv <list> <row> --after N` that puts the second
  row in the group after;
- a line in the list's log, `same file in group N: <a> ~ <b> both name <file>`,
  where the barrier and the governor read it.

A pair that was in the group already is not reported again.

**What it reads.** It reads each row's own account of the work: the Overview,
Evidence, Fix, Done when, Checks and Details sections, plus the title. It never
reads the Log or the notes. The reader is `crate::duplicate::names`, the one a
follow-up's "covers <file>" check uses (wsp-565). A file is any token with a
path-like stem and a source extension (`rs`, `md`, `toml`, `json`, `txt` and
the others `is_file` lists). The files a row names are the ones it *expects* to
touch, so a row that names none is not checked. The comparison is
`crate::duplicate::shared_files`.

**A warning, not a refusal.** A file named is not proof of an edit. Two rows
can name one file and edit far-apart parts of it. The edit goes through, and
the planner decides. The same two rows in consecutive groups are accepted
without a word, since the barrier between the groups puts the first row on the
trunk before the second starts.

The check runs only when rows are put into a group. Rows that a running
group's barrier attaches (`followup`) are checked by wsp-565's duplicate check
instead.

## Group caps: chain only the pairs (wsp-1165)

Where the rows of a group overlap in files only in pairs, the group is not run
`x1`. The rows that share nothing run beside each other, and each overlapping
pair is ordered with `wsp after <second> <first>`: inside one group that holds
only the second row, at `todo` and outside the cap, until the first has
landed. The person's decision of 2026-12-02, from wsp-fixes-3's group 3: six
rows planned `x1` ran one after another and the group took 1189 s against
448 s for its longest row, about 12 min (4.6 % of the list's wall) for two
pairs that shared a file (923/949 on `cmd_report.rs`, 924/927 on
`timeline.rs`).

- `x1` stays for a group whose rows really share a seam, or that loads the
  machine (wsp-086).
- The cost of the split is a rebase where a pair was mis-judged. A pair the
  planner did not see (the check reads what a row names, not what it edits)
  still lands with a rebase on the second row, as in any group.
- A row after two others waits for both: `wsp after <row> <a> <b>`.

## Merge and hand-off rows: decisions first (wsp-866)

A row that brings other history in asks everything that is the person's before
it resolves anything. trunk-green's merge row asked as it went, and 44 of the
list's 116 minutes were waiting on the person (Jesper, 2026-11-23).

**Which rows.** A title that starts with "Merge" and names `origin/`, upstream,
or `into … master|main|trunk`; or the tag `merge` or `hand-off`
(`crate::merge_row::is`).

**At planning.**

- The row runs as two legs. `decide` trials the merge, lists every conflict and
  every person-shaped choice (merge point, design clash, guard change, push),
  and asks them in one `wsp ask <row> --person --wait`. `finish` merges as the
  answers say. Both say `packet: off`. `decide` leaves the `push` line in its
  baton, and `finish` is told to read it from `wsp worklist show <list>`.
- The list's overview records the push go on a line of its own, `Push: go (who,
  when)` or `Push: no`. `wsp worklist show <list>` prints it as `push`, and a
  row that finds it there asks nothing about the push.

`wsp worklist add` and `wsp worklist status <list> planned` warn on a merge row
with no legs, printing the two `wsp leg add` commands, and on a list with no
`Push:` line. They refuse nothing.

**A merge row left as one seat** gets the same rule in its packet.

**Landing.** Merge, never rebase. A branch that holds the merge and contains
`master` lands by fast-forward, so nobody is asked for a `git merge --ff-only`.

**Who pushes.** For a row that does not land by merge, not the member: its seat
ends at submit, and the verifier lands the row after it. The land does not read
the `Push:` line.

- A shared row: wsp pushes, as part of the land. The branch goes to the trunk of
  the project's `remote:` (`origin` where it names none), fast-forward only,
  before the local trunk moves.
- A private row: the land fast-forwards the local trunk, and wsp pushes nothing.
  Where the list says `Push: go`, passing the barrier tells its governor to push
  (wsp-1005): the command, the rows it carries, and a look at what else is on the
  trunk first. A line whose first word is not `go` orders nothing, and so does
  none: the trunk stays local until someone pushes it by hand.

A by-merge row (`lands: by-merge`, [README](../README.md), "Lands by merge"),
shared or private, is neither. Its member pushes its own branch and opens the PR
before it submits, and pushes again after a send-back. A `holds` verdict lands
nothing and wsp pushes nothing. The row lands when a reviewer merges the PR: the
daemon fetches the remote's trunk and records the landing.

## A red the trunk has

A row owns a red on the trunk by saying so in its log: `wsp note <row> "trunk red: <test>"`,
the test or `file:line` as the runner prints it. The note alone is not believed (wsp-1001): a
declared red counts only where the same step, run at the trunk's tip, fails that test too. A check
that is red on a declared red asks the trunk once per trunk commit: a green in the greens ledger
at the tip, else what `<state>/trunk-reds/<project>-<repo>/failed.jsonl` records there, else a run
of the step in the trunk's own warm tree beside it (its own lock, never the check or barrier
tree), recorded for the next ask. A declared red the trunk's tip runs green on, or that its run
does not name, is not held over and pulls no row in; the check says so and fails. A trunk that
cannot be asked (no trunk branch, a run that hung or named no test) confirms nothing, and the
check fails saying why. The review rule steps in a seat run nothing on the trunk: they read only
what is recorded, and a red on a declared red with nothing recorded is said and passed on to the
verifier's check. A red whose row is `inbox`, `parked` or `blocked` is not held over and pulls
nothing in (wsp-1000): no run starts that row, so the check fails on it as on any other test. While
that row is `todo`, `doing` or `review` and not landed:

- the first check in its project that names a confirmed red pulls the row into the current group of the
  running list that holds the checked row. The barrier waits on it, and it starts beside the
  group's `xN` (the seat cap still holds). It runs on the group's agent line, or on the one it had
  in a later group of that list. A row another list holds stays there, and the checked row's log
  says so.
- a row's check (`wsp check`, the review rule steps, the rerun at a land, piece checks) passes over a step whose only
  failures are named, confirmed ones. It still fails on any other failing test, a build error, a crash, a run
  cut short, output it cannot count, or a line chaining several commands. While a red is known,
  cargo steps run with `--no-fail-fast` (after `env`, `NAME=value` and `+toolchain` too). A cargo
  run that stopped at a failed target all the same, as one inside a script can, is not held over.
- compound-react's quiet `check.mjs` report is read too: a `✗ <file>:<line> › <title>: …` line
  is named by its file and line or by its title up to the first `: `, never by its message. It is
  held over only where `playwright` is the one red stage and every failure it counts is such a
  line, since an earlier red stage stops it before Playwright.
- a named red in a serial-mode spec file is not held over: Playwright skips the tests after a
  failure there, and the quiet report lists no skipped test. The `*.spec.*` or `*.test.*` file the
  failure names is read in the checked tree, under the step's `cd` directory, for
  `describe.configure({ mode: "serial" })` or `describe.serial`. A file that cannot be found
  there fails the step too. The red's row is still pulled in.
- the red's own row, the barrier and the end build do not hold over it.

## A gate states its default (wsp-614)

A stop that waits for the person's decision holds the run until they answer.
turnaround stood 626 of its 871 minutes at two such gates, and both answers were
"go on" (Jesper, 2026-11-27).

**At planning.** Where the work behind a gate is cheap to revert, its stop says
what happens by default and the figure that decides it, in one line:

- `Default: go if <figure> is under <limit>, else the run holds.`
- `Default: stop unless <figure> is under <limit>.`

The word after `Default:` is `go` or `stop`. A row before the barrier commits
the figure, since the check does not measure. Where going on would be costly to
undo, state no default: the gate waits. Nor on a list's last gate: a go there
closes the list and cannot be turned back with a hold, so a `Default:` line on it
is read as not written.

**At the barrier.** The check takes the default without asking first, and names
in its verdict what it took and the figure. As the verdict is recorded wsp puts
it on the person's list (`wsp yours`) with how to turn it back: `wsp worklist
hold <list>` after a go, which stops anything more starting, or `wsp worklist go
<list>` after a hold. The item stays until the person answers it; the check's
seat ending, the barrier and the list closing do not take it off. A red check or
a member that did not hold still holds the barrier. A `manual` group whose stop
states a default, and is not the last, gets a check agent even where the stop
names the person.

## A question to the person says whether it holds the group (wsp-1067)

A question to the person about a group, or about one of its members, holds that
group's barrier until they answer: `wsp worklist go` refuses it and no check is
seated. That is right for a call the group's stop turns on, and wrong for a
question whose answer changes nothing in the group. pa1-tell's group 3 stood 615
minutes overnight on one, "should both repos add unicode-security?", which the
check judged, eight minutes after it was asked, would be a later row in both
repos and undo nothing in the group.

The asker is the one who knows, and no seat may withdraw or re-file the item, so
it says so when it files: `wsp ask <row> --person --no-hold "…"`. The item stays
on the person's list and is answered as ever; it is written `"holds": false`,
`wsp yours` says `holds nothing`, and the barrier does not wait for it. Without
`--no-hold` it holds, as before. File it with `--no-hold` only when a no, or no
answer at all, would leave the group's stop met; where the answer may change a
later group's plan, say so in the question, since the answer lands as a decision
on the row either way.

## A step only the person can do (wsp-920)

A run, a click, an install: a step, not a decision.

**At planning.** A step only the person can do is its own row, in a `--agent
manual` group closing the list, never part of a row a seat works. Where other
work needs the step done first, cut the list there (wsp-091): the first list
ends at the person's step, and the second waits on it (`wsp worklist after`) and
is started once the step is done.

**At a member's exit.** The step is owed, not asked: a `person:` ask is a
decision and holds the row until it is answered. The member does the seat's own
work, writes the step as `owed:` `- person: <step>` and drops the ask. The row
goes to review, wsp logs the step and tells the governor it belongs to the
list's closing person row, and the step is its own closing row.

**A denied verb, allowed to one seat (wsp-615).** `wsp mv` is on the person's
deny list, so every agent seat is refused it. The person may allow it, once and
ahead of time, to one lead or custodian seat: from a shell of their own,
`wsp grant mv primary`, or `wsp grant mv <project|list>`. A member whose row
needs a move then asks that seat, not the person
(`wsp tell primary -` or `wsp tell governor:<scope> -`), and that seat runs
`wsp granted mv …`. Nobody else acts, so the row does not wait for the person.
With no allowance, the member asks the person as before.

- The allowance names the slot, not a pane: a rotation or a respawn keeps it. It
  stands until `wsp grant mv --end`, or until another slot is named, which
  replaces it.
- An empty slot runs nothing. Name a slot that is kept seated, such as the
  primary or a project's custodian; a list's slot ends with its list.
- A seat started before `wsp install` wrote the new primary and governor settings
  does not have the allow rule yet.
- Every other seat is refused, and each call is logged on the row moved.
- Who holds the allowed slot is not a seat's to change, so the verb is not taken
  by taking the slot (wsp-1028), and not taken from its holder by replacing or
  emptying it (wsp-1129, wsp-1136). `wsp govern <slot> --take`, `wsp spawn
  --govern` (and `wsp spawn --primary`), `wsp resume <slot>` and `wsp govern
  <slot> --clear` (and `--remove`) of that slot are refused to every other seat
  and agent process, and so is `wsp govern <other> --take -w` of the room holding
  it, which would empty it. They are left to you from a shell of your own, to the
  seat already holding it, and to the successor a rotation named; the last two
  from their own seat only, and `--take` writes that seat only. A rotation and a
  reseat fill it as before, and every other slot is filled and emptied as before.
- wsp reads the seat from its own records. It refuses a grant, and those moves,
  from a seat or an agent's process, which guards against habit and not against a
  process that edits its environment. To have Claude Code refuse the grant too,
  add `Bash(wsp grant:*)` to your deny list.

## A plan older than a decision is read again before it runs (wsp-1068)

A list planned on the 19th was started on the 27th, and its groups 2-7 rested on
a hub design re-scoped on the 23rd. Group 1 ran; its barrier found it; the answer
took eleven hours.

When wsp itself starts a planned list (the daemon's pickup, and the verbs that
make a list startable, such as `wsp after`), it asks whether the list's project,
or one above it, has recorded a decision (`wsp project show <p> --decisions`)
since the list was last set `planned`. If so, the list starts and is parked
before any seat, and the log, `cycle.log` and the list's seat name the decisions
and how old the plan is.

- Read the groups against the named decisions. If the plan holds,
  `wsp worklist resume <list>` runs it. If it does not, edit it and set it
  `planned` again: that dates it afresh.
- It asks of decisions only, so a design change that is not written down as one
  is not seen. Write it as one.
- A decision that touches nothing of the list still parks it once. A list planned
  after the last decision, or in a project with none, starts as before.
- A person's own `wsp worklist go` is not asked: they have just looked at the list.

## A done-when that waits on another list's run (wsp-870)

An item such as "the next check of <row> ends with no exit 143" is shown by
another list's run, and this list cannot cause it. It is a dependency, not an
ask and not a watch (Jesper, 2026-11-24):

1. The member runs `wsp after <row> <what produces the check>`, naming a row
   another list holds, or the list itself where the row has already landed and
   the check is a later run of that list.
2. It commits and runs `wsp release <row>`. The row stays at `doing`. It holds
   no place of its group's `xN`, and the run neither reseats it nor names it
   silent. The group's barrier still waits for it.
3. Once the row has landed, or the list is done or cancelled, the run seats the
   member again. It reads the check and submits the item as held, or not held.

`wsp after <row> --clear` calls the wait off. What cannot finish before the
member does is refused: a list that holds the member, one that waits on one that
does (`wsp worklist after`), a row such a list holds, and a list or row where
another member already waits on this one's. A row run as legs does not release:
`after` holds the legs it has still to start (`docs/legs.md`, *The run*,
wsp-835). A row run as pieces is not held this way.

A later list edit (`wsp worklist after`, `add`, `mv`, `cut`, `followup`, and
`wsp initiative increment` or `align pass --fix-next`, which order lists by
`after`) that would leave a member's wait unable to finish is refused too,
naming the member and what it rests on (wsp-1009).

## A bar only the live daemon can show (wsp-557)

The daemon and the CLI run what was installed, so a figure read on the live
store does not move when a member's commit lands. No seat can show it: a member
or a check never installs or swaps the live daemon. read-api's barrier ran
green and stood held 115 minutes waiting for the install (Jesper, 2026-11-24).

**At planning.** A done-when or a stop names two things apart:

- what the member shows, on a copy of the store served by its own build, such as
  "on a `.backup` copy, `wsp wip --json` under 100 ms";
- the live measurement, written as **owed after the install**, such as "owed
  after install: the same under 100 ms on the live store". It is no item the
  member is asked to hold.

**At the barrier.** A check whose only miss is the install, with the code
verified, holds with `cause: env`. Where the group changed wsp's own code, wsp
then tells the governor to install at once (the standing approval of
2026-11-24, unless the project holds installs, below) and to have the barrier
checked again: `wsp worklist park <list> "…"`, then `wsp worklist resume
<list>`. The fresh check re-reads the figure. `go` is not used for it, since it
passes the barrier unchecked.

**A hold on installs (wsp-1085).** A measure that must run on one install (a
fortnight of the installed fleet's own records) is spoiled by every install
before it ends, and the barrier notice, which knows nothing of the measure,
told governors "install now" through it: wsp-611's earliest count moved from
2026-12-11 to 2026-12-13 on four installs. The person's rulings (wsp-1085 d1,
project d10) hold over the standing approval. They are recorded where the notice
reads them: `wsp project set <project> install_hold=<UTC stamp>`. While the
stamp is ahead, a pass over wsp's own code says **Install owed, and held** and
names the date, with no install order; the governor acknowledges it and reports
the install deferred, and one install at or after the stamp covers everything
owed. `install_hold=off` lifts it; a stamp that has passed does nothing. The row
that starts a measure sets the hold, and the row that ends it lifts it.

## A figure that needs a day (wsp-617)

A figure taken over a span of time (a day of calls on the installed trunk, a
week of incidents, a fortnight) is not waited out by a stop or a hold.
m1-agent-manager stood 61 minutes, 46 % of its wall, at a stop for the install
and a day, and then went on without the day; m3-agent-manager did the same.
Jesper's pick (2026-11-20): an interim read plus a follow-up row.

**At planning.**

- No stop before the measure asks for the span. It asks at most for what can be
  read as soon as the trunk is installed.
- The measure row reads the window there is since the install and calls the
  result interim: the window's start and length beside each figure, each one met,
  missed or owed for want of window.
- The figures over the whole span are a follow-up row, filed with the plan and in
  no list that waits for it. Its overview names the install the span counts from
  and the earliest time it is due, and it is parked until then (`wsp park <row>
  "due <when>, a day after <the install>"`).

**The convention (wsp-778).** Any measure over a span of time (hours, a day, a
week, a fortnight) is a `wsp measure`: never a held list, a `--until` stop, a
follow-up row parked until a date, or a seat left waiting. The span is a
parameter, and a window of hours works as a window of weeks does.

**At planning.**

- Declare it with `wsp measure add <name> --for SPAN --metrics FILE --reads
  <row>` (a paired window, such as a day before and a day after an install, is
  `--spans before=24h,after=24h --split install`). The metrics file names each
  count over wsp's own records; see `docs/measures/s2-fortnight.metrics.json`.
- The reader row is a normal row with no stop and no hold. It stays unseated
  while the measure is `collecting` and is made ready when the ledger covers the
  span, and its list holds no governor seat and stands out of the queue.
- Coverage is the sum of sampled intervals, so a restart or a day with the fleet
  down does not count as quiet time: it is a gap line on the ledger.
- The reader reads `wsp measure status|report <name> --json`, and calls an
  interim read interim (`report` labels it) when it must read before the span.
- The size check flags a done-when or stop that holds, waits or stops `--until`
  a span of hours or more, signal (d), unless the row names `wsp measure`.
