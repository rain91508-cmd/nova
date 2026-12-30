---
kind: audit
date: 2026-12-29
topic: lsqv2-scalar-cutover
queue-id: s0-seam-audit
branch: feat/lsqv2-scalar-cutover
parent-plan: docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md
blocks:
  - LSQv2_Block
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
  - MemIQCL
  - CommitCL
---

# S0 Seam Audit — LSQv2 Scalar Load/Store Cutover (Phase 4)

**Audited commit:** `94431e0` (`origin/main`, worktree `the cutover worktree`, branch `feat/lsqv2-scalar-cutover`).
**Spec basis:** `docs/spec/block/LSQv2_*.md`, `DTLBProbeCL_SubBlock_Spec.md`.

---

## 1. Executive Summary

Vector loads and stores execute through the 13-component `LsqV2Subsystem`, while **all scalar loads, scalar stores, `LR`/`SC`, `AMO`, `FENCE`, and `CBO` ops** still execute on `LsqV2CoreBridgeCL`'s flat `self.lq` / `self.sq` shadow arrays (**DEV-03**).

The S0 line-level audit of `parent.rs`, `load_unit.rs`, `store_unit.rs`, `psq.rs`, `dtlb_probe.rs`, and `core_adapter.rs` confirmed **10 concrete implementation gaps** (two of which—**G0-STA-TLB** and **G0-W3/W4**—are deeper than simple bridge wiring) and **3 Category A rulings** that must be settled before S2/S4 land.

---

## 2. Verified Seam Inventory (Code vs. Spec)

