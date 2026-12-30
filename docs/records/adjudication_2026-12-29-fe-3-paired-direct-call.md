---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-3
blocks: [BACv2, BPredUnitv2, BTBv2, RAS]
supersedes: []
---

# Permit one direct call in a two-taken pair

Human-ruled. The owner answered “B” to the choice of paired branch
classes. Permit direct conditional branches, direct jumps and at
most one direct call in either lane. Keep returns and indirect
transfers scalar. Two calls must execute in separate prediction groups.

Under [S5 allocation](adjudication_2026-12-29-fe-2-s5-allocation.md),
only the surviving call pushes its return address and records one
RAS checkpoint on its own row. The means of predicting a younger
return before that push is visible remains open.

[FE-3](../queue.md#two-taken-frontend) and the [design study](../plans/bac-fetch-correction.md)
track the work. Production code and consolidated specs remain unchanged.
