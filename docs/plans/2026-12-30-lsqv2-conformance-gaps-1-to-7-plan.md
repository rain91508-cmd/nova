---
kind: implementation-plan
date: 2026-12-30
topic: lsqv2-conformance-gaps-1-to-7
branch: feat/lsqv2-scalar-cutover
parent-plan: docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md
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
  - IEWAdapterCL
  - IQCL
  - MemIQCL
  - CommitCL
---

# Implementation Plan — Closing LSQv2 Architectural & Spec Conformance Gaps 1–7

## Context & Audit Baseline

The Phase 4 scalar/vector LSQv2 cutover (`LSQ-5`–`LSQ-8`) is wired end-to-end into `O3Core` / `O3Cpu` with no legacy LSQ fallback, but a post-landing conformance audit identified **7 architectural and spec conformance gaps** between the operative LSQv2 specifications and the current `feat/lsqv2-scalar-cutover` implementation.

All changes must preserve Ratchet / hardware-friendliness invariants:
- Fixed-size bounded arrays and `Pending`/`PendingBatch` channels (zero `HashMap`, `BTreeMap`, `Vec`, `Box`, `Rc`, `RefCell`).
- Bounded hardware age keys (`RobTag`, `vsq_id`, `lq_pos`) — zero functional `seqnum` ordering comparisons.
- Deterministic intra-cycle ordering (`det = 1`) and single-fire `fu_real_complete` guarantees (`[MEMIQ_SINGLEFIRE]`).

---

## Sequential Gap Closure Plan (Gaps 1 → 7)

### Gap 1 — Wire `PSQ::replay_search` & NSQ Credit Promotion (`In Progress`)
- **Target files:** `src/cl/lsq_v2/psq.rs`, `src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/core_adapter.rs`, `tests/lsqv2_integration.rs`.
- **Changes:**
  - Use `PsqWriteAddrResp::free_list_empty` to distinguish PSQ-full from canceled/replay-freed uops.
  - Bind `c_psq_replay_search` (`PhysicalStoreQueueCL::replay_search_ref()`) and `ext_store_replay` in `LsqV2ParentCL`.
  - Trigger `c_psq_replay_search` on `WD_FORM_PARK` Nack or `write_addr` free-list exhaustion; park `state_nsq` at `>= target_pos` (`next_nsq_park`).
  - Run round-robin NSQ credit promotion (`Parent` §3.6, 1 uop/cycle) ahead of `pending_ins_store` credit reservation; reset `v2_*_sent` / `sta_resp_rcvd` in `LsqV2CoreBridgeCL` on `ext_store_replay`.
- **Exit gate:** `cargo test --release --locked --test lsqv2_integration` passes including `lsqv2_gap1_nsq_credit_parking_and_repromotion`.

### Gap 2 — Wire `StoreSetV2CL` `_ss_chk` Prediction into `PendingLqRecord` & `LRQ` `C_MA`
- **Target files:** `src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/load_unit.rs`, `tests/lsqv2_integration.rs`.
- **Changes:**
  - Latch `SsCheckResp` (`ssit_hit`, `lfst_valid`, `producer_sq_idx`, `strict`) into `PendingLqRecord::{ss_dep_valid, ss_dep_sq_idx, ss_dep_strict}` at `insert_load`.
  - Stamp `ss_dep_*` onto `ScalarExecLoadReq` when forwarding `pending_exec_load` → `c_lu_exec`, and honor `C_MA` dependency gating in `LoadUnitCL` s1/s2 until the predicted producer store is ready/drained.
- **Exit gate:** Integration test verifying `StoreSet` training → `C_MA` hold → `mark_store_addr_ready` wakeup passes.

### Gap 3 — Surface `ext_async_fault` Instead of Dropping
- **Target files:** `src/cl/lsq_v2/core_adapter.rs`, `src/cl/iew.rs`, `src/cl/commit.rs`, `tests/lsqv2_integration.rs`.
- **Changes:**
  - Replace the silent `pending_v2_afault.drain()` drop in `LsqV2CoreBridgeCL::commit_state` with a sticky/outbound async-fault channel into `IEW` / `CommitCL` per `Block` §3.8 (`NC` store fault, `NC LR` `exok=0`, device load fault).
