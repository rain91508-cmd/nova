---
kind: landing
date: 2027-01-01
topic: nova-lsqv2-revised-architecture
queue-id: LSQ-64..LSQ-70
blocks: [LSQv2_Block, LSQv2_PhysicalStoreQueue, LSQv2_LoadUnit, LSQv2_StoreUnit, LSQv2_VirtualStoreQueue, LSQv2_VirtualLoadQueue, LSQv2_LoadQueueReplay, LSQv2_LoadQueueRAW, LSQv2_LoadQueueRAR, LSQv2_MergeBuffer, LSQv2_StoreSetCL, LSQv2_LSQParentCL, L1DCache, PL2]
supersedes: [landing_2027-01-01-psq-data-readout-waive.md, landing_2027-01-01-ordered-segment-sequencer.md, landing_2027-01-01-resp-seal-owed.md, landing_2027-01-01-w50-split-planes.md, landing_2027-01-01-settle-group-fifo.md, landing_2027-01-01-awaiting-disposition.md, landing_2027-01-01-mb-optimized-reservation.md]
---

# LSQv2 Audit HW Refinement & Composition Closure (`LSQ-64`–`LSQ-70`)

Human-directed 2027-01-01 ("land your recommended fix with minimal possible HW cost and no or little performance reduction for common cases; only ask for info if really hard decision; continue, then commit and push"). Baseline Nova `253c10d` (`audit_2027-01-01-nova-lsqv2-landings-response.md` over `2716766`).

## Problem Context

The independent HW-guidelines audit of `LSQ-49`–`LSQ-63` (`audit_2027-01-01-nova-lsqv2-landings-response.md`) plus a follow-up sweep uncovered:

1. **PSQ `s2` 24-port data preselection (`LSQ-42`) & L1D `C1`/`C3`/`C4` misalignment (Comp 1):** Preselecting `3 × 8 = 24` 128-bit entries from `PSQ.data[64]` at `s2` cost 3,072 output bits, 196,608 bit-mux inputs (3.15M at `VLEN = 512`), and 3,072 preselect flops while still misaligning with `L1DCache C3 status / C4 fast data`.
2. **`LSQ-51` rare-case storage blowup & `LRQSize` deadlock on ordered device loads:** `vstd[8]` carried a ~6.9 Kbit per-element PA array (27.6 Kbits at `VLEN = 512`), `LRQ[60]` added 420–600b `ord_seq` + a 60-entry broadcast compare, and maximal 128-access ordered indexed segment device loads deadlocked `LRQSize = 60` because `LoadUnit §3.2 #5` withheld field-0 retire-ready until `gen_done`.
3. **Failing 6W/6R and 7W/7R counter arrays (`LSQ-50`, `LSQ-58`):** `PSQ.resp_owed[128]` (`W = R = 6, W·E = 768`), `VSQ.resp_sealed[128]` (`W = 6, W·E = 768`), and `VLQ.cflow_live_cnt[120]` (`W = R = 7, W·E = 840`) all exceeded `hw-design-guidelines` array write/read caps.
4. **Variable-depth PSQ linked-list chasing in frontier walks and cleanup:** `PsqWalkChunk = 16` frontier folds and `redirect_clean`/`window_cancel` walks could chase up to 64 linked PSQ nodes in one cycle.
5. **Redundant `VLQ[120]` cross-reads from MergeBuffer (`LSQ-61`) and RAR:** `MergeBuffer` widened VLQ reads to `R = 17, B = 16` (`R·E = 2,040, B·R = 272`) and `R = 32` on purge; `RAR` kept 96 indexed VLQ liveness reads (`R·E = 11,520`) despite same-pass W13 `squash_cancel`.
6. **Precision spec bugs & FO4 hazards (`LSQ-60`, `LSQ-59`, `LSQ-54`, `LSQ-63`):** `RAW §3.3 #6` under-specified P3 decrements as `3 STA / 1 deferred` when `4 × 2 = 8` contributors can finish at P3 in one cycle; `RAW`/`RAR` split mutually exclusive `revoke`/`disposition_done` into 6 decoders; `RAW §4` chained frontier/squash death-bitmap into same-cycle P1 CAM; `LRQ §3.2` ran a 540-endpoint `block_ref == sq_snap` compare; `PSQ §4` chained step 1–4 removals into step 7 selection; `StoreSetCL §3.1` required 28 full-PC comparators before SSIT.
7. **Held composition contracts:** Comp 2 (refill vs. queued departure release ordering), Comp 5 (multi-hart cacheable AMO/SC serialization), Comp 6 (FENCE Sbuffer coherence-drain sync), Comp 7 (`ADR-0008` uncached `order_id`), `¬tlb_echo_pending` on LRQ candidacy, and NC LR irrevocable PA accept.

