---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: B19
blocks: [BPredUnitv2, BACv2, FTQ, Fetch, Frontend]
supersedes: []
---

# Audit High-6 target valid, drop sentinel

Status: **landed, uncommitted.** Baseline `ebd7143`
(plus High-1 to High-5 queueing, uncommitted).

## Ruling

Owner, 2026-12-27: "(c) Add target_valid BPred→BAC
and FTQ, drop sentinel", superseding the c2 tap
(BPred→BAC only). Owner stated preference for an
explicit target valid over the zero sentinel.
Finding: BACv2 H1 in
`audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md`
[spec-ahead, High] — taken-terminal demote on
`pred_target==0` missing on all code paths; a taken
terminal with no target steers to PC 0. BTB record
valid does not cover the case: direction (CPred) and
target (target slot pool) come from different
structures, so valid record plus taken direction plus
empty target slot is reachable.

## Spec changes

- BPredUnitv2 §4.1: response adds `pred_target_valid`
  (1 bit). Valid 0 states no terminal target; the
  `pred_target` field then carries no meaning. No
  sentinel value states absence. Multi-cycle
  `predict_ft_accept` response payload carries the
  valid bit too (§4.6).
- BACv2 §3.1: FTQ insert bundle adds
  `ftq_pred_target_valid`. `TAKEN` requires valid 1.
  §6.1 demote keys on `presp.pred_target_valid`:
  taken terminal with valid 0 demotes to no-terminal
  fall-through; next PC is never 0 from a demote.
- FTQ §3.1/§4.1: insert bundle and entry add
  `ftq_pred_target_valid` / `pred_target_valid`.
  Fetch keys on `pred_target_valid`, not on a
  non-zero sentinel and not on `is_branch`.
  `TAKEN` with valid 0 is illegal;
  `ftq_term_taken_no_target` counts those arrivals.
- Fetch §4.1: stamp holds `pred_target_valid`;
  terminal-less FT forms state valid 0 in place of
  target 0.
- Frontend §4.1: taken terminal always carries a
  valid target; the FT carries `pred_target_valid`.
- Dictionary: `demote` is a taken terminal with no
  valid target; `terminal triple` includes the
  target valid bit finalize compares.

Internal BTB target-pool index 0 (reserved null
slot) is storage encoding, not an interface
sentinel; unchanged.

## Disposition

Spec amended as above. Code fix queued as Category B
batch B19 in `docs/queue.md`: add the valid bits,
demote on valid 0, Fetch keys on valid; code today
has no valid bit and no demote. Audit record H1
amended with this disposition.

## Queue arithmetic

131 -> 132 open: 14 Category A unchanged, 117 -> 118
Category B (111 at seeding, plus B13 M10-1 code gap,
plus B14 High-1, B15 High-2, B16 High-3, B17 High-4,
B18 High-5, B19 High-6 code fixes).
All total statements in `docs/queue.md` updated; no
`131` remains in queue.

## Verification

Gates pass (`tools/run_gates.sh`); INDEX regenerated
byte-stable. Stray untracked file in repo root
untouched. No commit, no push.
