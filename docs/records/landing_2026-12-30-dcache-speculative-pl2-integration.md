---
kind: landing
date: 2026-12-30
topic: dcache-speculative-pl2
queue-id: B3
blocks: [L1DCache, PL2]
supersedes: []
---

# DCache speculative PL2 demand integration

Baseline 418d069. Owner-directed slice B: wire the speculative
PL2 demand mechanism (PL2 spec 1.1/3.1) into the integrated
L1D/PL2 demand path, no commit or push. The V5 re-audit found
the capture/keep/cancel mechanism and predictor beside the
integrated DUT; this slice merges the seam into the composed
datapath. No spec text changed: no functional contradiction and
no large unmandated HW cost was found. B3 stays open.

## Mechanism

- Ports (`src/cl/types.rs`): `Pl2LookupOffer` (C1 offer, lane +
  generation identity, load key and demand fields; the callee
  return is the fixed capture bit), `Pl2Resolve` (C3 fixed slot,
  keep/cancel plus demand fields) and `Pl2ReturnHint` (key plus
  expected result edge).
- L1D (`src/cl/l1dcache.rs`): every eligible cacheable C1 PA
  continuation offers a speculative lookup on the same edge;
  the VA prologue itself has no PL2 effect (L1DCache spec 0.2),
  and a killed, faulted, NC or key-mismatched continuation
  creates no offer. The capture bit and generation ride the
  lane slot. A captured miss issues no ordinary C2 demand; at
  C3, beside the unconditional status, the slot resolves keep
  for a live uncovered miss and cancel for a local hit, complete
  Sbuffer coverage or a hazard retry. A refused capture keeps
  the ordinary C2 demand, its shared R budget and oldest-first
  pool order from the V5 timing fixes. C3 status and C4 fast
  return timing are unchanged.
- PL2 (`src/cl/pl2_cache.rs`): captures are two deep per fast
  lane (a C1 offer resolves at C3 while the next group offers
  at C2) and reserve confirmed-service capacity (16, the L1D
  response-pool bound); capture refuses on lane depth, reserved
  capacity or an uncached/ineligible offer. Before keep only
  tag comparison, predictor read and temporary control occur:
  no data read, replacement change, predictor training,
  reservation, victim clean or memory request. The first tag
  grant arbitrates at C2 at rank 4 (confirmed demand, drain and
  maintenance at the same set block it; prefetch does not); a
  lost grant retries once, retry before new speculative
  lookups, for the C3 read. Keep converts into the ordinary
  load intake datapath (hit token, MSHR waiter, refill push, D
  presence before L1 acceptance, predictor training on the
  verified hit) with latency anchored at the offer edge for a
  live correct prediction, one cycle later for a live verified
  result, and at the keep edge when no live result survives
  (confirmed service). Cancel discards the capture with no
  result, training, presence change or acquisition. A
  same-line maintenance invalidation revokes the provisional
  match and keep rechecks in confirmed service; the snoop port
  slice drives the same revoke seam, and back-invalidation
  itself is not implemented here.
- Predictor (PL2 spec 3.2): the row now folds the physical
  line number by XOR for both training and the speculative
  read; at or above Threshold a correct prediction selects the
  early return and emits the return hint once the response
  token is reserved. Training stays on verified demand hits
  only: cancelled lookups, misses, maintenance and PL2-only
  prefetches leave the array unchanged, and the speculative
  fill error path suppresses the fill and push while the
  attached demand keeps its ordinary fault echo.
- Composition (`src/cl/o3_cpu.rs`): L1D offer/resolve bind
  directly to PL2; return hints sink in the residual service
  sink until the LSQ early-wakeup port is wired (a hint never
  completes a load, so sinking is functionally exact). L1D-only
  rigs bind a refusing boundary sink, preserving their ordinary
  C2 path exactly.

## Verification

New `tests/dcache_speculative_pl2.rs` (composed L1D+PL2 rig,
monitor taps on offer/resolve/ordinary/hint/response/push/
memory ports, coverage bins from monitor observations):
offer at C1 with keep at C3 and exactly-once echo, cancel on
L1 hit and on Sbuffer cover with no training or push, no offer
for killed/NC/wrong-PA continuations, predictor training to
Threshold with hint and one-cycle-early predicted return,
predictor idle for maintenance and PL2-only prefetch, error
suppression with attached-demand fault, prefetch error with no
push, capture refusal (lane depth, uncached) with ordinary C2
fallback, same-set grant retry, maintenance revoke forcing
confirmed reacquisition, two full groups (six offers, six
keeps, no ordinary demand, six acquisitions), and C4 fast
return preserved under cancel.

Results: new file 13/13; targeted cache suites
(dcache_v5_timing 18, l1d_paired_uvm 3, l1dcache 9, pl2_cache
3, pl2_chi_uvm 3, neighbour_wiring 9, lsqv2_paired_neighbour
17) all pass; full suite 776 pass / 2 fail / 1 ignored, the
failures exactly the pre-existing decode_differential and
test_mem_ro_std_routing_and_vec_lsu_pack. Doc gates pass.

## Judgment calls and residue

- The offer rides the C1 PA continuation, not the VA prologue:
  L1DCache spec 0.2 gives the prologue no PL2 effect and PL2
  spec 1.1/3.1 define the C1 offer and C3 resolution. A squash
  through C1 therefore creates no offer; a kill after keep
  still discards only the consumer result, and no post-C1 kill
  port exists in the paired interface to cancel earlier.
- Capture depth two per lane and the 16-entry confirmed
  reserve are the smallest structures that keep a fresh group
  per cycle off the ordinary port (bandwidth coherence); the
  retry slot stays one per lane and a second grant loss enters
  confirmed service instead of retrying, so speculative work
  never needs AgeLimit promotion. Confirmed keeps held by a
  full response-token or MSHR table wait in the reserved
  capacity, exactly once.
- Grant contention is modelled at set granularity (the legacy
  structure has no cluster/bank/subbank split); rank order and
  the single retry are exact, subbank identity is not. The
  retry grant and its C3 read collapse into the resolution
  cycle in this model; the seam tracker in `pl2_chi.rs` keeps
  the arbitrated-at-C2 spelling.
- Latency anchoring preserves the ordinary-service floor: a
  predicted keep returns one cycle before a verified keep,
  which returns at the ordinary C2-demand latency. Absolute
  C9/C10-C11 edges from PL2 spec 4.1 remain a target of the
  banked structure, not this legacy datapath.
- Residue: snoop/back-invalidation port and presence clearing
  on proof of absence (parallel slice; revoke seam named
  above), LSQ hint consumption, cluster/bank arbitration and
  RAM structure, CHI RN-F integration. Presence bits remain
  conservative false positives outside install/valid-clear.
