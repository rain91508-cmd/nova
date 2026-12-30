---
kind: plan
date: 2026-12-30
topic: lsqv2-scalar-cutover
branch: feat/lsqv2-scalar-cutover
status: completed
parent-record: docs/records/landing_2026-12-30-lsqv2-scalar-cutover-s5-s8.md
blocks:
  - LSQv2_LSQParentCL
  - LSQv2_LoadUnit
  - LSQv2_StoreUnit
  - LSQv2_VirtualLoadQueue
  - LSQv2_VirtualStoreQueue
  - LSQv2_PhysicalStoreQueue
  - LSQv2_StoreSetCL
  - DTLBProbeCL
  - LsqV2CoreBridgeCL
  - L1DCacheCL
  - IQCL
  - MemIQCL
---

# Implementation Plan — Closing LSQv2 Architectural & Spec Conformance Gaps (Gaps 1–7)

## Context & Baseline

Phase 4 (`LSQ-1` through `LSQ-8`) has landed scalar and vector execution through `LsqV2Core` on `feat/lsqv2-scalar-cutover`, with `DEV-03` and `DEV-05` retired and `bare_metal` (13/13) and `cachehier` (9/9) Sail `--cosim` sweeps passing. A post-closure architectural audit identified 7 remaining conformance gaps between the operative LSQv2 specifications (`docs/spec/block/LSQv2_*.md`, `DTLBProbeCL_SubBlock_Spec.md`) and the current `src/cl/lsq_v2/` + `core_adapter.rs` wiring.

All changes must preserve Ratchet hardware-friendliness rules: fixed-size arrays/`PendingBatch`, no heap containers in `src/cl/`, no functional `seqnum` ordering comparisons, and single-caller/single-producer discipline.

## Execution Order & Slice Breakdown

### Gap 1 — Wire `PSQ::replay_search` & Round-Robin NSQ Credit Promotion
- **Targets:** `src/cl/lsq_v2/psq.rs`, `src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/core_adapter.rs`, `tests/lsqv2_integration.rs`
- **Changes:**
  1. Ensure `PsqWriteAddrResp::free_list_empty` distinguishes genuine PSQ-full from killed/canceled uops.
  2. Bind `LsqV2ParentCL::c_psq_replay_search` to `PhysicalStoreQueueCL::replay_search_ref()` and add `ext_store_replay: Caller<(usize, u64), ()>`.
  3. Trigger `c_psq_replay_search` on `WD_FORM_PARK` Nack or `write_addr` `free_list_empty`, parking affected `state_nsq` entries (`>= target_pos`) and notifying the waiting/replayed uop.
  4. Add the round-robin NSQ credit-promotion loop (`Parent` §3.6, 1 uop/cycle) ahead of `pending_ins_store` credit reservation and track exact `up_route` reservations via `next_ins_store_resv`.
  5. Clear `v2_sta_sent`/`v2_std_sent`/`v2_exec_sent`/`sta_resp_rcvd` in `LsqV2CoreBridgeCL` on `ext_store_replay`.
- **Verification:** `lsqv2_gap1_nsq_credit_parking_and_repromotion` in `tests/lsqv2_integration.rs` + `lsqv2_store_vec`.

### Gap 2 — Latch `StoreSetV2CL` `_ss_chk` Prediction into `PendingLqRecord` & `LRQ` `C_MA`
- **Targets:** `src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/load_unit.rs`, `tests/lsqv2_integration.rs`
- **Changes:**
  1. Latch `SsCheckResp` (`ssit_hit`, `lfst_valid`, `producer_sq_idx`, `strict`) into `PendingLqRecord::{ss_dep_valid, ss_dep_sq_idx, ss_dep_strict}` at load dispatch.
  2. Stamp those dependency fields onto `ScalarExecLoadReq` during `pending_exec_load` forwarding and enforce `C_MA` ordering/replay against unresolved `ss_dep_sq_idx` in `LoadUnitCL` / `LRQ`.
- **Verification:** Add StoreSet train → `C_MA` hold → `mark_store_addr_ready` wake integration test; re-run `lsqv2_ledgers` (`storeset_train_*`).

### Gap 3 — Surface `ext_async_fault` Instead of Dropping
- **Targets:** `src/cl/lsq_v2/core_adapter.rs`, `src/cl/iew.rs` / `src/cl/commit.rs`, `tests/lsqv2_integration.rs`
- **Changes:**
  1. Replace the silent `pending_v2_afault.drain()` drop in `LsqV2CoreBridgeCL` with a bounded pending async-fault state/latch (`Block` §3.8) surfaced to `CommitCL` / trap reporting (clearing on squash/redirect).
  2. Verify NC store error, NC `LR` `exok=0`, and device-load async fault delivery without losing faults.
- **Verification:** Integration test for `PsqAsyncFaultOut` propagation + `o3_core_bare_metal_tb` / `o3_core_cachehier_tb`.

