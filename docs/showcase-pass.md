# The showcase pass — filed when an increment stands at its align

wsp files one row, `showcase-pass`, when the last list of an increment
finishes (the increment then stands at its align). It is filed once: the row's
id is kept on the increment, and a rerun files no second.

## The order

### 1. Coverage

Read the increment's criteria (below) and `wsp initiative showcase <id> I<n>`.
Every criterion needs an item. Add each missing one with
`wsp initiative showcase add <id> I<n> --kind … --criterion C<n> --row <row> …`.

### 2. The summary

Evidence files are put into the initiative's artefacts folder named
`showcase-<name>` (`wsp artefact put <init> showcase-shot.png …`). Any other name
is a source artefact: putting it starts a replan of the initiative you are
showing, and `showcase add --file` refuses it.

Write the summary item (`--kind summary`) with the gaps first: a criterion with
no item, a design difference, a decision that is only provisional. Then what was
built.

### 3. The design check

Take the showcase screenshots against the boards the plan names (the
initiative's artefacts folder). Record the result on the increment:
`wsp initiative align design <id> I<n> clean`, or
`… differences --items '[{"screen":"…","built":"…","design":"…"}]'`, one item
per difference. `wsp initiative align show <id> I<n> --json` carries it as
`design_check`.

### 4. Finish

Say what you found in your review summary. Do not pass the align: that is the
person's word.
