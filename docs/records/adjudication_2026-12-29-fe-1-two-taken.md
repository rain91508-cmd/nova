---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-1
blocks: [Frontend, BACv2, BPredUnitv2, FTQ, Fetch, ICache]
supersedes: []
---

# Single-thread prediction and decoupled Fetch

The owner selected option B after the [design study](../plans/bac-fetch-correction.md)
and block diagram.

> b, and icache and fetch is decoupled, this can be logged as todo in queue for fetch side

The target is up to two successive taken predictions from one thread
and two ordered FTQ insertions per cycle. Fetch can request up to two
windows when resources permit. A cache conflict can defer the second
request without cancelling its prediction. FTQ space still limits BAC.

[FE-1](../queue.md#two-taken-frontend) tracks the Fetch side separately.
The producer can be tested with a single-request consumer. The specific
bank mapping, cache ports, predictor pairing rules and correction stage
timing remain open. The [previous one-FT limit](landing_2026-12-27-m7-8-maxftpercycle-scope.md)
still describes the current implementation. This decision records the
target only. It closes no implementation or spec item.
