---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S6
blocks: [LsqV2ParentCL, LsqV2CoreBridgeCL, MergeBufferCL, PhysicalStoreQueueCL, DispatchCL]
supersedes: []
---

# DEV-S6 landing — sampled shadows (C-M1)

Ruling source: semi-auto-ruled, spec stands (contradiction
class), per `adjudication_2026-12-30-lsqv2-deviation-grill.md`
C-M1. Plan: `docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`
DEV-S6. Audit: C-M1, sampled shadows. Spec: Parent §0,
§1.2a row 12, §2, §3.1 #2/#3. No spec edit. Landed in
working tree only, on top of the uncommitted DEV-S1 to
DEV-S5d stack at `304245e`; not committed, not pushed
(owner word owed). This slice closes DEV-S6 and the
DEV-S1 to DEV-S6 series; the queue section is removed
with this record.

## Census (first-hand, pre-fix tree)

The word `cooldown` was already zero in `src/`/`tests/`
after DEV-S5d, but the resync mechanism remained under
other names. Sampled-shadow sites found:

- Parent `state_mb_free_shadow`: `insert_load` accept
  gate on a stale MergeBuffer free count; the adapter
  silently dropped a non-accepted insert. False reject
  in the cycle a slot frees (C-M1 headline defect).
- Parent `state_free_credits_shadow`: drove the
  `parked_in_nsq` insert response while admission read
  combinational PSQ `free_credits`; response and
  admission disagreed.
- Parent `state_fs_free_shadow` (added DEV-S4):
  sibling-0 fault-record admission gate, same sampled
  class.
- Parent `state_outstanding_shadow`: read by the floor
  reserve test, never written anywhere; always 0, so the
  floor reserve was always `MAX_FLOW_NUM` per other
  thread. PSQ owns `outstanding_credits[tid]` and its
  read callee; Parent had no caller to it.
- Parent `state_free_lq`/`state_free_sq`: latched
  snapshots are spec form for the backward bus (§2,
  early indication only), but they were also used as
  authoritative insert gates, contra §3.1 #3.
- Parent routing pass admitted NSQ promotion before
  dispatch inserts, contra §3.1 #2 (dispatch admissions
  first, promotion second, one running `avail`).
- Parent admission checked the parked NSQ head on
  committed state only; an earlier same-cycle store
  that parks did not block a younger same-tid store
  from admitting ahead of it.
- Adapter `v2_mb_free`/`v2_psq_free` with
  `v2_mb_resync_cd`/`v2_psq_resync_cd`: dispatch free
  counts with anticipatory decrement and a 2-cycle
  resync bubble; boot values also wrong against parity
  geometry (16 vs 80 credits, 8 vs 16 MergeBuffer
  slots). `v2_lq_free`/`v2_sq_free` sampled the same
  way and gated insert `rdy`.
- Enqueue-pointer and fault-record identity latches
  carried `shadow` names but are authoritative state,
  not sampled counts; renamed, not deleted.

## Form constraint found at elaboration

A first form made the Parent insert callees and the
adapter free-count callees read child counts
combinationally through caller ports. Elaboration
rejected it: Ratchet §2, `#[callee]` bodies make no
interface calls. That phase rule is why the shadows
existed. The landed form therefore puts every
combinational read in a `#[once]` body: Parent routing
pass admission, and Dispatch reading the leaf callees
directly. Insert callees gate only on Parent-owned
exact state (recovery, pending-batch room, exact
fault-record count).

## Fix

Parent (`src/cl/lsq_v2/parent.rs`):

- `state_mb_free_shadow`, `state_free_credits_shadow`,
  `state_fs_free_shadow`, `state_outstanding_shadow`
  deleted, with construct/boot init and the sampling
  commit (`FreeShadows` narrowed to `BcFreeSnapshot`,
  VLQ/VSQ backward-bus snapshot only, `parent.rs:422`,
  sampled `parent.rs:4306`, committed `parent.rs:5148`).
- `insert_load` (`parent.rs:1512`): no MergeBuffer/VLQ
  gate. Dispatch reads `mb_free_count`
  combinationally; routing-pass `alloc_slot` is
  authoritative and an over-capacity insert past the
  dispatch broadcast is the §3.1 #3 hard raise already
  present. Sibling 0 still NACKs on a full fault-record
  table (MergeBuffer §1.1), gated on
  `state_fs_free_count` (`parent.rs:813`), an exact
  Parent-owned count: both edges are Parent-initiated
  (sibling-0 alloc decrement at insert commit
  `parent.rs:5075`, W46 delivery increment
  `parent.rs:4603`), so it is exact at every insert
  cycle, unlike a sampled child count.
