---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-2
blocks: [BACv2, BPredUnitv2, FTQ, Fetch]
supersedes: []
---

# FTQ pop requires a confirmed prediction

The owner answered “yes” to “Shall we settle on FTQ pop as the
prediction confirmation boundary?” This extends the
[early insertion decision](adjudication_2026-12-29-fe-2-early-ftq.md).

Fetch may issue requests and buffer their data or faults before
confirmation. Each FT must have a confirmed prediction and a valid
history row before its FTQ pop and corresponding assembly stage fill.
Both AB0 and AB1 obey this rule. Fetch takes the final stamp. A
predictor override can discard younger requests without changing
instructions already in assembly or Decode.

[Fetch §5](../spec/block/Fetch_Block_Spec.md#L1150) allows a nominal
hit to pop two cycles after request acceptance. In the proposed
schedule that can coincide with SC computation. A registered result
is visible later. The pop guard checks readiness even under stalls.
The choice leaves the exact confirmation cycle and row allocation
timing open.

The [plan](../plans/bac-fetch-correction.md) and
[FE-2](../queue.md#two-taken-frontend) track this decision. Implementation
and consolidated spec changes remain open.
