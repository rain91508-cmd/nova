---
kind: adjudication
date: 2026-12-29
topic: frontend-two-taken
queue-id: FE-5
blocks: [BACv2, BPredUnitv2, BTBv2, TAGEv2, FTQ, Fetch]
supersedes: []
---

# Validate a full A window and one conditional key in B

Human-ruled. The owner answered “B” to the TAGE-SC bandwidth choice
for [D2 pairs](adjudication_2026-12-29-fe-4-d2-direction.md).

Keep full L2 BTB evidence for both FTs. Read TAGE and SC for A's
window and at most one predicted conditional key in B, using the
history after A. A B lane without a predicted conditional needs
no direction read. Check the reachable B prefix at S3 and S4.

If a correction exposes an uncovered conditional, keep a valid A.
Cancel B and its dependents. Replay B from its original start as a
full scalar window with pairing disabled for that attempt. An invalid
A takes priority and also invalidates B. An incomplete B cannot
confirm, allocate history, train as resolved or enter assembly.

[FE-5](../queue.md#two-taken-frontend) tracks the [validation design](../plans/bac-fetch-correction.md#slow-predictor-bandwidth-for-paired-groups).
Production code and consolidated specs remain unchanged.
