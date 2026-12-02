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

Limits: a metric's `contains` is a substring of a cycle.log line, and the two wait-loop
patterns and `compound-render` are as the live logs name them today; `compound-render` is
counted only where calls.jsonl has it as a verb, not as a child under another verb.
Check `wsp measure status s2-fortnight` after the first sample and fix the metrics file
(`wsp measure rm`, add again) before the fortnight is far along.
