---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S5
blocks: [MemIQCL, ReadOperandMemCL]
supersedes: []
---

# DEV-S5a landing — MemIQ per-lane select

Ruling source: human-ruled H2 (full pipeline matching) and H4
(LSQ FO4 tier high, 8-10 FO4, registered lane ready), per
`adjudication_2026-12-30-lsqv2-deviation-grill.md`. Plan:
`docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`
DEV-S5 sub-slice S5a only. Landed in working tree only, on top
of the uncommitted DEV-S1 to DEV-S4 stack at `304245e`; not
committed, not pushed (owner word owed, exact file list in the
session report). The untracked `=` file was left untouched.
DEV-S5 stays open in `docs/queue.md`: S5b (operand-read
separation), S5c (lane backpressure/skid), and S5d
(`vec_busy`/cooldown deletion plus the H2 lane-contract and H3
`alloc_slot` spec folds) remain. No spec text changes in S5a:
the lane contract fold states the completed S5b/c form and
lands with it, not the staged form below.

## Defect (audit DEV-08, MemIQ leg)

MemIQ select picked the single globally oldest ready entry and
issued it with `fu_idx: 0` unconditionally. A not-ready
downstream (`iq_issue.rdy()` false) broke the whole select
loop, and no per-pipeline-class notion existed: a blocked
vector class could not be excluded while scalar classes
proceeded, and no lane identity reached operand read.

## Changes

- `src/cl/mem_iq.rs`: pipeline class lanes
  `MEM_LANE_SCALAR_LOAD=0`, `MEM_LANE_SCALAR_STA=1`,
  `MEM_LANE_VECTOR_LOAD=2`, `MEM_LANE_VECTOR_STORE=3`,
  `MEM_LANE_SCALAR_STD=4`, `MEM_LANES=5` (lines 24-40);
  `pure::mem_lane(category, uop_type)` decode (line 148, vector
  category wins over uop type, scalar AMO/SC/LDA/None ride the
  scalar load lane). Registered lane ready: `state_lane_ready`
  flop, reset all-ready (line 300), presented through the new
  `set_lane_ready([bool; MEM_LANES])` callee (line 544) into a
  non-bypass pending (line 328) registered at commit
  (line 974). Level semantics: a presentation in cycle T gates
  select from cycle T+1 and holds until the next presentation.
  Select (line 646) computes eligibility and lane decode once
  from committed state, offers the oldest ready entry per lane
  whose registered ready is true, and arbitrates candidates
  oldest-first onto the single `iq_issue` caller; `fu_idx`
  carries the lane index (line 764). A blocked lane offers
  nothing: its candidate stays unissued, retries next cycle,
  and other lanes proceed the same cycle. One issue per lane
  per cycle (`lane_claimed`).
- `tests/mem_iq.rs`: harness generalized to an issue-width
  parameter with a `set_lane_ready` agent; UVM-style directed
  scenarios and clause-traced coverage (below). The LSQv2 UVM
  environment sits at the Parent seam and cannot reach MemIQ
  select, so the scenarios live at the MemIQ seam following the
  `tests/lsqv2_uvm.rs` precedent.

## Staging boundary for DEV-S5b/c (interface form)

Downstream is still the single `ReadOperandMemCL` (one pending
slot, 1 uop/cycle) and the 5-AGU mem FUPool. S5a therefore
stages the interface without changing existing throughput or
behavior when every lane is ready:

- Lane ready input form for S5b/c to consume:
  `set_lane_ready([bool; MEM_LANES])`, registered inside MemIQ.
  No production driver exists yet; the reset all-ready value
  preserves current behavior. S5c drives it every cycle from
  lane skid occupancy (or replaces it with per-lane caller
  ready, keeping the registered boundary at MemIQ).
- `fu_idx` is the lane index, and lane indices stay inside the
  current `NUM_FUS_MEM=5` AGU space, so ReadOperandMem and
  FUPool accept every lane unchanged. S5b expands the scalar
  classes to port lanes (3 load / 2 STA / 2 STD) when operand
  read separates, which widens this encoding; the class-lane
  values here are the S5a staging form, not the final port
  census.
- Candidates arbitrate oldest-first onto the single
  `iq_issue` caller, and `iq_issue.rdy()` still bounds issue
  to the existing 1 uop/cycle in production. The per-lane
  multiplicity (several classes issuing the same cycle) is
  observable today only at the MemIQ seam with a ready sink;
  it becomes production throughput in S5b/c when operand read
  separates and per-lane valid/ready skid callers replace the
  single caller and this arbitration.
- No common-case merge-point deferral is introduced: select
  latency and issue cycle are unchanged for the all-ready
  case. The registered ready adds one cycle between a
  downstream ready change and select seeing it, which is the
  H4-ruled form, not a silent deferral; the blocked-class
  retry is next-cycle by ruling.

HW price (H4 high tier, 8-10 FO4): 5 ready flops plus the
presentation pending register; lane decode is category/uop
compare per entry (about 2 FO4) computed once, and the
registered ready enters the candidate mask as a local flop
output (about 1 FO4). No combinational path from downstream
ready into age-matrix select exists. The age-matrix oldest
logic itself is unchanged in form, now masked per lane; no new
field, datapath, or CAM is bought. Bandwidth coherence: the
blocked class no longer head-of-line blocks other classes at
select; end-to-end return bandwidth is completed by S5b/c.

## Red evidence (before the fix)

