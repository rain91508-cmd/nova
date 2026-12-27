---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M6
blocks: [Frontend, BACv2, BPredUnitv2, BTBv2, CPredv2, TAGEv2, RAS, IndirectPred, FTQ, Fetch]
supersedes: []
---

# Spec migration M6 residue batch

Status: **landed, uncommitted.** Baseline `d2fde3c`.
M7 decisions M7-1 to M7-10 stand landed. This batch lands
the M6 residue that source fidelity and fact-once decide.
Four grill candidates G1 to G4 are ruled and landed.
No mechanism changed.

## Closed in this batch

- `minInstSize`: Frontend §2 home row. Parity default 2.
  Configuration 2 or 4 by `misa.C`. Fetch §4.7 states the
  dynamic selection. BACv2, BPredUnitv2, and Fetch rows
  are shared references. Granule and member-cap sentences
  state the parity basis.
- `instShiftAmt`: Frontend §2 home row, shared value 2.
  CPredv2 and IndirectPred rows are shared references.
  The source passes one shift value to both consumers.
  No derivation from `minInstSize` stands. That form
  gives 1 at parity and is unsound.
- Concept duplicates: about 32 mechanism sentences
  deduped. The home statement stands. Other copies are
  deleted or become identifier references. Exact-duplicate
  census, prose only, boilerplate excluded: distinct
  sentences 137 to 105, extra copies 159 to 122. The
  residue is boilerplate, both-sides interface contracts,
  and parallel RAS and IndirectPred mechanisms.
- Window metonymy: about 31 ambiguous senses qualified
  in 25 edits. Transport senses state in-flight window.
  Entry senses state window entry. Payload senses state
  window bytes or span. Dictionary senses stand.
- Identifier references: backticked-identifier section
  references 43 to 69. No identifier is invented.
- Wire naming: `update_req` payload has no residue.
  Insert and control pairings state both sides. FTQ
  query names conform to source snake case at 9 sites.
  BPredUnitv2 §4.6 message names conform to source ports.

## Grill candidates

- G1: member cap under `misa.C` 0. Ruled structural 16
  regardless of `misa.C` (owner, 2026-12-27). Landed:
  BACv2 §2 is the cap home. Frontend §2, BPredUnitv2 §2,
  and BTBv2 §2 conform by reference or parity basis.
  The dynamic value drives the alignment fault only.
- G2: `instShiftAmt` relation. Ruled leave the shared
  constant 2 un-derived (owner, 2026-12-27). Landed:
  no derivation or relation statement stands in the spec.
  Frontend §2 states the shared value only.
- G3: `ready` naming. Ruled keep the spec short name
  (owner, 2026-12-27). Landed: pairing sentence stands
  once in BPredUnitv2, `ready` registered in dictionary.
- G4: FTQ level names. Ruled keep `ftq_full` forms with
  pairing sentences (owner, 2026-12-27). Landed: FTQ
  query table pairs each source method form with its
  level signal. No rename occurs.

## Verification

- Gates pass. STE100 0 errors, 217 warnings, equal to
  baseline. Index regenerated and byte-stable on re-run.
- Parity queue untouched. G1 to G4 all ruled and landed.
  M6 is landed. M1 to M4 close after the closure
  re-audit.
