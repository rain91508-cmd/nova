---
kind: landing
date: 2026-12-30
topic: per-uop-rob
queue-id: none
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue, LSQv2_PhysicalStoreQueue, LSQv2_LoadQueueRAR, LSQv2_LoadQueueRAW, LSQv2_LoadUnit, LSQv2_VectorLSQ]
supersedes: [deviations_2026-12-27-lsqv2-vector-lsu-cutover DEV-02]
---

# Landing: per-uop ROB spec adoption

Grill 2026-12-30, semi-auto, no diagram.

## Rulings
- human-ruled: spec adopts per-uop ROB, ADR supersedes
  D-1=B/G-38 (option a).
- human-ruled: squash boundary per-uop (option a).
- human-ruled: delete the RAR anchor bit (option a).
- human-ruled: fault-record sibling range identity
  `rob_idx == base + uop_idx`, `pc` shadow deleted (option a).
- semi-auto-ruled (code/spec-ahead, usage decides):
  identity-law rationale aligns to per-uop identity.
- semi-auto-ruled (parameter align with code): `ROBSize` and
  `commitWidth` count uops.
- semi-auto-ruled (prior rulings U6/V8/Q-17/Grill 4/A3):
  store retire commit conjunct restates as per-uop commit
  release; trap grant, `vstart`, ordered/unordered drain
  rules unchanged. Pose correction recorded in grill: drain
  atomicity was already settled by trap grant; no drain gate.

## Sites
43 replacements across Block, Parent, RAR, RAW, LoadUnit,
VectorLSQ, VLQ, VSQ, PSQ, project dictionary. Script
`land_peruop_rob.py`, dry-run first, re-run zero.
ADR-0011 written.

## Judgment calls
- RAR consumer paragraph: anchor-arm sentences collapsed to
  single-arm form; final refetch sentence kept with position
  wording.
- Dictionary `commit-gated`/`retire` restated per-uop.
- Commit neighbor spec not edited; boundary reading restated
  on Parent W8 only.

## Rescan
Anchor-bit term: zero hits in LSQv2 spec set and dictionary.
Shared-ROB / instruction-granular / instruction-commit
phrases: zero hits. Trap grant sites intact.

## Owed
Code slice: fault-record range identity, anchor-bit deletion
in implementation. No commit in this landing.
