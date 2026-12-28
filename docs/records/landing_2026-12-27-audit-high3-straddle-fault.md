---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B16
blocks: [Fetch]
supersedes: []
---

# Audit High-3 Fetch straddle fault

Status: **landed, uncommitted.** Baseline `ebd7143`.

## Ruling

Owner, 2026-12-27: "(a) Spec stands, queue straddle-fault
seal fix". Finding: Fetch C3 in
`audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md`
[contradiction, High] — a straddle fault (instruction
crossing a page/line boundary, second half faults)
neither seals nor enters `TrapPending` in code; the
fault can surface twice. Spec states one sealed fault
with `TrapPending` (`Fetch_Block_Spec.md:551-557,766-798`);
code repeats it (`per_thread_fetch_cl.py:2955-3016`).

## Disposition

Spec stands unchanged; duplicate trap delivery is
correctness, not timing slack. Code fix queued as
Category B batch B16 in `docs/queue.md`: straddle fault
seals once and enters `TrapPending`, never repeats.
Audit record C3 amended with this disposition.

## Queue arithmetic

128 -> 129 open: 14 Category A unchanged, 114 -> 115
Category B (111 at seeding, plus B13 M10-1 code gap,
plus B14 High-1 code fix, plus B15 High-2 code fix,
plus B16 High-3 code fix). All total statements in
`docs/queue.md` updated; no `128` remains in queue.

## Verification

Gates pass (`tools/run_gates.sh`); INDEX regenerated
byte-stable. Stray untracked file in repo root untouched.
