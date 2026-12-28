---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B18
blocks: [Fetch]
supersedes: []
---

# Audit High-5 Fetch window shift/mask

Status: **landed, uncommitted.** Baseline `ebd7143`.

## Ruling

Owner, 2026-12-27: "(a) Spec stands, queue window
shift/mask fix". Finding: Fetch P5 in
`audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md`
[parameter, High] — conditional: full-line storage
with no window shift or mask; upper-half window may
read wrong half when FT_SIZE < CacheBlkSize. Spec
window form assumes shifted/masked bytes
(`Fetch_Block_Spec.md:196-224,277-281`); code stores
full line, extraction shifts by byte offset only
(`per_thread_fetch_cl.py:402,515,1652,3476-3497`).
Unreachable at parity FT_SIZE = CacheBlkSize.

## Disposition

Spec stands unchanged. Code fix queued as Category B
batch B18 in `docs/queue.md`: window bytes
shifted/masked from full-line storage; upper-half
window reads its own half. Audit record P5 amended
with this disposition.

## Queue arithmetic

130 -> 131 open: 14 Category A unchanged, 116 -> 117
Category B (111 at seeding, plus B13 M10-1 code gap,
plus B14 High-1 code fix, plus B15 High-2 code fix,
plus B16 High-3 code fix, plus B17 High-4 code fix,
plus B18 High-5 code fix).
All total statements in `docs/queue.md` updated; no
`130` remains in queue.

## Verification

Gates pass (`tools/run_gates.sh`); INDEX regenerated
byte-stable. Stray untracked file in repo root untouched.
