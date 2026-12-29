---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-4
blocks: [BACv2, BPredUnitv2, BTBv2, TAGEv2, FTQ, Fetch]
supersedes: []
---

# Qualify structural pairs with independent directions and confidence

Human-ruled. The owner answered “D2” to the history policy choice for
the [lookahead paired BTB](adjudication_2026-12-29-fe-4-lookahead-paired-btb.md).

Use independent direction prediction, pair confidence and strong
direction confidence for a conditional in B. Validate A's path and
use its predicted prefix for B's history. A taken A can pair with a
taken B or with a complete known B fall-through. Do not end B early
at a non-taken branch. Without the required evidence, keep A and
predict B from its original start. Preserve late correction and
[S5 confirmation](adjudication_2026-12-29-fe-2-s5-allocation.md).

Table sizes, encodings and thresholds remain experimental. Fetch and
ICache bandwidth remain separate under [FE-1](../queue.md#two-taken-frontend).
[FE-4](../queue.md#two-taken-frontend) and the [study](../plans/bac-fetch-correction.md)
track the work. Production code and consolidated specs remain unchanged.
