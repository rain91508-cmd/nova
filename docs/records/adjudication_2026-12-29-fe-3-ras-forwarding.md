---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-3
blocks: [BACv2, BPredUnitv2, RAS]
supersedes: []
---

# Forward a pending direct call to a younger return

Human-ruled. The owner answered “B” to the pending RAS operation
choice after selecting [one direct call per pair](adjudication_2026-12-29-fe-3-paired-direct-call.md).

For a return, use the youngest live older RAS effect of the same
thread. Forward the return address of a pending direct call. Wait
if that effect is a pending pop or its result is otherwise unavailable.
Use the registered stack when no effect is pending. Apply this to
calls in either lane and to scalar calls.

The bypass supplies a target only. Keep [S5 allocation](adjudication_2026-12-29-fe-2-s5-allocation.md)
and one RAS operation per surviving call or return. Repair the bypass
from the surviving path on correction. A blocked return must allow
older predictions to finalize.

[FE-3](../queue.md#two-taken-frontend) and the [design study](../plans/bac-fetch-correction.md)
track the implementation and timing checks. Production code and
consolidated specs remain unchanged.
