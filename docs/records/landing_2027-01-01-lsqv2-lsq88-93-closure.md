---
kind: landing
date: 2027-01-01
topic: nova-lsqv2-revised-architecture
queue-id: LSQ-88..LSQ-93
blocks: [LSQv2_Block, LSQv2_LoadUnit, LSQv2_LSQParentCL, LSQv2_LoadQueueReplay, LSQv2_StoreUnit, LSQv2_VirtualStoreQueue, LSQv2_PhysicalStoreQueue, LSQv2_MergeBuffer, L1DCache, PL2, ROB, Commit]
supersedes: [landing_2027-01-01-lsqv2-lsq82-87-closure.md]
---

# LSQv2 Independent Audit Closure & 4 Kbit Area Reduction (`LSQ-88`–`LSQ-93`)

Human-ruled 2027-01-01 ("approve, land, commit and push main") closing all 8 numbered functional findings and landing both top area reductions from `audit_2027-01-01-nova-lsqv2-lsq82-87.md` (commit `9fbd8b2`). Baseline Nova `9fbd8b2`.

## Problem Context

First-hand re-verification of `audit_2027-01-01-nova-lsqv2-lsq82-87.md` against `7dca31b`/`9fbd8b2`, `ADR-0008`, and `ADR-0014` confirmed all 8 findings and the physical audit catches:

1. **Inter-element device cut, `retry_mode` coalescing, and younger ordered claimant deadlock (Audit 1):** `LU L170–172` exited `ELEM_COMMITTED` between element `e` and `e + 1` while `Block L552` advanced `committed_vec_vstart` only at chunk commit, allowing an interrupt/TLBI cut to repeat `e = 0`. `LU L155` did not exempt `retry_mode` from line coalescing, and `LU L141` allowed a younger ordered load to issue and block an older ordered load.
2. **Blocking — Speculative ordered-store stale-load regression and link-less `has_stores_to_wb` gap (Audit 2):** Moving `state_ord_store_seq` claim to ROB head fixed `VStd` deadlock but left `ord_store_active[tid]` false while the ordered store was speculative, allowing younger loads to speculate past it with no RAW check (`SU L226–228`, `LU L214`, `PSQ L444`). `Parent L159` also excluded link-less `ord_bypass` stores from `has_stores_to_wb`.
3. **Detached-credit residue and `W6b` 4-way collision (Audit 3):** `PSQ L220` still returned the full remainder at search and `PSQ L456` omitted `detached_debt`. Three simultaneous `s3` fates plus an `s1` miss notice could demand 4 `W6b` (`LRQ.enqueue`) slots against `≤ 3`.
4. **PSQ bank read budget ambiguity and cross-hart `drain_deny_cnt` reset (Audit 4):** `PSQ L382` left 2R vs. 3R ambiguous, did not specify which of 3 distinct same-bank `s4` winners yields, and reset a single global `drain_deny_cnt` on any drain accept.
5. **MergeBuffer fill contradiction and SMT shared-`rr_ptr` starvation (Audit 5):** `MB L141` still promised one fill read every cycle; under SMT, a single shared `rr_ptr` starved position `2` in thread A when thread B's fires reset the pointer past `2`; optional 32×9b `ld_wb_ptr` boost added ~4 FO4 and 288 toggling comparators.
6. **Blocking — Absent-line PL2 `release_event` bypassing `evict_notify` and `C_DM` starvation on row 5f (Audit 6):** `L1DCache L263` snooped `evict_notify`, missing PL2 absent-line `release_event` (merged in CacheCtrl before `snoop_inv`, `PL2 L656–658`). Row `5f` used `C_DM` (gated on `dcache_load_pa_rdy`, which paired traffic can hold low), and split rows `5c`/`5d` lacked explicit `¬retry`.
7. **Blocking — Atomic cursor reach, early-pop vs. retire, composed load-half closure, and cacheable SC exclusion (Audit 7):** `PSQ L408/412` selected only `canWB` owners; `PSQ L424/428` popped and sealed on accept before verdict; composed AMO load half needed explicit VLQ completion on `StoreDCacheResp`; cacheable SC needed an end-to-end exclusion proof across `state_rsv[tid]` and PL2 snoops.
8. **Cause propagation, post-commit admission overtake, and `order_id` wrap/zero (Audit 8):** `LU L231/242` and `PSQ L357/371` omitted `C_ST_FENCE`/`C_SMF_SNAP`; post-commit `order_id` assignment lacked a 1-bit admission interlock to prevent younger committed ops from overtaking a refused older one; `order_id` needed explicit `255 → 1` wrap (never issuing `0`) and `tid` on `Block L473`.
9. **Physical audit & area wins:** `outstanding_beats.byte_present[64]` had zero post-accept consumers (**4,096 unused bits**); `MB L113–117` still had a 97-bit (`291 > 256`) hot slice and omitted 32 `valid` bits + `state_completion_credits`.

