---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M8
blocks: [Frontend, BACv2, BPredUnitv2, BTBv2, FTQ, Fetch]
supersedes: []
---

# Spec migration M8 residue batch

Status: **landed, uncommitted.** Baseline `10365ca`.
Source: closure re-audit residue, four items. No mechanism
change. No owner decision stands open.

## Closed

- BACv2 section 9 repeated paragraph deleted. The BB row
  key sentence stands once. `ftq_branch_taken` stands once,
  in Frontend section 5.
- Window width naming: the `FT_SIZE` derivation stands
  once, in BACv2 section 2. Fetch and FTQ reference that
  home. `fetchTargetWidth` equals `FT_SIZE`, stated in
  Frontend section 2 and FTQ section 2. `MaxWidth` has a
  Frontend section 2 parameter row, value 8, the source
  dispatch width.
- Latency naming: `BPULatency` is the pipeline depth name.
  BPredUnitv2 section 2 pairs the name with `bpuLatency` 1
  one-cycle and `predict_latency` 2 multi-cycle, 4 for
  TAGE. The Frontend row states no excluding range.
- BTBv2 section 2: `L1Entries` is `BTBEntries`. `L1Ways`
  is `ways`. The `L2Entries` and `L2Ways` relations keep
  their form.

## Verification

Gates pass. STE100 0 errors, 216 warnings, below the 217
baseline. Derivation `next_pow2(MaxWidth*4)` occurs once.
`ftq_branch_taken` occurs once in the block set. INDEX
regeneration is byte-stable. Parity queue stands untouched
at 125 open.
