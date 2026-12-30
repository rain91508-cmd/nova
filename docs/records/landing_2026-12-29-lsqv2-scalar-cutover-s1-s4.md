---
kind: landing
date: 2026-12-29
topic: lsqv2-scalar-cutover
queue-id: LSQ-1, LSQ-2, LSQ-3, LSQ-4
branch: feat/lsqv2-scalar-cutover
parent-plan: docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md
blocks:
  - LSQv2_LSQParentCL
  - LSQv2_LoadUnit
  - LSQv2_StoreUnit
  - LSQv2_VirtualStoreQueue
  - LSQv2_PhysicalStoreQueue
  - LSQv2_LoadQueueRAR
  - LSQv2_LoadQueueRAW
  - LSQv2_LoadQueueReplay
  - LSQv2_StoreSetCL
  - DTLBProbeCL
  - LsqV2CoreBridgeCL
supersedes: []
---

# Landing Record — LSQv2 Scalar Cutover Slices S1–S4 (`LSQ-1`–`LSQ-4`)

## Scope Landed

1. **S1 (`LSQ-1`) — STA s0→s1 Translation, Scalar STA/STD (`WD_FORM_PARK`), Split Load (`B-3`), & W3 STLF:**
   - `src/cl/lsq_v2/store_unit.rs`: Added STA s0→s1 DTLB translation (`peek_s0_translate_req`, `mark_s0_tlb_sent`, `deliver_tlb_result`, `hold_s0`, `scalar_sta_q`), `CMD_CBO_M` selection, and `pure::build_scalar_bank_to_reg` for in-line and cross-line scalar stores (**G0-STA-TLB**, fixes both scalar and vector Sv39 stores).
   - `src/cl/lsq_v2/psq.rs`: Added pre-STA `WD_FORM_PARK` scatter + park-slot reclamation in `write_addr` (**B-7**), `data_valid` hold for SC/AMO on `WD_FORM_VEC_UOP`, and `line_paddr & !0x3F` drain alignment.
   - `src/cl/lsq_v2/load_unit.rs`: Added cross-line scalar split load (`scalar_high_hold` s0 priority-1 injection, `SPLIT_FRAG1_HINT_BIT`, persistent `state_split` merge/sign-extend/fault-settlement, **B-3**) and `peek_s2_fwd_query` for W3 `PSQ::forward_query`.
   - `src/cl/lsq_v2/parent.rs`: Wired STA s0 → `PSQ::alloc_tlb_txn` → `DtlbProbeV2CL::translate_req` → `StoreUnitCL::deliver_tlb_result`; scalar STD → `WD_FORM_VEC_UOP`/`WD_FORM_PARK` (**G1-STD**); scalar STA s1 → `VSQ::set_executed` + `ext_scalar_resp` (**G2-STA-VSQ**); W3 `LoadUnit::peek_s2_fwd_query` → `PSQ::forward_query` → `LoadUnit::deliver_fwd_resp`.

2. **S2 (`LSQ-2`) — Non-Speculative Release, `LR`/`SC`, `AMO` RMW, Barriers, & `LoadUnit` s2 Head Gate (`B-4`):**
   - `src/cl/lsq_v2/vsq.rs`: Added `is_sc`, `cluster_id`, `iq_local_id` to `VsqEntry`/`VsqEnqItem`, plus `find_by_rob` and `oldest_sc_pending`.
   - `src/cl/lsq_v2/psq.rs`: Added `read_uop_entry_info` (`PsqUopEntryInfo`) for live SC verdict poll and AMO `rs2` extraction.
   - `src/cl/lsq_v2/store_unit.rs`: Extended `AmoOldValueReq` and added `AmoResOut` / `read_amo_res`.
   - `src/cl/lsq_v2/load_unit.rs`: Added `notify_non_spec_head` and s2 head/commit-gate hold for `strictly_ordered`, side-effecting IO/device, and NC `LR` (`excl_in_flight`, **B-4**).
   - `src/cl/lsq_v2/parent.rs`: Wired `pending_non_spec` → `LoadUnit::notify_non_spec_head`, `VSQ::set_barrier_processed`, and `VSQ::set_sc_verdict_pending`; wired W18 AMO old-value → `StoreUnit::amo_old_value` → `PSQ::write_data` + `VSQ::set_executed`; wired cacheable SC poll (`eval_sc_verdict` → `WD_FORM_RESOLVE` + `clear_reservation` + `ext_scalar_resp`) and NC SC async verdict (`fb_psq_ncsc` W42).

