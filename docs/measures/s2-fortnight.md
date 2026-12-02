# s2-fortnight: wsp-611 as a measure (wsp-778)

wsp-611 reads a ledger instead of a held list's raw logs. Declared once, on a wsp that has
`wsp measure` installed (the installed 40edd224 has not), from the install it counts from:

    wsp measure add s2-fortnight --spans before=24h,after=14d --split install \
        --from <install UTC stamp> --metrics docs/measures/s2-fortnight.metrics.json --reads wsp-611

then, so no seat is held for the fortnight:

    wsp worklist resume s2-state-core-2       # end the `--until` hold; group 1 stays held by wsp-611's collecting measure, with no seat
    # wsp-611 is parked on `after`: its ledger is the after; it is made ready when 14 d is covered

The four counts wsp-611 lists, and the metric each reads:

| count | metrics |
|---|---|
| typed-but-unsent incidents | unsent-sat, unsent-not-received, unsent-refused-delivery, orders-failed (examples keep the line, with order id and why) |
| wait-loop stalls | wait-wake-unconfirmed, wait-tell-left-typed |
| screen renders per tick | screen-renders ÷ ticks |
| wsp calls, a day before and after the install | wsp-calls, wsp-wall-ms, in spans `before` and `after` |

Sources, as pinned against the code and the live files (wsp-778 rework):

- A `.jsonl` metric reads one record kind: `kind` is `call` (the default; a record with no `k` is a
  call) or `tick`. calls.jsonl holds both, so `wsp-calls` and `wsp-wall-ms` count calls only, and
  `ticks` is `kind: tick`.
- `screen-renders` is `kind: tick` with `child: compound-reader`: the sum of `children.compound-reader.n`
  over the ticks. compound-reader is the renderer on Linux (crates/host/src/inproc.rs; on macOS it is
  `compound-render`, which this machine's ticks never show). The live calls.jsonl has no call with
  either as its verb, so a verb count was always 0.
- cycle.log patterns: `pressed submit in` (the press of a typed-and-unsent order, crates/engine/src/cycle.rs,
  tested there) and `ticks running` (wake.rs: "refused N ticks running") are lines the code writes.
  **Not pinned:** `order not received` is the word a pane is drawn with, not a logged line;
  `unconfirmed` and `left typed` are not text any code writes to cycle.log today. Those three read 0 whatever
  happens until a line exists to match, so a 0 from them is not evidence of no stall: wsp-611 must say
  so, or the stalls be read from the order and wait records instead.

Check `wsp measure status s2-fortnight` after the first sample and fix the metrics file
(`wsp measure rm`, add again) before the fortnight is far along.
