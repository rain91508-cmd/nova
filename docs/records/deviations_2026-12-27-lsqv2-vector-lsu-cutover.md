---
kind: deviation-record
date: 2026-12-27
topic: lsqv2-vector-lsu-cutover
branch: feat/lsqv2-vector-lsu-cutover
parent-plan: docs/plans/2026-12-27-lsqv2-vector-lsu-cutover-plan.md
blocks:
  - LSQv2_MergeBuffer
  - LSQv2_VectorLSQ
  - LSQv2_VirtualLoadQueue
  - LSQv2_PhysicalStoreQueue
  - LSQv2_LSQParentCL
  - LsqV2CoreBridgeCL
---

# Spec Deviation Record — LSQv2 Vector LSU Cutover (Phase 3, Slices S1–S4)

This record documents every intentional deviation between the operative LSQv2 block/sub-block specifications (`docs/spec/block/LSQv2_*.md`) and the `nova` implementation on branch `feat/lsqv2-vector-lsu-cutover`, along with rationale, impact, and follow-up disposition.

---

## DEV-01 — `MergeBufferCL` Agnostic (`vma` / `vta`) Fill Policy

- **Spec reference:** `LSQv2_MergeBuffer_SubBlock_Spec.md` §3.1 #2, §3.4 (tail-agnostic `vta = 1` and mask-agnostic `vma = 1` elements filled with `0xFF`).
- **Implementation (`src/cl/lsq_v2/merge_buffer.rs`):** `pure::build_policy_fill` and `fof` truncation tail fill preserve `old_vd` (undisturbed) for `vta = 1` and `vma = 1` elements.
- **Rationale:** RVV 1.0 permits agnostic elements to remain undisturbed or be overwritten with all-ones. Upstream RISC-V Sail (`sail_riscv_sim` with `rv64d_v128_e64.json`) and Nova's Sail-generated vector ALU both use undisturbed (`old_vd`). Filling `0xFF` causes lockstep `--cosim` register mismatches against Sail on masked/tail-agnostic loads.
- **Disposition:** **CLOSED 2026-12-30 by spec adoption (grill ruling a):** spec adopts undisturbed agnostic fill in both sets; code already conforms.

## DEV-02 — Split-uop Sibling `fs_idx` Matching by `rob_idx || pc`

- **Spec reference:** `LSQv2_VectorLSQ_SubBlock_Spec.md` §3.1 #3, `LSQv2_LSQParentCL_SubBlock_Spec.md` (all split uops of one vector instruction share one `rob_idx`).
- **Implementation (`src/cl/lsq_v2/vector_lsq.rs`, `src/cl/lsq_v2/parent.rs`):** `FsIdxLatch` in `VectorLsqCL` and `state_fs_pc_shadow` in `LsqV2ParentCL` additionally latch `pc` and match `uop_idx > 0` siblings on `rob_idx == req.rob_idx || pc == req.pc`.
- **Rationale:** Nova's `DecodeCL` / `ROB` allocates a distinct sequential `rob_idx` per split uop for `LMUL > 1` vector instructions while keeping `pc` identical across siblings.
- **Disposition:** **CLOSED 2026-12-30.** SUPERSEDED by ADR-0011 (grill ruling a): spec adopts per-uop ROB; range identity `rob_idx == base + uop_idx` landed in DEV-S2/S3. See `landing_2026-12-30-dev-s2-fs-idx.md` and `landing_2026-12-30-dev-s3-include-anchor.md`.

## DEV-03 — Dual-Path Scalar/Vector Coexistence & Conservative Store-to-Load Drain Gate

- **Spec reference:** `LSQv2_LoadUnit_SubBlock_Spec.md` §3.2, `LSQv2_PhysicalStoreQueue_SubBlock_Spec.md` §3.3, `LSQv2_LSQParentCL_SubBlock_Spec.md` (speculative vector load execution with live `PSQ::forward_query` STLF and `RAW` violation replay; unified scalar + vector LSQv2).
- **Implementation (`src/cl/lsq_v2/core_adapter.rs`, `src/cl/lsq_v2/psq.rs`):**
  - Scalar loads/stores continue executing on `LsqV2CoreBridgeCL`'s scalar LQ/SQ while vector loads/stores execute through the 13-component `LsqV2Subsystem`.
  - Added `PhysicalStoreQueueCL::is_uop_globally_drained((tid, vsq_pos)) -> bool`.
  - `LsqV2CoreBridgeCL` latches incoming `execute_vec_load` requests and holds `v2_exec_vec_load` until all older SQ stores (`sq_alloc < sq_snap`) have globally drained (`drain_completed == true`), and holds scalar loads behind older undrained vector stores.
