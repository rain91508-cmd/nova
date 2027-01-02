---
kind: landing
date: 2027-01-02
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S9
blocks: [LSQv2_LoadUnit, LSQv2_StoreUnit, LSQv2_PhysicalStoreQueue, LSQv2_LSQParentCL]
supersedes: []
---

# DEV3-S9 Landing — Ordered Indexed Segments (Load & Store) & Chunk-Boundary `vstart` Restart

Landed `DEV3-S9` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `2eafc5e` (`main`).

## Ruling Source
* Human-ruled `2027-01-01` (`LSQ-15`, `LSQ-51`, `LSQ-53`, `LSQ-65`, `LSQ-71` LSQ half, `LSQ-72`, `LSQ-77`–`78`, `LSQ-82`–`83` sequencer half, `LSQ-88`–`89`, `LSQ-94`, `LSQ-99` `reuse_elem_mask`).

## Changes Made
* **`src/cl/lsq_v2/load_unit.rs`:**
  * Added `LSQ-15` indexed operand beat fields (`idx_beat_idx: u8`, `idx_beat_last: bool`) on `VecExecLoadReq`.
  * Added 94-bit logical `OrdPaPair` (`{offset, ppn0, mt0, ppn1, mt1}`), 2-bit `DEV_PHASE_{IDLE, PREVAL, ELEM_COMMITTED}`, per-thread `state_ord_seq[tid]` (`LoadOrdSeqState`), and `vec_retry_ordered[tid]`:
    * ROB-head claim (`claim_ord_load`) for ordered loads and `vec_retry_ordered[tid]` (`retry_mode = 1`, owner `fs_idx`-bound, FOF `vl_new` vacuous-suffix lift with 0 accesses).
    * Device pre-validation (`ord_load_step`: fault on any field aborts with 0 device reads; all-fields-valid enters `ELEM_COMMITTED` and sets sticky `chunk_dev_committed = 1`).
    * Sticky `chunk_dev_committed` cleared solely on accepted final-field retirement or repaired synchronous trap at `vstart = e` (preserved across interrupts/TLBI before retirement).
* **`src/cl/lsq_v2/store_unit.rs`:**
  * Added `LSQ-15` `idx_beat_idx` / `idx_beat_last` on `VecExecStoreReq`.
  * Narrowed `VstdRecord.reuse_elem_set` (`[u8; 16]`) to 16-bit `reuse_elem_mask: u16` (−384b, `LSQ-99`).
  * Added per-thread 19-bit dispatch-latched `state_ord_store_fence[tid]` (`set_ord_store_fence`, cleared on `ord_drained`, covering squash, or empty `vsoxseg` chunks `vl = 0` / all-masked / below `vstart`), dispatch-time `vstd_credits` (`nf + 1` reserved without seizing physical `vstd` slots), and core-wide ROB-head `state_ord_store_seq` (`16 × OrdPaPair`, `ord_store_active[tid]`).
* **`src/cl/lsq_v2/psq.rs` & `src/cl/lsq_v2/parent.rs`:**
  * Narrowed `PsqWriteAddrResp.reuse_elem_set` to `reuse_elem_mask: u16` and updated `parent.rs` `c_su_vstd` / `VstdDeliveredReq` wiring.
  * Added `PSQ §3.5a` `ord_bypass` (`submit_ord_bypass`, `ack_ord_bypass`, `ord_bypass_draining[tid]` exposed on `PsqFrontiers` and ORed into `has_stores_to_wb[tid]` / `iew_has_stores_to_wb[tid]` without decrementing `state_stores_to_wb`).
* **`tests/lsqv2_store_vec.rs`, `tests/lsqv2_pipelines.rs`, `tests/lsqv2_integration.rs`, `tests/lsqv2_uvm.rs`:** Updated `VecExecLoadReq`/`VecExecStoreReq`/`reuse_elem_mask` literals and added `DEV3-S9` directed & 2T UVM tests covering `vloxseg` device pre-validation fault (0 device reads), sticky `chunk_dev_committed` across interrupt/TLBI, 2-chunk FOF vacuous suffix, empty `vsoxseg` fence/credit clear, `PSQ §3.5a` `ord_bypass` draining, and 2T 8-field `vsoxseg` `vstd_credits` + covering squash clear.

## Verification
* `cargo test --release --locked --test lsqv2_store_vec`: **PASS**.
* `cargo test --release --locked --test lsqv2_pipelines`: **PASS**.
* `cargo test --release --locked --test lsqv2_uvm dev3_s9`: **PASS**.
* `python3 tools/lint-generated.py`: **PASS**.
* `/home/peng-chen/repo/ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 new diagnostics** in `store_unit.rs`, `psq.rs`, `load_unit.rs`, `parent.rs`.
* Not run here: full `lsqv2_uvm`, ACT4, `riscv-tests` (deferred to CI).