## Mechanism Landed & Hardware Cost Delta

| Queue ID | Landed Mechanism | Hardware Delta (Parity) | Common-Case Perf |
|---|---|---|---|
| **LSQ-64** | **S4 winner forwarding readout + `C1`/`C3`/`C4` L1D alignment** (supersedes `LSQ-42`). `s2` selects metadata only; `s3` settles outcome, latches `winner_ps_idx` + `winner_pin`, and captures L1D `C3` status unconditionally into `c3_status_sink`; `s4` reads 1 pinned winner/lane (`R = 3, B = 128`) aligned with L1D `C4`. Rare `s2` RAR denial/overflow after `C1` discards speculative `C4` data via `dcache_echo_landed` and reissues via `L1DCache §1.4` independent PA read. | **−3,054b** flops; PSQ data reads `24 → 3` (**−87.5%**, `196,608 → 24,576` mux inputs; `3.15M → 393k` at `VLEN = 512`); +~6b/lane `c3_status_sink`. | **0 cycles** vs. composed `L1DCache C4` fast hit. |
| **LSQ-65** | **Ordered indexed segment slimming + device deadlock fix** (revises `LSQ-51`). Deletes per-element PA array from `vstd[8]` and multi-group table; single per-thread `state_ord_store_seq[tid]` holds `MaxFlowNum` shared element VAs and re-translates 1 element/beat on the PSQ §3.9 DTLB retry lane under authorized chunk context. Ordered segment IO/device loads hold 1 cflow at a time under `C_SO` at `rob_head` (1 LRQ entry, Commit defers interrupts across chunk), fixing the 128-access vs. `LRQSize = 60` deadlock and deleting `LRQ.ord_seq` + 60-entry scan. | **~−6,700b** storage; deletes 60-entry LRQ broadcast compare. | **0** (rare ordered indexed segment only). |
| **LSQ-66** | **Dual monotonic counter planes & `resp_sealed` write reduction** (revises `LSQ-50`, `LSQ-58`). Splits `PSQ.resp_owed[128]` into `beats_accepted[128]` (`W = 3, W·E = 384`) and `beats_responded[128]` (`W = 3, W·E = 384`), retiring `VSQ.resp_pending` (−128b) and W36/W37. Removes impossible `replay_free`/`window_cancel` clearers from `VSQ.resp_sealed` (`W = 6 → 4, W·E = 512`, asserted clear). Splits `VLQ.cflow_live_cnt[120]` into modular `cflow_births[120]` (`W = 3, W·E = 360`) and `cflow_returns[120]` (`W = 4, W·E = 480`). | Eliminates all `W > 4`, `R > 4`, and `W·E > 512` violations on `PSQ[128]`, `VSQ[128]`, and `VLQ[120]`. Net +~1,152b small counter planes, −128b VSQ, −15 cross-key comparators. | **0**. |
| **LSQ-67** | **PSQ frontier summary counters + node-bounded cleanup cursors.** Adds per-VSQ-key `valid_addr_cnt` (`W = 4`), `data_valid_cnt` (`W = 3`), `raw_settled_cnt` (`W = 4`) so all 7 frontier walks run with zero linked-list chasing. Adds `PsqCleanNodesPerCycle = free_width (4)` and per-thread `clean_node_cursor`/`window_node_cursor` (`7b` each) to bound `redirect_clean` and `window_cancel` node frees per cycle. | +1,920b narrow 5b summary counters + 14b/thread cursors; removes unbuildable variable-depth pointer chasing from `PsqWalkChunk = 16` paths. | **0**. |
| **LSQ-68** | **Eliminate MergeBuffer & RAR cross-reads into `VLQ[120]`** (revises `LSQ-61`). `MergeBuffer` orders `state_completion_q` locally by `entry_id` (`LQIdW`, equal to `rob_idx` order for loads), purges locally by `lq_snap` (added to W13 order 6), caches active carrier `fs_idx` in 11b/thread `state_carrier_info[tid]`, and reads VLQ once at fire (`R = 17/32 → 1`). `RAR` deletes its redundant 96-wide VLQ liveness read (proven equivalent to same-pass W13 order 1 + order 4 `squash_cancel` + `deq_not_block`). | **−112 to −127 VLQ read ports** (**>13,500** wire endpoints eliminated); +11b/thread carrier register. | **0**. |
| **LSQ-69** | **Precision HW & bug fixes** (revises `LSQ-60`, `LSQ-59`, `LSQ-54`, `LSQ-63`). `RAW §3.3 #6` P3 updates all `RawBanks × RawBankPorts` (8) contributors via per-entry 1-hot match + popcount on the 8-entry FIFO, adds 8-wide P1/P2 `(valid, chan, group_idx)` shift pipe, and deletes dead `member_idx` (−80b). `RAW`/`RAR` fuse `revoke` + `disposition_done` onto one `≤ LoadPorts` `disposition_return` bus (`W_bank = 4`) and apply RAW death-bitmap at `@update_ff`. `LRQ` adds 1b `is_snap_smf` (−540 compare endpoints). `PSQ §4` decouples step 1–4 removals from step 7 selection via `conflict_replay`. `StoreSetCL §3.1` narrows coalescing to 7 adjacent-lane 10-bit `ssit_idx` comparators. | Fixes P3 decrement-drop deadlock bug; eliminates 3 FO4 critical-path violations, 3 decoders/bank, 540 LRQ compare endpoints, and 28 full-PC comparators. | **0**. |
| **LSQ-70** | **Remaining composition contracts.** Comp 2: `L1DCache §3.4` and `PL2 §5.4` hold refill tag publication when a line matches the 4-entry `evict_notify` or 8-entry `ReleaseQueue` until LSQ acceptance + 1 cycle. Comp 5: `Block §6.3` specifies head-authorized coherent AMO/SC at L1D/PL2 suppressing separate PSQ drain and holding `sb_setReg` until coherent response. Comp 6: `PSQ §3.5` + `VSQ §3.6 #8` require Sbuffer coherence-drain sync for store-to-load FENCE. Comp 7: `LoadUnit §1.2` adds 5-bit per-hart `order_id` (`ADR-0008`). `LRQ §3.3` adds `¬tlb_echo_pending` to candidacy/recheck; `LoadUnit §3.3/§3.4` extends irrevocable PA accept to NC LR. | **0b** LSQ storage for Comp 2, 5, 6, `¬tlb_echo_pending`, and NC LR accept; +5b/thread `order_id` for Comp 7; 12-entry address compare on slow L1D refill path. | **0** on common cacheable loads/stores. |

