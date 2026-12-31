---
kind: landing
date: 2026-12-31
topic: dcache-absolute-c9-c11-pin
queue-id: B3
blocks: [L1DCache, PL2]
supersedes: []
---

# DCache absolute C9 and C10-C11 edge pin

Baseline: pushed main with the prefetch promotion fix and
neighbour reconciliation. This landing is uncommitted, no
push. Block-level tests only; core-level tests do not run
in this landing.

## Pin

The speculative PL2 rig previously asserted only relative
latency: a correct prediction returned one cycle before
the verified path. It now pins absolute edges against C0,
the accepted L1DCache VA prologue edge, per PL2 spec 4.1
and 4.2, for three L1-miss and PL2-hit keeps in one rig:
two verified keeps that train the predictor to threshold,
then one correct-prediction keep.

- Offer routes at C1 and keep resolves at C3, with status
  at C3, on all three keeps.
- Verified path: the PL2 cluster result routes at C8 and
  the paired response delivers to the LSQ at C10, inside
  the C10 to C11 verified target.
- Predicted path: the cluster result routes at C7 and the
  paired response delivers at C9.
- The return hint issues at the C3 keep edge and names
  expected_edge at C9, the predicted LSQ delivery edge.

The rig L2_LAT of 6 is the C1 to C7 route span. The
registered PL2 to L1D relay plus the L1D overlay and
delivery edges account for the final two edges on both
paths. No DUT code changes; the schedule already met the
reference edges, and the pin makes any drift a failure.

## Verification

Block targeted tests, release profile:
dcache_speculative_pl2 14/14, dcache_v5_timing 18/18,
dcache_lsq_hint_uvm 2/2. Gates pass on the final tree;
see the landing report.

## Residue

B3 and PL2-1 stay open. The absolute block edges are
pinned; PL2-1 residue is the core-composed offer and
resolve tap, the neighbour hint and keep-cancel tables,
and the vector lead in deviation series-2.
