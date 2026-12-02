# s2-fortnight: wsp-611 as a measure (wsp-778)

wsp-611 reads a ledger instead of a held list's raw logs. Declared once, on a wsp that has
`wsp measure` installed (the installed 40edd224 has not), from the install it counts from:

    wsp measure add s2-fortnight --spans before=24h,after=14d --split install \
        --from <install UTC stamp> --metrics docs/measures/s2-fortnight.metrics.json --reads wsp-611

then, so no seat is held for the fortnight:

    wsp worklist resume s2-state-core-2       # end the `--until` hold; group 1 stays held by wsp-611's collecting measure, with no seat
    # wsp-611 is parked on `after`: its ledger is the after; it is made ready when 14 d is covered

The four counts wsp-611 lists, the metric that reads each, and the line or record it matches:

| count | metric | matches |
|---|---|---|
| typed-but-unsent incidents | `unsent-sat` | cycle.log `pressed submit in`, written when a typed-and-unsent order is pressed (crates/engine/src/untaken.rs) |
| | `unsent-refused-delivery` | cycle.log `ticks running`, written when a delivery is refused for running ticks (crates/seats/src/wake.rs, crates/engine/src/repair.rs) |
| | `orders-failed` | the order records in state `failed` |
| wait-loop stalls | `delivery-failed` | cycle.log `delivery failed —`, written when the seat's supervisor answers `failed` after its retries: `told X: delivery failed — …` (wake.rs `escalate`, sent.rs for a direct tell) |
| screen renders per tick | `screen-renders` ÷ `ticks` | calls.jsonl tick records (`k: tick`); renders are the sum of `children.compound-reader.n` (compound-reader is the Linux renderer, crates/host/src/inproc.rs; on macOS it is `compound-render`) |
| wsp calls, a day before and after the install | `wsp-calls`, `wsp-wall-ms` | calls.jsonl call records (no `k`, or `k: call`), in spans `before` and `after` |

Examples keep the matched line, with the order id and why.

What the wait-loop stall count is, and is not: `delivery-failed` counts a delivery that failed
after the supervisor's own retries, so a wake or tell that never reached its seat. It does **not**
count a wake emit that merely goes unconfirmed past its wait, nor a tell left `typed` past its
lease: no code logs either, so they are not declared. A line for each would have to be added
(with a test that it is written) before they can be counted; until then wsp-611 reads stalls as
delivery failures only. Every pattern in the file is text a line in the code writes, so a 0 can
be read as no incident.

A `.jsonl` metric reads one record kind: `kind` is `call` (the default; a record with no `k` is a
call) or `tick`. calls.jsonl holds both.

Check `wsp measure status s2-fortnight` after the first sample and fix the metrics file
(`wsp measure rm`, add again) before the fortnight is far along.
