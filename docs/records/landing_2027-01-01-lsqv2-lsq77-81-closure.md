---
kind: landing
date: 2027-01-01
topic: nova-lsqv2-revised-architecture
queue-id: LSQ-77..LSQ-81
blocks: [LSQv2_Block, LSQv2_LoadUnit, LSQv2_LSQParentCL, LSQv2_LoadQueueReplay, LSQv2_StoreUnit, LSQv2_VirtualStoreQueue, LSQv2_LoadQueueRAW, LSQv2_LoadQueueRAR, LSQv2_PhysicalStoreQueue, LSQv2_MergeBuffer, L1DCache, ROB, Commit]
supersedes: [landing_2027-01-01-lsqv2-closure-fixes.md]
---

# LSQv2 Independent Audit Closure (`LSQ-77`–`LSQ-81`)

Human-ruled 2027-01-01 ("yes, go ahead") closing all 8 numbered findings and the physical `resp_rdy` / bank-priority catches in `audit_2027-01-01-nova-lsqv2-lsq71-76.md` (commit `01246cf`). Baseline Nova `01246cf`.

## Problem Context

`audit_2027-01-01-nova-lsqv2-lsq71-76.md` audited `3ae5f8c` (`LSQ-71`–`LSQ-76`) and surfaced:

1. **Restart `C_SO` deadlock, Commit exits, and W46 streaming corner (Audit 1):** `vec_retry_ordered[tid]` applied per-uop `C_SO` (`rob_idx ≠ rob_head`), deadlocking field 1 (`H+1`) against `field_idx == 0` (`H`) chunk-atomic commit. Commit needed both a clean exit (deferring younger violations too) and a fault exit at `field_idx == 0`. W46 `release_rob_idx = base + sib_total - 1` stranded if unborn streaming siblings were cancelled before dispatch.
2. **Ordered device grant & destructive-read fault hole (Audit 2):** `LRQ §3.3` fire recheck still listed `head_gated` as a drop condition, `LU §3.2 #5` still diverted, and an element-`e` field-0 destructive read followed by a field-1 fault could repeat field 0 on restart.
3. **SMT `VStd` 4+4 deadlock & `PSQSize = 16` oversized ordinary chunk (Audit 3):** Two threads holding 4 `vstd` records each could deadlock `VStdEntries = 8`. At `PSQSize = 16`, a 2-field ordinary segment chunk with 16 lines/field could not use head grant while field 1 was parked.
4. **Queue edge cases & `resp_rdy` 6W violation (Audit 4, Physical):** Empty-vector `W50a` close needed arbitration inside the 3-wide arbiter; `s4_l` delayed W3 token needed squash invalidation; depth-8 RAW `settle_group` had a cycle-8 full bubble without zero-head replacement; `detached_free_cursor` needed an interlock + aggregate 4-node budget; stored `PSQ.resp_rdy[128]` was a `6W` (`W·E = 768`) array; `s4` forwarding vs. drain needed same-bank priority.
5. **MergeBuffer late PL2 returns & 32-entry FO4 (Audit 5):** A delayed PL2 miss returning at `N+1` alongside 2 `s4` hits + 1 fill exceeded 3 VRF writes; a flat 32-way 9-bit min tree (5 levels) exceeded 5–8 FO4.
6. **RAR late observation on departure conflict (Audit 6):** Delaying PL2 miss bytes in `L1DCache §3.5` did not repair an older load whose `s2` RAR query ran before the departure notice marked the younger load.
7. **Composed coherent AMO/SC interface mismatch (Audit 7):** `L1DCache §1.5`/`§1.7` lacked `amo_op` and `amo_old_data`; `PSQ §3.5` omitted `tid` and restricted `excl` to NC SC.
8. **FENCE wake/`r,w`, `order_id`, and NC split (Audit 8):** `LRQ §3.2` `C_ST` woke on `drain ≥ sq_snap ∨ sq_empty` (wrong for `FENCE r,r` and post-fence stores); `FENCE r,w` store-side wait was unstated; page-crossing NC loads needed one shared `order_id` and disposition.

## Mechanism Landed & Hardware Cost Delta

