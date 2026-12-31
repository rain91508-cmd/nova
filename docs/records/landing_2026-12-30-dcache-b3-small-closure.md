---
kind: landing
date: 2026-12-30
topic: dcache-b3-small-closure
queue-id: B3
blocks: [L1DCacheCL, PL2CacheCL, SnoopPortCL, ChiSnoopWire, LsqV2CoreBridgeCL]
supersedes: []
---

# DCache B3 small closure set: PermUpdate join, warm shutdown, identity/order, H21/F12

Baseline 3597dac. The human-ruled small mechanism set from
the B3 closure audit
(`audit_2026-12-30-dcache-b3-closure.md`) lands together:
the PermUpdate absent-line join, the warm-shutdown
sequencer, hart/order/tid/barrier carriage with the
order-cut consumer, and the H21 held probe leg with the
F12 rotating tie-break / unified return age. B3 stays
open for the structural, L1-census and neighbour residue
named at the end; no item closes.

## Mechanism

- PermUpdate join (PL2 spec 5.1): a returned-state report
  for an absent line joins in a bounded buffer
  (`PL2_PERM_JOIN_SLOTS` = 8) and applies at the fill
  install; a report for a live MSHR folds into the fill
  state; a resident report applies at once. The newest
  report for a line supersedes a joined one, an Invalid
  report retires the join and creates no copy, and a
  snoop final state, maintenance or demand-wire return
  supersedes a joined report. A full join buffer
  backpressures the report intake; no report is dropped
  silently. The demand-wire fill still carries its own
  returned state; the generic (ownerless) completion
  path relies on the join.
- Completion bypass (integration fix): a report held by
  a full join buffer occupies the `SnoopPortCL` update
  stash and previously stalled the whole completion
  drain, including the demand completion whose install
  frees a join entry. The drain now takes the oldest
  queued completion whose routing stash is free
  (`ChiSnoopWire::take_completion_step`): demand and
  grant completions bypass a held report, same-line
  order is preserved against held stashes and earlier
  queued completions, and every completion delivers
  exactly once.
- Warm shutdown (PL2 spec 6.4): `warm_shutdown_req`
  stops new load/service/prefetch/speculative/control/
  order offers at their ready gates (held upstream,
  exactly once on resume), drains PL2-accepted work,
  then scans one set per cycle in repeated passes: a
  dirty line is cleaned retained (`WriteCleanFull`,
  dirty restored and the clean retried on error), L1
  copies are withdrawn through the back-invalidation
  slots, and the clean copy is invalidated. The store
  channel stays open as the drain path during drain/scan
  and a pass with store/install/merge/permission
  activity repeats; external snoop/DVM service continues
  until the link deactivates. `warm_shutdown_done`
  emits exactly once after an empty, inactive, quiescent
  pass; offers stay stopped until
  `warm_shutdown_resume`. Composed, a deactivate command
  requests PL2 quiescence while the link stays `Active`
  and deactivates the wire only on done, so copyback and
  snoop service keep the link; re-activation resumes
  offers.
- Identity/order (L1DCache spec 0.3/1.4/1.5/1.8/1.10,
  PL2 spec 1.2/6.2/6.3): `tid` (hart) and `order`
  (per-hart order position, comparable across the load
  and store streams) ride every legacy/independent and
  PL2 port form with aligned field names; responses echo
  `tid`; the ordered store and the Sbuffer drain write
  carry `barrier` (a drain carries the youngest absorbed
  store identity). The LSQ core bridge assigns order
  positions per hart and consumes the fence order cut:
  one cut covering all classes issues to PL2 and
  successor DCache requests for the hart hold until
  `order_done` (registered completion, no combinational
  loop; unbound in compositions without PL2, where no
  cut issues and nothing holds). The PL2 NC scheduler
  selects the oldest ready slot per hart with fair
  rotation across harts, and order cuts compare
  (tid, order) with accept sequence only as the
  cross-hart tiebreak / unordered fallback.
- H21 held leg (legacy probe trio): an accepted PA or
  cancel leg whose response cannot enter the L1D
  response FIFO is held with its track entry live and
  retries oldest-first (held legs ahead of new intake,
  PA before cancel within a cycle) until the response
  queues, exactly once; the lookup recomputes at retry,
  so a snoop/invalidation landing while held is
  reflected. Intake ready bounds legs in flight to the
  track capacity instead of gating on the registered
  FIFO count. An unmatched or duplicate leg is a
  protocol error, never a silent drop.