## Mechanism Landed & Hardware Cost Delta

Every fix adds **0 CAMs, 0 array scans, and 0 new array ports**, while cutting **4,096 logical bits** from `outstanding_beats` and retiring the `MergeBuffer` `R = 3` readout waive (`81 × 3 = 243 ≤ 256`).

| Queue ID | Mechanism Landed | HW Delta (Parity) | Common-Case Perf |
|---|---|---|---|
| **LSQ-88** | **Chunk device deferral, `retry_mode` element-unit cflows, ROB-head ordered load claim (Audit 1):** Adds 1b `chunk_dev_committed` to `state_ord_seq[tid]` (deferring async cuts/TLBI/inclusive replays across the irreversible element prefix until chunk retirement or synchronous pre-validation trap at `vstart = e` with `0..e-1` preserved in `dest_vec_reg`, documented in `ADR-0014`); exempts `retry_mode == 1` from line coalescing (`LU L155`); gates `ordered` load claim on ROB head (`LU L141`). | **+1b/thread**; 0 CAM/scan/ports. | **0**. |
| **LSQ-89** | **Dispatch-latched `state_ord_store_fence[tid]` and `DRAINING` quiescence (Audit 2, Blocking):** Separates speculative load blocking from ROB-head `state_ord_store_seq` claim via 19b/thread `state_ord_store_fence[tid]` (`{valid, base_vsq_id, last_vsq_id}`, set at field-0 dispatch including same-bundle younger loads, cleared on `ord_drained` or covering squash). Includes `ord_store_active[tid] ∧ (phase == DRAINING)` in `has_stores_to_wb[tid]` and excludes `ord_bypass` from `state_stores_to_wb` decrement. | **+19b/thread**; 0 CAM/scan/ports. | **0**. |
| **LSQ-90** | **Detached-credit reconciliation, `W6b` arbitration, normative 2R/bank PSQ pre-pin & per-bank `drain_deny_cnt` (Audit 3, 4):** Reconciles `PSQ L220` and `PSQ L456` (`outstanding + detached_debt + free_credits = PSQCredits`); arbitrates `W6b` (`≤ 3`) with `s3 > s1 miss` (loser holds in `s1_l`); makes `PsqDataReadPortsPerBank = 2` normative with same-`ps_idx` coalescing, s3 pre-pin arbitration (oldest 2 win, 3rd replays cleanly at s3), and per-bank 3b `drain_deny_cnt[2]` reserving 1 bank port on saturation. | **+6 flops** (`drain_deny_cnt[2]`); 0 new LRQ/PSQ ports. | **0** on normal hits and ≤2 same-bank forwards. |
| **LSQ-91** | **MergeBuffer write-throttle bounds, per-thread `rr_ptr[tid]`, boost disabled by default (Audit 5):** Deletes contradicting `MB L141` fill-every-cycle claim, holds `s4_write_throttle_c1` until reserved opening (`≤ 4` cycles next opening, `≤ 4k` for `k`-th queued miss); adds per-thread 5b `rr_ptr[tid]` sharing one 32b parallel masked/unmasked PE (`CompletionQueueEntries` power of two, provably `≤ 32` turns/thread under SMT) and disables optional 32×9b `ld_wb_ptr` boost by default. | **+5b at 2T**, **−288 toggling comparators**, ~4 FO4 saved. | **0** (1 clean fire/cycle sustained). |
| **LSQ-92** | **LSQ `snoop_inv` departure snoop + head exact-PA fallback, unified retain-until-response atomics, SC exclusion, cause/`order_id` closure (Audit 6, 7, 8, Blocking):** Drives `ResponseBuffer[16]` `dep_seen` from actual LSQ `snoop_inv` acceptance (covering both `evict_notify` and PL2 absent-line `release_event`, 96 endpoints, active from demand birth), adds 1-head exact-PA fallback after `MaxDepRetries = 4`, reissues row `5f` via `C_RAR` (not `C_DM`), and gates `5c`/`5d` on `¬retry`. Extends `Parent §3.3`/`VSQ §1.1` ROB-head atomic capture + `PSQ §3.5` priority-0 head-atomic cursor, **retains PSQ node (`in_flight = 1, dataValid = 0`) until `StoreDCacheResp`**, closes composed AMO load half on `StoreDCacheResp`, and proves cacheable SC exclusion via local `state_rsv[tid]` fast-fail + PL2 single-in-flight `excl = 1` snoop tracking (`PL2 §1.2, §5.4`). Propagates `C_ST_FENCE`/`C_SMF_SNAP`, adds 1b/hart `ord_admit_pending[tid]` interlock, explicit `255 → 1` `order_id` wrap, `(tid, idx)` split matching, and `tid` on `Block L473`. | **+1b/hart** (`ord_admit_pending`); 0 CAMs/scans/ports. | **0** on common cacheable traffic. |
| **LSQ-93** | **Delete `outstanding_beats.byte_present[64]`, precompute `MB` static participation mask, reconcile `MB` totals (Audit Physical/Area):** Deletes unused 64-bit `byte_present` copy from `outstanding_beats` (**−4,096 bits** parity, −1,024 minimal, −64 write wires/beat); precomputes `MB.mask[16] := arch_mask ∩ [vstart, vl) ∩ chunk` once at `vec_exec_context` so `vl`/`vstart` move to the `R = 1` cold slice (**hot slice `81 × 3 = 243 ≤ 256`, genuinely retiring the `MB` `R = 3` readout waive!**); counts `state_completion_q.valid[32]`, `state_completion_credits`, and 2T `LQIdW = 8` explicitly. | **−4,096 logical bits**; retires `MB` `R = 3` readout waive. | **0**. |

