---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL]
supersedes: []
---

# Nova DCache verification slices V1, V2 and V3

Ruling source: human-ruled start of V1+V2+V3 (coverage semantics,
random breadth, and reset/config/geometry) from
`docs/plans/2026-12-29-dcache-gap-closure-plan.md`. This record
lands the verification work only. No DUT code was changed by
V1-V3, no queue item closes, and nothing was committed or pushed.
The empty untracked file named `=` at the repository root is
untouched.

Scope is the legacy interface present in `src/cl/l1dcache.rs`
and `src/cl/pl2_cache.rs`, checked against
[L1DCache_Block_Spec.md](../spec/block/L1DCache_Block_Spec.md)
and [PL2_Block_Spec.md](../spec/block/PL2_Block_Spec.md).
Expected values derive from the spec text, never from the DUT.
Tests named `spec_*` assert the spec text where the legacy DUT
diverges; they stay red as defect evidence. The clause map and
its status live in
[verification_2026-12-29-l1d-pl2-uvm.md](verification_2026-12-29-l1d-pl2-uvm.md),
updated by this batch where V1-V3 changed a status.

Files changed by V1-V3: `tests/l1d_uvm.rs` (1505 to 2742
lines) and `tests/pl2_uvm.rs` (1471 to 2796 lines), plus these
records and the B3 queue row. The earlier uncommitted functional
and UVM-fix batches in the same tree are recorded in their own
landing records and are not re-landed here.

## L1DCache

* V1, coverage semantics: sampling is monitor-observed where the
  legacy ports allow it. Demand class axes are classified by
  input taps at acceptance; outcome (local, PL2, fault) is
  sampled by the response monitor, correlated on
  `(access, idx, is_frag1)`; transition bins sample the observed
  response stream. The class axes are orthogonal:
  memclass x excl x bankmap x outcome. Closed crosses:
  access x memclass x outcome 14/14 and access x excl x bankmap
  8/8. Outcome transitions close 9/9 and 9/9. Spec-probe bins
  sample only after the observed response is checked against
  the spec text. The `op` coverpoint closes 37/37; it remains
  stimulus-labeled for mechanisms with no output signature
  (for example held alloc). Every axis is closure-reported on
  its own in `uvm_coverage_closure`, not only through a cross.
* V2, random breadth: `random_breadth` runs 160 operations per
  seed, seeds 1-8 in `uvm_random_breadth_sweep`, over an
  evicting 24-line pool. The stimulus includes unaligned
  accesses, exclusive, NC, IO, CBO.ZERO, probe and bank-map
  forms, fault injection (`uvm_fault_matrix` and in-stream),
  concurrent bursts, and sink stalls. The reference model
  checks resident lines, Sbuffer overlay ranks and masked drain
  application under that stimulus.
* V3, reset, config and geometry: reset at initial state
  (`v3_reset_initial_state`) and mid-traffic
  (`v3_reset_clears_state_mid_traffic`: Sbuffer, line validity
  and buffered bytes clear; reset emits no response, ack or
  departure; the next miss takes the normal form). Config
  rejection covers non-power-of-two sets and associativity,
  capacity over the page bound, zero response depth and zero
  read ports. Default geometry smoke
  (`v3_default_geometry_smoke`) constructs the spec section 7
  geometry 64 sets x 8 ways, 3 read ports, response depth 16,
  Sbuffer 16, and checks refill, hit, store drain, control
  inval ack and one departure. Exactly-once counters and
  payload stability under stall are checked in
  `v3_stall_stability_exactly_once`.

## PL2

* V1, coverage semantics: orthogonal axes (access, memclass,
  excl, form, outcome) with monitor-observed outcome sampling;
  the legacy access x class cross is kept only as a labeled
  legacy view, and its store x excl / store x bankmap ignores
  are legacy-port limits, not spec-illegal combinations. The
  access x memclass x outcome NCross closes 12/12, monitor
  transitions close 13/13, spec-probe bins are sampled, and
  the `op` coverpoint closes 42/42. The `require_closure` gate
  is exercised by `uvm_require_closure_gate_fires`: an armed
  run that does not close coverage fails and names the unhit
  bins.
* V2, random breadth: `random_breadth` runs 4 seeds x 160
  operations over an evicting pool, with concurrent NC and
  load traffic, a reactive memory responder with fault
  injection, unaligned, exclusive, IO, CBO.ZERO and bank-map
  forms, and sink stalls on all ports
  (`uvm_sink_stalls_all_ports`). A comparator memory-request
  scoreboard checks each memory request, including writeback
  payload bytes.
