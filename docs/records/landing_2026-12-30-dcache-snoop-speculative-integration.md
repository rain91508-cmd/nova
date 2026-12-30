---
kind: landing
date: 2026-12-30
topic: dcache-snoop-speculative-integration
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL, ICacheV2CL, CacheCtrlCL, O3CpuBridgeCL]
supersedes: []
---

# DCache snoop and speculative integration on the FE-1 tree

Integration of the two parallel slices recorded in
`landing_2026-12-30-dcache-snoop-backinval-integration` and
`landing_2026-12-30-dcache-speculative-pl2-integration` (both
based on 418d069) onto the FE-1 tree at 96267b6, left
uncommitted for owner review. No spec text changed; no
functional contradiction and no large unmandated hardware was
found. B3 stays open on the residue below.

## Conflict resolution

- ICache (FE-1 dual-lane banked arrays and the F1-F6 UVM
  fixes against the snoop `ic_inv` slot): the upstream banked
  form stands throughout. The back-invalidation line blocks
  prefetch-push installation, is skipped by parked-translation
  selection in the multi-entry parked list, and parks a fresh
  lookup naming the line in the translation wait buffer until
  the acknowledgment releases it, per lookup lane. The
  invalidation commit clears both bank halves of the line
  (the physical line address names the same bank pair a
  virtual address would, as the index bits lie inside the
  page offset) after any same-cycle fill or prefetch install,
  so no same-cycle publication survives it. The
  acknowledgment-sink bind helper carries the FE-1 lane and
  bank parameters, and the ICache UVM rigs bind the sink.
- PL2 and L1D (snoop engine against speculative capture):
  state, pending slots, caller ports, callees, service-sink
  methods and bind helpers are the union of both slices;
  header text merges both mechanisms and drops the
  speculative slice's "snoop port when it lands" spelling.
  External snoop acceptance allocates before the speculative
  phase, so a snoop accepted in a cycle is already the order
  point for that cycle's captures and resolutions.
- Test harnesses bind both mechanisms: the snoop hierarchy
  drives real PL2 speculative capture (not the refusing
  sink), its fetch port uses the FE-1 lane bundle, and
  standalone rigs bind the snoop-ack and speculative sinks
  for the new callers. The records index is regenerated.

## Interaction: snoop revokes speculative capture

The speculative slice left a maintenance-revoke seam; the
snoop order point now drives it. Any live snoop slot for a
captured line -- external (including one accepted that
cycle), victim withdrawal or maintenance withdrawal --
revokes the provisional match exactly as a maintenance
invalidation does, and an offer naming a line behind a live
snoop slot captures already revoked, so no grant reads the
departing copy. Keep then rechecks in confirmed service,
held behind the snoop by the intake block, so the departing
copy cannot install, respond stale or resurrect. On the L1D
side a snoop hazard at C1/C2 suppresses the offer or cancels
at C3; a snoop arriving at C3 still revokes at PL2 before
the keep is serviced.

One ordering window the integration exposed and closed:
maintenance FLUSH/INVAL withdraws L1 copies before it
applies, and a demand released by that withdrawal could hit
the departing copy in the cycle the maintenance applied,
its refill push resurrecting the line past the maintenance
acknowledgment. Same-line load intake (ordinary and
confirmed keep) now holds behind a pending FLUSH/INVAL on
either the CacheCtrl or store channel and rechecks after it
applies. Maintenance is rare, so the hold costs no common
case bandwidth.

## Verification

New interaction test
`spec_snoop_revoke_forces_confirmed_recheck` in
`tests/dcache_speculative_pl2.rs`: a captured lookup on a
PL2-resident line, an external Unique snoop landing at C2
before the tag grant, keep surviving with the match revoked,
exactly one reacquisition after the snoop completes, one
external response with final-invalid, presence
re-established by the new fill rather than resurrected, and
the next load hitting the reacquired copy. The existing
maintenance-revoke test passes again under the
serialization hold above.

Targeted suites pass: dcache_snoop_uvm 11,
dcache_speculative_pl2 14, dcache_v5_timing 18,
l1d_paired_uvm 3, pl2_chi_uvm 17, neighbour_wiring 3,
icache_v2 20, icache_uvm 35, fe1_slice2 13,
fe1_slice3 9 (their rigs bind the back-invalidation ack
sink).

Full suite on the integrated tree: 854 passed, 2 failed, 1
ignored; the failures are exactly the pre-existing
`decode_differential` and
`test_mem_ro_std_routing_and_vec_lsu_pack`. Doc gates pass.

## Residue and judgment calls

- CHI flit and link integration: no RXSNP/TXRSP/TXDAT wire
  encoding, credits, forward-target data path or DVM wiring;
  the external seam carries the internal request and response
  for a future RN-F adapter, and the decision table is
  evaluated with no forward target.
- Shared-state permission tracking: a resident PL2 line is
  decided as UniqueClean or UniqueDirty, an absent line as
  Invalid; shared snoopee outcomes need per-line permission
  state first.
- LSQ return-hint consumption: hints sink in the residual
  service sink until the LSQ early-wakeup port is wired; a
  hint never completes a load, so sinking is functionally
  exact.
- Cluster/bank arbitration and RAM structure: speculative
  grant contention is modelled at set granularity with exact
  rank order and single retry; subbank identity and the
  absolute C9/C10-C11 edges remain targets of the banked
  structure.
- Judgment calls carried from both slices stand: release
  event sourced from PL2 with snoop identity, drain
  prerequisite interpretation, offer on the C1 PA
  continuation rather than the VA prologue, capture depth
  two per lane with the 16-entry confirmed reserve.