- `cargo test --release --locked --test mem_iq
  test_dev_s5a_fu_idx_is_pipeline_class_lane` on the pre-fix
  tree (DEV-S1 to S4 stack plus the new test): FAILED,
  `fu_idx` lanes `[0, 0, 0, 0]` against expected `[0, 1, 2, 3]`
  (scalar load, scalar STA, vector load, vector store).
- The blocked-class scenarios could not be expressed pre-fix:
  no lane-ready input existed (`MEM_LANES` / `set_lane_ready`
  unresolved imports), which is the missing-interface leg of
  the defect.

## Verification (after the fix, exact configuration)

All on whss5, release profile, locked dependencies:

- `cargo test --release --locked --test mem_iq` — 10 passed,
  0 failed (4 pre-existing plus 6 DEV-S5a).
- `cargo test --release --locked --test iew --test iq
  --test fu_pool` — 1, 3, and 3 passed, 0 failed. IEW is the
  composed MemIQ to ReadOperandMem path; fu_pool consumes
  `fu_idx`.
- `cargo test --release --locked --test read_operand` — 4
  passed, 1 failed: `test_mem_ro_std_routing_and_vec_lsu_pack`
  asserts `num_operands` 8, observes 10. Pre-existing on this
  stack and outside S5a: neither `read_operand.rs` nor its test
  is touched by S5a, and the DEV-S3 `types.rs` diff in the
  stack is the `boundary_prev` rename only. Flagged, not fixed
  in this sub-slice.
- LSQv2 suites: `lsqv2_uvm` 26, `lsqv2_integration` 12,
  `lsqv2_pipelines` 3, `lsqv2_queues` 3, `lsqv2_store_vec` 6,
  `lsqv2_foundations` 14, `lsqv2_ledgers` 5,
  `lsqv2_paired_neighbour` 3 — all passed, 0 failed.
- Gates: `tools/run_gates.sh` (record gate with INDEX
  regeneration, generated lint, STE100 over the migrated set).
  The gates do not check MemIQ behavior or coverage.
- No cosim ELF run: S5a changes no production-visible behavior
  in the all-ready configuration, and the vec_lsu ELF setup is
  the long setup recorded at DEV-S1/S4, owed with S5d where
  pacing behavior actually changes.

## Coverage

Clause coverpoint `mem_iq_dev_s5a_clause` 6/6 bins hit, lane
coverpoint `mem_iq_dev_s5a_lane` 5/5 bins hit, no waivers
(caller-owned merge across the directed scenarios, closure
asserted in `test_dev_s5a_coverage_closure`):

- `h2_oldest_ready_per_pipeline_class`: four classes issue the
  same cycle at issue width 5, younger same-class load held to
  the next cycle.
- `h2_blocked_vector_scalar_proceeds_same_cycle`: vector load
  and store lanes blocked, younger scalar load issues.
- `h2_blocked_scalar_load_sta_proceeds_same_cycle`: both
  scalar loads held, STA and STD issue on their own lanes.
- `h2_blocked_class_retry_next_cycle`: blocked classes issue
  the cycle after the registered unblock, oldest first within
  the class.
- `h4_registered_lane_ready_no_comb_chain`: block and unblock
  presentations do not affect the presentation cycle's select.
- `h2_fu_idx_lane_assignment`: `fu_idx` equals the lane index
  for every class including scalar STD.
- Illegal bins `fu_idx_always_zero`, `blocked_class_issued`,
  `head_of_line_block_other_class`, and
  `combinational_ready_chain` name the defect signatures; none
  hit after the fix. The first is the red-run signature above;
  the others were inexpressible pre-fix for lack of the
  lane-ready input.

Scope honesty: same-cycle multi-class issue is verified at the
MemIQ seam with an always-ready sink at issue width 5; in
production the single ReadOperandMem still serializes issue to
1 uop/cycle until S5b/c, so the directed same-cycle checks
prove select, not end-to-end throughput. Squash and non-spec
eligibility semantics are preserved by construction (the same
eligibility predicate, computed once) and covered by the
pre-existing MemIQ and IQ suites, not re-directed here.

## Judgment calls (strikeable)

- Scalar STD gets its own lane (4) rather than riding the STA
  lane: ADR 0027 split STA/STD precisely so data routing is
  independent of address, and the plan's S5b form keeps an STD
  data lane. Blocking STA therefore does not block STD.
- Scalar AMO/SC/LDA/None ride the scalar load lane; no
  separate atomic lane exists in the H2 class census.
- One issue per lane per cycle at select, even at issue width
  5 with a ready sink: H2 offers the oldest ready per class;
  port multiplicity arrives with the S5b port-lane expansion.
  Production behavior is unchanged either way today because
  the single operand-read slot bounds issue to 1 uop/cycle.
- Lane-ready level semantics with hold-until-next-presentation
  and reset all-ready, so the undriven S5a form is behavior
  preserving; S5c may drive it every cycle or fold it into
  per-lane caller ready, keeping the flop at MemIQ.
- No spec fold in S5a: the H2 lane contract and H3
  `alloc_slot` folds land with the completed S5b/c/d form.

## Plan versus actual

Plan S5a items landed: oldest ready per pipeline class,
blocked class unissued with next-cycle retry while other
classes proceed the same cycle, registered lane ready with no
combinational ready chain into age select, real `fu_idx`/lane
assignment. Additions beyond the plan text: the STD data lane
in the lane census and the UVM-style coverage environment at
the MemIQ seam, each named above. Queue row DEV-S5 updated to
record S5a landed with S5b/c/d remaining, not removed; records
INDEX regenerated by the gate script.
