---
kind: landing
date: 2026-12-30
topic: mmu-tlb-audit
queue-id: B59-B64
blocks: [MMU, ITLB, DTLB, LSQv2]
supersedes: []
---

# MMU stack rebase onto origin main

The seven-commit MMU stack (B59-B64 plus UVM) rebased onto origin
main at the LSQ-owns-PA spec commit. No push ran. The pre-rebase tip
stays on a local backup branch.

## Conflicts and resolutions

- Record index: regenerated at each step; the index is derived.
- Cache hierarchy test bench and composed test aliases: origin
  internalized the ICache and MMU binds in the composed build, so the
  alias lines drop. The composed MMU geometry is the spec default in
  the composed type itself.
- Cargo manifest: both sides pinned the same verification revision;
  the comment now names all three UVM environments.
- Core adapter and composed core: additive unions. The async fault
  record caller and the TLBI sync caller both stay; the PL2 service
  sink, async fault recorder, and prefetch port stay beside the TLBI
  controller and its completion sink.
- LSQ parent and load unit: origin paired accounting, wakeup early
  pop, and echo batching merge with the direct data TLB lane queue
  and tracker. A jointly issued paired lane does not also queue a
  legacy request; admission runs in the legacy loop with the store
  reissue reserve. Direct-lane results are always final, so the wake
  is unconditional through the batched accounting drain; the source
  bit does not gate it. Probe binds and the probe component are gone.
- Origin paired neighbour test: its responder now speaks the direct
  lane protocol. The composed TLBI test harness binds PL2 only, as
  origin does.
- Queue rows L1D-1 and PL2-1: both texts merge; the retired probe
  name becomes the MMU direct lane.

## Paired conformance

The LSQ owns the paired PA read: the data TLB returns to the LSQ and
the LSQ drives the PA read. The direct-lane shape conforms. The
paired fast lane still binds to a never-ready sink in the subsystem;
composed paired enable stays L1D-1 work, with the C1 squash check
before the direct MMU binding enables.

## Cutover census

Cut over in the composed core: the MMU at spec default geometry,
instruction translation from the ICache, data translation through
the bridge direct lanes for scalar and vector load and store
reissue, the fence producer to the MMU fence port, and the TLBI
controller with squash, LSQ sync, and MMU sweep binds.

Not cut over: composed paired load (never-ready sink), vector store
first translation (identity line address in the parent), PMA region
classification beyond PBMT, the dual instruction port, and the fetch
restart PC after a TLBI squash. The TLBI completion consumer is a
sink. No probe block or identity translation stub remains in the
composed core besides the vector store site named above.

## Verification

Full test run: 743 passed, 2 failed, 1 ignored. The failures are the
pre-existing decode differential and read operand routing tests. The
pre-rebase count was 640 passed with the same 2 failures; origin
adds the rest. Gates pass with zero STE100 errors.
