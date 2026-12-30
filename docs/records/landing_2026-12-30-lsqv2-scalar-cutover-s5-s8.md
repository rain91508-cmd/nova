---
kind: landing
date: 2026-12-30
topic: lsqv2-scalar-cutover
queue-id: LSQ-5, LSQ-6, LSQ-7, LSQ-8
branch: feat/lsqv2-scalar-cutover
parent-plan: docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md
blocks:
  - LSQv2_LSQParentCL
  - LSQv2_LoadUnit
  - LSQv2_StoreUnit
  - LSQv2_VirtualLoadQueue
  - LSQv2_VirtualStoreQueue
  - LSQv2_PhysicalStoreQueue
  - LSQv2_LoadQueueRAR
  - LSQv2_LoadQueueRAW
  - LSQv2_LoadQueueReplay
  - LSQv2_StoreSetCL
  - DTLBProbeCL
  - LsqV2CoreBridgeCL
  - L1DCacheCL
  - PL2CacheCL
supersedes: []
---

# Landing Record — LSQv2 Scalar Cutover Slices S5–S8 (`LSQ-5`–`LSQ-8`)

## Scope Landed

1. **S5 (`LSQ-5`) — `LsqV2CoreBridgeCL` Scalar Cutover, Shadow Removal, & `DEV-05` Retirement:**
   - `src/cl/lsq_v2/core_adapter.rs`: Routed all scalar load/store admission (`insert_load`/`insert_store`), execution (`execute_load`, `execute_store_addr`, `execute_store_data`), commit, non-speculative head release, violation acknowledgement, and squash paths into `LsqV2ParentCL`; bound `ext_scalar_resp`, `ext_violation`, `ext_async_fault`, and `ext_kill_rc` to `LsqV2CoreBridgeCL` (retiring `LsqV2InternalSinkCL` scalar sinks); removed the `v2_mb_free` gate from scalar `insert_load` (retiring **DEV-05**).
   - `src/cl/lsq_v2/load_unit.rs` & `src/cl/lsq_v2/parent.rs`: Added `s3_parked` guard in `LoadUnitCL` to prevent held `s2` passes from re-issuing `RAR`/`RAW`/`PSQ` queries while `s3` is parked (fixing `RAR` slot leaks in Sv39 `rv64ui-v-{ld,sd}` and `s2`→`s3` forwarding cross-contamination in `Zaamo-amoadd.d-00.elf`), plus a 1-cycle unpark `s2` hold so held `s2` loads issue a clean `RAR`/`RAW`/`PSQ` query on unpark.
   - `src/cl/lsq_v2/store_unit.rs`: Fixed `set_reservation` age guard to `is_not_before(sr.rob_idx, cur.rob_idx, self.rob_id_w)` so younger `LR` supersedes older `LR` in program order (`Zalrsc` `sc_pairs_latest_lrr`), and aligned `tests/lsqv2_pipelines.rs`.
   - `src/cl/lsq_v2/psq.rs`: Checked `outstanding_beats` in `PSQ::forward_query` (`FWD_OUT_INCOMPLETE` / `C_SMF` replay) and `PSQ::frontiers_read` (`drain`, `visibility`, `sq_empty`) while a drained store awaits L1D completion.
   - `src/cl/l1dcache.rs` & `src/cl/pl2_cache.rs`: Extended `L1DCacheCL::pure::sbuf_fresh` to overlay the 2-cycle `state_recent_drain` shift register, and serialized cacheable `work_load` behind any same-line `work_store` held on `late_conflict` in `PL2CacheCL` (fixing the `cachehier` `rv64ui-p-sd` step-84 cold-line store→load race).

2. **S6 (`LSQ-6`) — `DEV-03` Conservative Drain Gate Retirement (Unified Scalar↔Vector STLF & RAW/LRQ Replay):**
   - `src/cl/lsq_v2/core_adapter.rs`: Removed `|| s.is_vec` from scalar load blocking and narrowed vector load `blocked_by_barrier` to architectural `FENCE`/barrier stores only (`s.is_fence_store && s.barrier`). Unified vector store `lsq_execute_resp` emission with scalar stores under `!state_viol_hold && v2_psq_raw_complete` (`VSQ` §3.2) so ROB cannot retire a vector store before `RAW` P0→P3 violation checking settles.
   - `src/cl/lsq_v2/lrq.rs` & `src/cl/lsq_v2/load_unit.rs`: Added `vec_reg_byte_mask` and `vec_reg_to_bank` to `LrqResolvedAddr` so reissued vector loads preserve their MergeBuffer destination byte mask and bank mapping across `LRQ` replays.
   - `src/cl/lsq_v2/parent.rs`: Removed duplicate `ext_kill_rc` emission in the `staged_vec_resp` same-cycle squash branch (leaving `pending_squash` as the single **CA-1** producer) and ensured `ext_vec_resp` delivery marks `state_pending_lq[pj].completed = true`.
   - `docs/records/deviations_2026-12-27-lsqv2-vector-lsu-cutover.md`: Marked **DEV-03** and **DEV-05** **RETIRED**.
   - `tests/lsqv2_integration.rs`: Added `lsqv2_s6_cross_domain_vec_store_to_scalar_load_stlf` verifying live `PSQ::forward_query` STLF from an uncommitted `vse32.v` to a younger scalar `lwu` with zero D-Cache drain beats.

