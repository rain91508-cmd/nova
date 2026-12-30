---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S5
blocks: [MemIQCL, ReadOperandMemCL, FUPoolCL, LsqV2CoreBridgeCL, LsqV2ParentCL, LoadUnitCL, StoreUnitCL, IEWCL]
supersedes: []
---

# DEV-S5c landing — lane backpressure and skid

Ruling source: human-ruled H2 (full pipeline matching:
per-lane valid/ready with skid, LSQ pending latch as lane
skid, squash kills held lane valids, no credit counter) and
H4 (LSQ FO4 tier high, 8-10 FO4, registered lane ready), per
`adjudication_2026-12-30-lsqv2-deviation-grill.md`. Plan:
`docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`
DEV-S5 sub-slice S5c only. Landed in working tree only, on top
of the uncommitted DEV-S1 to DEV-S5b stack at `304245e`; not
committed, not pushed (owner word owed, exact file list in the
session report). The untracked `=` file was left untouched.
DEV-S5 stays open in `docs/queue.md`: S5d (`vec_busy`/cooldown
deletion plus the H2 lane-contract and H3 `alloc_slot` spec
folds) remains. No spec text changes in S5c: the lane contract
fold states the completed S5c/d form and lands with S5d.

## Defect (audit DEV-08, backpressure leg)

With per-lane select (S5a) and operand read (S5b) in place,
every stage downstream of MemIQ still accepted unconditionally:
operand-read lane slots fired into a shared FUPool caller,
FUPool complete slots fired into the adapter regardless of
batch room, adapter launch marking counted a launch sent even
when the Parent callee was not ready, and the Parent/LoadUnit/
StoreUnit vector exec latches overwrote a held valid or an
active vector plan. The only thing preventing plan overwrite
was the adapter `vec_busy` pacing plus launch cooldown (the
+2-cycle tax), which is the DEV-08 deviation. A
zero-participation vector op presented behind an active plan
overwrote the plan (load) or completed vacuously out of order
(store).

## Changes (valid/ready per lane, RO to LSQ entry)

- Operand read (`src/cl/read_operand.rs:767`): per-lane
  `fu_operand[lane]` callers. Hold decided before any
  side-effect accounting (`:813`): direct-complete lanes
  always fire, STD waits the STD queue ready, other lanes wait
  their FUPool mem lane ready; a held valid keeps its slot
  with no issued/completion accounting and retries next
  cycle. Squash kills a held valid whose lane is still blocked
  (issued + completion accounting, except dealloc-at-issue
  STA/STD) and releases the lane. Lane-ready presentation
  (`:987`): ready = lane slot empty or clearing, AND the LSQ
  adapter skid-occupancy query; presented to MemIQ's
  registered `set_lane_ready` flop every cycle (H4 form, no
  combinational ready chain into age select). Downstream skids
  propagate holds back to this slot, so slot plus adapter
  unsent-pending occupancy is the per-lane skid occupancy.
- FUPool (`src/cl/fu_pool.rs:1642`): one skid slot per mem AGU
  lane behind the complete slot. Per-lane intake
  `fu_operand_lane(lane, req)` (`:1890`), ready while the lane
  skid is empty and no lane operand was presented this cycle.
  A mem complete slot routed to the LSQ fires only when the
  adapter lane callee is ready (`:1988`); otherwise the valid
  holds in the complete slot, the skid parks the next lane
  operand (`:2413`), and other lanes fire past it. Squash
  marks complete and skid valids (`:2298`); squashed STA is
  killed with no LSQ handoff instead of being sent to the
  adapter to ignore. AMO checks both load and store callees
  before firing either.
- Adapter (`src/cl/lsq_v2/core_adapter.rs:901`): exec callees
  ready by pending batch room (load/store/store-data 8,
  vector load/store 4). Launch sent-marking only on accepted
  `try_call` for STD/STA/scalar load/vector load; vector store
  checks both store-data and vector-store callees ready
  before firing either, so a held lane retries atomically
  without a duplicate store-data launch. `lane_skid_ready`
  query (`:936`): vector lanes not ready while an unsent exec
  pending latch is held; scalar lanes are gated by
  operand-read slot occupancy and downstream batch ready, not
  by unsent count (that would bubble the common case). A
  vector load exec arriving after its entry was squashed now
  queues kill-rc like the scalar load path instead of a
  silent drop leaking the IQ entry.
- Parent (`src/cl/lsq_v2/parent.rs:932`): per-lane vector
  skids `state_vec_ld_skid` / `state_vec_st_skid`; scalar
  callees ready by pending batch room, vector callees ready
  while pending and skid are empty (`:1612`). Forwarding
  takes the skid valid first, else the same-cycle arrival
  (intake latency preserved), and fires context/free
  accounting exactly once on accepted forward only; an
  unforwarded arrival moves into the skid. Squash kills skid
  valids and same-cycle arrivals under the lane boundary
  predicates.