## Judgment Calls (Flagged Strikeable)

* **S4 forwarding (`LSQ-64`) supersedes `LSQ-42` `s2` data preselection:** Chosen over keeping `s2` 24-port data preselection because `s4` saves 87.5% of PSQ data muxes + 3,072 flops and aligns natively with `L1DCache C4` fast data with zero latency regression on composed cache hits.
* **Ordered segment device loads serialize at `rob_head` (`LSQ-65`):** Chosen over diverting into LRQ because 128-access chunks deadlock `LRQSize = 60` under diversion, and Commit already defers interrupts across authorized store chunks (`LSQ-53`).
* **Split monotonic counters (`LSQ-66`) over 4-way banking of `VLQ.cflow_live_cnt` / `PSQ.resp_owed`:** Chosen because dual monotonic planes add zero bank-conflict stalls, zero cross-plane key folding, and keep every array at `W ≤ 4` and `W·E ≤ 512`.
* **Neighbor edits (`L1DCache §3.4`, `PL2 §5.4`) for Comp 2:** Kept to 3 STE100-clean sentences directly adjacent to the existing `evict_notify`/`ReleaseQueue` text so the refill-vs-departure contract has a single authoritative home.

## External Conformance Owed

* **Commit:** Defer external interrupts at `rob_head` across an active ordered indexed segment device load chunk (`LSQ-65`), matching `LSQ-53` store chunk deferral.
* **L1DCache / PL2 / CacheCtrl:** Implement 12-entry pending-departure refill check (Comp 2), head-authorized coherent AMO/SC RMW/exclusive serialization (Comp 5), Sbuffer coherence-drain sync ack for store-to-load FENCE (Comp 6), and `order_id` endpoint tracking (`ADR-0008`, Comp 7).
* **WriteBack / Early-Wakeup / Testbench:** Align scalar/vector load completion, `L1_HIT_LAT` early-wakeup shift register, and TB producer timing to the uniform `s4`/`C4` data stage (`LSQ-64`).