| Gap ID | Seam / File | Spec Requirement | Current Code on `94431e0` | Owning Slice |
|---|---|---|---|---|
| **G0-STA-TLB** | `store_unit.rs`, `parent.rs:1566`, `psq.rs` | StoreUnit STA s0 calls `PSQ::alloc_tlb_txn` (W27) and issues `DtlbTranslateReq` (`cmd ∈ {st, atom_w, cbo_m}`); STA s1 consumes `translate_result` by `tlb_hint` and passes translated `line_paddr`, `memory_type`, `has_exception`, and `nack` to `PSQ::write_addr` (StoreUnit §3.1–§3.2). | `StoreUnitCL` does **not** issue `translate_req` at STA s0. `parent.rs:1566` passes `line_paddr: st.vaddr & !0x3F`, `memory_type: MEM_TYPE_CACHEABLE`, `nack: false` directly to `c_psq_waddr`. (Vector ACT4 only passed because RVV data pages were identity-mapped VA=PA.) | **S1** |
| **G0-W3/W4** | `parent.rs`, `load_unit.rs`, `rar.rs`, `raw.rs`, `psq.rs`, `store_set.rs` | LoadUnit s2 fires W3 (`RAR::alloc_and_query`, `RAW::register`, `PSQ::forward_query`) and consumes responses at s3; StoreUnit STA s1 fires W4 (`RAW::store_addr_writeback` site 1, `StoreSetCL::mark_store_addr_ready`). | `parent.rs` does **not** wire W3 (`c_psq_fwd`, `c_rar_alloc`, `c_raw_reg`), does **not** fire W4 site-1 `c_raw_wb` from `c_su_sta_s1` (only deferred site-3 from `fb_psq_def_raw`), and does **not** route `s3.rar_violation` or `s3.is_replay` → `c_lrq_enq` (`c_lrq_enq.rdy()` is unused at `parent.rs:1922`). | **S1 / S4 / S6** |
| **G1-STD** | `parent.rs:1502` | Scalar `execute_store_data` writes `WD_FORM_SCALAR` into `PSQ::write_data` (or parks via `form=park` if pre-STA, StoreUnit §3.3 #1). | `parent.rs:1502` only calls `c_psq_wdata` inside `if std.valid && std.is_vec`. Scalar STD is forwarded to `c_su_std` and never reaches `PSQ`. | **S1** |
| **G2-STA-VSQ** | `parent.rs:1584` | Scalar STA s1 fires `VSQ::set_executed` (W19) and emits scalar store execute/fault response on `ext_scalar_resp` (StoreUnit §3.2 #1c/#2/#4). | `parent.rs:1584` only calls `c_vsq_exec` inside `if st.is_vec && wr.ok`. Scalar STA never marks `VSQ.executed` or emits `ext_scalar_resp`. | **S1** |
| **G3-NONSPEC** | `parent.rs:2309`, `store_unit.rs` | `nonSpecInstReady(rob_idx)` (Parent §3.3) sets `barrier_processed` on matching VSQ placeholder and `sc_verdict_pending` on head SC; StoreUnit polls `sc_verdict_pending`, computes 3-term cacheable SC verdict (or handles NC SC `nc_sc_verdict`), issues `WD_FORM_RESOLVE`, and emits `lsq_execute_resp` + `fu_real_complete`. | `parent.rs:2309` drains `pending_non_spec` as a no-op; `StoreUnitCL::poll_sc` is never called by `parent.rs`. | **S2** |
| **G3-AMO** | `parent.rs:1220,1929`, `store_unit.rs:689` | LoadUnit s3 `fire_amo_old_value` calls `StoreUnit::amo_old_value` (W18); StoreUnit computes `compute_amo_rmw` and Parent issues resolution `PSQ::write_data` + `VSQ::set_executed` (StoreUnit §3.3 #3). | `c_su_amo` is bound but unused (`parent.rs:1929`); `StoreUnitCL.amo_res_*` is never read by `parent.rs` to write back into `PSQ`. | **S2** |
| **G4-ALIGN** | `load_unit.rs:1297,1349`, `store_unit.rs:891` | `config/nova_rv64.sail.json` and ACT4 `sail.json` pin `misaligned.exceptions.{amo,lrsc} = AccessFault` (cause `5` for LR, `7` for AMO/SC). | `LoadUnitCL` stamps `fault_code: 4` and `StoreUnitCL` stamps `fault_code: 6`. | **S3** |
| **G5-CBO** | `dtlb_probe.rs`, `store_unit.rs`, `psq.rs` | Sv39 `cbo.{clean,flush,inval}` must check `PTE.R \| PTE.W` without requiring `PTE.D` (`CMD_CBO_M = 3`), and `CBO_INVAL` promotes to `CBO_FLUSH` on drain (commit `307ead1`). | `DtlbProbeV2CL` assumes 3-valued `cmd ∈ {CMD_LD, CMD_ST, CMD_ATOM_W}`; `PSQ` drains `cbo_class` raw without `CBO_INVAL` → `CBO_FLUSH` promotion. | **S3** |
| **G6-KILL-RC** | `load_unit.rs`, `store_unit.rs`, `parent.rs`, `mem_iq.rs`, `iq.rs` | Every squashed in-flight `MemUopType::{Lda, Amo, Sc}` entry in `MemIQCL` requires `fu_real_complete` (ADR-0033 §9, `LSQv2_LSQParentCL` §3.2). | Spec contradiction: `LoadUnit` §1.1/§3.8 gates compensation on `state_early_fired`, `StoreUnit` §3.4/§3.9 drops squashed SC without `fu_real_complete`, and `IQCL` uses `PendingBatch<..., 8>` rather than `mask[IQSize]`. | **S0 (CA-1/CA-2) → S4** |
| **G7-BRIDGE** | `core_adapter.rs:884,1024-1083,1470,1700,3122` | Unified scalar + vector admission, execution, commit, squash, and live STLF/RAW without shadow `self.lq`/`self.sq` or **DEV-03**/**DEV-05**. | `core_adapter.rs` only routes `isvec` to `LsqV2Subsystem`, grounds `ext_scalar_resp`/`ext_violation`/`ext_async_fault` to `LsqV2InternalSinkCL`, enforces DEV-03 drain gate, and gates scalar `insert_load` on `v2_mb_free` (DEV-05). | **S5 / S6** |

---

## 3. Category A Rulings (Owner-Approved 2026-12-29)

Per `impl-slice` / `grill`, these three spec-vs-implementation contradictions require an explicit owner ruling before implementation slices lock them in:

1. **CA-1 — `MemIQ` Kill Compensation Contract (`LoadUnit` / `StoreUnit` / `Parent`):**
   - `MemIQCL` holds `Lda`, `Amo`, and `Sc` slots until `fu_real_complete` (ADR-0033 §9).
   - `LSQv2_LoadUnit` §1.1/§3.8 gates kill compensation on `state_early_fired` (which leaks `MemIQ` slots on early-squashed or NC/MMIO loads), and `LSQv2_StoreUnit` §3.4/§3.9 emits no `fu_real_complete` for squashed `SC` or `squashed == true` arrivals.
   - **Ruling (approved, narrowed):** Align `LoadUnit`, `StoreUnit`, and `Parent` to **unconditional** kill compensation for every in-flight `Lda`/`Amo`/`Sc` squashed *after* entering LSQ (including same-cycle `FUPool -> LSQ` handoff + `ic_squash` races; pre-LSQ squashes are already freed by `FUPoolCL` Q12 fast-path and never reach LSQ), matching `LSQv2_LSQParentCL` §3.2 and `MemIQCL` ADR-0033 §9, and queue the spec wording fix in `docs/queue.md`.

2. **CA-2 — `fu_real_complete` Transport Width (`mask[IQSize]` vs. `PendingBatch`):**
   - `LSQv2_Block_Spec.md` §2.3/§3.1 specifies a single-cycle `mask[IQSize]` bitmask; current `IQCL`/`MemIQCL` uses `PendingBatch<(usize, usize), ISSUE_WIDTH>` (capacity 8 vs. `IQ_SIZE_MEM = 12`).
   - **Ruling (approved — Option (a)):** Keep the bounded `state_kill_rc` drain queue in the bridge (up to `ISSUE_WIDTH`/cycle, zero changes to `IQCL`/`MemIQCL`) for Phase 4, and defer `mask[IQSize]` to a dedicated `IQCL` slice.

3. **CA-3 — Misaligned Atomic Fault Codes (`5`/`7`) & `CMD_CBO_M` / `CBO_INVAL`→`CBO_FLUSH`:**
   - `config/nova_rv64.sail.json` and ACT4 `sail.json` pin `misaligned.exceptions.{amo,lrsc} = AccessFault` (`5`/`7`), and commit `307ead1` requires `CMD_CBO_M` + `CBO_INVAL`→`CBO_FLUSH` for Sv39/ACT4 compliance.
   - **Ruling (approved):** Adopt `5`/`7`, 4-valued `cmd ∈ {CMD_LD, CMD_ST, CMD_ATOM_W, CMD_CBO_M}`, and `CBO_INVAL`→`CBO_FLUSH` in `LoadUnitCL` / `StoreUnitCL` / `DtlbProbeV2CL` / `PSQ`, and queue the matching spec updates in `docs/queue.md`.

---

## 4. Plan Update Required

Update `docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md` to:
- Mark **S0** `Done` (pending CA-1..CA-3 rulings).
- Include **G0-STA-TLB** (StoreUnit STA s0→s1 `DtlbProbeV2CL` translation via `PSQ::alloc_tlb_txn`) explicitly in **S1**, and **G0-W3/W4** (LoadUnit s2 → RAR/RAW/PSQ forward_query + StoreUnit STA s1 → RAW site-1 + StoreSet `mark_store_addr_ready`) explicitly in **S1/S4/S6**.

---

## 5. Additional Functional Bypasses / Workarounds vs. LSQv2 Spec (Full Subsystem Audit)

Beyond G0–G7, auditing all 13 `src/cl/lsq_v2/` modules against `docs/spec/block/LSQv2_*.md` found the following major functional bypasses (note `parent.rs:1915` explicitly silences 6 declared-but-uncalled child callers):

| Bypass ID | Affected Path | Spec Mechanism | Current State on `94431e0` | Phase 4 Disposition |
|---|---|---|---|---|
| **B-1** | Both (scalar + vector) | `LoadRedirectFilter` (`c_lu_redir`, Parent §3.2 order 3b) | `c_lu_redir` is bound but **never called** in `parent.rs`. In-flight `LoadUnit` s0/s1/s2/s3 passes are not killed by `LoadRedirectFilter` on squash. | **Fix in S4** |
| **B-2** | Both (scalar + vector) | `LRQ` residency & replay loop (`generation_alloc`, `c_lrq_enq`, `lrq_reissue`) | `c_lrq_enq` is **never called** in `parent.rs`; `LoadUnitCL` stamps `lrq_entry_id = lq_idx` directly without `LRQ::generation_alloc`. Replay causes (`C_TM`, `C_FF`, `C_SMF`, `C_SO`, `C_ST`, `C_MA`, `C_DM`, `C_RAR`, `C_RAW`) are not active end-to-end. | **Fix in S1/S4/S6** |
| **B-3** | Scalar | Cross-line / cross-page scalar split load (`LoadUnit` §3.6) | `load_unit.rs:1344` builds a single-line `bank_map` with `is_frag1 = false`; never splits line-crossing scalar loads into low+high cflows or merges halves. | **Fix in S1** |
| **B-4** | Both (scalar + vector) | `LoadUnit` s2 ordering gate (`C_SO`, `C_ST`, `C_MA`, NC LR `excl_in_flight`) & s1 IO/device / NC LR commit-gate diversion (`LoadUnit` §3.2 #5, §3.3) | `load_unit.rs:1050-1085` advances s2 straight to `pa_req_out` without evaluating `C_SO`/`C_ST`/`C_MA`/`excl_in_flight`, and s1 never diverts IO/device or NC LR to the LRQ commit gate. | **Fix in S2** |
| **B-5** | Both (scalar + vector) | `StoreSetV2CL` prediction (`c_ss_check`) & `mark_store_addr_ready` (W4) | `c_ss_check` is **never called** in `parent.rs`; loads never query SSIT/LFST at dispatch (performance/speculation bypass; safe only with working RAW replay). | **Fix in S4 / S6** |
| **B-6** | Both (scalar + vector) | VIPT L1 VA probe & speculative early-complete (`fu_early_complete` / `fu_nack`, `DtlbProbeV2CL` `out_va_probe_{req,pa}`) | `out_va_probe_req` and `out_va_probe_pa` are grounded to `LsqV2InternalSinkCL` (`core_adapter.rs:3137-3138`); `LoadUnitCL` does not emit `fu_early_complete` or `fu_nack`. | **Defer to L1D-1 / B63** (performance-only; functionally safe without early wakeup) |
| **B-7** | Scalar + Vector | `WD_FORM_PARK` (STD-before-STA) & PSQ-full `replay_search` / NSQ re-promotion | `PSQ` implements `WD_FORM_PARK` and `replay_search`, and `Parent` holds `state_nsq`, but neither `StoreUnitCL` nor `Parent` invokes `WD_FORM_PARK` or `replay_search` yet. | **Fix `WD_FORM_PARK` in S1**; gate PSQ-full replay-search in S4/S6 |
| **B-8** | Both | `tlbi_sync_comp` walk check (`c_dtlb_walk_done`) | `c_dtlb_walk_done` is **never called** in `parent.rs`. | **Owned by `docs/queue.md` B60** (external TLBI) |
