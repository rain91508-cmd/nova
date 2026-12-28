---
kind: landing-record
date: 2026-12-27
topic: lsqv2-vector-lsu-cutover-s4-s6
branch: feat/lsqv2-vector-lsu-cutover
parent-plan: docs/plans/2026-12-27-lsqv2-vector-lsu-cutover-plan.md
deviations: docs/records/deviations_2026-12-27-lsqv2-vector-lsu-cutover.md
---

# Landing Record — LSQv2 Vector LSU Cutover (Slices S4–S6)

## Scope Landed

1. **S4 — Full Cutover to `LsqV2Subsystem` & Legacy Element Loop Retirement:**
   - Routed all vector loads and stores through the 13-component `LsqV2Subsystem` (`VectorLsqCL`, `MergeBufferCL`, `LoadUnitCL`, `StoreUnitCL`, `PhysicalStoreQueueCL`, `DtlbProbeV2CL`, `LsqV2ParentCL`) and retired the legacy element-by-element vector load/store paths (`vec_payload`, `vec_elem_idx`, `vec_in_flight`, `vec_ld_iss`, `vec_st_drain`, `insert_vec_elem`) from `src/cl/lsq_v2/core_adapter.rs`.
   - Wired `L1DCacheCL` `bank_map` beat drain and bare-metal TB / `sail-cosim.rs` per-lane store-stream recording (including intra-instruction coalesced store beat multiset matching for `vsuxei*` / `vsoxei*`).
   - Fixed `DecodeCL` `CatVecStore` `vs3` source register extraction (`bits[11:7]` instead of `rs2` `bits[24:20]`), `PhysicalStoreQueueCL` FIFO `link_head`/`link_tail` cflow chain (`DEV-06`), `StoreUnitCL` `VStd` table reclamation on final cflow / zero-participation, `LoadUnitCL`/`StoreUnitCL` `vec_busy` pacing (`DEV-08`), and `VirtualStoreQueueCL::entry_read` executed gate before `v2_commit_stores`.

2. **S5 — Range Squash & Kill Compensation Verification:**
   - Verified instruction-range squash `(tid, boundary_rob_idx, include_inst)` fan-out across `VectorLsqCL` `iq-idx` latches, `MergeBufferCL`, `VLQ` (`c_vlq_fe` for non-LRQ cancel holes, `DEV-04`), `VSQ`, `PSQ`, `StoreUnitCL`, `LsqV2ParentCL` (`staged_vec_resp` squash guard), and `LsqV2CoreBridgeCL` (`state_kill_rc` MemIQ kill compensation).

3. **Deviations Recorded (`docs/records/deviations_2026-12-27-lsqv2-vector-lsu-cutover.md`):**
   - Documented `DEV-01` through `DEV-08`, including owner-approved permanent retention of 1 ROB entry per split uop (`DEV-02`).

## Verification Evidence

- **Ratchet Compiler Check:** `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` — **PASS** (0 errors).
- **Unit & Integration Suites (39/39 passed):**
  - `lsqv2_foundations` (14), `lsqv2_ledgers` (5), `lsqv2_queues` (3), `lsqv2_store_vec` (3), `lsqv2_pipelines` (3), `lsqv2_integration` (4)
  - `commit` (2), `iew` (1), `l1dcache` (3), `o3_core` (1)
- **Sail Lockstep Co-Simulation (`nova/config/nova_rv64.sail.json`, 0 mismatches):**
  - `vec_lsu.elf`: **Green** (`commits=64, sail_steps=64, vec=32, lanes=186, exit=Some(1)`) — unit-stride, masked, `LMUL=2`, `e8`/`e16`/`e64`, strided, indexed unordered & ordered, whole-register (`vl1re32`/`vl2re32`/`vs1r`/`vs2r`), mask (`vlm`/`vsm`), `vl=0`.
  - All 8 RVV ISA suites (`rv64gcv-p-vec_{int_arith,int_ext,lmul_arith,mask_perm_red,wide_narrow,fixed_pt,fp_base,fp_ext}.elf`): **Green**.
  - Scalar `-p-` / `-v-` sanity (`rv64ui-p-ld_st`, `rv64ua-p-amoadd_d`, `rv64ui-v-simple`): **Green**.
