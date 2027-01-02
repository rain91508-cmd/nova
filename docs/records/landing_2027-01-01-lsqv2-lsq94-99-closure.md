---
kind: landing
date: 2027-01-01
topic: nova-lsqv2-revised-architecture
queue-id: LSQ-94..LSQ-99
blocks: [LSQv2_Block, LSQv2_LoadUnit, LSQv2_LSQParentCL, LSQv2_LoadQueueReplay, LSQv2_LoadQueueRAR, LSQv2_LoadQueueRAW, LSQv2_StoreUnit, LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue, LSQv2_PhysicalStoreQueue, LSQv2_MergeBuffer, L1DCache, PL2, Rename, Dispatch, ROB, Commit]
supersedes: [landing_2027-01-01-lsqv2-lsq88-93-closure.md]
---

# LSQv2 Independent Audit Closure, ROB Composition (`ADR-0011`/`ADR-0014`) & 2.5 Kbit Area Reduction (`LSQ-94`–`LSQ-99`)

Human-ruled 2027-01-01 ("Keep the C4/s4 alignment and 2 banks × 2R3W PSQ default, and land, commit, and push all LSQ-94..99 fixes plus ADR-0011 and ADR-0014 updates to origin/main.") closing all 9 functional/composition sections (§§1–9) and landing the §10 zero-port area/power reductions from `audit_2027-01-01-nova-lsqv2-lsq88-93.md` (commit `0241e00`). Baseline Nova `0241e00`.

## Problem Context

First-hand re-verification of `audit_2027-01-01-nova-lsqv2-lsq88-93.md` against `202af7a`/`0241e00`, `ADR-0008`, `ADR-0011`, and `ADR-0014` confirmed all 9 sections plus the §10 physical/area catches:

1. **Blocking — Device protection cleared before retirement (§1):** `LU L172` cleared `chunk_dev_committed` at cursor end (`vl`) while MB policy fill, completion, or final-field retirement was still pending, risking a repeated destructive read on an intervening cut.
2. **Blocking — Empty ordered store chunks never set `ord_drained` (§2):** `SU L151, 229` routed empty ordered chunks through vacuous completion with 0 beats, leaving `state_ord_store_fence[tid]` wedged indefinitely; younger parked STDs also lacked dispatch-time `vstd_credits` protection.
3. **`W6b` (`LRQ.enqueue`) 4-way collision across `s3`/`s4`/`s1` (§3):** Splitting `s3` non-data fates from `s4` data/retry fates allowed 3 `s4` completions plus 1 `s3` replay or `s1` miss notice to demand 4 `W6b` slots.
4. **Hidden `VStd` `elem_set` read & `PSQ` bank arbitration (§4):** `PSQ L41` still claimed reads were not bank-limited, `VStd` fresh `elem_set` reads competed on the 2R/bank data array, `PSQ L382` compared thread-local `lq_idx` across harts, and losers lacked a dedicated structural retry cause.
5. **MergeBuffer cross-thread `entry_id` alias, `4 + 2k − 1` bound, and cold-slice contention (§5):** Global `MB` slots checked `entry_id` without `tid`, `MB L141` stated `≤ 4k` instead of `≤ 4 + 2k − 1`, `MB L164` still stated oldest-first for clean completions, and context/fill/fault cold reads needed scheduling.
6. **Same-set pending-queue livelock & split+forward bypass (§6):** `L1DCache L400–405` lacked a bounded `ReleaseQueue` tail cut and exact-PA pending check after `MaxDepRetries`; `LU L235–238` sent `forward_hit ∧ retry` to row 6 even for an unfinished split half.
7. **Blocking — Composed atomic issue gate, continuous SC exclusion, retain-until-retire, W20/W5 bounds, and AMO LRQ settle (§7):** `PSQ L416` lacked `amo_precheck_done` and positive `rsv_ok`; SC exclusion needed continuous monitoring across Sbuffer drain (including same-core other-hart coherent writes); `PSQ L424` retained an accept-pop contradiction; W20 (1-wide) and W5 (4-wide) lacked arbitration for retained atomics; composed AMO LRQ row lacked explicit s1 settle.
8. **Page-crossing store pairing on distinct `idx` tags (§8):** `PL2 L733` paired halves by `(tid, idx)` even though store halves carry distinct transaction tags; `ord_admit_pending` needed to hold across both halves until PL2 admission.
9. **Blocking/High — ROB (`ADR-0011`, `ADR-0014`) composition (§9):** Double-charging ROB/PRF across `Rename`/`Dispatch`, data-uop vs. index-beat count confusion, per-entry vs. logical sidecar frontiers + unused `VLQ.retired`, missing vector restart boundary from `RAW`/`RAR`, modular `release_rob_idx` aliasing on small rings (`C = 8`), chunk-1 release before chunk-0 finality on late FOF truncation, WB bank credit, and post-commit `committed_owner` ROB-age wrap kill.
10. **Area & switching wins (§10):** Resident PSQ `bankaddr` derivable from `byte_present[64]` (**−2,048b**), raw vector park writes redundant, `vstd.reuse_elem_set` reducible to 16b mask (**−384b**), and `VLQ.retired` removable (**−120b**).