3. **S3 (`LSQ-3`) — Atomic Misalignment (`5`/`7`) & `Zicbom`/`Zicboz` (**CA-3**):**
   - `src/cl/lsq_v2/load_unit.rs` & `store_unit.rs`: Aligned misaligned atomic fault codes to Access Fault `5` (`LR`) and `7` (`AMO`/`SC`) matching `config/nova_rv64.sail.json` and ACT4 `sail.json`.
   - `src/cl/lsq_v2/dtlb_probe.rs` & `psq.rs`: Documented 4-valued `cmd` (`CMD_CBO_M = 3`), preserved `CMD_CBO_M` on PSQ re-translation, and promoted `CBO_INVAL` → `CBO_FLUSH` on PSQ drain.

4. **S4 (`LSQ-4`) — Redirect Kill (`B-1`), W3/W4 `RAR`/`RAW`/`StoreSet` (`B-2`/`B-5`), & `MemIQ` Kill Compensation (**CA-1**):**
   - `src/cl/lsq_v2/load_unit.rs`: Added `peek_s2_rar_query`, `peek_s2_raw_reg`, and redirect cleanup for `scalar_high_hold` / `state_split`.
   - `src/cl/lsq_v2/parent.rs`: Wired `c_lu_redir` (**B-1**), W3 `RAR::alloc_and_query` / `RAW::register` + `s3.rar_violation` → `state_violation_hold`, W4 site-1 `RAW::store_addr_writeback` (`RAW_CHAN_STA`) + `StoreSet::mark_store_addr_ready`, `c_lrq_enq` (**B-2**), `c_ss_check` (**B-5**), and `ext_kill_rc` for unconditional kill compensation of squashed in-flight loads (**CA-1**).
   - `src/cl/lsq_v2/core_adapter.rs`: Bound `ext_kill_rc` to `LsqV2InternalSinkCL` until S5.

## Verification Evidence

- **Standalone LSQv2 Suites (release, `--locked`, cosim off) — 40 / 40 PASS (`job-my91fd5x-b249`):**
  - `tests/lsqv2_foundations.rs`: 14 / 14 PASS
  - `tests/lsqv2_integration.rs`: 9 / 9 PASS (includes 5 new S1–S4 seam tests):
    - `lsqv2_s1_scalar_sta_translate_std_park_and_stlf_hit`
    - `lsqv2_s1_scalar_cross_line_split_load_and_store_fault`
    - `lsqv2_s2_lr_sc_amo_rmw_and_non_spec_head_gate`
    - `lsqv2_s3_misaligned_atomic_access_fault_and_cbo_inval_flush`
    - `lsqv2_s4_redir_kill_raw_violation_and_kill_rc`
  - `tests/lsqv2_ledgers.rs`: 5 / 5 PASS
  - `tests/lsqv2_pipelines.rs`: 3 / 3 PASS (updated `store_unit_cross_line_zero_part_llsc_snoop_and_amo_rmw` for STA DTLB translation and `load_unit_coalescing_bank_conflict_and_s0_to_s3_pipeline` for s2 device-load head gate)
  - `tests/lsqv2_queues.rs`: 3 / 3 PASS
  - `tests/lsqv2_store_vec.rs`: 6 / 6 PASS
- **Ratchet Compiler Check:** 0 errors in any `src/cl/lsq_v2/` file (note: `the ratchet checkout` `168ed8a` lags `Cargo.toml`'s pinned `a21d446` `ProbeState`, producing 14 pre-existing `ProbeState` errors in untouched files + 1 in `src/cl/icache_v2.rs:296`).

## Current Status & Handoff

- **Worktree / Branch:** `the cutover worktree` (`feat/lsqv2-scalar-cutover`), **uncommitted** (awaiting owner approval to commit/push).
- **Remaining in Phase 4 (for next agent to pick up and update):**
  - `LSQ-5` (**S5**): `LsqV2CoreBridgeCL` scalar cutover & legacy `self.lq`/`self.sq` removal + retire **DEV-05** (`v2_mb_free` scalar gate).
  - `LSQ-6` (**S6**): Retire **DEV-03** conservative drain gate (unified live scalar↔vector STLF + RAW/LRQ replay).
  - `LSQ-7` (**S7**): Full local + CI (`bare_metal` & `cachehier`, `--cosim`) verification, two-axis `impl-review`, and final landing record.
  - `LSQ-8` (**Spec**): Update `docs/spec/block/{LSQv2_LoadUnit,LSQv2_StoreUnit,LSQv2_PhysicalStoreQueue,DTLBProbeCL}_SubBlock_Spec.md` for **CA-1** and **CA-3**.
  - `LSQ-9` (**IQ**, deferred): Widen `IQCL`/`MemIQCL::fu_real_complete` to `mask[IQSize]` (**CA-2a** follow-up) and retire bridge `state_kill_rc`.
