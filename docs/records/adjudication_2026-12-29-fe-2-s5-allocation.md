---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-2
blocks: [BACv2, BPredUnitv2, TAGEv2, FTQ, Fetch]
supersedes: []
---

# Allocate at S5 and forward confirmation to Fetch

The owner answered “rule C” after discussion of late allocation with
same-cycle confirmation forwarding. This completes the allocation
choice in the [pop decision](adjudication_2026-12-29-fe-2-pop-confirmation.md).

For the proposed five-stage pipeline, S1 consumes FTQ space only
on the queue side. It reserves no BB row or checkpoint. S5 finalizes
in order and allocates a row and checkpoint only when the surviving
FT needs a new row. An open BB keeps its existing row.

S5 can confirm an FT and forward its final stamp for a matching
pop on the same edge. If Fetch stalls, the FTQ retains confirmation.
Later consumption cannot repeat the allocation or history advance.
A refused or killed finalization cannot authorize a pop.

[FE-2](../queue.md#two-taken-frontend) and the [design study](../plans/bac-fetch-correction.md)
track this choice. Physical timing of the bypass is unverified.
Production code and consolidated specs remain unchanged.