## Mechanism Landed & Hardware Cost Delta

Every fix adds **0 CAMs, 0 array scans, and 0 new array ports**, keeps `C4/s4` alignment and `PsqBanks = 2, PsqDataReadPortsPerBank = 2` (`2R3W` parameterized default), and removes **2,552 logical bits** plus redundant 128-bit vector park switching.

| Queue ID | Mechanism Landed | HW Delta (Parity) | Common-Case Perf |
|---|---|---|---|
| **LSQ-94** | **Device protection through architectural disposition & empty ordered-store terminal event (§1, §2, Blocking):** Cursor end stops issue only; `chunk_dev_committed` clears only at accepted last-field retirement (advancing `committed_vec_vstart` and re-qualifying nonfinal next chunks) or repaired synchronous trap (`ADR-0014`). Empty ordered chunks clear `state_ord_store_fence[tid]` and set vacuous `ord_drained = 1` at `ord_validate` (0 beats/W20/double refund); dispatch enforces `vstd_credits` (`nf + 1` reserved at dispatch, physical `vstd` allocated at ROB head). | **0 new flops/ports**. | **0**. |
| **LSQ-95** | **Unified `s4` `W6b` disposition & closed 2R/bank PSQ port schedule (§3, §4):** Pipelines all `s3` non-data fates as narrow `s4_fate` tokens into `s4_l` (`≤ 3` `W6b` at `s4`, unused slots serve `s1` miss notices pausing lane replacement while held; `LoadUnit §4` aligned to `s4`). Deletes *"Reads are not bank-limited"* (`PSQ L41`), schedules fresh `VStd` `elem_set` reads 1 cycle ahead into a single held 64b operand on idle bank ports, arbitrates `s3` pre-pin bank grants by per-thread age + RR + lane tie-break, adds spare cause **`C_PSQ_BANK = 14`** (`blocking = False`, Class-2 exempt), binds `drain_deny_cnt[bank]` to eligible blocked drain/VStd, and holds captured drain beats across L1D sink stalls. | **+64b** (`VStd` routing latch); 0 new LRQ/PSQ ports. | **0** on normal hits and ≤2 same-bank forwards. |
| **LSQ-96** | **MergeBuffer `(tid, entry_id)` filter, `4 + 2k − 1` bound, cold-slice schedule & complete departure retry (§5, §6):** Adds `tid` to MB arrival/fault/fill-reserve checks (stays **81b hot slice** at 2T parity since `LQIdW = 8`, keeping `81×3 = 243 ≤ 256` waive retired); corrects miss bound to `≤ 4 + 2k − 1`; restricts `MB L164` oldest-first to faults; carries `vl`/`vstart` on `vec_exec_context` and preselects rare fill/fault index. `L1DCache §3.5` captures a bounded `ReleaseQueue` tail cut, retains 3b `head_dep_retries`, and applies exact PA to both pending (up to cut) and `snoop_inv` after `MaxDepRetries = 4`; `LU §3.4` unifies `usable_data := fwd_hit ∨ (resp ∧ ¬retry)` across rows `5c`/`5d`/`5f`/`6`. | **+3b** (`head_dep_retries`) + **3b** cut; 0 CAMs/ports. | **0**. |
| **LSQ-97** | **Atomic transaction closure through retirement & `(tid, order)` split identity (§7, §8, Blocking):** Gates `atomic_head_ready` on `rob_idx == rob_head[tid]`, `amo_precheck_done`, and positive `rsv_ok`; overlaps `state_rsv[tid]` across L1D Sbuffer drain (incl. same-core other-hart coherent writes) into PL2 `excl_pending[tid]` until Unique grant; retains PSQ node through retirement with `atomic_result_ready`, extends `W45` to AMO, arbitrates 1-wide `W20` (`retained atomic > deferred pin > ord_bypass > ordinary`) and 4-wide `W5` (deferring MB 1 cycle on collision), and settles composed AMO LRQ row at s1 precheck. Pairs ordered page-crossing halves in `PL2 §6.2` by live nonzero `(tid, order)` + `is_split`/`is_frag1`, speculative `order = 0` by `(tid, lq_idx, is_frag1)`, holding `ord_admit_pending` until PL2 admission. | **0 new ports/CAMs**. | **0** on common cacheable traffic. |
| **LSQ-98** | **ROB (`ADR-0011`, `ADR-0014`) full interface closure (§9, Blocking):** Establishes single Rename→Dispatch credit ledger (`Rename §1`, `Dispatch §2.1`, `Block §6.6a`, `ADR-0011`); separates data-uop count from execution-local index beats (`Block §3.5(a) #3`, `ADR-0011`); states logical sidecar frontiers (`Block §6.6`, `Parent §3.2`, `VLQ §1, §3.5`); moves multi-uop vector restart boundary computation to `RAW`/`RAR` producers (0 dense ROB `uop_idx` bits); replaces modular `release_rob_idx` with 6-bit `sib_remaining_exit` counter + sparse fault-owner sidecar (`Parent §2, §3.7`, `ADR-0014`, safe at `C = 8`); adds 3b `next_release_chunk` + durable `alias_old_mask` to `instr_fault_state[32]` (`MB §2, §3.2 #3`, `Block §3.5(b)`, `ADR-0014`) + FOF dispatch serialization; enforces banked WB credit (`LU §1.0, §2`, `MB §3.2 #6`) and `¬pass.committed_owner` kill gate (`LU §3.4 row 1`, `Parent §3.2 order 3b`). | **+352b** (`instr_fault_state` `next_release_chunk` + `alias_old_mask`); **0 dense ROB bits added**. | **0**. |
| **LSQ-99** | **Zero-port area & switching reductions (§10):** Derives resident PSQ `bankaddr` from `byte_present[64]` on the selected drain entry (**−2,048b**); gates off redundant 128-bit raw vector park buffer writes (`PSQ §2, §3.2`, `SU §3.5`); narrows `vstd.reuse_elem_set` (64b) to 16-bit `reuse_elem_mask` (**−384b**); deletes diagnostic `VLQ.entries[i].retired` (**−120b** + removes range write-enable). | **−2,552 logical bits** + cuts 128b park switching; 0 new ports. | **0**. |