## Qualification Cases Owed

* `LSQ-64`: S4 winner pin held across drain/cancel/replay-free until s4 read; multi-batch overflow transferring `winner_pin`; rare s2 RAR denial after C1 continuation capturing C3 status, discarding C4 data at `dcache_echo_landed`, and reissuing independent PA read after `echo_pending` clears.
* `LSQ-65`: Maximal 128-access (`VLEN=128, SEW=8, nf=7`) ordered indexed segment store re-translating 1/beat on DTLB retry lane; maximal 128-access ordered indexed segment device load completing without deadlocking `LRQSize = 60` or `MinimalLsqV2Config` (`LRQSize = 24`).
* `LSQ-66`: Same-cycle 3 accepts + 3 responses on `PSQ` monotonic planes; simultaneous last response + new accept keeping `beats_accepted != beats_responded`; 3 births + 4 returns on `VLQ` modular counters across >64 AMO re-promotions; assert `¬resp_sealed` at replay-free and window-cancel.
* `LSQ-67`: Frontier walks passing/holding via summary counters with zero linked-list traversal; 16-node PSQ chain cleaned across 4 cycles at `PsqCleanNodesPerCycle = 4` with `clean_node_cursor`/`window_node_cursor` resumption and pin deferral.
* `LSQ-68`: `MergeBuffer` clean arbitration in `entry_id` order and local `lq_snap` squash purge with zero VLQ reads; carrier finality via `state_carrier_info[tid]`; `RAR` hole equivalence under W13 order 1 + order 4 same-pass squash.
* `LSQ-69`: 8 simultaneous RAW P3 contributors decrementing `settle_group` in one cycle with no dropped pulse; fused `disposition_return` sharing 3 decoders; FF-boundary death-bitmap clear; `is_snap_smf` wake; `PSQ` step 1–4 collision setting `conflict_replay`; adjacent-lane `ssit_idx` coalescing.
* `LSQ-70`: Comp 2 litmus (evict into release queue → immediate refill held until LSQ accept + 1); Comp 5 2-hart concurrent `AMOADD` + snoop between SC verdict and write; Comp 6 2-hart Store-Buffering `FENCE rw,rw` litmus; `¬tlb_echo_pending` blocking non-`C_TM` replay during walk; NC LR post-accept hold through `exok`.

## Gates

* `python3 tools/check_ste100.py --dictionary docs/spec/PROJECT_DICTIONARY.md --check-refs` — 0 errors on all changed lines across all 13 spec files (`L1DCache_Block_Spec.md` and `PL2_Block_Spec.md` 0 errors file-wide).
* `python3 tools/lint-generated.py` — passed.
* `python3 tools/record_index.py` — indexed cleanly (`docs/records/audit_2027-01-01-issue-queue-review.md` remains pre-existing unindexed gate failure on `origin/main`).
