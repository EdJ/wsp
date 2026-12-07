# The barrier, run by wsp where nothing needs judgment

`wsp-326`, 2026-11-01. Builds on `wsp check` (`wsp-324`) and the verdict records
(`wsp-325`).

Ed, 2026-11-01. Of 186 barrier-check transcripts the median is 9 turns and 0.54M
tokens; 24% of the calls build and test, 20% inspect git, 19% read wsp state to
gather members and verdicts, and 0.2% drive the app. A barrier does three jobs:
**integration** (do the members hold together on the trunk), the **stop
condition** (partly mechanical, partly judgment), and **steering the run**
(follow-ups, rewriting later groups). Only the third needs an agent every time.

## What wsp runs

When a group's last member has landed and every verdict is in, the step that used
to start the barrier's agent first starts a process of its own
(`wsp worklist advance <list> --barrier-run <n>`), because the suite takes
minutes and the tick does not wait. For each repository the group's members live
in, at the trunk's tip, in the barrier's own warm tree (`barrier/<project>-<repo>/tree`, moved in place, never cloned; `wsp-342`):

1. the project's **`at barrier` steps**: the full suite, once for the group;
2. every member's **recorded `## Checks`**, replayed on the integrated trunk;
3. the group's **`stop-checks`**: the mechanical half of the stop condition.

A command two of these name runs once. **Every step runs** whatever the one
before did, because a red suite is no reason not to read a member's own check.
A step that fails once is run once more, as every `wsp check` step is, and a
flake stays on the entry.

The entry on the group says where it is: `suite:running` from the moment it is
opened (so the retake rule waits hours, not the ten minutes a bare start does),
then `suite:green` or `suite:red`. A start that failed after the suite finished
retries the start and does not run the suite again.

**The run is not a try.** `wsp-328`'s backoff (three starts of the agent, three
then five minutes apart) counts the agent's starts only. An entry with
`suite:running` is believed for three hours before it is taken again, and taking
it again runs the suite again without spending a try; an entry whose suite
finished and whose agent never came up is retried on the backoff, and does not run
the suite twice.

### The stop condition's `checks:` part

```text
- 1  compound-770  compound-771
  stop: flag Ed if the cost doubles.
  stop-checks:
      - gold (20m): cargo test -p host --test golden
      - bound: cargo test -p host-surface source_bound
```

`wsp worklist stop-checks <list> <n> --from FILE` sets them (one `- name
(limit): command` per line; `--drop` clears). The word on the group is
`stop-checks:` and not `checks:`, which is already the entries' block. Until the
barrier's check is open they may be changed, as the stop may. **A wsp from before
this reads these lines as more members**: `wsp install` before a list carrying
one is run by an older binary.

A stop check is pass/fail, and so is a member's `## Checks` line: neither takes
a measurement (`wsp-868`; README, *Measurements are outputs, not checks*). A
stop that asks for a figure is answered from what a measurement row committed.
The check agent does not time anything itself.

`wsp check --set`, `wsp worklist stop-checks`, `wsp review` and `wsp submit`
warn, and never refuse, on a line whose command looks like a measurement
(`wsp-804`): `baseline`, `bench`, `benchmark`, `measure`, `measurement` or
`trial` as a word of it (`idle_trial.py` counts), or `probe/` under a declared
limit past 120 s. Commit the figures instead, and check that they are valid with
a cheap pass/fail step, such as web-chrome's `paths` stage.

`wsp check --set` and `wsp worklist stop-checks` also warn, and never refuse, on
a line that would fail at every commit (`wsp-808`): a cargo `-p`, `--test` or
`--bin` that `cargo metadata` does not have (the warning lists those it has; it
is read in the row's tree, else the project's roots, so a target the row is yet
to add is named too), and a `grep -c` whose exit status is the step's, which is
1 on a count of zero.

### Blame

A failed step is attributed to a member:

- a member's own recorded check that fails is that member's;
- a suite or stop step that fails is named for the members who **landed a file the
  output mentions**, by its path, its file name, or for a Rust file its module
  (`store::`, the form a test failure is written in);
- one that names no file a member landed is said to be **unattributed**.

## When no agent is asked

wsp passes the barrier, through `wsp worklist go`, when **nothing needs judgment**:

- every member's newest verdict holds, and every item it `checked:` was held;
- at least one check was declared, every one ran, and every one passed;
- the group's stop has **no prose**;
- **the list's last group** asks two things more (the person, 2026-11-27,
  `wsp-1011`): no two members of that group touched one file (their diffs against
  the trunk share no path), and every member's commits are ancestors of the
  trunk, both a branch still there and each land the trunk's reflog records. A
  member whose change cannot be read off the trunk gets the agent. Earlier
  groups' files do not count. Before this the last group always got its check
  agent (Ed, 2026-11-05).

The verdict names what ran and where the results are; the group's entry reads
`passes … suite:green by:wsp`, and `cycle.log` has a line saying why. Anything
else starts the agent as before, with the **packet** in its work order: each
member and its verdict, the stop's mechanical items, and what wsp ran with whose
fault each failure reads as. The order tells it not to build or run what wsp
already ran. A barrier with nothing declared at all is never passed by wsp: with
nothing run, nobody has looked.

**It is on by default** (Ed, 2026-11-05, `wsp-396`), and a project turns it off
with `auto-pass: off` under a `## Barrier` heading in its body; one project in a
group saying off is enough. Off, wsp still runs everything, still hands the agent the packet, and logs
`would pass without an agent (auto-pass is off for a project)` for each barrier it would have
taken — the measure of what turning it on would do.

