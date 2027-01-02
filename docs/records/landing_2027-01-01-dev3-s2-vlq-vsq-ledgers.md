---
kind: landing
date: 2027-01-01
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S2
blocks: [LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue, LSQv2_LSQParentCL]
supersedes: []
---

# DEV3-S2 Landing — `VLQ` & `VSQ` Ledger Modernization

Landed `DEV3-S2` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `2eafc5e` (`main`).

## Ruling Source
* Human-ruled `2027-01-01` (`LSQ-14`, `LSQ-27` VLQ half, `LSQ-30`, `LSQ-35`, `LSQ-50`, `LSQ-53`, `LSQ-58`, `LSQ-66` VLQ/VSQ halves, `LSQ-72`, `LSQ-76`, `LSQ-78` VSQ `state_chunk_auth`, `LSQ-81`, `LSQ-92`, `LSQ-97`, `LSQ-98`, `LSQ-99` `VLQ.retired` deletion).

## Changes Made
* **`src/cl/lsq_v2/vlq.rs`:**
  * Deleted `VlqEntry.retired` (−120 bits at parity) and range write-enable (`LSQ-99`), updating `pop_by_retire_pos` to exempt younger completed loads behind an older held head (`LSQ-98`).
  * Integrated dispatch `entry_marks` (`VlqEntryMarks`: `sq_snap`, `ss_dep`, `aq_class`, `aq_ref`, `strictly_ordered`, `amo_sq_phys_idx`, `force_virt`, `load_execute`, `amo_std_done`, `pair_live`) initialized with `pair_live = true, amo_std_done = false`, with combinational `entry_marks` read and W18c `set_amo_std_done` / `set_pair_live` (`LSQ-27`).
  * Added split W50a/W50b modular live-cflow counters (`cflow_births`, `cflow_returns`, `cflow_gen_done`, same-pass birth suppression, zero-count close) alongside legacy `deliver_lq_free_edge` compatibility until `DEV3-S10` (`LSQ-30`, `LSQ-58`, `LSQ-66`).
  * Added separate physical slot cursors `state_enq_slot` / `state_deq_slot` (`ADR-0014`, VLQ120 wrap-safe), `state_marked_range[NT]`, and `VLQ_WALK_CHUNK = 16` bound on dequeue scan (`LSQ-14`, `LSQ-35`).
* **`src/cl/lsq_v2/vsq.rs`:**
  * Shrunk `VsqEntry.fault` from per-entry `VsqFaultRec` (`FaultInfo`) to 1-bit `bool` + single per-thread `state_fault_detail[tid]` (oldest-wins, cleared on covering cancel).
  * Added `resp_sealed` (born set for `ns_ls_elem == 0` placeholders, set on `uop_drained` and zero-participation `set_executed`, gated on trigger (a)) while preserving W36/W37 compatibility until `DEV3-S5` migrates `psq.rs` to dual beat planes.
  * Added `validated`, `nf`, `fence_need_ld`/`fence_need_st`, `set_validated` range broadcast + fault detail offer, `state_fence_hold[tid]` (stalling younger FENCE, clearing on both `need_ld` and `need_st`), `state_chunk_auth[tid]` + Conjunct 5 segment chunk validation and oversized-chunk resident-prefix head grant, `state_marked_range[tid]` with O(1) retire-walk jump, `VSQ_WALK_CHUNK = 16` walk/dealloc pacing, `store_trap_vstart_floor` (`max(incoming_vstart, chunk_base)`), and `is_atomic` on `VsqRobLookupResp` for composed coherent head AMO W45 coverage.
* **`src/cl/lsq_v2/parent.rs`:** Wired `VLQ_ENQ_ITEM_EMPTY` default marks, `nf`/`fence_need_ld`/`fence_need_st`, and `ld_wb_pos` on `VsqRetireWalkReq`.
* **`tests/lsqv2_ledgers.rs`, `tests/lsqv2_integration.rs`, `tests/lsqv2_uvm.rs`:** Added `DEV3-S2` directed and UVM tests covering VLQ120 2-wrap slot cursor (`512 -> age 0, slot 32`; `1024 -> age 0, slot 64`), W50a/W50b split planes + zero-count close, `entry_marks` / W18c, `trap_vstart_floor`, oversized-chunk segment `chunk_auth` head grant, `state_marked_range` O(1) jump, `state_fence_hold` stall/release, and oldest-wins `state_fault_detail`.

## Verification
* `cargo test --release --locked --test lsqv2_ledgers`: **PASS** (8/8).
* `cargo test --release --locked --test lsqv2_uvm dev3_s2`: **PASS** (2/2).
* `python3 tools/lint-generated.py`: **PASS**.
* `/home/peng-chen/repo/ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 new diagnostics** in `vlq.rs`, `vsq.rs`, and touched `parent.rs` lines (exits 101 solely on pre-existing untouched repo-wide `overflow-checks` / raw-pointer diagnostics).
* Not run here: full `lsqv2_uvm`, ACT4, `riscv-tests` (deferred to CI).