- LSQ entry (`src/cl/lsq_v2/load_unit.rs:905`,
  `src/cl/lsq_v2/store_unit.rs:502`): `vec_skid` pending latch
  per vector lane; exec callee ready while pending and skid
  are empty. An arrival behind an active plan parks in the
  skid (zero-participation included) and is consumed only
  when the plan drains or is killed (`load_unit.rs:2554`,
  `store_unit.rs:1341`), zero-participation consuming
  vacuously at that point, never overwriting the active plan.
  Redirect/squash kills the skid valid with the plan.
- IEW wiring (`src/cl/iew.rs:797`): per-lane `fu_operand[lane]`
  to FUPool `fu_operand_lane(lane)` (STD lane bound, never
  fires), `set_lane_ready` to MemIQ, `lsq_lane_ready` to the
  adapter query; IEWAdapter STD queue callee ready by queue
  room so the STD lane hold has a real ready signal.

No credit counter anywhere; every stage is valid/ready with a
one-deep skid (two-deep counting the complete/pending slot it
backs), so back-to-back lane throughput is preserved and
scalar lanes proceed past a blocked vector lane end to end.

## Staging boundary for DEV-S5d

- Adapter `vec_busy` pacing and launch cooldown are kept, per
  slice boundary. After S5c they are logically dead: the skid
  chain makes plan overwrite impossible without pacing, and
  the cooldown is the only remaining +2 tax, now purely a
  launch-rate limit upstream of the LSQ entry. Flagged dead;
  deletion plus the store replay / FENCE / STD+STA collision
  checks and spec folds are S5d.
- The adapter-level launch interval therefore remains taxed
  in S5c; the no-tax interval evidence below is at the LSQ
  entry seam (skid consumption on plan drain), and the
  end-to-end interval leg is masked by pacing until S5d.
  Stated honestly rather than measured around.
- No common-case merge-point deferral: all-ready lane timing
  is unchanged per uop (same-cycle arrival forwarding at the
  Parent, direct plan load at LSQ entry when idle). One
  bubble after a backpressure episode unblocks is the H4
  registered-ready form, not a silent deferral.

HW price (H4 high tier, 8-10 FO4): one skid latch per lane at
FUPool (7 mem lanes, complete-bundle width), Parent (2 vector
exec latches), and LSQ entry (2 vector exec latches); the
adapter pending latch already existed. Ready is a local
occupancy flop per stage; the only wide logic is the adapter
unsent-pending OR over LQ/SQ entries for the two vector lanes
(one OR tree per lane, presented into the registered MemIQ
flop, off the select critical path). No new field, CAM, or
credit counter. Bandwidth coherence: return/accept bandwidth
now matches request bandwidth per lane end to end; only the
S5d pacing deletion remains.

## Red evidence (before the fix)

UVM scenarios written first (`tests/lsqv2_uvm.rs` DEV-S5c),
run on the pre-S5c tree: all 7 failed.

- 2-cflow vector load back-to-back: `plan_overwrite`, cflows
  seen `[(0,10,4096),(1,10,4160),(2,11,8256)]` — second
  plan's first line lost.
- 2-cflow vector store: `plan_overwrite`, seen
  `[(0,0,4096),(2,1,8192),(3,1,8256)]` — first plan's second
  line lost.
- 1-cflow vector load: second plan's cflow missing entirely.
- Zero-participation behind active plan: third load never ran.
- Squash of held lane: successor never ran.
- Scalar past blocked vector: scalar DTLB request not ahead of
  the held vector plan's first cflow.
- Coverage closure failed as a consequence.

Operand-read and FUPool seam scenarios were inexpressible
pre-fix (no per-lane ready input, no lane-ready presentation);
that missing-interface leg is stated in both test files, with
the UVM run as the behavioral red.

## Verification (after the fix, exact configuration)

All on whss5, release profile, locked dependencies:

- `cargo test --release --locked --test lsqv2_uvm --test
  mem_iq --test iq --test iew` — lsqv2_uvm 33 (26 + 7 S5c),
  mem_iq 14, iq 3, iew 1 passed, 0 failed.
- `--test fu_pool --test read_operand` — fu_pool 5 (4 + 1
  S5c), read_operand 14 (10 + 4 S5c) passed, 0 failed.
- LSQv2 suites: `lsqv2_integration` 12, `lsqv2_pipelines` 3,
  `lsqv2_queues` 3, `lsqv2_store_vec` 6,
  `lsqv2_foundations` 14, `lsqv2_ledgers` 5,
  `lsqv2_paired_neighbour` 3 — all passed, 0 failed, counts
  unchanged from DEV-S5b.
