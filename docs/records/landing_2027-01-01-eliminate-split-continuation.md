---
kind: landing
date: 2027-01-01
topic: nova-lsqv2-revised-architecture
queue-id: LSQ-71
blocks: [LSQv2_Block, LSQv2_MergeBuffer, LSQv2_LSQParentCL, LSQv2_LoadQueueRAR, LSQv2_LoadUnit, LSQv2_VirtualStoreQueue, LSQv2_StoreUnit, ROB, Commit]
supersedes: [landing_2027-01-01-store-continuation.md, landing_2027-01-01-w46-custody-elimination.md]
---

# Eliminate Split-Instruction Continuation (`LSQ-71`, Supersedes `LSQ-12`, Closes ROB Audit R1–R3)

Human-ruled 2027-01-01 ("agree to Eliminate split-instruction continuation. and update the spec and ADR etc and push main"). Baseline Nova `5f9ca26`.

## Problem Context

Split-instruction suffix continuation (`LSQ-12`: `MergeBuffer §3.6` `state_continuation[tid]`, `Parent §3.9` `state_store_continuation[tid]`, `W51`/`W52`, `awaiting_regen`, and ROB/Decode functional template retention) was introduced to preserve an unretired or retired prefix of a multi-uop vector instruction on an interior RAR/RAW squash and regenerate only the killed suffix.

Independent architectural review against `ADR-0011`, `ADR-0014`, and `audit_2027-01-01-compact-banked-rob.md` showed that continuation is **not** required by the RISC-V ISA and directly causes all three compact-banked ROB blockers:

* **R1 (Full forward-only ROB deadlock):** A surviving unretired prefix at slot 0 holds ROB head while waiting on killed sibling slots that cannot drain from a forward-only ring without reserving up to `K = g − 1` (7) spare ROB/PRF/MB/VLQ credits per thread (breaking `C = 8`).
* **R2 (Non-contiguous ROB runs & template lifetime):** Regenerated suffixes allocate after retained killed slots, breaking `rob_idx == base + uop_idx` (`VectorLSQ §3.1`, `ADR-0011`) and forcing a lifetime-protected functional template table (~3.6+ Kbits).
* **R3 (Single producer vs. multiple outstanding W46 associations):** Re-targeting `release_rob_idx` across non-contiguous runs via `W51`/`W52` allowed a younger capture `Y` to overwrite an older instruction `X`'s saved endpoint before `X` retired.
* **Store continuation unreachability:** Stores never register in RAR/RAW; once `canWB` is granted at ROB head, only faults (handled by architectural trap `vstart`) or interrupts/TLBI (deferred to `chunk-safe` by `LSQ-53`) can cut a store chunk.

## Mechanism Landed

1. **Retire continuation state and notices:** Deleted `MergeBuffer §3.6` (`state_continuation[tid]`, 154b/thread), `Parent §3.9` store continuation capture/regeneration (`state_store_continuation[tid]`, 158b/thread), `Parent` mesh row 24, `W51` (`cont_capture`), `W52` (`cont_release`), `awaiting_regen` on `state_w46_pending[tid]`, squash fan-out order `1b`, and the ROB/Decode functional template source (>3.9 Kbits removed). Retained `LSQ-53` segment-store chunk-indivisible authorization in `Parent §3.9`.
2. **Chunk-boundary inclusive squash + architectural `vstart` restart (`Block §3.5(a) #4`, `RAR §3.4`, `ADR-0014`):**
   * Scalar loads retain `rar_flush_after` (`include_inst = False`).
   * Any RAR or RAW violation inside a multi-uop vector load snaps the squash boundary to `max_age(rob_head, rob_idx - uop_idx)` with `include_inst = True`, killing all unretired uops of the instruction so every killed slot drains cleanly out of the forward-only ROB (closing **R1** with 0 spare ROB credits).
   * **Regime A (no chunk retired yet):** Fetch restarts at `PC` with architectural `vstart` unchanged.
   * **Regime B (earlier chunks already retired):** Commit latches `vstart = committed_vec_vstart[tid]` (exact chunk boundary) and Fetch restarts at `PC`. Retired chunks execute as below-`vstart` no-ops (`MergeBuffer §3.5`), protecting legal RVV §5.2 source/destination overlap (e.g., `vluxei32.v v4, (x1), v4` after uop 0 retires) without preserving old source registers.
   * Every restarted fetch allocates one contiguous ROB run (`rob_idx == base + uop_idx`, closing **R2**) with its own fresh `fs_idx` (closing **R3**).
