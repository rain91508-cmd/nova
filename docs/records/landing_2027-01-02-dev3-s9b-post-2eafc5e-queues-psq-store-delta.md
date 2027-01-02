---
kind: landing
date: 2027-01-02
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S9b
blocks: [LSQv2_Block, LSQv2_VirtualStoreQueue, LSQv2_LoadQueueRAR, LSQv2_LoadQueueReplay, LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit, LSQv2_VectorLSQ]
supersedes: []
---

# DEV3-S9b Landing — Post-`2eafc5e` Queue, `PSQ` & Store-Path Delta (`LSQ-100`–`LSQ-149`)

Landed `DEV3-S9b` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `f2b5a88` (`LSQ-145`–`LSQ-149`).

## Ruling Source
* `LSQ-100`–`LSQ-101`, `LSQ-106`–`LSQ-108`, `LSQ-112`, `LSQ-115`–`LSQ-116`, `LSQ-118`, `LSQ-121`–`LSQ-123`, `LSQ-128`–`LSQ-130`, `LSQ-133`–`LSQ-136`, `LSQ-138`–`LSQ-140`, `LSQ-142`, `LSQ-144`, `LSQ-146`, `LSQ-147` (LRQ half), `LSQ-149`.

## Changes Made
* **`src/cl/lsq_v2/config.rs` & `src/cl/lsq_v2/vsq.rs`:**
  * Added `MAX_DATA_UOPS = 8` (RVV §7.8 `(nf+1)*max(1,data_EMUL) <= 8`) and `MAX_INDEX_BEATS = 64`; validated `PsqBanks in {2, 4}` and segment field count `<= MAX_DATA_UOPS`.
* **`src/cl/lsq_v2/rar.rs`:**
  * Deleted dead resident `RarEntry.uop_idx` (`LSQ-130`) and added live `RarQueryItem.is_multi_uop` (`LSQ-112`, `LSQ-118`) for inclusive vs. exclusive vector restart boundary computation.
* **`src/cl/lsq_v2/lrq.rs`:**
  * Moved `W53` `pass_kill_settled` from step `(0)` into step `(1)` after `squash_cancel`/`replay_kill` mark `C_KILLED` and before free evaluation; added step `(0)` mutual-exclusion asserts for same-cycle `echo_landed`/`echo_issued` (`LSQ-136`).
  * Implemented 3-way `W35` (`write_resolved_addr`) clearing active `scheduled`/`pass_in_flight` on scalar diversion and unsequenced vector `side_effect` park (`LSQ-146`), shared 12-bit `page_offset`, `uop.is_multi_uop`, 64-bit `route_slice`, and shared `delayed_route_buf` with 1-bit fair bank turn (`LSQ-115`/`118`/`121`/`128`/`133`).
  * Added `state_exc_scanner` (25b at 2T, `LRQ_SZ` IDLE code, independent FOF & trap level requests, 2-bit RR turn, 3-way fair bank turn holding denied `state_reissue_candidate`, post-event sample at cursor `i` with `j < i` terminal subtraction, and `uop_idx <= trap_bound` where `trap_bound = chunk_end_uop_idx` for segments, `LSQ-138`/`142`/`147`).
* **`src/cl/lsq_v2/psq.rs`, `src/cl/lsq_v2/store_unit.rs`, `src/cl/lsq_v2/load_unit.rs`, `src/cl/lsq_v2/parent.rs`:**
  * Replaced 16-bit `reuse_elem_mask` with 64-bit bank-indexed `bank_to_elem` / `reuse_bank_to_elem` using normalized `data_bytes` (`LSQ-100`/`106`/`115`/`140`).
  * Added N-bank (`PsqBanks in {2, 4}`) grant-before-offset steering, 5-tier write-grant matrix (`vstd_write_aged`, `pair_write_aged`, `protected_turn`), park reuse at 0 free rows, output-latch-gated `drain_reserve_bank`, phase-gated `addr_arrived_cnt <= ps_ls_elem_latched` assert, and empty-ordered bypass of `ord_validate` (`LSQ-101`/`107`/`108`/`116`/`122`/`129`/`134`).
* **`src/cl/lsq_v2/vector_lsq.rs`:**
  * Added 4-bit `vstd_free_credits` ledger (`free + promised + occupied == 8`), `ord_vstd_revoked` + `retreat_sweep_active` same-thread vector store dispatch backpressure, `vstd_owed` debt tracking, surviving-`G` partial-squash sweep clip (`VSTD_EV_SQUASH_SWEEP_CLIP`), and normalized `data_bytes`/`data_width_code` helpers (`LSQ-123`/`129`/`132`/`134`/`139`/`140`/`144`/`149`).
* **`tests/lsqv2_queues.rs`, `tests/lsqv2_store_vec.rs`, `tests/lsqv2_uvm.rs`:**
  * Added directed and UVM coverage for `LSQ-136` same-cycle squash+W53, `LSQ-146` 3-way W35, `LSQ-138`/`142`/`147` `state_exc_scanner`, `delayed_route_buf`, `bank_to_elem` permutations & unequal widths, 4-bank PSQ steering, 5-tier write arbitration, RAR live `is_multi_uop`, and `vstd_free_credits`/`LSQ-149` partial-squash conservation.

## Verification
* `cargo test --release --locked --test lsqv2_queues`: **PASS** (10/10).
* `cargo test --release --locked --test lsqv2_store_vec`: **PASS** (13/13).
* `cargo test --release --locked --test lsqv2_pipelines`: **PASS** (4/4).
* `cargo test --release --locked --test lsqv2_uvm dev3_s9b`: **PASS** (1/1).
* `python3 tools/lint-generated.py`: **PASS**.
* `../ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 new diagnostics** in any modified `lsq_v2` files (only 4 pre-existing lines).