- `insert_store` (`parent.rs:1560`): no VSQ/credit
  gate and no parked response. `parked_in_nsq` deleted
  from `ParentInsertStoreResp`: no spec text names the
  field, its only consumer (the adapter) ignored it,
  and a synchronous response cannot be exact under the
  callee phase rule. Admission in the routing pass is
  the sole truth; the NSQ holder state is its record.
  Judgment, strikeable (see below).
- Routing pass (`parent.rs:4124`): one running `avail`
  seeded from combinational `c_psq_free_credits`;
  dispatch insert admission first, NSQ promotion
  second (§3.1 #2); same-cycle parked-head blocking
  (`parked_tid`, `parent.rs:4140`); floor reserve reads
  live PSQ outstanding credits through a new Parent
  caller bound to `outstanding_credits_read`.
- `mb_free_read` callee and Parent `c_mb_free` /
  `c_mb_fs_free_count` callers deleted (Dispatch is now
  the sole `mb_free_count` caller; no dual-caller
  violation). `lq_free_read`/`sq_free_read` return the
  latched §2 backward-bus snapshot, early indication
  only; admission never reads them.
- Authoritative latches renamed:
  `state_vlq/vsq_enq_ptr`, `state_fs_idx_latch`,
  `state_fs_base_rob_latch`.

Adapter (`src/cl/lsq_v2/core_adapter.rs`):

- `v2_mb_free`, `v2_psq_free`, `v2_lq_free`,
  `v2_sq_free`, both resync counters, step-13 sampling,
  anticipatory decrement, and the four free-count ports
  and callees deleted (`core_adapter.rs:802` names the
  form). Insert `rdy` gates keep bridge-local occupancy
  only. Enqueue mirrors renamed `v2_lq/sq_enq_ptr`.

Dispatch wiring (`src/cl/iew.rs:708`): `lsq_mb_free`
binds MergeBuffer `mb_free_count` and `lsq_psq_free`
binds PSQ `free_credits_read_ext` directly; both are
read combinationally in the dispatch cycle. The
Dispatch gate form itself is unchanged (see judgments).

MergeBuffer comment updated: pending claims are
subtracted by the Parent admission conjunction, not by
a shadow.

## Red first

`tests/lsqv2_uvm.rs` extended before the fix: coverpoint
`lsqv2_dev_s6_clause`, bins
`parent_3_1_mb_free_same_cycle_admit`,
`parent_3_1_credits_response_eq_admission`,
`adapter_no_silent_drop_mb_free_same_cycle`,
`dispatch_mb_free_combinational`,
`dispatch_psq_free_combinational`; illegal bins
`mb_false_reject`, `response_admission_disagree`,
`adapter_silent_drop`, `dispatch_free_count_stale`.
Scenarios run at the Parent seam (plain Sim) where the
UVM sequencer latency masked the one-cycle lag, and at
the adapter/dispatch seam through the bridge.

Clean red, pre-fix (`cargo test --release --locked
--test lsqv2_uvm dev_s6`): 6 tests, 0 passed, 6 failed.
MergeBuffer insert accepted only with pre-tick
`mb_free=1` (false reject in the freeing tick); store B
response `parked=false` with `free_credits=0`; dispatch
reads 15 vs live 16 and 78 vs live 80 after a take;
adapter allocation only with pre-tick `mb_free=1`
(false reject plus silent drop in the freeing tick).

Also fixed en route: a duplicate `#[test]` stacked on
the DEV-S5d vector-load interval test and the missing
`#[test]` on `lsqv2_uvm_dev_s5d_coverage_closure`;
attribute moved to the closure. Judgment, named.

## Verification

Exact configuration: whss5, `/Local/chenpeng/nova`,
working tree at `304245e` plus the uncommitted
DEV-S1 to DEV-S6 stack, `cargo test --release --locked`
per suite. No commit, no push, no long runs, no cosim.

- `lsqv2_uvm dev_s6`: 6 passed, 0 failed.
- `lsqv2_uvm` full: 47 passed. `lsqv2_integration`:
  12 passed. `lsqv2_ledgers`: 5 passed.
  `lsqv2_pipelines`: 3. `lsqv2_queues`: 3.
  `lsqv2_store_vec`: 6. `lsqv2_foundations`: 14.
  `lsqv2_paired_neighbour`: 3.
- Affected composed suites: `dispatch` 3, `iew` 1,
  `commit` 4, `mem_iq` 15, `iq` 3, all passed.
- Grep: `shadow`/`resync` in `src/cl/lsq_v2/` hits are
  comments naming the deleted form only; no shadow
  state, gate, or counter remains. Whole-tree `shadow`
  hits outside LSQv2 are justified and out of scope:
  SRE shadow (ADR-0034), Dispatch intra-batch shadow
  (ADR-0033), cosim shadows, itlb comment, and the
  DEV-S2 `pc_shadow_inherit` illegal-bin name.
  `cooldown` remains zero in `src/`/`tests/`.
- Gates: `tools/run_gates.sh` (record INDEX regen,
  generated lint, STE100 over the migrated set; it does
  not check LSQ behavior or coverage) and
  `git diff --check`: see series closure below.
- One pre-existing lib warning remains
  (`pl2_chi.rs` dead field); no new warnings.

## Judgments, strikeable

- `parked_in_nsq` response deleted rather than made
  exact: exactness at the callee seam is phase-illegal,
  carriage of `avail` in the request would move the
  §0 admission test out of the Parent, and no consumer
  read the field. "Response equals admission" holds by
  absence plus authoritative admission; the credits
  scenario asserts the NSQ holder outcome.
- Dispatch store gate form retained: Dispatch still
  stalls a batch when combinational credits are short
  instead of dispatching into NSQ park. The counts are
  now exact, so the stall fires only on true shortage;
  changing stall to park is a larger behavior change,
  not in C-M1 scope.
- `state_fs_free_count` is a Parent counter, kept
  because the MergeBuffer §1.1 full-table NACK needs an
  insert-cycle answer and both edges are
  Parent-initiated, making it exact rather than sampled.
  It is not a credit flop: credits have no Parent
  counter (§0).
- Backward-bus snapshot `state_free_lq`/`state_free_sq`
  retained and sampled (§2 form) although its composed
  consumer (`bc_contribution` LSQ side) is still absent;
  that absence is pre-existing, not created here.
- Adapter insert retry on Parent reject not added:
  recovery/squash rejects are intended drops, and
  true-full is prevented by the combinational dispatch
  gates plus bridge-local `rdy`. A Parent reject for
  any other reason is still silently dropped by the
  adapter; named as residual.

## Series closure (DEV-S1 to DEV-S6)

- Queue: DEV-S6 row and the whole "LSQv2 deviation
  slices" section removed from `docs/queue.md` (queue
  holds open work only; the section header still read
  "nothing implemented"). DEV rows in the queue: zero.