- F12 rotating/unified age (PL2 spec 4.2): response
  token allocation rotates (first free at/after a
  cursor, advancing past the allocation) and same-ready
  token order is allocation sequence, not slot order.
  Return arbitration unifies ready age across token, NC
  and MSHR-waiter sources on each channel (load budget
  R, store budget 1), with rotating source priority on
  equal ages; a not-ready or gated token head does not
  block NC/MSHR returns.

## Integration decisions

- The four slices merged sequentially on the same base;
  conflicts in `pl2_cache.rs` (warm-shutdown
  `ws_perm_seen` beside the PermUpdate join; the F12
  unified return replacing the separate token/NC/waiter
  return phases, with identity `tid` added to its six
  response literals) and `l1dcache.rs` (held-leg state
  beside the identity bypass entry; probe response
  `tid: 0` with the held-leg key; the unified leg loop
  replacing the separate PA/cancel phases) resolved
  semantically, keeping both mechanisms in each case.
- Identity literals added mechanically where slices
  predated the field additions: the PermUpdate,
  warm-shutdown and H21 suites (`tid`/`order`/`barrier`
  zero/false) and `dcache_spec_b` Sbuffer entries.
- Warm shutdown and PermUpdate interact through
  `ws_perm_seen`: a permission report during drain/scan
  counts as pass activity, so the scan repeats rather
  than completing over a just-joined state.

## Verification

- New suites: `dcache_b3_permupdate_uvm` 11/11,
  `dcache_b3_warmshutdown_uvm` 5/5,
  `dcache_b3_identity_uvm` 4/4, `dcache_b3_h21_uvm`
  8/8 (28 new tests), plus the completion-bypass test
  in `dcache_txreq_uvm` (8/8).
- Related cache/LSQ suites green in the full run:
  `dcache_chi_wire_uvm` 6/6, `dcache_demand_wire_uvm`
  7/7, `dcache_cleanunique_uvm` 13/13,
  `dcache_dvm_flit_uvm` 5/5, `dcache_dvm_shared_uvm`
  6/6, `dcache_link_deact_uvm` 7/7,
  `dcache_nc_endpoint_uvm` 12/12,
  `dcache_prefer_unique_uvm` 6/6, `dcache_snoop_uvm`
  11/11, `dcache_spec_b` 7/7,
  `dcache_speculative_pl2` 14/14, `dcache_v5_timing`
  18/18, FO4 suites 7/7+4/4+8/8+17/17, `l1d_uvm`
  24/24, `l1dcache` 9/9, `l1d_paired_uvm` 3/3,
  `pl2_uvm` 20/20, `pl2_chi_uvm` 17/17,
  `pl2_service_uvm` 11/11, `pl2_cache` 9/9,
  `lsqv2_uvm` 47/47 and the other LSQv2 suites,
  `neighbour_wiring` 3/3, `o3_cpu` 3/3.
- Full suite (`cargo test --no-fail-fast`) 1070 pass /
  1 fail / 1 ignored; the failure is the pre-existing
  `decode_differential`, outside this diff (the other
  named pre-existing failure,
  `test_mem_ro_std_routing_and_vec_lsu_pack`, passed in
  this run). The composed `dcache_chi_wire_uvm` and
  `dcache_demand_wire_uvm` suites were killed in the
  full run under extreme host load (worker-starved,
  zero CPU) and rerun green immediately after (6/6 and
  7/7, under a second each); their counts are included
  above.
- Gates pass (record gate, generated lint, STE100).

B3 stays open. Residue: the structural set (pl2_chi
data-side sector-RAM datapath, waiter merging,
reserved-way generations, copyback/refill buffers;
cluster/bank/subbank/sector mapping; absolute schedule
edges), the L1 step (strict clause-level coverage
re-audit including verification integrity, queue
reconciliation), neighbour rows L1D-1, L1D-2 and
PL2-1 to PL2-6, F14/F15 asserts (held in B7), legacy
forms until cutover (probe trio and independent PA
read, combined paired/legacy response width, standalone
PL2 legacy memory port and auto-grant sink), PL2 aging
in integrated arbitration, the L1D fill deferral bound,
1RW arbitration completeness, analytic FO4 figures,
platform binding (counting TX sink, CHI profile width
constants, 16-slot wire transaction table versus spec
128, one-entry demand stash head-of-line), config
over-restriction caps, and UVM fragmentation (no
composed concurrent random, stale test headers). Order
positions are assigned for `tid` < 4 and the paired-lane
PL2 demand carries `tid` with `order` 0. A same-line
completion still waits behind a held report by design.
