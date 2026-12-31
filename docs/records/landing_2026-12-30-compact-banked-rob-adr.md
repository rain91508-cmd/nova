---
kind: landing
date: 2026-12-30
topic: compact-banked-rob
queue-id: none
blocks: [ROB, Commit, Rename, RenameMap, BACv2, BPredUnitv2, LSQv2, CSRFile]
supersedes: []
---

# Compact banked ROB ADR: design-direction record

Scope: record the agreed compact-ROB direction in ADR-0014, not implement
or select a measured physical layout. The owner asked, "Ok, can you write a
ADR about this change". FE-9 and plan phase 5E remain open. Do not claim the
operative functional reference or hardware has changed.

## Ruling source

Human-ruled in the 2026-12-30 discussion:

- "I don't think it need to store this as well, it will use static partition
  between thread. What is rob_gen?" Static partition identity; derive the
  generation only under the continuous-ring invariant.
- "Yes, and for PC, it can simply use it's bb idx to lookup frontend, and
  include only a offset. PC can stay as debug probe". Frontend base and
  bounded offset, full PC as a probe. Premise correction: current ANBRow
  ft_wbase can change when successive branch-less FTs share a BB row.
- "Force break a long bb is acceptable. But bb row can't store all br type,
  so br type stays". Force a BB break on offset exhaustion, retain actual
  branch classification in the ROB.
- "Keep it, bb row skips a FTs. Is serialize_after actually needed?
  Frontend can stop dispatch on serialize instruction and wait for it to
  commit". Keep the instruction-size bit; serialize admission until the
  owner retires and the required frontend action completes.

The discussion evaluated removal of the per-entry exception and
serialize-after bits, the load-retirement boundary, specialized fflags,
and the compact normal destination. The final owner request authorizes
recording the resulting proposal. Specific engineering recommendations
(the 8-bit offset, 50-bit reference, exact generation formula, oldest-fault
proof conditions, checkpoint owner range comparison, compact vector
effects, and per-thread serialization/result record) are identified in the
ADR as the implementation reference; they remain subject to qualification,
not separately claimed as verbatim human rulings.

## Evidence and changed sites

- Field-use audit of ROB, Commit, Rename, WriteBack, RenameMap, BAC/BPU,
  Decode, LSQv2, and Sail co-sim on the paired-frontend checkout during the
  discussion (from 05d55bf through e978709). ADR written in independent
  worktree based on main 3597dac. No Rust or spec behavior changed.
- New ADR-0014 spells out the compact layout, derived slot identity,
  BB lifetime, separate status/mapping paths, fault and serialization
  records, CSR effect boundaries and reference-model qualification.
- ADR-0012 points forward for the physical proposal only; its checkpoint
  sharing decision remains accepted. FE-9 and phase 5E reference the new ADR.
- Operative specs, tests and implementation not changed: the requested
  deliverable is the design ADR; those sites are named as implementation
  dependents, and the existing unbanked reference remains operative.

## Gates

Documentation-only change. Run the repository's record, generated-lint and
STE100/ref gates, check local links and the 50-bit table arithmetic. Record
actual outcomes below. No hardware equivalence or timing/IPC claim yet.

- ADR table: 50 bits, all relative file links resolve.
- Exhaustive arithmetic check over 32- and 192-slot rings, all occupancies,
  all head/tail offsets and four generation wraps: 14,297,088 live-slot
  generation comparisons match the absolute allocation position; eight
  consecutive live slots map to distinct banks. This checks the formula,
  not a hardware implementation or delayed-response cancellation.
- `tools/run_gates.sh`: record index (179 records / 42 topics, 0 unindexed),
  generated lint and STE100 pass (0 errors, 134 warnings).
- `git diff --check`: pass. Rust build, co-sim and compiler driver not
  run for this documentation-only change.