### Gap 4 — Wire VIPT VA-Probe & Configured `PmaTable`
- **Targets:** `src/cl/lsq_v2/core_adapter.rs`, `src/cl/o3_cpu.rs`, `src/cl/l1dcache.rs`
- **Changes:**
  1. Route `DtlbProbeV2CL::out_va_probe_{req,pa}` through `LsqV2CoreBridgeCL` to `L1DCacheCL::lsq_dcache_va_probe_{req,pa}` and feed `L1DCacheCL::lsq_dcache_va_probe_resp` back to `DtlbProbeV2CL::dcache_va_probe_resp` (retiring the `LsqV2InternalSinkCL` VA-probe stubs).
  2. Replace `PmaTable::default_all_cacheable()` in `LsqV2Core::build` with a configurable `PmaTable` carrying DRAM cacheable and MMIO/exit device regions while preserving `MMUCL` `pbmt` parity.
- **Verification:** `lsqv2_pipelines` (`dtlb_probe_v2_*`) + `cachehier` `--cosim` smoke.

### Gap 5 — Slim `LsqV2CoreBridgeCL` Metadata Shadow & Ordering Gates
- **Targets:** `src/cl/lsq_v2/core_adapter.rs`, `src/cl/lsq_v2/load_unit.rs`, `src/cl/lsq_v2/parent.rs`
- **Changes:**
  1. Audit remaining `CoreLqEntry` / `CoreSqEntry` fields and move architectural `FENCE`/barrier and `LR`/`AMO` ordering gates into `LoadUnitCL` / `LsqV2ParentCL` where possible.
  2. Keep `LsqV2CoreBridgeCL` focused on `alloc_no` ↔ `v2_*_pos` translation, `DEV-08` s0a pacing, and `LSQ-9` `state_kill_rc` drain.
- **Verification:** Full `bare_metal` (13/13) and `cachehier` (9/9) `--cosim` sweeps.

### Gap 6 — Wire Speculative Early Wakeup (`fu_early_complete` / `fu_nack`)
- **Targets:** `src/cl/lsq_v2/load_unit.rs`, `src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/core_adapter.rs`
- **Changes:**
  1. Implement `LoadUnit` §3.8 L1/L2 shift-register early wakeup gated by `state_early_fired` (scalar) and `uop_early_fired` (vector), plus probe-miss `fu_nack`.
  2. Route both signals through `LsqV2ParentCL` → `LsqV2CoreBridgeCL::{fu_early_complete, fu_nack}` → `IEWAdapterCL` / `IQCL`, maintaining CA-1 kill-compensation single-fire invariants (`[MEMIQ_SINGLEFIRE]`).
- **Verification:** `iew` + `o3_core_bare_metal_tb` + `o3_core_cachehier_tb` + `--cosim` sweeps.

### Gap 7 — Forward Drain `barrier` Flag & Upgrade Core Sizing to `PARITY_*`
- **Targets:** `src/cl/lsq_v2/psq.rs`, `src/cl/lsq_v2/core_adapter.rs`, `src/cl/lsq_v2/config.rs`
- **Changes:**
  1. Note: `PsqDrainPaReq::barrier` is already plumbed into `StoreToDCacheReq::barrier` at `core_adapter.rs:1395`; add an explicit regression check confirming `barrier` propagation on `FENCE`/ordered drains.
  2. Switch `LsqV2Core` from `MINIMAL_*` (`24/32/16/24/24/12/8`) to `PARITY_*` (`120/128/64/120/96/56/16`) after validating compile/memory budget and `lsqv2_parity_and_parity_2t_elaborate_and_tick_cleanly`.
- **Verification:** All unit/integration suites + full `bare_metal` and `cachehier` `--cosim` sweeps + `docs/queue.md` / `docs/records/INDEX.md` closure update.

## Closure Summary (2026-12-30)

All 7 conformance gaps are closed and verified on `feat/lsqv2-scalar-cutover` (merged with `origin/main` `930febe`):

- **Gaps 1, 3, 4, 6:** Landed via `origin/main` (`930febe` — NSQ/PSQ replay promotion, `v2_afault_q` → `async_fault_record`, B63 direct DTLB lanes + paired L1D load, and `WAKE_EARLY`/`WAKE_NACK` → `fu_early_complete`/`fu_nack`).
- **Gap 2:** Wired `StoreSetV2CL::check_inst` into `InsVecMeta` → `PendingLqRecord` → `ScalarExecLoadReq` → `LoadUnitCL`/`LRQ` `C_MA` (`lsqv2_gap2_storeset_prediction_cma_hold_and_mdp_wake`).
- **Gap 5:** Retired dead `LsqV2InternalSinkCL` and `LsqV2Core::sink` (`src/cl/lsq_v2/core_adapter.rs`).
- **Gap 7:** Upgraded `LsqV2Core` (`CORE_LQ_SZ`/`CORE_SQ_SZ`/`CORE_TRACK_CAP`) and `O3Cpu` paired-load bindings from `MINIMAL_*` to `PARITY_*` (`120/128/64/16/120/96/56/16`).
- **Lossless STA/Load intake backpressure:** Expanded `StoreUnitCL::scalar_sta_q` to 16 and added `scalar_sta_free` / `scalar_ld_free` backpressure to `LsqV2CoreBridgeCL` (`v2_su_sta_free`, `v2_lu_ld_free`), resolving the `cachehier` Sv39 PTW store-burst deadlock at commit #1079.
- **Verification:** 10 unit/integration/TB suites (`59/59` PASS), `bare_metal --cosim` (`9/9` Green, 0 mismatches), and `cachehier --cosim` (`10/10` Green, 0 mismatches, including `rv64ui-v-sd` and `rv64ui-v-ld`).
