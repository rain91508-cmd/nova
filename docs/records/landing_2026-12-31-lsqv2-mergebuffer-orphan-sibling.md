---
kind: landing
date: 2026-12-31
topic: lsqv2-mergebuffer-orphan-sibling
queue-id: DEV2-S3
blocks: [LSQv2_Block, LSQv2_MergeBuffer, LSQv2_LSQParentCL, LSQv2_VectorLSQ]
supersedes: []
---

# LSQv2 MergeBuffer orphan sibling — ROB ring-wrap identity

Branch `fix/mergebuffer-orphan`, base `37e1020`. The work
is uncommitted, no push. This closes the orphan-sibling
residual named in
`landing_2026-12-31-lsqv2-deviation-series2-s3-loss-paths.md`.
Ruling basis: human-ruled DEV-07 H1 presentation
guarantee and H3 `alloc_slot` producer (Parent at dispatch
insert), per
`adjudication_2026-12-30-lsqv2-deviation-grill.md`;
semi-auto by the contradiction class rule (spec stands)
for the encoding conformance below. No spec clause proved
functionally wrong, and no spec text changes: Block §0
age-key law, Block §2 `ROBIdxW`, Parent W31/W46, and
VectorLSQ §2 already state the mechanism the code now
follows.

## Defect

`Vls32-vse32` on the cachehier testbench panicked at
`MergeBuffer::alloc_slot uop_idx>0 invalid fs_idx`
between 25k and 30k cycles (committed 2608 at 25k).
Sibling 1 presented with no matching `fs_idx` latch.

Root mechanism, measured at the presentation: sibling 0
was presented and accepted in the preceding cycle
(alloc_no 4703), sibling 1 presented next (alloc_no
4704); no squash covered either sibling (last squash
boundary alloc_no 4693). The presentation guarantee
held. The identity check failed: sibling 0 held the
last ROB slot of its generation (`rob_gen` 2, slot 31)
and sibling 1 the first slot of the next generation
(`rob_gen` 3, slot 0). The extended key packed
`rob_gen` over a 10-bit `rob_idx` field
(`ROB_IDX_W = 10`, `ROB_ID_W = 12`), so the consecutive
allocations carried keys 2079 and 3072. The Parent
latch check and the VectorLSQ accept check both test
the sibling range identity `rob_idx == base + uop_idx`
(VectorLSQ §2); 3072 is not 2079 + 1, so the Parent
presented an invalid `fs_idx` to `alloc_slot`, which
raised. The sibling was a false orphan: the latch was
set, the key encoding was sparse at the ROB slot-ring
wrap because the field width (10) did not match the
ring index width of the integrated 32-entry ROB (5).

## Fix

- `src/cl/lsq_v2/config.rs`: `ROB_IDX_W` derives from
  the integrated ROB entry count
  (`ceil_log2(ROB_ENTRIES_INTEGRATED)` = 5), so
  `ROB_ID_W` = 7 and the extended key is the contiguous
  age key Block §0 states: consecutive allocations carry
  consecutive keys across the slot-ring wrap (95 -> 96
  for the measured case) and across the generation wrap
  (127 -> 0). A compile-time assert requires the ROB
  ring to stay a power of two. The single key producer
  `rob_extended_key` in the core adapter needs no form
  change; its comment no longer calls the pack the core
  `RobTag` pack, which is a different, sparse tag.
- `tests/lsqv2_uvm.rs`: new UVM scenario
  `lsqv2_uvm_mb_orphan_sibling_rob_ring_wrap` (below);
  the ring-key identity test now states the 7-bit key,
  both wrap forms, and the half-ring point at the new
  width; the DEV-S6 adapter scenario searches the
  MergeBuffer slot by the extended key instead of the
  synthetic alloc number it presented as `rob_idx`.

