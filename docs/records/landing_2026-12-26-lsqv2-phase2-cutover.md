---
kind: landing
date: 2026-12-26
topic: lsqv2-implementation
queue-id: phase2-slices-7-9
blocks:
  - LSQv2_Block
  - LSQv2_LSQParentCL
  - LSQv2_LoadUnit
  - LSQv2_StoreUnit
  - LSQv2_CoreBridge
  - L1DCacheCL
  - CommitCL
  - IEW
  - O3Core
  - O3Cpu
  - O3CoreBareMetalTb
supersedes: []
---

# Landing Record — LSQv2 Phase 2 Cutover & Verification (Slices 7–9)

## Rulings Implemented

Completes ADR-0002 (`docs/adr/ADR-0002-lsqv2-implementation.md`) Phase 2 on branch `lsq-v2`:
- Upgraded D-Cache wire structs (`src/cl/types.rs`) and `L1DCacheCL` (`src/cl/l1dcache.rs`) to E3 (`VLENB` beat data, `bank_map`, `use_bank_map`, `excl`/`exok`).
- Added `include_anchor` (`rar_flush_after`) to `IEWCommitLsqSquash` and `CommitCL` (`src/cl/commit.rs`).
- Implemented `LsqV2Core` / `LsqV2CoreBridgeCL` (`src/cl/lsq_v2/core_adapter.rs`), cut over `IEW`, `O3Core`, `O3Cpu` (wiring `CacheCtrlCL` release -> `snoop_inv`), and `O3CoreBareMetalTb`, and retired legacy LSQv1 modules (`lq_core.rs`, `lsq_parent.rs`, `sq_store.rs`, `store_set.rs`).

## Post-Cutover Fixes (`src/cl/lsq_v2/core_adapter.rs`)

1. **`CoreIssueDelta` (`next_issue`):** Eliminated same-cycle phase skew between `up_process` and `commit_state` so `issued`, `completed`, `drain_in_flight`, `exec_resp_sent`, `sc_res`, and `kill_rc_drained` only mutate for calls that actually fired.
2. **Per-entry `xlate_epoch`:** Matched `translate_result` against each entry's stamped `xlate_epoch` (captured pre-squash) so surviving older loads/stores accept their translations across partial younger squashes.
3. **2-port committed store drain + `drain_completed` FIFO pop:** Matched `DC_W_PORTS = 2` for non-ordered committed stores with `pending_cmt_stores` same-cycle bypass.
4. **AMO / Fence / SC correctness:** Blocked load forwarding from unresolved older AMOs (`!s.amo_resolved`), popped committed `is_fence_store` placeholders on `can_wb`, widened RAW violation check to `l.issued || l.executed`, and latched `non_spec_released` for SC resolution so same-cycle `translate_result` + `non_spec_release` cannot drop SC writeback.
5. **Unconditional `MemIQ` kill compensation (`state_kill_rc`):** Queued and drained `fu_real_complete` (up to 4/cycle) for every squashed in-flight `LQ` (`exec_received && !completed`) and `SC` (`is_sc && exec_received && !sc_resolved`) entry, plus `squashed == true` arrivals and same-cycle `execute_load` + `pending_squash` races.
6. **Removed unretired `v2_insert_{load,store}` mirror calls:** Prevented unbounded `StoreSetV2.store_list` overflow on long-running ELFs while keeping `LsqV2Subsystem` elaborated and bound.

## LSQv2 Spec Issues Identified (Action Required in Spec Repo)

1. **Scalar load kill-compensation contradiction (`LSQParentCL` vs. `LoadUnit`):**
   - `LSQv2_LSQParentCL_SubBlock_Spec.md:207` requires compensating `fu_real_complete` for *all* issued-but-incomplete LDAs (matching `MemIQ` ADR-0033 §9).
   - `LSQv2_LoadUnit_SubBlock_Spec.md:71, 200, 257` instead gates scalar kill compensation on `state_early_fired[lrq_idx]`. Any scalar load squashed before early-complete (or any NC/MMIO load, which never early-completes) leaks its `MemIQ` slot until `MemIQ` deadlocks (`free_count = 0`).
2. **Missing SC kill compensation (`LSQv2_StoreUnit_SubBlock_Spec.md`):**
   - `MemIQ` holds `MemUopType::Sc` entries until `fu_real_complete` (`src/cl/mem_iq.rs:672`), but `StoreUnit` §3.4 / §3.9 silently drops redirected SC passes without emitting a compensating `fu_real_complete`.
3. **Missing `squashed == true` arrival & `IQCL` transport-width alignment:**
   - `LSQv2_Block_Spec.md:269, 376` specifies a single-cycle `mask[IQSize]` bitmask for `fu_real_complete`, whereas `IQCL` (`src/cl/iq.rs:130`) currently uses `PendingBatch<(usize, usize), ISSUE_WIDTH>` (capacity 8 vs. `IQ_SIZE_MEM = 12`), and neither `LoadUnit` nor `StoreUnit` specifies `fu_real_complete` for `squashed == true` arrivals from `MemIQ`.

## Verification Results

- **LSQv2 Standalone Suites (6 files):** 30/30 passed (`lsqv2_{foundations,ledgers,queues,store_vec,pipelines,integration}`).
- **Core & TB Integration Suites:** `iew`, `o3_core`, `o3_cpu`, `commit`, `l1dcache`, `o3_core_bare_metal_tb` (4/4), and `sail-cosim` (5/5) all passed. *(Pre-existing unrelated failure in `tests/read_operand.rs::test_mem_ro_std_routing_and_vec_lsu_pack` was not touched.)*
- **RV64GC Sail Lockstep Cosim (`nova_run --cosim` vs. upstream `sail_riscv_sim`):** **8 / 8** representative `-p-` ELFs **Green** (`mismatches = 0`, `exit = Some(1)`):
  - `rv64ui-p-add` (473 commits), `rv64ui-p-ld` (464), `rv64ui-p-sd` (636, 272 lanes), `rv64ui-p-lb` (282), `rv64ui-p-sb` (464, 35 lanes), `rv64ui-p-fence` (143, 8 lanes), `rv64ua-p-amoadd_d` (111, 24 lanes), `rv64ua-p-lrsc` (6,285 commits, 4,108 lanes, `sc=1028/1028/0`).
- **Bare-Metal Virtual Memory (`-v-`) ELFs (`nova_run`):** **3 / 3** passed (`exit_code = 0x1`):
  - `rv64ui-v-add` (6,798 insts / 25,272 cycles), `rv64ui-v-ld` (11,638 insts / 43,356 cycles), `rv64ui-v-sd` (15,144 insts / 50,604 cycles).
  - *(Note: `-v-` Sail cosim exhibits a non-LSQ `sstatus.VS` CSR diff and U-mode `pc=0x2a00` fetch-trap diff after `sret`.)*
- **Ratchet Rustc Driver (`/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`):** Passed (`release` profile, 0 errors, 0 warnings in `nova`).
