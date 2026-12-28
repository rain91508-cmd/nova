---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B17
blocks: [Fetch]
supersedes: []
---

# Audit High-4 Fetch txn_id uniqueness

Status: **landed, uncommitted.** Baseline `ebd7143`.

## Ruling

Owner, 2026-12-27: "(a) Spec stands, queue txn_id
uniqueness fix". Recommendation (b) defer under A7 SMT
was not chosen. Finding: Fetch P2 in
`audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md`
[parameter, High] — latent SMT: `txn_id` is not
globally unique across threads and ICache responses
broadcast to all threads, matching by `txn_id` only;
breaks at MaxThreads>1. Spec states global identity
(`Fetch_Block_Spec.md:341-367`); code allocates
per-thread (`per_thread_fetch_cl.py:2752-2760`,
`fetch_cl.py:413-422,759-765`).

## Disposition

Spec stands unchanged. Code fix queued as Category B
batch B17 in `docs/queue.md`: `txn_id` globally unique
across threads; ICache responses match the owning
thread, no broadcast aliasing. Audit record P2 amended
with this disposition.

## Queue arithmetic

129 -> 130 open: 14 Category A unchanged, 115 -> 116
Category B (111 at seeding, plus B13 M10-1 code gap,
plus B14 High-1 code fix, plus B15 High-2 code fix,
plus B16 High-3 code fix, plus B17 High-4 code fix).
All total statements in `docs/queue.md` updated; no
`129` remains in queue.

## Verification

Gates pass (`tools/run_gates.sh`); INDEX regenerated
byte-stable. Stray untracked file in repo root untouched.