## The replay

`wsp worklist replay [<list>…]` reads the recorded barriers and never writes.
Run on Ed's store on 2026-11-01: **44 lists, 239 barriers with a check recorded,
198 that passed, 29 that held** (a hold, or a hold pending follow-ups) and **32
that passed with follow-ups**.

A barrier already on record cannot be re-run, since only `wsp` declared checks at
all then (`build`, `module`, and `full at barrier`; compound declares none), so the
replay asks what the record does hold: the stop's prose, and the reason each hold
gave.

**wsp now declares no `at barrier` suite**, and its last barrier runs no whole
suite (the person's d1, 2026-11-27, `wsp-860`: not on this shared machine). A
barrier runs the members' own recorded steps, filtered to what each changed, and
the stop's checks. Where a run holds no whole-suite step its packet reads
`Scope: members' steps only, no whole-suite step in the run` and its `cycle.log`
line ends ` · scope: members' steps only, …`: never "full". Such a run is no full
run for the safety net either: it leaves the count of scoped barriers, and the
seconds a full run took, as they were. A project that declares an `at barrier`
suite runs it there, and its words keep `full — <why>`.

| the 29 holds | |
|---|---|
| the stop had prose; an agent reads it whatever else is true | 26 |
| no prose, and the reason is a red build or test | 3 |
| no prose, and the reason is something else | **0** |

- **No hold would have slipped past the rule.** Twenty-six could not have passed
  without an agent. The other three are `issue-popout` 4 (7 tidy tests and
  `source_bound` red on the trunk, which no member's own run showed), `sidebar-2`
  8 (two golden tests red; "the PNG golden suite only runs at the gate lane") and
  `ui-to-components` 8 (`source_bound` red). Each is a red suite on the integrated
  trunk, so a project that declares those lanes at its barrier would have been held
  by the check and not by an agent. **That is a condition**: in each the members'
  own narrower runs were green, and the reason was the lane nobody ran. Compound
  declares nothing today, so it would have been held by the rule's other half
  (nothing declared, an agent) until it does.
- **Most barriers have prose, and are not the automatic pass's.** Of the 198 that
  passed, 25 had no stop prose. Under today's habit of writing the stop as a
  sentence, the rule takes about one barrier in eight off an agent; the rest only
  gain the packet. Moving a stop's mechanical items into `stop-checks` is what
  widens it.
- **What it would not have found is steering.** Of the 32 that passed with
  follow-ups, 7 had no stop prose, so an automatic pass would have taken them. Read
  by their follow-ups' titles: three were red tests the rule would have caught
  (`tweaks-next` 1, `gpui-migration` 14 and `issue-popout` 5, each with a failing
  window or golden test); four carried only what nothing mechanical sees — a stale
  hold in a comment (`compound-known-issues` 4), a doc naming a deleted type
  (`ui-to-components` 9), tests that set a process-wide variable and never restore
  it (`ui-to-components` 11), and a stale gallery plus a hung window binary
  (`tweaks-next` 3). Those four passed with small follow-ups and would have passed
  with none. That is a cost of the automatic pass, not a hold slipping, and it is
  the case for leaving the project's switch to the person.

**Decision.** The replay found no hold the rule would have let through, so the
automatic pass is allowed. It first shipped off. On 2026-11-05 Ed approved it on
one condition, the list's last group always gets its check agent, and asked for
it on by default (`wsp-396`). On 2026-11-27 the condition was narrowed to
overlap between that group's members (`wsp-1011`, above). To keep a project's barriers on an agent:

```text
## Barrier
auto-pass: off
```

The first real signal is the log: with it off, each barrier `wsp` would have
passed says so in `cycle.log`, and a week of those against what the agents found
at the same barriers is the second replay.

## Where a check's follow-ups go

`wsp worklist followup <list> <id>… --next` (`wsp-1172`, the person's pick on
`wsp-1170`, 2026-12-02) puts the rows at the head of the **next planned group**,
and passes the barrier. They share that group's work, its verifier and its
barrier: the group keeps its agent line, and where it has a stop, the stop gains
each row's done-when. A group of their own cost a whole round of spawn,
verifier and check; `wsp-1131` as one cost the `wsp-fixes-4` list 1053 s, where
in group 4 it would have cost about 140 s.

- **The last barrier**: no group is planned after it, so the rows are a group of
  their own straight after it, on the line of the group that found them.
- **`--next --own-group`**: the same placement, for a check that knows a planned
  group depends on the tail and must not start before it. Not valid with
  `--blocking`, which joins the group being run.
- **`--after-plan`** (`wsp-1173`, the person's pick on `wsp-1170`): for a red
  step that is **not the group's work**, such as a test's port race
  (`wsp-1131`). The rows are queued as a new group at the end of the plan, after
  every planned group, on the line of the group that found them, with a stop
  built from their done-whens, and the barrier passes as `--next` passes it.
  Nothing planned waits on them. The log line says `queued after the plan,
  group N (new)`. Where no group is planned after the barrier it makes the
  group `--next` would. A call gives one placement: `--next`, `--after-plan` or
  `--blocking`, and `--own-group` goes with `--next` only.
- **Which one**: the barrier's work order names both. The group's own work
  joins the next group (`--next`); a red step that is not the group's work is
  queued after the plan (`--after-plan`).
- **One round**: read off the list's log by member id, as before. The log line
  names the group joined (`follow-up by <row> passes: <ids> · join group N, the
  head of M planned`, or `group N (new), …` for a group of their own), so a group
  the rows joined has spent its round, and its own check is refused a second one:
  the rows go to the governor as a decision.