## Judgment Calls Flagged Separately from Rulings

1. **PSQ banking parameterized (`PSQ §0`):** Kept `PsqBanks = 2, PsqDataReadPortsPerBank = 2` (`2R3W`) as the normative default per user ruling, while parameterizing `PsqBanks ∈ {2, 4}` and `PsqDataReadPortsPerBank ∈ {1, 2}` so physical synthesis can evaluate `4×1R2W` without microarchitectural changes.
2. **`MaxDataUops = 8` default sizing for `alias_old_mask` (`MB §2`):** Sized `alias_old_mask` to `MaxDataUops` (8 bits/record = 256 bits across 32 records at parity) rather than hardcoding 64 bits; parameterized to supported data destinations.
3. **Pre-existing unrelated gate failure left untouched:** `tools/record_index.py` still flags pre-existing `docs/records/audit_2027-01-01-issue-queue-review.md` (missing frontmatter).

## External Conformance Owed

* **Commit / ROB / Rename / Dispatch:** Enforce `chunk_dev_committed` deferral through final-field retirement (`ADR-0014`), single Rename→Dispatch credit ledger, sparse sibling-0 W46 sidecar + `sib_remaining_exit`, banked WB credit backpressure, and `alias_old_mask` repair before freeing `dest_alias_old` registers.
* **L1DCache / PL2:** Implement continuous SC exclusion across Sbuffer drain (including same-core other-hart coherent writes), bounded `ReleaseQueue` tail cut + `head_dep_retries` exact-PA escalation, and `(tid, order)` + `is_split`/`is_frag1` page-crossing matching.
* **Code conformance:** Implement `LSQ-94`–`LSQ-99` across `src/cl/lsq_v2/`, `src/cl/l1d/`, `src/cl/pl2/`, `src/cl/rename/`, and `src/cl/dispatch/`.

