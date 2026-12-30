---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S5
blocks: [MemIQCL, ReadOperandMemCL, FUPoolCL, IEWCL]
supersedes: []
---

# DEV-S5b landing — operand-read separation

Ruling source: human-ruled H2 (full pipeline matching) and H4
(LSQ FO4 tier high, 8-10 FO4, registered lane ready), per
`adjudication_2026-12-30-lsqv2-deviation-grill.md`. Plan:
`docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`
DEV-S5 sub-slice S5b only. Landed in working tree only, on top
of the uncommitted DEV-S1 to DEV-S5a stack at `304245e`; not
committed, not pushed (owner word owed, exact file list in the
session report). The untracked `=` file was left untouched.
DEV-S5 stays open in `docs/queue.md`: S5c (lane
backpressure/skid) and S5d (`vec_busy`/cooldown deletion plus
the H2 lane-contract and H3 `alloc_slot` spec folds) remain.
No spec text changes in S5b: the lane contract fold states the
completed S5c/d form and lands with it.

## Defect (audit DEV-08, operand-read leg)

Operand read was the mismatch named in the adjudication pose
corrections: one `ReadOperandMemCL` pending slot, 1 uop/cycle,
against 3 scalar load ports, 2 scalar STA ports, 1 vector load
and 1 vector store entry. DEV-S5a staged per-class select, but
candidates still arbitrated onto the single `iq_issue` caller,
so memory issue stayed 1 uop/cycle in production.

## Changes

- Lane census (`src/cl/mem_iq.rs`): scalar classes expand to
  port lanes. Lanes 0-2 scalar load (`LOAD_PORTS`), 3-4 scalar
  STA (`STORE_ADDR_PORTS`), 5 vector load, 6 vector store, 7
  scalar STD data lane; `MEM_LANES=8`. `fu_idx` carries the
  lane index; FU-bound lanes 0..7 map 1:1 onto FUPool mem AGU
  slots, STD lane 7 bypasses FUPool. Pipeline classes
  (`MEM_CLASS_*`) own contiguous lane ranges;
  `pure::mem_class` / `pure::lane_class` decode.
- MemIQ select fills lanes in lane order, each lane taking the
  oldest ready unclaimed entry of its class: up to 3 scalar
  loads and 2 STA issue in one cycle, scalar and vector classes
  proceed together, and a blocked port lane reduces its class
  width for the cycle (oldest entries take the next ready port
  lanes) while other lanes proceed. Registered
  `state_lane_ready` remains the H4 ready boundary; per-lane
  `iq_issue[lane]` caller ready is a same-cycle occupancy guard
  only. `MemCluster` issue width is `MEM_LANES`
  (`src/cl/iq.rs`).
- `ReadOperandMemCL` is multi-lane (`src/cl/read_operand.rs`):
  one pending slot per lane, family `from_iq(lane, req)` with
  per-lane ready, per-lane RF read port and bypass query
  callers. Scalar lanes read GPR rs1/rs2; vector lanes read
  base/stride scalar plus index/data/mask/old_vd VRF through
  the existing 10-lane pack. Squash marking, `ro_inst_issued`,
  direct-complete, and `completion_done` accounting are per
  lane slot. CSR/trigger/fflags reads are broadcast state reads
  shared across lanes; `fu_operand`, `execute_store_data`, and
  the accounting callers are shared batch ports fired once per
  lane per cycle (downstream batch caps: FUPool mem pending 7,
  WriteBack issued/direct-complete 8, adapter STD 4).
- FUPool mem cluster (`src/cl/params.rs`, `src/cl/fu_pool.rs`,
  `src/cl/lsq_v2/config.rs`): `NUM_FUS_MEM` 5 to 7 AGU slots
  (3 scalar load + 2 scalar STA + vector load + vector store;
  new `VSTORE_PORTS=1`), `MAX_FUS` default follows
  `NUM_FUS_MEM`. No lane delivery is dropped by the `fu_idx`
  range check or overwritten by a same-slot collision.
