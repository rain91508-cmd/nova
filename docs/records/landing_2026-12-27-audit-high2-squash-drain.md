---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B15
blocks: [Fetch]
supersedes: []
---

# Audit High-2 Fetch squash drain

Status: **landed, uncommitted.** Baseline `ebd7143`.

## Ruling

Owner, 2026-12-27: "(a) Spec stands, queue squash-drain
fix". Finding: Fetch C2 in
`audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md`
[contradiction, High] — squashed entries drain to Decode
in the same cycle as the squash. Spec squash semantics
kill them before drain (`Fetch_Block_Spec.md:706-746`);
code drains same-cycle
(`fetch_cl.py:678-809,1361-1415`). The defect is
intra-cycle phase order: drain runs without squash
cleanup ordered first.

## Disposition

Spec stands unchanged; wrong-path instructions reaching
Decode is correctness, not timing slack. Code fix queued
as Category B batch B15 in `docs/queue.md`: squash
cleanup orders before drain, squashed entries never
drain in the squash cycle. Audit record C2 amended with
this disposition.

## Queue arithmetic

127 -> 128 open: 14 Category A unchanged, 113 -> 114
Category B (111 at seeding, plus B13 M10-1 code gap,
plus B14 High-1 code fix, plus B15 High-2 code fix).
All total statements in `docs/queue.md` updated.

## Verification

Gates pass (`tools/run_gates.sh`); INDEX regenerated
byte-stable. Stray untracked file in repo root untouched.