* V3, reset, config and geometry: reset clears validity and
  outstanding identities and a stale fill response after reset
  is inert (`reset_clears_state_and_stale_response`). Config
  rejection covers non-power-of-two sets and associativity, a
  single MSHR, and latency below the L1 floor. Default geometry
  smoke constructs the spec section 7.1 geometry
  2048 sets x 8 ways x 64 bytes = 1 MiB and runs the smoke
  sequence; the legacy default generics are 1024 sets
  (512 KiB), so spec capacity needs explicit generics (below).
  Exactly-once counters and payload stability under stall are
  checked on every sink port.

## Clause and coverage delta

V1-V3 strengthen checks inside the legacy mechanisms. They do
not close any target-spec clause whose mechanism is absent
from the legacy DUT.

* L1DCache reset (spec 6.3) moves from partially verified to
  verified for the legacy form. Parameters (spec 7) gain
  default-geometry smoke and config rejection, and stay
  partially verified because three config probes are red
  (findings below). Backpressure and progress (3.8),
  arbitration and publication (2.7/2.8), transaction states
  (6.1) and same-cycle precedence (6.2) gain concurrent,
  stall, exactly-once and transition evidence and stay
  partially verified: no cycle, priority or deferral-bound
  claim is made. Demand, store, maintenance and Sbuffer
  clauses (3.1, 3.2, 3.6, 3.9) gain orthogonal-cross and
  random-breadth evidence at the legacy geometry.
* PL2 reset and quiescence (spec 6.4) moves from partially
  verified to verified for the legacy form; coordinated peer
  and CHI-link reset stays unmatched. Parameters (spec 7)
  gain spec-geometry smoke and config rejection and stay
  partially verified: the legacy default is half the spec
  capacity and one config probe is red. Concurrent uncached
  execution (6.2) is now exercised and stays partially
  verified; endpoint order stays unmatched. Arbitration
  (2.2), return data and progress (3.4) and faults (3.9) gain
  concurrent, stall and fault-injection evidence and stay
  partially verified.
* Coverage closure is over the legacy mechanisms only: L1D
  `op` 37/37, crosses 14/14 and 8/8, transitions 9/9 + 9/9;
  PL2 `op` 42/42, NCross 12/12, transitions 13/13. Illegal
  bins `fault_data_nonzero` (both blocks) and `nc_widened`
  (PL2) were sampled and never hit. A closed legacy coverage
  model is not spec closure.

## Findings (new, kept red)

No DUT fix is in this batch. Each finding has a named `spec_*`
test that asserts the spec text and currently fails.

* L1D associativity 1 is accepted. Spec section 7.1 line 555:
  the set count and associativity are powers of two and at
  least two. `src/cl/l1dcache.rs:574` checks power-of-two
  only. Test: `spec_config_must_reject_assoc_one`.
* L1D set count 1 is accepted. Same spec sentence, line 555;
  `src/cl/l1dcache.rs:573` checks power-of-two only. Test:
  `spec_config_must_reject_sets_one`.
* L1D response depth below `R x 4` is accepted. Spec section
  7.1 line 560: the response pool holds at least `R x 4`
  entries; the section 7 default depth is 16.
  `src/cl/l1dcache.rs:581` requires only depth at least 1, and
  the legacy default `RESPONSE_BUFFER_DEPTH = 4` at
  `src/cl/params.rs:141` violates the bound at `R = 3`
  (4 < 12). Test:
  `spec_config_must_reject_response_depth_below_r_times_4`.
  The composed default therefore does not meet spec 7.1 as
  parameterized today; the fix must raise the default or the
  check, and is not made here.
* PL2 zero-capacity configurations are accepted. Spec section
  7.2 line 809: a configuration requires nonzero shared and
  protected capacities. `src/cl/pl2_cache.rs:661-665` checks
  power-of-two geometry, the latency floor, and
  MSHR/writeback/NC/push counts at least 2, but accepts
  `MAX_W = 0`, `RESP_SLOTS = 0` and `N_RD = 0`. Test:
  `spec_zero_capacity_config_must_be_rejected`.
* PL2 legacy default capacity is 512 KiB, not the spec 1 MiB.
  Spec section 7.1 line 771 sets capacity 1 MiB and line 774
  derives 2048 sets; the legacy default at
  `src/cl/pl2_cache.rs:548` is 1024 sets. The spec geometry
  is constructible with explicit generics and passes the
  smoke sequence, so this is a default-parameter divergence,
  recorded here and in the verification record; no red probe
  asserts the default, because which geometry the composed
  core must use is a configuration ruling, not a local fix.