| Queue ID | Mechanism Landed | HW Delta (Parity) | Common-Case Perf |
|---|---|---|---|
| **LSQ-77** | **Restart via `state_ord_seq[tid]`, two Commit exits, W46 clamp:** `vec_retry_ordered[tid]` routes the restarted vector load through `state_ord_seq[tid]` across the head chunk (exempt from per-uop `C_SO`, later chunks wait, cleared on `is_last_uop` commit/trap/older squash). Commit has clean exit (deferring interrupts & younger violations until `field_idx == nf`, advancing `committed_vec_vstart = max(incoming_vstart, next_chunk_elem)` at `field_idx == nf`) and fault exit at `field_idx == 0` head. Parent clamps `state_w46_pending[tid].release_rob_idx = min_age(release_rob_idx, squash_tail_rob_idx)` on Regime B squash. Single-uop vector load keeps scalar `rar_flush_after`. | **0 new bits** (reuses `state_ord_seq` & `squash_tail_pos`). | **0**. |
| **LSQ-78** | **Ordered device pre-validation, shared core-wide store sequencer, oversized chunk head grant:** Before issuing any `side_effect` read for element `e`, `state_ord_seq[tid]` pre-translates all `nf + 1` fields of `e` (latching `{ppn0, mt0, ppn1, mt1}` = 82b/thread) and verifies fault-free legality; Commit + LSQ then assert qualified non-speculative `ord_dev_granted = 1` used uniformly in LRQ selection, LRQ fire recheck `(head_gated ∧ ¬ord_dev_grant)`, and `LU` no-re-diversion (covering `nf ≥ 0` and age-ordered claim). Single shared core-wide `state_ord_store_seq` (claimed round-robin at field-0 dispatch) eliminates SMT 4+4 `VStd` deadlock and halves the PA-pair table at 2T. `VSQ §3.2` allows resident-prefix head grant under irrevocable `state_chunk_auth[tid]`. | **−1,504b at 2T** (shared store PA table) + **82b/thread** load PA pair. | **0**. |
| **LSQ-79** | **Queue edge cases & PSQ physical fixes:** Empty-vector `W50a` close arbitrates inside `≤ LoadPorts` `W50a` arbiter; squash invalidates `s4_l`'s W3 token in mark cycle; RAW `settle_group` allows committed-zero retiring head to fund same-cycle allocation; `detached_free_cursor` interlocks a second detaching search and shares one aggregate 4-node cleanup budget; deletes stored 6W `PSQ.resp_rdy[128]` (−128b, derives equality on `resp_frontier` chunk); `s4` forwarding wins over drain on same-bank read conflict. | **−128b** (removes 6W `resp_rdy`). | **0** (`s4` forwarding never stalls on drain). |
| **LSQ-80** | **MB unified `s4` delivery via `ResponseBuffer` & 4×8 banked completion select:** Every vector return routes through the single `s4` delivery mux; on fill-write cycles, `s4` grants `≤ LoadPorts - 1` (2) lanes and holds any excess delayed PL2 miss 1 cycle in `ResponseBuffer` (while `fill_throttle_s2` caps `s1`/`C1` admission on 3 fast `s3` hits). `state_completion_q[32]` partitions into 4×8 banked 3-level local age-min trees (44b bank-winner summaries) + 4:1 final select fitting 5–8 FO4 at 1 global-oldest fire/cycle. | **+44 bits**; 0 extra data latches, 0 new ports. | **0** (3/cycle without fills, 2+1 with fills, 1 clean fire/cycle). |
| **LSQ-81** | **Composed interfaces:** `L1DCache §3.5` returns `retry = 1` after LSQ accept + 1 on departure-conflicting PL2 miss so LSQ reissues with a fresh RAR check (`LU §1.2` W39 aligned to `s1`/`s2`; `RAR §4` mixed-lane updated). `L1DCache §1.5`/`§1.7` add `amo_op` (4b) and `amo_old_data` (64b); `PSQ §3.5` adds `tid` and pending Coherent SC/AMO classes. `LRQ` adds 1b `is_fence_wait` (+60b) for clean fence `C_ST` wake; `VSQ §3.6 #8` holds stores behind `need_ld` FENCE; page-crossing NC verifies both pages first and shares one 8b `order_id`. | **+60 bits** (`LRQ.is_fence_wait`); 4b req + 64b resp sideband on 1-wide store port. | **0** on common cacheable traffic. |

## Qualification Cases Owed

* `LSQ-77`: 2-field segment load restart at `commitWidth = 1` with intervening redirect, field-1 fault, and repeated RAR; Regime B streaming cancel (`0–1` retired, `2–3` killed, `4–7` unborn) verifying W46 clamped free with no further dispatch.
* `LSQ-78`: Ordered device `vloxseg` element-0 field-0 destructive register + field-1 fault trapping with 0 device reads; `vloxei` (`nf = 0`) duplicate-index device order; 2-thread 8-field `VStd` 4+4 interleaving; `PSQSize = 16` 2-field 16-line/field ordinary segment store completing via resident-prefix head grant under `state_chunk_auth`.
* `LSQ-79`: 3 simultaneous births + empty-vector `W50a` close; `s4_l` W3 token killed on squash before row reuse; consecutive 8-cycle RAW accepts with zero-head replacement; 2 back-to-back 16-node replay-free victims interlocked on `detached_free_cursor`; `s4` forwarding winning same-bank read over drain.
* `LSQ-80`: 2 `s4` fast hits + 1 delayed PL2 miss + 1 fill write holding delayed PL2 1 cycle in `ResponseBuffer`; 4×8 banked `state_completion_q` selecting global oldest at 1 fire/cycle across sparse far banks.
* `LSQ-81`: Older load querying RAR before departure notice, receiving `retry = 1` from `L1DCache §3.5`, and detecting violation on reissue; 2-hart coherent `AMOADD` + SC/snoop race over `L1DCache §1.5`/`§1.7`; `FENCE r,r`/`r,w`/`w,r`/`w,w` with `is_fence_wait`; page-crossing NC sharing one 8b `order_id`.