- **Rationale:** Guarantees exact cross-domain (scalar↔vector) and intra-vector store-to-load ordering during incremental cutover before full `PSQ::forward_query` + `RAW` violation replay are wired end-to-end across scalar and vector paths.
- **Impact:** Architecturally exact; conservative latency on store-followed-by-load sequences.
- **Disposition:** **RETIRED (2026-12-30, Phase 4 `LSQ-5` / `LSQ-6` on `feat/lsqv2-scalar-cutover`).** Scalar and vector loads/stores now execute unified through `LsqV2Subsystem` with live `PSQ::forward_query` STLF, `LoadQueueRawCL` violation replay, and `LoadQueueReplayCL` replay across scalar↔scalar, scalar↔vector, and vector↔vector streams; the conservative drain gate in `LsqV2CoreBridgeCL` has been removed (only architectural `FENCE`/barrier and `LR`/`AMO` ordering remains).

## DEV-04 — `LsqV2ParentCL` Cancel-Hole `deliver_lq_free_edge` for Non-LRQ Loads

- **Spec reference:** `LSQv2_VirtualLoadQueue_SubBlock_Spec.md` §3.3, `LSQv2_LoadQueueReplay_SubBlock_Spec.md` §3.5 (`LRQ` delivers `lq_free_edge` for Class 2 cancel-marked holes).
- **Implementation (`src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/vlq.rs`):**
  - On `pending_squash`, `LsqV2ParentCL` emits `c_vlq_fe` (`deliver_lq_free_edge`) for each cancelled `state_pending_lq` entry (`rec.lq_pos >= sq.lq_snap_pos`).
  - `VirtualLoadQueueCL::pending_free_edge` batch capacity enlarged from `16` to `160` (`>= VLQ_SZ`).
  - `VLQ`'s 1-cycle `!fresh_cancel` stop in the mark pass is preserved.
- **Rationale:** Speculative loads cancelled before ever entering `LRQ` have no `LRQ` residency and would otherwise never receive `echo_released = true`, stalling `deq_ptr` permanently and tripping `VLQ::pop_by_retire_pos` on younger retirements.
- **Disposition:** **CLOSED by spec fold 2026-12-30** into Parent + VLQ specs, both sets.

## DEV-05 — Unified `insert_load` `rdy` Gate on `MergeBuffer` Free Count

- **Spec reference:** `LSQv2_LSQParentCL_SubBlock_Spec.md` §1.1 (scalar load admission does not require a `MergeBuffer` slot; only vector loads do).
- **Implementation (`src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/core_adapter.rs`):**
  - `LsqV2ParentCL` exposes `#[callee] mb_free_read(&self) -> usize` (avoiding a Ratchet §3 dual-caller violation on `MergeBufferCL::mb_free_count`).
  - `LsqV2CoreBridgeCL::insert_load` gates `rdy` on `!self.v2_recovering[0] && self.v2_mb_free > self.pending_ins_load.len() && self.lq_count[0] + self.pending_ins_load.len() < self.lq_pt`.
- **Rationale:** `DispatchCL` uses a single `lsq_insert_load` caller whose `rdy` predicate cannot inspect whether the incoming request is vector or scalar. Without gating `rdy`, speculative bursts before `vsetvl` commit overflow the 8-entry `MergeBuffer`.
- **Impact:** May briefly backpressure scalar loads when all 8 `MergeBuffer` slots are full.
- **Disposition:** **RETIRED (2026-12-30, Phase 4 `LSQ-5` on `feat/lsqv2-scalar-cutover`).** `LsqV2CoreBridgeCL::insert_load` no longer gates scalar load admission on `MergeBuffer` free count.

## DEV-06 — `PhysicalStoreQueueCL` FIFO `link_head` / `link_tail` Cflow Chain

- **Spec reference:** `LSQv2_PhysicalStoreQueue_SubBlock_Spec.md` §2 & §3.5 (`uop_meta` lists `link_head` without prescribing LIFO vs. FIFO insertion; Phase 1 prepended at `link_head`).
- **Implementation (`src/cl/lsq_v2/psq.rs`, `src/cl/lsq_v2/load_unit.rs`):** Added `link_tail: u32` to `PsqUopMeta` so `write_addr` appends cflows in FIFO order and drain pops in FIFO order, and updated `coalesce_vec_flows` to iterate forward (`0..fcnt`) under `ordered = true` to match FIFO drain.
- **Rationale:** Required for ordered indexed vector stores (`vsoxei*`) and element-order D-Cache drain matching Sail's ordered store-stream comparator.
- **Disposition:** **CLOSED by spec fold 2026-12-30**: `link_tail` in PSQ §2 census, FIFO append formation/drain, both sets.

