---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M1-M2
blocks: [Frontend, BACv2, FTQ]
supersedes: []
---

# Spec migration M1 BACv2 and M2 FTQ

Status: **landed uncommitted, pending owner review.** No code changed.

## Ruling and scope

Owner accepted the D1-D7 recommendations and ordered M0, then M1 and
M2 in parallel. M1 migrates the live BAC v2 source spec (1,099 lines)
to `docs/spec/block/BACv2_Block_Spec.md` (1,443 lines at spec wrap
width; words and bytes both fall). M2 folds the FTQ base spec
(820 lines) and the v2 delta FTQ section (137 lines) into
`docs/spec/block/FTQ_Block_Spec.md` (646 lines). The delta Fetch and
Decode sections are not this slice. ICache stays a later slice.

Both specs state source truth at parity configuration. Shared
concepts reference the dictionary. Provenance, rationale, test
material, and deleted-in-place material do not enter spec text.

## M2 delta adjudication

The base was already edited in place to absorb most of the delta.
Most rows are therefore base-kept with the delta confirming. Genuine
overrides are `is_branch` semantics, `term_kind` and `term_slot`,
BB-row stamping, and `maxFTPerCycle`.

| Mechanism | Base | Delta | Disposition |
|---|---|---|---|
| Entry fields, exclusive end, null and zero sentinels | 1.1, 3.1 | 1.1 | base-kept |
| `window_base`, `slots_valid`, verbatim bitmap copy | 1.1, 3.1, 4.1 | 1.1, 1.5 | delta-adds, already in base |
| `slot_size` field | absent | 1.1 deleted | base-deleted, excluded |
| `is_branch` ends BB, no-terminal ending FT legal | 1.1, 3.1 | 1.1 | delta-replaces v1 meaning |
| `term_kind`/`term_slot`, demote duty, illegal counter | 1.1, 3.1 | 1.1 | delta-adds |
| Control miss definition | none | 1.1 | delta-adds |
| Predictor row on every FT, no inheritance | 1.1, 2.2, 3.1 | 1.2 | delta-replaces inheritance |
| Squash anchor is causing row only | 2.2, 2.3, 4.8 | 1.2 | delta-replaces anchor read |
| Covering lookup by index deleted, raising callee kept | 4.9 | 1.2 | base-deleted and base-kept |
| History clear and pop refusal deleted | 1.4, 1.5a, 4.5 | 1.3 | base-deleted, positive laws kept |
| Head register and read bubble deleted | 1.2, 3.3, 4.2, 8 | 1.4 | base-deleted, cursor law kept |
| Peek cursor seat states and advance law | 1.2, 3.2, 3.3 | 1.4, 1.5 | base-kept |
| Read-stall coupling deleted | 1.2, 3.3 | 1.5 | base-deleted |
| Insert contract and counters | 4.1, 4.1a | 1.5 | base-kept |
| Pop contract | 1.3, 4.3, 5.3 | 1.5 | base-kept |
| Squash, priority, flush record | 4.4, 4.4a | 1.5 | base-kept |
| Covering read, queries, reset, FSM, arbitration | 4.8a, 4.9, 4.10, 5 | 1.5 | base-kept |
| Lifecycle and pairing residuals | 2.1, 2.3, 7 | none | base-kept |
| Parameters, capacity 8 in range 4-16 | 6 | 1.5 | base-kept; `maxFTPerCycle` 1 replaces 4 |
| Clock gating | 10 | none | base-kept, formula simplified |
| Critical paths | 9 | none | excluded as rationale |

## Dictionary

Forty frontend terms added with homes. Fetch-home terms (fill,
stamp, ledger, assemble stage, control miss) register ahead of the
Fetch slice. Collisions separated in text: member bitmap against
the LSQv2 bitmap, window slot against LSQv2 slot, parked cursor
against LSQv2 park, finalized record against completion record,
reject against NACK, resolve against verdict resolution. Head,
slot, and record gain stated frontend senses beside the registered
LSQv2 senses. Chain stays LSQv2-only; the FTQ spec says list.

## Divergences deliberately not spec'd

Spec text states source truth. Known code divergences stay queue
items: B1 frontend default-path (steer-to-PC-0 and demote absence,
release walk, resolve training), B8-B12 configuration parity
(geometry, predictor selection, L2 and TAGE transport, knob legs).
No queue identifier appears in either spec.

## Judgment calls

- BACv2 demote form: demoted FT ends at the window edge, next PC
  is the edge. The source states the invariants without the branch.
  This is the only form consistent with the dictionary and the
  non-zero taken-target rule. Strikeable.
- Unmigrated neighbours referenced by owner name without section
  numbers. Their migrated numbering does not exist yet.
- FTQ capacity named `FTQEntries` with the source name as alias.
  `maxFTPerCycle` is 1 from the delta, over the base value 4.
- FTQ diagnostic counters and plain insert port kept as block
  contract, without test framing.
- One combined landing record for both slices.
- Dictionary completeness claim now covers BACv2 and FTQ.

## Verification

Sentence checks: BACv2 1,386 sentences, maximum 14 words, none
over 25. FTQ none over 25. Semicolons zero in both. Provenance
tokens zero in both. Prohibited terms appear only in prohibition
statements. Internal and Frontend references resolve. Record gate
and generated lint pass through `tools/run_gates.sh`. INDEX
regenerated and byte-stable on re-run. No suite or simulation ran;
this slice is spec text only.