- IEW wiring per lane (`src/cl/iew.rs`): MemIQ `iq_issue[lane]`
  binds ReadOperandMem `from_iq(lane)`; each lane RF read /
  bypass caller binds its own PRF / WriteBack family port
  (4..4+MEM_LANES).
- Pre-existing `read_operand` failure disposition: the test
  asserted `num_operands` 8, code produced 10. Classification:
  stale test, not code or spec. `pack_vec_lsu` places the v0
  mask at lanes 8..9 and returns 10, and FUPool vector
  load/store read the mask from lanes 8..9, so 10 is the live
  contract; the 8 form predates the mask lanes (stale "8-lane"
  comments fixed to 10-lane). S5b owns vector pack correctness,
  so the test now stamps the mask register and asserts all 10
  lanes for vector load and store. Not silently absorbed: this
  paragraph is the disposition.

## Staging boundary for DEV-S5c/d

- `set_lane_ready` still has no production driver; reset
  all-ready plus per-lane caller ready bound issue. S5c drives
  registered lane ready from per-lane skid occupancy and adds
  valid/ready backpressure RO to FUPool to adapter to LSQ
  entry, squash killing held lane valids.
- Adapter `vec_busy` pacing and launch cooldown remain until
  S5d, so vector launch into the LSQ is still paced there;
  scalar memory issue above 1/cycle is production throughput
  now (adapter launch budgets already admit 3 load / 2 STA /
  4 STD per cycle from its latches).
- No common-case merge-point deferral: issue, operand-read,
  and FUPool fire cycles are unchanged per uop; lanes process
  in parallel in the same cycle. The registered lane-ready
  cycle is the H4-ruled form, not a silent deferral.

HW price (H4 high tier, 8-10 FO4): 8 operand-read lane slots
(issue-request latch per lane); RF read ports scale with lanes
(scalar GPR rs1/rs2 per scalar lane, vector base/stride scalar
plus VRF index/data/mask/old_vd on vector lanes) and bypass
comparators per lane source, as H2 priced. Age select widens
from oldest-per-class to oldest-per-port-lane (model claims
sequentially per lane; hardware form is age-rank/priority per
lane, registered ready entering as a local flop mask, about
1 FO4). FUPool buys 2 lat-1 AGU slots (vector load/store).
No new field, CAM, or credit counter. Bandwidth coherence:
operand read now matches load/STA/vector entry widths end to
end at issue; return bandwidth completion is S5c/d.

## Red evidence (before the fix)

- `cargo test --release --locked --test mem_iq
  test_dev_s5b_scalar_port_lanes_issue_same_cycle` on the
  pre-fix tree (DEV-S1 to S5a stack plus the new test): FAILED,
  issued seqs `[1, 4, 4, 5, 6]` (one per class) against
  expected `[1, 2, 3, 4, 5, 6, 4]` (three scalar loads plus
  STA/STD and both vector classes same cycle).
- `cargo test --release --locked --test read_operand` pre-fix:
  4 passed, 1 failed, `num_operands` 10 vs 8 (disposition
  above).
- The per-lane operand-read scenarios could not be expressed
  pre-fix: no lane-indexed `from_iq` or per-lane RF/bypass
  callers existed, which is the missing-interface leg.

## Verification (after the fix, exact configuration)

All on whss5, release profile, locked dependencies:

- `cargo test --release --locked --test mem_iq --test iq
  --test read_operand --test fu_pool --test iew` — mem_iq 14,
  iq 3, read_operand 10, fu_pool 4, iew 1 passed, 0 failed.
  The pre-existing read_operand failure is closed by the
  disposition above (10/10, was 4/5).
- LSQv2 suites: `lsqv2_uvm` 26, `lsqv2_integration` 12,
  `lsqv2_pipelines` 3, `lsqv2_queues` 3, `lsqv2_store_vec` 6,
  `lsqv2_foundations` 14, `lsqv2_ledgers` 5,
  `lsqv2_paired_neighbour` 3 — all passed, 0 failed, counts
  unchanged from DEV-S5a.
