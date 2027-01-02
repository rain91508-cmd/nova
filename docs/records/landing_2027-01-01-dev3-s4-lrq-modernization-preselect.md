---
kind: landing
date: 2027-01-01
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S4
blocks: [LSQv2_LoadQueueReplay, LSQv2_LSQParentCL]
supersedes: []
---

# DEV3-S4 Landing — `LRQ` Modernization & Banked Preselection

Landed `DEV3-S4` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `2eafc5e` (`main`).

## Ruling Source
* Human-ruled `2027-01-01` (`LSQ-33` LRQ half, `LSQ-38`, `LSQ-39`, `LSQ-45`, `LSQ-46` LRQ half, `LSQ-69` `C_SMF_SNAP`, `LSQ-70` `¬tlb_echo_pending`, `LSQ-78`/`LSQ-82` `eff_blocking`/`eff_head_gated`, `LSQ-81`/`LSQ-86` `C_ST_FENCE`, `LSQ-87` direct-decoded `tlb_hint` + cause fold + `state_walk_fault_detail`, `LSQ-92`, `LSQ-95` `C_PSQ_BANK`).

## Changes Made
* **`src/cl/lsq_v2/lrq.rs`:**
  * Folded `C_SMF_SNAP = 12`, `C_ST_FENCE = 13`, and `C_PSQ_BANK = 14` (`blocking = false`, Class-2 breaker exempt) into the 4-bit `cause` set (`LSQ-69`, `LSQ-81`, `LSQ-86`, `LSQ-87`, `LSQ-95`).
  * Deleted `LrqEntry.tlb_hint_id` (−360 bits) and direct-decoded `translate_result.tlb_hint` to `entries[tlb_hint]` (rejecting `>= LRQ_SZ`, gated on `allocated && tlb_echo_pending && cause == C_TM`) (`LSQ-87`).
  * Replaced per-entry `walk_fault: FaultInfo` with 1-bit `walk_fault: bool` + per-thread `state_walk_fault_detail[tid]` (oldest-wins by `lq_idx`, ties by `lrq_idx`), `walk_fault_gated` selection term, and broadcast detail-loss clear on record consumption/kill (`LSQ-87`).
  * Added `mb_fs_idx` on `LrqEntry`, `LrqGenItem`, and `LrqReissueItem` (`LSQ-33`).
  * Added W53 `pass_kill_settled` kill-window hold (`kill_settlement_enable` mode: `squash_cancel` / `replay_kill` sets `C_KILLED` without clearing `scheduled`/`pass_in_flight`; physical free waits until both pass bits and both echo bits clear) (`LSQ-45`).
  * Implemented `C_ST_FENCE` cause-muxed fence wake (`!fence_hold_valid || is_not_before(fence_hold_vsq_id, block_ref)`), `C_SMF_SNAP` wake (`is_not_before(resp_frontier, block_ref)`), per-bank `rar_bank_full` / `raw_bank_full` wakes, `¬tlb_echo_pending` candidate/recheck term (`LSQ-70`), and unified `eff_blocking`/`eff_head_gated` (`ord_dev_grant` for `ELEM_COMMITTED`, `LSQ-78`/`LSQ-82`).
  * Split selection and fire into 2-cycle banked preselection (`state_reissue_candidate[LOAD_PORTS]`, identity-only, `s0_busy_mask` hold without RR update, `C_DM` drop-on-ready-fall, RR update on actual fire only) and breaker preselection (`state_breaker_candidate`) (`LSQ-38`, `LSQ-39`, `LSQ-46`).
* **`src/cl/lsq_v2/parent.rs`:** Populated new `LrqStatusTick` fields (`resp_frontier`, `fence_hold_*`, `ord_dev_*`, `rar_bank_full`, `raw_bank_full`, `s0_busy_mask`).
* **`tests/lsqv2_queues.rs` & `tests/lsqv2_uvm.rs`:** Added `DEV3-S4` directed and UVM tests covering parity depth 60, out-of-range `tlb_hint` 60–63 drop, oldest-wins `state_walk_fault_detail` + detail-loss re-translate, W53 `pass_kill_settled` kill-window hold, `F1 -> F2` same-edge `C_ST_FENCE` wake, `C_SMF_SNAP`, `C_PSQ_BANK` + `s0_busy_mask` hold, `ord_dev_grant` unified `eff_blocking`/`eff_head_gated`, and `C_DM` drop-on-ready-fall.

## Verification
* `cargo test --release --locked --test lsqv2_queues`: **PASS** (8/8).
* `cargo test --release --locked --test lsqv2_uvm dev3_s4`: **PASS** (1/1).
* `python3 tools/lint-generated.py`: **PASS**.
* `/home/peng-chen/repo/ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 new diagnostics** in `lrq.rs` and touched `parent.rs` lines (exits 101 solely on pre-existing untouched repo-wide `overflow-checks` / raw-pointer diagnostics).
* Not run here: full `lsqv2_uvm`, ACT4, `riscv-tests` (deferred to CI).