## DEV-07 — `LsqV2ParentCL` Auto-W46 `fault_state_free` on `commit_loads`

- **Spec reference:** `LSQv2_LSQParentCL_SubBlock_Spec.md` §1.2b W46 (`CommitCL` explicitly invokes `fault_state_free(tid, fs_idx)` on sibling-0 retirement).
- **Implementation (`src/cl/lsq_v2/parent.rs`):** `PendingLqRecord` latches `fs_idx`, and `LsqV2ParentCL` automatically fires `c_mb_fs_free` for retiring sibling-0 vector loads (`uop_idx == 0`) inside `pending_cmt_loads` (while keeping the explicit `fault_state_free` callee intact).
- **Rationale:** Preserves `CommitCL`'s frozen `LQCommitLoadsReq` interface while ensuring `instr_fault_state` slots are reclaimed on long vector load streams.
- **Disposition:** **CLOSED 2026-12-30 (DEV-S4).** Spec states Parent auto-fire on four arms (last-sibling commit release, squash cancel of sibling 0, fault-retire, interrupt take) and deletes the explicit Commit W46 caller; code landed in DEV-S4. See `landing_2026-12-30-dev-s4-fault-state-free.md`.

## DEV-08 — `LoadUnitCL` / `StoreUnitCL` `vec_busy` Pacing & `LsqV2CoreBridgeCL` Launch Cooldown

- **Spec reference:** `LSQv2_LoadUnit_SubBlock_Spec.md` §3.1a, `LSQv2_StoreUnit_SubBlock_Spec.md` §3.1a, `LSQv2_VectorLSQ_SubBlock_Spec.md` (`VectorLSQ` issue-queue / split-pipeline backpressure prevents a second vector uop from entering s0a while a multi-cflow `vec_plan` is still streaming).
- **Implementation (`src/cl/lsq_v2/load_unit.rs`, `src/cl/lsq_v2/store_unit.rs`, `src/cl/lsq_v2/core_adapter.rs`):**
  - Added combinational `#[callee] pub fn vec_busy(&self) -> bool` on `LoadUnitCL` and `StoreUnitCL`.
  - `LsqV2CoreBridgeCL` latches incoming `execute_vec_load` / `execute_vec_store` requests onto `CoreLqEntry` / `CoreSqEntry` and paces launches into `LsqV2ParentCL` using `!vec_busy()` plus a 2-cycle launch cooldown (`v2_vec_ld_cooldown`, `v2_vec_st_cooldown`) spanning the 2-cycle `core_adapter -> parent -> load/store_unit` transit latency.
- **Rationale:** Because `MemIQ` / `FUPoolCL` currently issue vector memory ops without querying `LoadUnitCL`/`StoreUnitCL` s0a occupancy, back-to-back vector loads/stores would otherwise overwrite an active multi-cflow `vec_plan` (e.g., 2-cflow `vlse32.v`) before its second cflow emits.
- **Disposition:** **CLOSED 2026-12-30 (DEV-S5).** Spec stands (DEV-08 ruling (b)): native backpressure at MemIQ/VectorLSQ issue ready gated on s0a free; `vec_busy` pacing and launch cooldown deleted in DEV-S5a to DEV-S5d, adapter latch retained as skid/replay/FENCE carrier (judgment named in the S5d record). See `landing_2026-12-30-dev-s5d-deletions-spec-folds.md`.

## C-M1 — Sampled Shadows (unledgered audit item)

- **Spec reference:** Parent §0, §1.2a row 12, §2, §3.1 #2/#3 (admission is a combinational read of PSQ-owned `free_credits`; the parent holds no credit flip-flop; no latched parent value, no second counter).
- **Implementation (pre-fix):** Parent `state_mb_free_shadow` accept gate with adapter silent drop, `state_free_credits_shadow` parked response, `state_fs_free_shadow`, never-written `state_outstanding_shadow`, authoritative use of the §2 backward-bus snapshot, and adapter dispatch free-count shadows with 2-cycle resync bubbles.
- **Disposition:** **CLOSED 2026-12-30 (DEV-S6, semi-auto-ruled, spec stands).** Shadows deleted; admission combinational in the Parent routing pass, Dispatch reads leaf counts combinationally. See `landing_2026-12-30-dev-s6-sampled-shadows.md`.
