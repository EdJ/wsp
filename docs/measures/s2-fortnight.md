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
| | `wait-wake-unconfirmed` | cycle.log `wake unconfirmed —`, written when a wake emit is given up as unconfirmed past its wait: `told X: wake unconfirmed — typed at the seat and no turn seen within its wait …` (wake.rs `Tell::settle`, `WAKE_UNCONFIRMED`) |
| | `wait-tell-left-typed` | cycle.log `tell left typed past its lease —`, written when a tell's order is found still `typed` and asked again: `deliver: <order> to <seat> tell left typed past its lease — asked again under the same id` (crates/engine/src/deliver.rs `deliver_under`, `TELL_LEFT_TYPED`) |
| screen renders per tick | `screen-renders` ÷ `ticks` | calls.jsonl tick records (`k: tick`); renders are the sum of `children.compound-reader.n` (compound-reader is the Linux renderer, crates/host/src/inproc.rs; on macOS it is `compound-render`) |
| wsp calls, a day before and after the install | `wsp-calls`, `wsp-wall-ms` | calls.jsonl call records (no `k`, or `k: call`), in spans `before` and `after` |

Examples keep the matched line, with the order id and why.

What the wait-loop stall count is: three metrics, summed by wsp-611, each on its own line.
`delivery-failed` is a delivery that failed after the supervisor's own retries, so a wake or tell
that never reached its seat. `wait-wake-unconfirmed` is a wake emit left unconfirmed past its wait
(typed, no turn seen; one line per typing, since the stamp holds it for the retype window).
`wait-tell-left-typed` is a tell's order found still `typed` past its lease and asked again (one
line per re-ask). Both lines are written by code with a unit test that shows them written
(`a_supervisors_delivered_clears_and_is_said_and_its_failed_raises_once_and_is_not_retyped` in
wake.rs, `an_unanswered_ask_stays_typed_and_is_asked_again_when_due` in deliver.rs). A draft left
unsubmitted writes no `wake unconfirmed` line: it is `unsent-sat`. Every pattern in the file is
text a line in the code writes, so a 0 can be read as no incident.

A `.jsonl` metric reads one record kind: `kind` is `call` (the default; a record with no `k` is a
call) or `tick`. calls.jsonl holds both.

Check `wsp measure status s2-fortnight` after the first sample and fix the metrics file
(`wsp measure rm`, add again) before the fortnight is far along.
