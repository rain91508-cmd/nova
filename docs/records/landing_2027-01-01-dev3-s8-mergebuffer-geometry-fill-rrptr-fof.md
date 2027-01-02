---
kind: landing
date: 2027-01-01
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S8
blocks: [LSQv2_MergeBuffer, LSQv2_VectorLSQ]
supersedes: []
---

# DEV3-S8 Landing — `MergeBuffer` Normalized Geometry, On-Demand Fill, Per-Thread `rr_ptr` PE & FOF Durability

Landed `DEV3-S8` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `2eafc5e` (`main`).

## Ruling Source
* Human-ruled `2027-01-01` (`LSQ-11`, `LSQ-32`–`33`, `LSQ-52`, `LSQ-57`, `LSQ-61`, `LSQ-68`, `LSQ-71`, `LSQ-74`, `LSQ-80`, `LSQ-85`, `LSQ-87`, `LSQ-91`, `LSQ-93`, `LSQ-96`, `LSQ-98` MergeBuffer halves, `DEV2-S9`).

## Changes Made
* **`src/cl/lsq_v2/merge_buffer.rs`:**
  * **Normalized geometry & hot/cold split (`LSQ-52`, `LSQ-87`, `LSQ-93`, `LSQ-96`):** Deleted `old_vd[16]`, `sext`, `vma`, `ns_ls_elem`, `elem_valid`, `ctx_arrived`, `e_first`, per-slot `fault_info: FaultInfo`, and `DEV2-S8` EEW→SEW conversions; narrowed `field_idx` to 3b; precomputed static `mask_bits := arch_mask ∩ [vstart, vl) ∩ chunk` once at `vec_exec_context`; added `tid` to `MbCflowBeatItem`, `MbCflowFaultItem`, and `MbFillWriteReserved` with `(tid, entry_id)` filtering on all arrivals, merges, faults, and fills.
  * **On-demand VRF fill & `s4` schedule (`LSQ-80`, `LSQ-85`, `LSQ-91`, `LSQ-96`, `DEV2-S9`):** Latched `prev_vec_reg` at `alloc_slot` (skipping fill when `prev_vec_reg == dest_vec_reg`); added clock-gated `vrf_fill_read` (1/cycle, oldest `fill_pending`), `fill_vs_pl2_rr` (toggled only on actual service), `state_fill_write_reserved`, and `s4_write_throttle_c1`; closed `DEV2-S9` same-cycle beat merge and owner squash-clear of `staged_vrf_writes`.
  * **Fault record (`FAULT_RECORD_ENTRIES = 32`) & FOF durability (`LSQ-11`, `LSQ-32`, `LSQ-68`, `LSQ-98`):** Sized `instr_fault_state[32]` with `sib_remaining_dispatch`, `sib_unsettled`, `detail_missing`, 3b `next_release_chunk` chunk finality gate, and durable `alias_old_mask[64]`; added per-thread oldest-wins `state_fault_detail[tid]` (`detail_missing` re-latch squash), post-slot-free `set_retry_fault(tid, fs_idx, ...)`, and `state_carrier_info[tid]` FOF serialization with lowest-`field_idx` carrier tie-break.
  * **Completion queue (`COMPLETION_QUEUE_ENTRIES = 32`) & per-thread `rr_ptr[tid]` PE (`LSQ-33`, `LSQ-61`, `LSQ-74`, `LSQ-91`):** Sized `completion_q[32]` with `state_completion_credits`, paced `<= 3/cycle` enqueue, local squash purge, shared 32b parallel masked/unmasked PE `pe32_cyclic` with per-thread 5b `rr_ptr[tid]` (boost off), `R = 1` VLQ live recheck, WB credit check, W5 atomic deferral, and `preselected_fault_slot`.
* **`src/cl/lsq_v2/parent.rs`:** Updated `MbAllocSlotReq`, `MbExecContextReq`, `MbCflowBeatItem`, and `MbCflowFaultItem` call sites.
* **`tests/lsqv2_store_vec.rs` & `tests/lsqv2_uvm.rs`:** Updated existing `MergeBuffer` tests to normalized `LSQ-52` geometry and added `DEV3-S8` directed & 2T SMT UVM tests (on-demand fill + `s4_write_throttle_c1`, `DEV2-S9` same-cycle beat merge & owner squash-clear, post-free `set_retry_fault`, 2T `rr_ptr[tid]` PE replenishment `<= 32` turns, cross-thread `(tid, entry_id)` isolation, `next_release_chunk` + `alias_old_mask`, and `detail_missing` eviction).

## Verification
* `cargo test --release --locked --test lsqv2_store_vec`: **PASS**.
* `cargo test --release --locked --test lsqv2_uvm dev3_s8` & `dev2_s8`: **PASS**.
* `python3 tools/lint-generated.py`: **PASS**.
* `/home/peng-chen/repo/ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 diagnostics** in `merge_buffer.rs`.
* Not run here: full `lsqv2_uvm`, ACT4, `riscv-tests` (deferred to CI).
