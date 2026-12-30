---
kind: landing
date: 2026-12-30
topic: l1d-microarchitecture
queue-id: L1D-1
blocks: [L1DCache, LSQv2_LSQParentCL, PL2]
supersedes: []
---

# LSQ PA conformance and prefetch port generic

Baseline 87f1b26 (ADR-0010). Human-ruled: LSQ owns the paired PA
read, DTLB returns to the LSQ only, prefetch port inclusion is a
const generic. No commit or push in this slice.

## Changes

- Parent same-edge squash guard: a squash through the C1 edge
  clears pa_valid, creates no demand or data echo, and still owes
  the C3 status and translation accounting (spec 3.3). LoadUnit
  drops the squashed pass with no independent PA read or replay.
- Broadcast wording in types, L1DCache and the direct lane now
  states the LSQ forwards the result; L1DCache has no direct
  DTLB result port.
- PrefetchPortCL ENABLE and O3Cpu PREFETCH_PORT const generics,
  both default true. Disabled: intake never ready, nothing
  forwards; feedback stays an always-ready sink.

## Verification

Targeted UVM and spec suites 36/36: lsqv2_paired_neighbour 3
(including paired_same_edge_squash_cancels_c1_hit),
dcache_spec_b 7, l1d_paired_uvm 3,
dcache_spec_pte_cas_mmu_lane 6, pl2_chi_uvm 17. Counts in the
record are per-suite as run; see the slice report for the full
suite and gate verdicts.

Residue: composed direct MMU binding (B63), neighbour spec
reconciliation and echo/wakeup tables (L1D-1) stay open.
