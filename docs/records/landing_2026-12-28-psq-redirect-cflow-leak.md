---
kind: landing
date: 2026-12-28
topic: lsqv2-vector-lsu-cutover
queue-id: none
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_LSQParentCL]
supersedes: []
---

# PSQ redirect_clean late-cflow entry leak & multi-cflow drain completion guard

Status: **landed.** Baseline `286c0f7`.

Owner direction, 2026-12-28: fix RV64GCV ACT4 Bucket 5 (`Vls` `EEW == SEW` multi-cflow vector store deadlocks, e.g., `Vls64-vssseg2e64.v-00.elf`) and record the landing per `hw-dev` skills.

## Defect classification

Model defects in `PhysicalStoreQueueCL` (`src/cl/lsq_v2/psq.rs`) and `LsqV2ParentCL` (`src/cl/lsq_v2/parent.rs`):

1. **PSQ entry leak on squashed multi-cflow vector stores:** When `PSQ::redirect_clean` canceled an in-flight multi-cflow store (`vsq_pos >= vsq_snap_pos`), it freed cflow 0 and cleared `sta_done` / `link_head`, but left `uop_meta[mi].live = true` and `replay_freed = false` until `cancel_return` arrived on the following cycle. A late cflow 1 still in `StoreUnit.sta_s1` then passed `PSQ::write_addr`'s `live && !replay_freed` check, allocated a PSQ slot, and was orphaned when `cancel_return` cleared `live = false` without freeing `link_head`. After ~10 squashed multi-cflow stores, all 16 `MINIMAL_PSQ_SIZE` slots were leaked, causing `PSQ::write_addr` to reject subsequent cflows, dropping `VSQ::set_executed` and deadlocking the core.
2. **Premature multi-cflow drain notification:** `StoreUnitCL` sets `is_release_call = is_first` on cflow 0, latching `sta_done = true` and `ps_ls_elem_latched = ps` before remaining cflows arrive. `PSQ::commit_state` (step 8) and `is_uop_globally_drained` checked `next_link == PSQ_IDX_NONE` without requiring `addr_arrived_cnt >= ps_ls_elem_latched`.
3. **Stale `state_nsq` entries:** `LsqV2ParentCL::commit_state` drained `fb_vsq_free` without clearing retired/freed slots in `state_nsq`.

## Sites changed

* `src/cl/lsq_v2/psq.rs`:
  * `redirect_clean`: set `replay_freed = true` and `addr_arrived_cnt = 0` on canceled `uop_meta` entries so late in-flight cflows from `StoreUnit.sta_s1` are rejected by `write_addr`.
  * `cancel_return`: defensively walk and free any remaining `!can_wb` entries on `uop_meta[mi].link_head` (returning `free_list` slots) before clearing `live = false`.
  * `uop_drained_out` (step 8) and `is_uop_globally_drained`: require `sta_done && addr_arrived_cnt >= ps_ls_elem_latched` before declaring a multi-cflow uop drained.
* `src/cl/lsq_v2/parent.rs`:
  * Clear matching retired/freed entries from `state_nsq` when draining `fb_vsq_free`.
* `tests/lsqv2_store_vec.rs`:
  * Added mechanical regression test `psq_redirect_clean_blocks_late_cflow_entry_leak` reproducing `write_addr` (cflow 0) -> `redirect_clean` -> late `write_addr` (cflow 1) -> `cancel_return` and asserting `stores_in_flight == 0`, `free_credits == 24`, and `free_list.count == 16`.

## Verification

* **Unit tests (Nova CL, release, cosim off):**
  * `cargo test --release --locked --test lsqv2_foundations --test lsqv2_queues --test lsqv2_ledgers --test lsqv2_store_vec --test lsqv2_pipelines --test lsqv2_integration` — **34 passed, 0 failed** (including new `psq_redirect_clean_blocks_late_cflow_entry_leak`).
* **Sail `--cosim` (`nova_run --release`, `sail_riscv_sim` 0.16, `config/nova_rv64.sail.json`, `--max-cycles 1500000`, cosim on):**
  * **5/5** heavy multi-cflow `Vls64` store ELFs **PASS Green (0 mismatches, `exit=Some(1)`)**:
    * `Vls64-vssseg2e64.v-00.elf`
    * `Vls64-vssseg4e8.v-00.elf`
    * `Vls64-vsseg8e8.v-00.elf`
    * `Vls64-vsoxseg4ei8.v-00.elf`
    * `Vls64-vsuxseg4ei8.v-00.elf`
* **Ratchet compiler check:** `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` — **PASS** (`exit 0`).
* **Record index gate:** `python3 tools/record_index.py` — **PASS** (`exit 0`).
* **Not yet run locally:** Full 2,839-ELF ACT4 suite across `Vls8`/`Vls16`/`Vls32`/`Vls64` (deferred to GitHub Actions `nova-ci.yaml` after commit/push).