- Gates: `tools/run_gates.sh` (record gate with INDEX
  regeneration, generated lint, STE100 over the migrated set).
  The gates do not check lane behavior or coverage.
  `git diff --check` clean.
- No cosim ELF run: S5b changes scalar issue throughput in the
  composed core, so the plan vec_lsu ELF is owed with S5d
  (where pacing behavior changes again) or on owner word for a
  long run; targeted suites plus the composed IEW test are the
  S5b evidence, and end-to-end multi-issue ordering under
  cosim is not proven here.

## Coverage

MemIQ seam (`tests/mem_iq.rs`): clause coverpoint
`mem_iq_dev_s5b_clause` 4/4 bins, lane coverpoint
`mem_iq_dev_s5b_lane` 8/8 bins, no waivers (closure asserted in
`test_dev_s5b_mem_iq_coverage_closure`): three scalar load
port lanes, two scalar STA port lanes, blocked port lane
reduces class width, scalar+vector+STD same cycle. Illegal
bins `one_issue_per_class` (the red-run signature) and
`blocked_lane_head_of_line`; neither hit after the fix. The
DEV-S5a clause/lane coverpoints still close with port-lane
expectations.

ReadOperandMem seam (`tests/read_operand.rs`): clause
coverpoint `read_operand_mem_dev_s5b_clause` 6/6 bins, lane
coverpoint `read_operand_mem_dev_s5b_lane` 6/6 bins
(load 0/1, STA, vector load/store, STD), no waivers (closure
asserted in `test_dev_s5b_read_operand_coverage_closure`):
scalar+vector RO same cycle, two scalar loads same cycle,
vector pack 10-lane mask, bypass per lane, squash per lane,
direct-complete accounting per lane. Illegal bins
`single_lane_serialization`, `squash_all_lanes`,
`bypass_shared_value`, `vec_pack_8_lanes` (the pre-existing
failure signature); none hit after the fix.

FUPool seam (`tests/fu_pool.rs`): all seven FU-bound lane
slots accept and fire same cycle (3 scalar load, 2 STA,
vector load, vector store handoffs counted separately).

Scope honesty: same-cycle multi-lane issue is verified at the
MemIQ and ReadOperandMem seams and composed through IEW
existing end-to-end test; LSQ launch remains adapter-budgeted
and vector launch adapter-paced until S5d, so directed checks
prove issue/operand-read/FUPool throughput, not LSQ drain
throughput.

## Judgment calls (strikeable)

- One scalar STD data lane, per plan text ("STD data lane as
  today"), not two: `STORE_DATA_PORTS=2` is the LSQ drain
  width and the S5a record predicted 2 STD lanes, but a second
  STD lane makes 9 lanes and overflows the WriteBack
  issued/direct-complete batch cap of 8; the second STD waits
  a cycle (directed in the two-STA scenario). Revisit with S5c
  skid sizing if STD throughput binds.
- Lane-order fill priority (load, STA, vector, STD) when an
  issue-width cap below `MEM_LANES` binds; production width is
  `MEM_LANES`, so the priority is unobservable there.
- Blocked port lane reduces class width rather than pinning
  the oldest entry to the blocked lane: oldest entries take
  the next ready port lanes of their class.
- CSR/trigger/fflags reads shared as broadcast state reads;
  only RF read and bypass comparators are per lane, per H2
  pricing text.
- FUPool mem AGU count follows the lane census (7) instead of
  arbitrating vector lanes onto scalar AGU slots, which would
  reintroduce a shared-pipeline stall H2 rejected.

## Plan versus actual

Plan S5b items landed: scalar RO lanes matching load/STA
ports plus STD data lane, vector RO lanes matching vector
load/store entry with existing pack, RF read ports and bypass
per lane, squash and completion accounting per lane, MemIQ
scalar classes expanded to port lanes, IEW/FUPool wiring per
lane. Queue row DEV-S5 updated to record S5a/S5b landed with
S5c/d remaining, not removed; records INDEX regenerated by
the gate script.