3. **Segment-load chunk-atomic commit gate (`Block §3.5(a) #4`, `ADR-0014`):** Commit retires `field_idx == 0` of a segment load chunk only when all `nf + 1 ≤ 8` fields of that chunk are `can_commit` and fault-free, deferring interrupts across the chunk's retirement so the committed prefix is always a whole chunk boundary.
4. **Livelock-free ordered retry (`Block §3.5(a) #4`, `LoadUnit §3.3 #1`):** A 1-bit `vec_retry_ordered[tid]` flag sets on any vector load RAW/RAR restart and clears when `is_last_uop` commits (or on an older redirect). While set, LoadUnit gates the restarted vector load at ROB head (`C_SO`), guaranteeing forward progress on the first retry.

## Hardware & Performance Delta

* **Removed:** >3,900 bits (`state_continuation` 154b/thread, `state_store_continuation` 158b/thread, `awaiting_regen` 1b/thread, functional template table ~3.6 Kbits), `W51`/`W52` ports, and `K = g − 1` (up to 7) spare ROB/PRF/MB/VLQ credit reservations.
* **Added:** ~12 bits/thread in Commit (`committed_vec_vstart` 8b, `vec_retry_ordered` 1b, `chunk_commit_rem` 3b); 0 CAMs, 0 scans, 0 array ports.
* **Performance:** 0% penalty on scalar loads and violation-free vector loads/stores; rare interior vector violation re-executes unretired uops of that single instruction with retired chunks skipped as below-`vstart` no-ops.

## Sites Changed

* `docs/spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md`: removed `state_continuation[tid]`, `§3.6`, `W51`/`W52` references.
* `docs/spec/block/LSQv2_LSQParentCL_SubBlock_Spec.md`: retired mesh row 24, `W51`/`W52`, `state_store_continuation[tid]`, `awaiting_regen`, order `1b`, and capture/regeneration; simplified `§3.7` point 6 W46 state table; retained `LSQ-53` chunk authorization in `§3.9`.
* `docs/spec/block/LSQv2_Block_Spec.md`: replaced `§3.5(a) #4` with chunk-boundary inclusive squash + `vstart` restart + segment-load chunk-atomic commit + `vec_retry_ordered`.
* `docs/spec/block/LSQv2_LoadQueueRAR_SubBlock_Spec.md`: split scalar `rar_flush_after` vs. multi-uop vector load chunk-boundary inclusive squash (`§3.4`).
* `docs/spec/block/LSQv2_LoadUnit_SubBlock_Spec.md`: added `vec_retry_ordered[tid]` to `C_SO` (`§3.3 #1`); updated `§3.1a #5` lifetime.
* `docs/spec/block/LSQv2_VirtualStoreQueue_SubBlock_Spec.md`, `docs/spec/block/LSQv2_StoreUnit_SubBlock_Spec.md`: conformed ungranted chunk restart wording.
* `docs/adr/ADR-0014-compact-banked-rob.md`: superseded split-instruction continuation; recorded closure of R1–R3 and segment-load chunk-atomic commit gate.
* `docs/spec/PROJECT_DICTIONARY.md`: removed `store continuation`; added `chunk-atomic commit`, `vec_retry_ordered`.
* `docs/queue.md`: marked `LSQ-12` `superseded (LSQ-71)`; updated `ROB-1`; added `LSQ-71`.

## Qualification Cases Owed

* Full forward-only ROB (`C = 8` and `C = 32`) with 2-field and 8-field segment load interior RAR violation draining all killed slots and completing without deadlock (R1 closure).
* `vluxei32.v v4, (x1), v4` (`LMUL = 4`) with uop 0 retired and RAR violation on uop 1 restarting at `PC` with `vstart = 4`, skipping uop 0 as no-op and producing bit-exact Sail results.
* `vluxseg2ei32.v v4, (x1), v4` verifying `field_idx == 0` holds at ROB head until `field_idx == 1` is `can_commit`, then retiring chunk-atomically.
* `vleff`/`vlsegff` with nonzero initial `vstart` and Regime B restart verifying trap-at-0 vs. truncation at `i > 0`, exact single `minstret` increment at `is_last_uop`, and `vstart = 0` reset on completion.
* Repeated RAR/RAW violation under continuous snoops verifying `vec_retry_ordered[tid]` terminates on first retry; W46 exact-once free on Regime A whole squash and Regime B tail drain (R3 closure).
