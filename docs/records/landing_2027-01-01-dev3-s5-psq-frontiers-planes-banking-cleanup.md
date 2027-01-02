---
kind: landing
date: 2027-01-01
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S5
blocks: [LSQv2_PhysicalStoreQueue]
supersedes: []
---

# DEV3-S5 Landing — `PSQ` Exclusive Frontiers, Dual Counter Planes, Chunked Cleanup & Banking

Landed `DEV3-S5` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `2eafc5e` (`main`).

## Ruling Source
* Human-ruled `2027-01-01` (`LSQ-29` PSQ presearch, `LSQ-35` chunked `redirect_clean`, `LSQ-36` `§3.9` preselection, `LSQ-37` chunked `window_cancel`, `LSQ-49` exclusive-`F` frontiers, `LSQ-50`, `LSQ-66` dual monotonic beat planes + summary counters, `LSQ-67` chunked walks & ready flags, `LSQ-73` 4-bit `alloc_gen`, `LSQ-74` PSQ half, `LSQ-79` PSQ half, `LSQ-84` `detached_free_cursor` + banked write budget, `LSQ-90` physical-free credit conservation).

## Changes Made
* **`src/cl/lsq_v2/psq.rs`:**
  * Migrated all 6 published frontiers (`st_addr_ready`, `data_ready`, `drain`, `visibility`, `retire_ready`, `resp_frontier`) and `psq_cmt_ptr` from `min-1` to **exclusive first-unproven `F`** (`is_not_before(F, S)` snapshot, `is_after(F, X)` named-store), with stored chunked walks at `PsqWalkChunk = 16`, O(1) `state_marked_range` jump, and `state_dealloc_ptr` clamp (`LSQ-49`, `LSQ-67`, `LSQ-79`).
  * Added per-VSQ-key summary counters (`valid_addr_cnt`, `data_valid_cnt`, `raw_settled_cnt`) and 3 decoded 1-bit ready flags (`addr_rdy`, `data_rdy`, `raw_rdy`; no stored `resp_rdy`), eliminating linked-list pointer chasing across all 7 frontier walks (`LSQ-66`, `LSQ-67`).
  * Split response tracking into dual monotonic planes `beats_accepted[(tid, vsq_id)]` and `beats_responded[(tid, vsq_id)]` plus `resp_sealed`, exporting derived `is_resp_complete` (`resp_sealed && beats_accepted == beats_responded`) (`LSQ-66`, `LSQ-79`).
  * Partitioned the entry pool into `PsqBanks = 2` bank-rotated FreeLists (`bank_free_lists[PSQ_BANKS]`) with `PSQ_BANK_WRITE_BUDGET = 3` (`3W`/bank at parity, fallback to other bank, `bank_stalled` distinct from `free_list_empty`) and widened `alloc_gen` to 4 bits (`modulus 16 > P0_SLOTS + 4 = 8`) (`LSQ-73`, `LSQ-84`).
  * Implemented chunked `redirect_clean` (`state_redirect_clean[tid]` + `clean_node_cursor`), chunked `window_cancel` (`state_window_cancel[tid]` bitmap + `window_node_cursor`), and interlocked `detached_free_cursor` for `> PsqCleanNodesPerCycle` (4) victim replay-free and self-replay tails, sharing one aggregate `PsqCleanNodesPerCycle = 4` budget and enforcing exact physical-free credit conservation (`outstanding + detached_debt + free_credits == PSQCredits`) (`LSQ-35`, `LSQ-37`, `LSQ-67`, `LSQ-74`, `LSQ-84`, `LSQ-90`).
  * Implemented 2-cycle `s0 -> s1` victim presearch (`replay_presearch_s0`, `state_presearch`, 1 false-empty rescan then self-replay) and `§3.9` preselection (`state_reissue_candidate`, `state_deferred_candidate[DEFERRED_FIRE_PORTS]`, stale-drop without RR advance) (`LSQ-29`, `LSQ-36`).
* **`tests/lsqv2_store_vec.rs` & `tests/lsqv2_uvm.rs`:** Updated `dev2_s2` frontier assertions to exclusive `F` and added `DEV3-S5` directed and UVM tests covering exclusive-`F` AMO self-exclusion worked trace, summary counters & 3 decoded ready flags, dual monotonic `beats_accepted`/`beats_responded` planes + `resp_frontier`, 16-node victim + 16-node self-replay `detached_free_cursor` credit conservation & interlock, `window_cancel` chunked walk, `s0` false-empty rescan, and `§3.9` preselection stale drop.

## Verification
* `cargo test --release --locked --test lsqv2_store_vec`: **PASS** (8/8).
* `cargo test --release --locked --test lsqv2_uvm dev3_s5`: **PASS** (1/1).
* `python3 tools/lint-generated.py`: **PASS**.
* `/home/peng-chen/repo/ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 diagnostics** in `psq.rs` (exits 101 solely on pre-existing untouched repo-wide `overflow-checks` / raw-pointer diagnostics).
* Not run here: full `lsqv2_uvm`, ACT4, `riscv-tests` (deferred to CI).
