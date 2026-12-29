---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-2
blocks: [Frontend, BACv2, BPredUnitv2, TAGEv2, FTQ, Fetch]
supersedes: []
---

# Early FTQ insertion and late predictor override

The owner answered “B” to the second design question, selecting
“Early FTQ insertion with late override”. The fast prediction enters
the FTQ and can start instruction fetch before the slower direction
predictor finishes. TAGE and the statistical corrector can revise the
predicted path. The [two-taken target](adjudication_2026-12-29-fe-1-two-taken.md)
still applies.

[FE-2](../queue.md#two-taken-frontend) tracks the change to the
finalized-only contract in BACv2 §6.2, BPredUnitv2 §6.6 and FTQ §3.1.
It needs Fetch cancellation even with a single request port. FE-1
tracks the separately deferred width increase. The [study](../plans/bac-fetch-correction.md)
proposes in-place validation and a hold before assembly. The owner
has not selected a row allocation point or a speculative assembly limit.
This records a design decision. The current specs and code remain unchanged.