- **Exit gate:** Integration test confirms `PsqAsyncFaultOut` is retained and surfaced rather than dropped.

### Gap 4 — Wire VIPT VA-Probe & Real `PmaTable`
- **Target files:** `src/cl/lsq_v2/core_adapter.rs`, `src/cl/o3_cpu.rs`, `src/cl/l1dcache.rs`, `src/tb/cachehier_tb.rs`.
- **Changes:**
  - Route `DtlbProbeV2CL::out_va_probe_{req,pa}` through `LsqV2CoreBridgeCL` to `L1DCacheCL::lsq_dcache_va_probe_{req,pa}` and relay `L1DCacheCL::lsq_dcache_va_probe_resp` into `DtlbProbeV2CL::dcache_va_probe_resp`, retiring `LsqV2InternalSinkCL` VA-probe stubs.
  - Construct `LsqV2Core` with a configured `PmaTable` (cacheable DRAM + MMIO/HTIF device ranges) instead of `PmaTable::default_all_cacheable()`.
- **Exit gate:** Elaboration succeeds with zero internal VA-probe sinks; `bare_metal` and `cachehier` `--cosim` remain green.

### Gap 5 — Slim `LsqV2CoreBridgeCL` Shadow State & Launch Gates
- **Target files:** `src/cl/lsq_v2/core_adapter.rs`, `src/cl/lsq_v2/load_unit.rs`, `src/cl/lsq_v2/parent.rs`.
- **Changes:**
  - Migrate remaining `FENCE`/barrier and `LR`/`AMO` launch-ordering predicates from `LsqV2CoreBridgeCL::up_process` into `LoadUnitCL` / `LsqV2ParentCL`.
  - Keep `CoreLqEntry` / `CoreSqEntry` strictly to core-facing ID/ROB/commit metadata without speculative execution policy.
- **Exit gate:** Unit/integration suites and mixed scalar/vector `--cosim` ELFs pass with no ordering regressions.

### Gap 6 — Wire Speculative Early Wakeup (`fu_early_complete` / `fu_nack`)
- **Target files:** `src/cl/lsq_v2/load_unit.rs`, `src/cl/lsq_v2/parent.rs`, `src/cl/lsq_v2/core_adapter.rs`, `src/cl/iew.rs`.
- **Changes:**
  - Implement `LoadUnit` §3.8 L1/L2 shift-register early wakeup, `state_early_fired` deduplication, and miss-after-pop `fu_nack`, routed through `LsqV2ParentCL` → `LsqV2CoreBridgeCL` → `IEWAdapterCL` / `IQCL` while preserving CA-1 single-fire kill compensation.
- **Exit gate:** Zero `[MEMIQ_SINGLEFIRE]` panics; dependent ALU instructions wake early on L1/L2 hits and recover on NACK.

### Gap 7 — Forward Drain `barrier` Flag & Upgrade Core Sizing to `PARITY_*`
- **Target files:** `src/cl/lsq_v2/psq.rs`, `src/cl/lsq_v2/core_adapter.rs`, `src/cl/lsq_v2/config.rs`.
- **Changes:**
  - Add `barrier: bool` to `PsqDrainPaReq` and forward it to `StoreToDCacheReq::barrier` on D-Cache drain.
  - Switch `LsqV2Core` from `MINIMAL_*` (`24/32/16/24/24/12/8`) to `PARITY_*` (`120/128/64/120/96/56/16`) and verify memory footprint, compile time, and full regression.
- **Exit gate:** All unit/integration/TB suites + 13/13 `bare_metal` `--cosim` + 9/9 `cachehier` `--cosim` pass; record closing landing note and update `docs/records/INDEX.md` and `docs/queue.md`.
