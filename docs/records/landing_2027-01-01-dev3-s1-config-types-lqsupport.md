---
kind: landing
date: 2027-01-01
topic: lsqv2-spec-conformance-series3
queue-id: DEV3-S1
blocks: [LSQv2_Block, LSQv2_LQSupport, LSQv2_MergeBuffer, LSQv2_VirtualStoreQueue]
supersedes: []
---

# DEV3-S1 Landing — Config, Parameters, Types (4 KB PMA) & `LQSupport` FreeList

Landed `DEV3-S1` from `docs/plans/2027-01-01-lsqv2-spec-conformance-implementation-plan.md` against spec baseline `2eafc5e` (`main`).

## Ruling Source
* Human-ruled `2027-01-01` (`LSQ-13`, `LSQ-23`–`25`, `LSQ-35`, `LSQ-41`, `LSQ-56`–`57`, `LSQ-67`, `LSQ-73`, `LSQ-82`, `LSQ-87`, `LSQ-91`, `LSQ-95`; `DEV2-S10` LQSupport half).

## Changes Made
* **`src/cl/lsq_v2/config.rs`:**
  * Updated `UOP_NUM_MAX = 64`, `PARITY_LRQ_SIZE = 60`, added `SEGMENT_CHUNK_SLOTS = 8` and `COMPLETION_CREDIT_FLOOR_PER_THREAD = 9`.
  * Added all banking (`PsqBanks = 2`, `PsqDataReadPortsPerBank = 2`, `RawBanks = 4`, `RawBankPorts = 2`, `RawSettleGroupDepth = 8`, `RarBanks = 4`, `RarBankPorts = 2`, `SsitBanks = 4`, `SsitBankPorts = 4`, `LfstBanks = 4`, `LfstBankPorts = 4`), walk-chunk (`*WalkChunk = 16`, `PsqCleanNodesPerCycle = 4`), forwarding (`ForwardHashBits = 10`, `ForwardSelectWidth = 8`), pool (`FaultRecordEntries = 32`, `CompletionQueueEntries = 32`, `DtlbTrackerEntries = 16`, `SlowWalkChannels = 1`), fairness/retry (`MaxDrainDenials = 4`, `MaxDepRetries = 4`, `ALLOC_GEN_W = 4`), and `store_set_enable = true` constants and fields on `LsqV2Config`.
  * Updated `LsqV2Config::validate()` to enforce all `Block §2.6` constraints (SMT floors `8×NT` MB / `9×NT` power-of-two CQ / `NT×MaxFlowNum` LRQ, banking divisibility and port bounds, `RawSettleGroupDepth ≥ P0Slots + 4`) and dropped the retired `RARSize`/`RAWSize`/`LRQSize` `% free_width == 0` check (`LSQ-56`).
* **`src/cl/lsq_v2/types.rs`:** Added `Block §2.5` 4 KB page-aligned PMA region invariant (`(r.base & 0xFFF) == 0 && (r.size & 0xFFF) == 0`) to `PmaTable::from_slice`.
* **`src/cl/lsq_v2/lq_support.rs`:** Removed `SIZE % FREE_WIDTH == 0` from `FreeListState::initialized()` (supporting banked depths 14, 3, 6); added `fl_commit_step_ex` returning partial free-group drained `EntryMask` and rejecting same-cycle newborn frees (`FL-1`); added `can_allocate_prior`/`allocate_slot_prior` forwarding `prior_confirmed` on `LqFreeListCL`.
* **`src/cl/lsq_v2/merge_buffer.rs` & `src/cl/lsq_v2/vsq.rs`:** Updated `MergeBufferCL` floor assert to `MB_SZ >= SEGMENT_CHUNK_SLOTS * NT` (`8 * NT`) and implemented manual `Default` for `VsqGrantReq` at `UOP_NUM_MAX = 64`.
* **`tests/lsqv2_foundations.rs` & `tests/lsqv2_uvm.rs`:** Added red-first TDD tests and UVM banked FreeList scoreboard + config/PMA sweep coverage.

## Verification
* `cargo test --release --locked --test lsqv2_foundations --test mmu_pma`: **PASS** (18/18 + 18/18).
* `cargo test --release --locked --test lsqv2_uvm dev3_s1`: **PASS** (2/2).
* `/home/peng-chen/repo/ratchet/compiler/check.sh --manifest-path Cargo.toml`: **0 diagnostics** in all DEV3-S1 files (`config.rs`, `types.rs`, `lq_support.rs`, `merge_buffer.rs`, `vsq.rs`); exits 101 solely on pre-existing untouched repo-wide `overflow-checks` / raw-pointer diagnostics.
* Not run here: full `lsqv2_uvm`, ACT4, `riscv-tests` (deferred to CI).