3. **S8 (`LSQ-8`) — LSQv2 Spec Conformance Batch (CA-1, CA-3, & `Zalrsc` `set_reservation`):**
   - `docs/spec/block/LSQv2_LoadUnit_SubBlock_Spec.md`: Updated §3.1/§3.9 for **CA-3** misaligned atomic Access Faults (`5`/`7`), §3.8 for **CA-1** unconditional `MemIQ` kill compensation, and §3.9 parenthetical to match younger-or-equal `set_reservation`.
   - `docs/spec/block/LSQv2_StoreUnit_SubBlock_Spec.md`: Updated §1.1/§3.4 #1 for younger-or-equal `set_reservation` (`Zalrsc`), §3.1 for **CA-3** misaligned atomic Access Fault `7` and `CMD_CBO_M`, and §3.9 for **CA-1** unconditional SC kill compensation.
   - `docs/spec/block/DTLBProbeCL_SubBlock_Spec.md`: Updated §0/§1.1/§1.2 for 4-valued `cmd ∈ {ld, st, atom_w, cbo_m}` (**CA-3**).
   - `docs/spec/block/LSQv2_PhysicalStoreQueue_SubBlock_Spec.md`: Updated §3.5 for **CA-3** `CBO_INVAL` → `CBO_FLUSH` drain promotion.

## Two-Axis `impl-review` Summary (`LSQ-7`)

- **Axis 1 — Hardware / Ratchet Standards (`hw-design-guidelines`, ADR-0005):**
  - **0** heap or non-synthesizable containers (`HashMap`, `BTreeMap`, `Vec`, `Box`, `Rc`, `RefCell`) in `src/cl/lsq_v2/`, `src/cl/l1dcache.rs`, and `src/cl/pl2_cache.rs`.
  - **0** functional `seqnum` ordering comparisons; all ordering uses bounded hardware tags (`RobTag`, `lq_pos`/`vsq_pos`, `vsq_id`, `rob_idx` ring predicates).
  - **0** compiler warnings in `src/cl/lsq_v2/`, `src/cl/l1dcache.rs`, and `src/cl/pl2_cache.rs` (only pre-existing unused `Probe` import in `src/cl/fetch.rs:32`).
- **Axis 2 — LSQv2 Spec & ADR Conformance:**
  - All **CA-1**, **CA-2(a)**, and **CA-3** rulings implemented and folded back into the 4 affected sub-block specs (`LSQ-8`).
  - **DEV-03** and **DEV-05** retired; **DEV-02** remains owner-approved permanent; **DEV-01/04/06/07/08** remain tracked in `deviations_2026-12-27-lsqv2-vector-lsu-cutover.md`; **LSQ-9** (`IQCL`/`MemIQCL::fu_real_complete` `mask[IQSize]` widening) remains tracked in `docs/queue.md`.

## Verification Evidence

- **Unit & Core Suites (release, `--locked`) — All Passing:**
  - `tests/lsqv2_foundations.rs`: **14 / 14 PASS**
  - `tests/lsqv2_queues.rs`: **3 / 3 PASS**
  - `tests/lsqv2_store_vec.rs`: **6 / 6 PASS**
  - `tests/lsqv2_pipelines.rs`: **3 / 3 PASS**
  - `tests/lsqv2_ledgers.rs`: **5 / 5 PASS**
  - `tests/lsqv2_integration.rs`: **10 / 10 PASS** (`job-my9tagmq-61db`, includes `lsqv2_s6_cross_domain_vec_store_to_scalar_load_stlf`)
  - `tests/dispatch.rs`: **3 / 3 PASS**
  - `tests/iew.rs`: **1 / 1 PASS**
  - `tests/o3_core_bare_metal_tb.rs`: **4 / 4 PASS**
  - `tests/o3_core_cachehier_tb.rs` (`-- --test-threads=1`): **8 / 8 PASS** (`job-my9sfh83-afcf`)
- **Representative `bare_metal` `--cosim` Sweep (13 / 13 `Green`, `exit=Some(1)`, 0 mismatches):**
  - `rv64ui-p-{ld,sd,lb,sb,fence}`, `rv64ua-p-{amoadd_d,lrsc}`, `rv64ui-v-{ld,sd}`, `Zaamo-amoadd.d-00.elf` (16,179 commits), `Zalrsc-sc.d-00.elf` (32,094 commits, `sc=3340/3340/0`), `Zicboz-cbo.zero-00.elf` (13,878 commits), `vec_lsu.elf` (64 commits, 32 vector ops, post-`DEV-03` retirement).
- **Representative `cachehier` `--cosim` Sweep (9 / 9 `Green`, `exit=Some(1)`, 0 mismatches):**
  - `rv64ui-p-{ld,sd,sb,sh,sw}`, `rv64ua-p-{amoadd_d,lrsc}`, `rv64ui-v-sd` (14,623 commits, 19,740 store lanes), `vec_lsu.elf` (post-`DEV-03` retirement).
- **Full CI Gate Note:** Full 2,986-ELF ACT4 + `riscv-tests` + benchmark CI sweep (`bare_metal` & `cachehier`) to be triggered via `pyo3-ci` upon branch push.