* One documented over-restriction, not a finding: L1D rejects
  a non-power-of-two Sbuffer depth although spec 7.1 requires
  only a positive depth (`v3_config_rejects_non_pow2_sbuf_documented_limit`).
  Section 7.1 states required rejections; a power-of-two
  Sbuffer is a plausible hardware choice the spec does not
  explicitly forbid.

The parked F6 probe `spec_excl_verdict_must_come_from_monitor`
(exclusive verdict source, spec 6.3) stays red, and F4
(ordered-store interface fields) stays open; both belong to
the paired/CHI slices. No spec statement was found
functionally incorrect, and no check required a large-HW
mechanism to state.

## Limits

* Unmatched, unchanged by V1-V3: the paired VA/PA load path,
  status slot, `tid` keys and way prediction (L1D-1); snoop
  port and external invalidation; PL2 speculative lookup and
  resolve (PL2-1); inclusive presence bits and
  back-invalidation (PL2-2); instruction, MMU and prefetch
  service (PL2-3); uncached endpoint order and fences
  (PL2-4); CHI-E.b RN-F (PL2-5); clusters, banks and sectors
  (PL2-6); timing schedules, arbitration priority, aging and
  deferral bounds (L1D-2, PL2-6). B3, H21 and the l1d F-items
  remain open.
* The `op` coverpoint is stimulus-labeled where a mechanism
  has no output signature. PL2 drain writes have no response,
  so their form and outcome sample is stimulus-side after a
  peek check. Payload stability under stall is checked at
  acceptance (exact payload, exactly once) because the held
  ready/valid payload is not tap-observable. The legacy port
  still conflates some classes in the DUT itself (F4); the
  orthogonal axes record stimulus class, not DUT-carried
  fields.
* Random breadth is bounded: L1D 8 seeds x 160 operations and
  PL2 4 seeds x 160 operations over evicting pools at the
  small legacy geometry, plus the earlier seed sweeps. It is
  breadth evidence, not a proof and not composed-core
  evidence. Default geometry is smoke-level only.

## Regression

Exact configuration: uncommitted tree, `cargo test --offline
--no-fail-fast`, Ratchet and `ratchet-verify` pinned at rev
`35d2541283dc218f9b3eb67d1b6185aee77e536e` in `Cargo.toml`.
Small legacy geometry: L1D 4 sets x 2 ways, 2 read ports,
4-deep response FIFO, 4-entry Sbuffer; PL2 4 sets x 2 ways,
4 MSHRs, 4 waiters, 4 writebacks, 2 NC slots, 4-deep push
queue, 2 read ports, latency 4, 16 response tokens. Default
geometry smoke as stated above. No composed-core, cosim or CI
run is claimed.

* `tests/l1d_uvm.rs`: 23 tests, 20 passed, 3 failed. The 3
  failures are the new red config probes above. Existing
  `tests/l1dcache.rs`: 9 passed, 0 failed.
* `tests/pl2_uvm.rs`: 20 tests, 18 passed, 2 failed. The
  failures are the parked F6 probe and the new red
  zero-capacity config probe.
* Full suite: 583 passed, 7 failed, 1 ignored. The 7 failures
  reconcile exactly: the 3 L1D config probes, the PL2
  zero-capacity probe, the parked F6 probe, and the two
  pre-existing failures outside the cache diff,
  `decode_differential` (`tests/isa_decode.rs`) and
  `test_mem_ro_std_routing_and_vec_lsu_pack`
  (`tests/read_operand.rs`). Against the post-fix baseline in
  the UVM-fix landing record (561 passed, 3 failed,
  1 ignored), V1-V3 add 22 passing tests and 4 red probes;
  no previously passing test regressed.
* Gates, `sh tools/run_gates.sh`: passed (record index
  regenerated, 109 indexed / 19 topics / 0 unindexed;
  generated lint passed; STE100 14 files, 0 errors,
  141 warnings on other migrated files).

## Remaining slices and blockers

* The four new config findings need a fix batch or a ruling
  (in particular the L1D response-depth default at `R = 3`
  and the PL2 default capacity). F4/F6, the paired path
  (L1D-1, PL2-1), CHI slices (PL2-2 to PL2-5), timing and
  hierarchy (L1D-2, PL2-6), H21 and B3 remain open; this
  batch closes no queue item. A5/A6 still gate the earlier
  parity questions.