- Gates: `tools/run_gates.sh` (record gate with INDEX
  regeneration, generated lint, STE100 over the migrated set).
  The gates do not check lane behavior or coverage.
  `git diff --check` clean.
- No cosim ELF run: owed with S5d where pacing behavior
  changes, or on owner word for a long run; targeted suites
  plus the composed IEW test are the S5c evidence, and
  end-to-end lane backpressure under cosim is not proven here.

## Coverage

LSQ-entry seam (`tests/lsqv2_uvm.rs`): clause coverpoint
`lsqv2_dev_s5c_lane_clause` 6/6 bins, no waivers (closure in
`lsqv2_uvm_dev_s5c_coverage_closure`): 2-cflow vector load
skid consumed on drain (interval equals cflow count under a
ready downstream s0; cflow issue spacing itself is
DTLB-responder-bound in this environment and is not the
pacing measure), 1-cflow interval 1 with no +2 tax,
zero-participation behind active plan, squash kills held
skid, scalar past blocked vector, 2-cflow vector store skid
consumed on drain. Illegal bins `plan_overwrite`,
`interval_plus2_tax`, `zero_part_overwrites_active`,
`held_valid_survives_squash`, `scalar_head_of_line_blocked`;
the first, third, and fourth signatures were hit in the red
run, none after the fix.

Operand-read seam (`tests/read_operand.rs`): clause coverpoint
`read_operand_mem_dev_s5c_clause` 4/4 bins (closure in
`test_dev_s5c_read_operand_coverage_closure`): held vector
lane with scalar firing same cycle, squash releases held
lane, lane-ready from skid occupancy, lane-ready LSQ
occupancy gate. Illegal bins `held_valid_overwritten`,
`scalar_head_of_line_blocked`, `held_valid_survives_squash`,
`lane_ready_ignores_occupancy`; none hit after the fix.

FUPool seam (`tests/fu_pool.rs`): downstream not-ready holds
the vector complete slot, skid accepts back-to-back and then
reports lane not-ready, scalar lanes fire past the blocked
vector lane, release fires held plus skid in order, squash
kills the held valid and releases the lane.

MemIQ seam: S5a/S5b blocked-lane scenarios already cover
select-side scalar-past-blocked-vector against the registered
ready flop; S5c adds the production driver, verified at the
operand-read seam above and composed through the IEW test.
No new mem_iq scenario was needed.

Scope honesty: interval evidence is skid-consumption timing
at the LSQ entry, not adapter launch spacing (paced until
S5d) and not cflow issue spacing (downstream DTLB hold in
this environment). Directed checks prove no overwrite, no
consumption bubble, and per-lane independence; composed
throughput under cosim remains S5d evidence.

## Judgment calls (strikeable)

- Lane-ready driver lives in operand read, not the IEW
  adapter: the adapter is added before operand read in the
  IEW build, so adapter-computed ready from operand-read
  occupancy would present a stale false and halve per-lane
  throughput. Operand read presents after its lane loop in
  the same once pass.
- Scalar lanes are not gated by adapter unsent-pending count
  in `lane_skid_ready`: scalar backpressure propagates via
  operand-read/FUPool holds and Parent batch ready; gating on
  unsent count would bubble the common case. Vector lanes are
  gated because their adapter latch is the lane skid.
- FUPool lane is two-deep (complete plus skid): a one-deep
  accept gate would halve lane throughput whenever downstream
  stalls one cycle.
- Squashed STA at FUPool is killed locally instead of sent to
  the adapter: the adapter ignored squashed STA except the SC
  completion, and SC is not STA, so behavior is preserved.
- Interval measured at skid consumption (held plan active in
  the drain commit), equivalent to cflow-count plan-start
  spacing under a ready downstream; the environment's DTLB
  responder latency bounds cflow issue spacing independently
  of pacing.
- Successor in the squash UVM scenario is dispatched after
  the squash: a pre-squash dispatch's pending-table record is
  squashed with the held lane, so its exec could never fill
  `mb_index`; post-recovery dispatch is the real-core form.

## Plan versus actual

Plan S5c items landed: valid/ready per lane RO to FUPool to
adapter to LSQ entry, MemIQ registered `set_lane_ready`
driven from per-lane skid occupancy, LSQ pending latch as
lane skid consumed only on plan drain/kill, squash kills held
valids at all stages, no credit counter, scalar lanes past a
blocked vector lane end to end. `vec_busy`/cooldown flagged
dead, deletion kept for S5d. Queue row DEV-S5 updated to
record S5a/S5b/S5c landed with S5d remaining, not removed;
records INDEX regenerated by the gate script.