Exactly-once is unchanged: sibling 0 still allocates the
fault record at `alloc_slot`, later siblings echo the
latched `fs_idx`, and the Parent W46 owner mechanisms
(commit release of the last surviving sibling,
squash-no-survivor free with owner promotion) are
untouched. No pipeline stall is added. Hardware price
at the high FO4 tier is negative: every `rob_idx`
compare narrows from 12 bits to 7, no field, datapath,
or CAM is added, and no common-case merge point moves.

## Red / green

Red first: the new UVM scenario dispatches sibling 0 at
`rob_extended_key(2, 31)` and sibling 1 at
`rob_extended_key(3, 0)` against a spec-derived
reference (consecutive allocations carry consecutive
extended keys; sibling 1 shares sibling 0 `fs_idx`;
commit release of the last sibling frees exactly once).
On the pre-fix tree it failed 0/1 with both defect
signatures: the reference check reported base 2079,
sibling1 3072 at `ROB_ID_W` 12, and the DUT panicked at
`MergeBuffer::alloc_slot uop_idx>0 invalid fs_idx`.
After the fix the scenario and the updated ring-key
identity test pass 2/2.

## Verification

Release profile, locked dependencies:

- `lsqv2_uvm` full: 99 passed, 0 failed.
- Directed suites touched by the key encoding:
  `lsqv2_foundations` 14/14, `lsqv2_integration` 12/12,
  `lsqv2_store_vec` 6/6, `lsqv2_pipelines` 3/3,
  `lsqv2_queues` 3/3, `lsqv2_paired_neighbour` 3/3,
  `lsqv2_ledgers` 5/5.
- Cachehier testbench (`o3_core_cachehier_tb`): 8/8.
- `Vls32-vse32` cachehier: the MergeBuffer orphan
  panic is gone. Committed passes the old panic point
  (2806 at 26500 cycles, 2944 at 28000 cycles, against
  2608 at 25000 before). The 60000-cycle run does not
  complete: it panics between 28000 and 29000 cycles at
  the next site, Parent `c_vlsq_acc` refused payload
  (VectorLSQ `pending_accept` capacity 4 against a
  load-plus-store vector accept burst; spec bound is
  `accept_vec_uop` at most `VLoadPorts` per cycle
  shared, VectorLSQ §1.1). That is a separate
  dispatch-rate defect past this slice, named here as
  the boundary; test correctness end to end is not
  proven by this run.
- Gates: `tools/run_gates.sh` (record INDEX regen,
  generated lint, STE100 over its scope; LSQ block
  specs are outside that STE100 scope).

## Boundaries and residuals

- The key width is coupled to the integrated ROB ring:
  a configuration with a different ROB entry count must
  state it through the same constant the width derives
  from, and the ring must stay a power of two (asserted
  at compile time). The composed core ROB size defaults
  (32) must stay equal to that constant; they are not
  yet tied to it by construction.
- Safe distance at `ROB_ID_W` 7 is 64 allocations
  (Block §0), twice the 32-entry ROB window. Every
  stored `rob_idx` reference must resolve inside that
  distance, the same premise the 2 extra bits already
  carried; the sparse pack gave no larger allocation
  distance in practice (its key jump at the ring wrap
  consumed the wider field).
- Synthetic test presentations that use an alloc number
  as `rob_idx` now mask to the ring field in the
  adapter pack. One such search site was conformed
  above; other scenarios passed unchanged, but a
  presentation with `rob_idx` outside the ring is not a
  legal ROB presentation and future scenarios should
  present `(rob_gen, slot)` pairs.
- Next defect past the orphan point: the `c_vlsq_acc`
  capacity refusal above, between 28000 and 29000
  cycles on `Vls32-vse32` cachehier. It is not masked
  here by widening the accept batch, because the spec
  bound is a shared dispatch budget, not a batch depth.
- Ratchet/UVM framework: no framework defect found.
  Three restrictions shaped the diagnosis and are
  recorded for test authors: `eprintln!` is not
  whitelisted in CL bodies, probe state is write-only
  from checked code, and a `#[once]` body may not write
  `#[state]` fields (diagnostic state must ride the
  delta/commit path).
