---
kind: audit
date: 2026-12-31
topic: dcache-neighbour-reconciliation
queue-id: B3
blocks: [L1DCache, PL2]
supersedes: []
---

# DCache neighbour row reconciliation

Baseline: maintenance serialization and stored transaction
phases committed locally on the CHI platform binding commit,
rebased onto the MMU paired-contract, platform PMA and gap-6
commits. No push. Block-level scope only; core-level tests do
not run in this reconciliation. The eight neighbour rows
L1D-1, L1D-2 and PL2-1 to PL2-6 are re-audited against code,
specs and records. No row closes. Each row narrows to exact
residue, and the queue carries the narrowed text.

## Closed legs

- L1D-1: composed direct DTLB lane; MMU paired contract
  (MMU section 3.8).
- L1D-2: legacy probe forms deleted, independent PA form is
  the spec form; PL2 aging mechanism and directed bounds;
  maintenance-replica serialization.
- PL2-1: block-composed C1 offer and C3 resolve evidence.
- PL2-2: block concurrent random; ICache memory and
  prefetch-push naming, reconciled in ICache section 3.3 in
  this landing. L1DCache address-space payload fields are
  also stated in sections 1.4, 1.5, 1.13, 1.15 and 1.18 in
  this landing; the fields already exist in code.
- PL2-3: MMU refused A/D and D-bit contract text.
- PL2-4: order positions for tid 4 and above, paired demand
  order, PMA classification at block level.
- PL2-5: platform CHI binding, bound profile widths,
  128-slot wire table.
- PL2-6: spec-geometry scheduler arrays, hint-behind-hint
  re-arbitration.

## Open residue by owner

Cache-owned, landable as block slices: absolute C9 and
C10-C11 edge pin in the speculative rig (PL2-1);
MMU-PL2 A/D seam acceptance test (PL2-3); tag-replica
fill-publication write against same-cycle read 1RW
arbitration (L1D-2); demand-stash head-of-line bypass or an
accepted-bound ruling (PL2-5); L1D config caps above spec
defaults, widen or state in spec section 7.1 (PL2-5);
analytic aging and fill-deferral bound and analytic FO4
re-estimate (L1D-2).

Neighbour-owned: LSQ paired payload, accounting, echo and
wakeup tables and the cflow_hint namespace collision, which
needs an LRQ allocation or spec amendment ruling (L1D-1);
CacheCtrl block spec (L1D-2, PL2-2); hint and keep-cancel
tables, vector lead and LSQ release producer text
(deviation series-2; PL2-1, PL2-2); LSQ order-allocator
text (PL2-4); I/D prefetcher engine, platform-sourced
today (PL2-3).

Platform or toolchain-owned: async-fault IRQ handler clear
and hart attribution (PL2-4); parity-fixture acceptance
criteria, which no record defines yet, and its evidence
(PL2-5); synthesis FO4 and fanout, CAM, return-route and
buffer-pressure measurement (PL2-6); composed concurrent
random for snoop progress (PL2-2, B3).

## Verification finding

Block targeted tests on the rebased tree pass except
`pl2_service_uvm` 9/11: prefetch destination promotion
times out waiting for a memory request, and the coverage
closure test fails on the same wait. The same two failures
reproduce at the pushed block-random commit, before the
platform and maintenance commits. The defect is therefore
pre-existing in the pushed stack, not a regression of this
reconciliation. It is recorded on PL2-3.

## Verdict

B3 and all eight neighbour rows stay open. The queue text
no longer claims landed work as uncommitted or open work as
closed. The strict census recount remains owed.
