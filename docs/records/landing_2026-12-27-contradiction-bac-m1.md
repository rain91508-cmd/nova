---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B35
blocks: [BACv2]
supersedes: []
---

# Contradiction BAC M1 companion hold clear

Status: **landed, uncommitted.** Baseline `664f9ef`.

## Ruling

Owner, 2026-12-27: "(a) Spec stands, queue clear_states fix".
Finding: BAC M1 in
`audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md`
[contradiction, Medium] — companion hold is not cleared by
`clear_states`; the census breaks. Companion resolve rides a
squash beat; companion hold entry stores it until training
intake consumes. Spec: `clear_states(tid, committed_pc)`
clears companion hold with its entry
(`BACv2_Block_Spec.md:1120-1122`); code leaves hold
(`bac_v2_cl.py:2006-2044,2113-2115`), stale companion
survives clear and census counts it.

## Disposition

Spec stands unchanged; clear must clear, census invariant.
Code fix queued as Category B batch B35 in `docs/queue.md`.
Queue arithmetic 147 -> 148 open (14 Category A unchanged,
133 -> 134 Category B). Audit M1 disposition amended.
