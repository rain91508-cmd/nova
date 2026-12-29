---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-4
blocks: [BACv2, BPredUnitv2, BTBv2, TAGEv2]
supersedes: []
---

# Use a lookahead paired BTB

Human-ruled. The owner answered “D” to adopting the lookahead paired
BTB as Nova's primary design direction. Store pair information with
the BTB. Use an earlier fetch block to read a candidate for a later
prediction group. Register the result so both lanes can begin their
prediction work together. An unavailable pair permits scalar service.

The [single-thread target](adjudication_2026-12-29-fe-1-two-taken.md)
and [direct-call policy](adjudication_2026-12-29-fe-3-paired-direct-call.md)
still apply. The earlier block, tag, confidence mechanism, descriptor
encoding, physical capacity and timing remain design questions.

[FE-4](../queue.md#two-taken-frontend) and the [design study](../plans/bac-fetch-correction.md)
track this work. Production code and consolidated specs remain unchanged.