- Ledger `deviations_2026-12-27-lsqv2-vector-lsu-cutover.md`:
  DEV-02, DEV-07, DEV-08 dispositions updated from
  "code owed" to closed with their landing records
  (DEV-S2/S3, DEV-S4, DEV-S5). DEV-01/03/04/05/06 were
  already closed/retired. C-M1 was unledgered; no DEV
  ID invented — a C-M1 section closed by this record
  was added to the ledger.
- `docs/records/INDEX.md` regenerated by the record
  gate.
- Plan versus actual: plan named `parent.rs`,
  `core_adapter.rs`, dispatch consumer check, tests, no
  spec edit — actual also touched `src/cl/iew.rs`
  (dispatch leaf binds, required by the callee phase
  rule), `tests/lsqv2_integration.rs` (parked-field
  asserts), and the MergeBuffer comment. Red tests and
  verify suites as planned, plus composed suites for
  the IEW rebind.

## Residuals (whole series, carried)

- Breaker `gen_stalled`: Parent status tick hard-sets
  `gen_stalled` false; composed LRQ breaker detection
  never fires. Verified at the LRQ seam only (DEV-S3).
  Pre-existing, not fixed.
- Replay-in-flight duplicate STA: replay while STA is
  merely in flight in StoreUnit can duplicate STA;
  `sta_done` cannot separate it from a replay-freed
  victim and StoreUnit has no dedup (DEV-S5d). Adapter
  latch retained as skid/replay/FENCE carrier.
- Non-spec producer: MemIQ `schedule_non_spec` release
  fixed (DEV-S5d), but no production producer sets
  `is_non_speculative`, no caller binds it, and fence
  routes to the INT cluster.
- Cosim owed: `vec_lsu` ELF never built or run in
  DEV-S1 to DEV-S6; end-to-end behavior under cosim is
  unproven. Exceeds the short-run scope of every slice.
- DEV-S6 residuals: dispatch stall-versus-park form,
  adapter silent drop on non-shadow Parent reject,
  backward-bus snapshot consumer absence (above).
- Owner word owed for commit/push of the entire
  DEV-S1 to DEV-S6 stack. The untracked file named `=`
  was not touched.