## Qualification Cases Owed

* `LSQ-94`: Interrupt/TLBI/inclusive replay after final device response with retirement stalled; nonfinal chunk head re-qualification; empty ordered store chunks (`vl = 0`, all masked, below `vstart`) followed by younger load and second ordered store; max 8-field ordered chunk with younger parked STDs under SMT.
* `LSQ-95`: 3 `s4` completions + next-wave replays + `s1` miss notice colliding on `W6b` with redirect during hold; 2 same-bank `s4` hits + `VStd` route + drain on `2R3W` bank; 3 distinct same-bank `s3` winners triggering `C_PSQ_BANK` retry.
* `LSQ-96`: Cross-thread `MB` slot reuse with old T0 beat carrying same `entry_id` as new T1 slot; continuous 3 fast lanes + 2 queued misses + owed fill verifying `≤ 4 + 2k − 1` bound; continuous unrelated same-set notices + real invalidation during `MaxDepRetries` exact-PA fallback; forwarded `frag0` with `retry = 1` taking row `5c`.
* `LSQ-97`: Local SC fast-fail dominating ready port; competing same-core other-hart write during Sbuffer drain aborting SC; composed AMO with walk + s1 LRQ settle + delayed response colliding on W20 and W5; page-crossing NC store with distinct tags 5 & 9 + simultaneous load `idx = 5` across `255 → 1`.
* `LSQ-98`: Rename→Dispatch partial acceptance on last ROB/PRF/LSQ credit; `VLQ120` over 2 age wraps without `VLQ.retired`; multi-uop vector RAW/RAR boundary from producer with no dense ROB `uop_idx`; `C = 8` small-ring `sib_remaining_exit` W46 free; chunk-1 ready before chunk-0 FOF truncation verifying `next_release_chunk` and `alias_old_mask`; WB bank collision; post-commit `committed_owner` surviving half-range ROB tag wrap.
* `LSQ-99`: 304-case equivalence of derived PSQ `bankaddr`; zero raw vector park buffer writes; 16-bit `reuse_elem_mask` routing equivalence.

## Gate Results

* `python3 tools/lint-generated.py`: **PASS**
* `python3 tools/check_ste100.py --dictionary docs/spec/PROJECT_DICTIONARY.md --check-refs docs/spec/block/L1DCache_Block_Spec.md docs/spec/block/PL2_Block_Spec.md docs/spec/block/Rename_Block_Spec.md docs/spec/block/Dispatch_Block_Spec.md`: **PASS (0 errors)**
* `python3 tools/record_index.py`: regenerated `docs/records/INDEX.md` (new record indexed cleanly; exits nonzero solely due to pre-existing unrelated `docs/records/audit_2027-01-01-issue-queue-review.md`).
* **Not run here (CI / code tiers):** `cargo test`, Ratchet driver `check.sh`, Sail regen byte-identity.