## Judgment Calls Flagged Separately from Rulings

1. **`MaxDepRetries = 4` default (`L1DCache §3.5`):** Chosen as the conservative bound before switching the single oldest demand from 6-bit set-only `snoop_inv` comparison to exact line-address comparison. Configurable parameter.
2. **Pre-existing unrelated gate failure left untouched:** `tools/record_index.py` still flags pre-existing `docs/records/audit_2027-01-01-issue-queue-review.md` (missing frontmatter). Left untouched in this LSQ-only landing.

## External Conformance Owed

* **Commit / ROB / Dispatch:** Enforce `chunk_dev_committed` async-cut deferral (`ADR-0014`), trap with `vstart = e` on synchronous element-`e` pre-validation fault, assert `state_ord_store_fence[tid]` at field-0 dispatch (visible to same-bundle younger loads), and manage `ord_admit_pending[tid]` on post-commit `order_id` assignment.
* **L1DCache / PL2 / CacheCtrl:** Route `snoop_inv` LSQ-acceptance set index into `L1DCache` `ResponseBuffer[16]` `dep_seen` + 1-head exact-PA fallback; implement PL2 single-in-flight `excl = 1` snoop-vs-Unique exclusion check and `(tid, idx)` page-crossing half matching.
* **Code conformance:** Implement `LSQ-88`–`LSQ-93` across `src/cl/lsq_v2/`, `src/cl/l1d/`, and `src/cl/pl2/`.

## Qualification Cases Owed

* `LSQ-88`: Ordered device `vloxseg` with interrupt/TLBI between `e = 0` and `e = 1` (verifying deferral) and synchronous pre-validation fault at `e = 1` (verifying `vstart = 1` with `e = 0` preserved); restarted unit-stride 4-element same-line load in `retry_mode`; younger ordered load behind older ordered load at ROB head.
* `LSQ-89`: Delayed older instruction + speculative ordered indexed segment store `B` + younger load `L` to same address (proving `L` parks in `C_ST` from dispatch and never reads stale data); interrupt immediately after ordered-store authorization with empty Sbuffer.
* `LSQ-90`: 3 `s3` fates + 1 `s1` miss notice colliding on `W6b`; 16-node victim + 16-node self-replay verifying `outstanding + detached_debt + free_credits = PSQCredits`; 3 distinct same-bank `s3` forwarding winners + 3 identical winners coalescing + per-bank `drain_deny_cnt[bank]` under alternating other-hart drains.
* `LSQ-91`: 2T SMT `A:{0,1,2}`, `B:{3,4}` replenishment test verifying `A:2` fires within `≤ 32` A-turns; continuous 3 fast lanes + 2 queued misses + owed fill verifying `s4_write_throttle_c1` bounds.
* `LSQ-92`: Absent-line PL2 `release_event` arriving and draining during a miss (verifying `snoop_inv` sets `dep_seen` → `retry = 1` → `C_RAR` reissue); continuous unrelated same-set evictions triggering `MaxDepRetries` exact-PA head fallback; pending composed AMO with `canWB = 0` + delayed response + younger same-line load + FENCE; 2-hart `AMOADD.W` + `LR`/`SC` with snoop between SC accept and Unique grant; `order_id` `255 → 1` wrap + two `order = 0` loads + held older NC store.
* `LSQ-93`: Bit-exact equivalence of `outstanding_beats` without `byte_present[64]` across all forwarding classes; 256k-case participation equivalence of precomputed `MB.mask[16]` with `vl`/`vstart` in cold slice.

## Gate Results

* `python3 tools/lint-generated.py`: **PASS**
* `python3 tools/check_ste100.py --dictionary docs/spec/PROJECT_DICTIONARY.md --check-refs docs/spec/block/L1DCache_Block_Spec.md docs/spec/block/PL2_Block_Spec.md`: **PASS (0 errors)**
* `python3 tools/record_index.py`: regenerated `docs/records/INDEX.md` (new record indexed cleanly; exits nonzero solely due to pre-existing unrelated `docs/records/audit_2027-01-01-issue-queue-review.md`).
* **Not run here (CI / code tiers):** `cargo test`, Ratchet driver `check.sh`, Sail regen byte-identity.
