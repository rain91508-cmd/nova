---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B14
blocks: [Fetch]
supersedes: []
---

# Audit High-1 Fetch queue backpressure

Status: **landed, uncommitted.** Baseline `ebd7143`.

## Ruling

Owner, 2026-12-27: "(a) Spec stands, queue Fetch backpressure
fix". Finding: Fetch C1 in
`audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md`
[contradiction, High] — queue capacity gives no backpressure
to assembly; entries drop when the shared queue is full.
Spec states capacity backpressures
(`Fetch_Block_Spec.md:151-154,526-528`); code drops
(`per_thread_fetch_cl.py:1580-1582`,
`fetch_cl.py:794-800,1456-1466`).

## Disposition

Spec stands unchanged; silent instruction drop is not
contract. Code fix queued as Category B batch B14 in
`docs/queue.md`: queue capacity backpressures assembly, no
entry drops on shared-queue-full. Audit record C1 amended
with this disposition.

## Queue arithmetic

126 -> 127 open: 14 Category A unchanged, 112 -> 113
Category B (111 at seeding, plus B13 M10-1 code gap, plus
B14 High-1 code fix). All total statements in `docs/queue.md`
updated.

## Verification

Gates pass (`tools/run_gates.sh`); INDEX regenerated
byte-stable. Stray untracked file in repo root untouched.
