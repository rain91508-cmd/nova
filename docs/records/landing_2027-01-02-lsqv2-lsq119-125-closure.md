---
kind: landing
date: 2027-01-02
topic: nova-lsqv2-revised-architecture
queue-id: LSQ-119..LSQ-125
blocks: [LSQv2_LoadUnit, LSQv2_LoadQueueReplay, LSQv2_MergeBuffer, LSQv2_PhysicalStoreQueue, LSQv2_VectorLSQ, LSQv2_LSQParentCL, LSQv2_TestbenchInjection, L1DCache, ROB, Commit]
supersedes: [landing_2027-01-02-lsqv2-lsq113-118-closure.md]
---

# LSQv2 Independent Audit Closure (`LSQ-119`–`LSQ-125`)

Human-directed 2027-01-02 ("land, commit and push") closing all 7 technical findings and §8 area/timing catches in `audit_2027-01-02-nova-lsqv2-lsq113-118.md` (commit `ae58400`) with minimal area (~+136 bits net before −96b sparse W46 stamp savings), zero new CAMs or array ports, and zero latency or throughput penalty on common cacheable hits and scalar/unit-stride traffic. Baseline Nova `ae58400`.

## Problem Context

`audit_2027-01-02-nova-lsqv2-lsq113-118.md` audited `d32e1b8` (`LSQ-113`–`LSQ-118`) and identified:

1. **Scalar `skid_free` race, split metadata, W5 bandwidth & LRQ `s3` residue (Audit §1, Blocking):** `LU §1.0` tested `¬valid ∨ wb_skid_draining`, allowing a concurrent `s4` capture `C` at `(V, D, C) = (0, 0, 1)` or `(1, 1, 1)` to overflow the sole skid; `s4_wb_skid` lacked split half/cut metadata; skid drain + live bypass needed a shared W5 scalar grant; `LRQ` retained `s3` fate references and `14` instead of `15` causes.
2. **Non-FOF multi-register trap progress, post-delivery retry contradiction & carrier alias bit (Audit §2, Blocking):** `MB §3.4 #2` gated non-FOF traps on `next_release_chunk` even though unrestricted non-FOF loads never advance it; `MB §3.4 #9` declared post-delivery retry faults unreachable while retaining live post-fire mutation/detail/carrier rules; `MB §3.2 #3` dropped the `alias_old_mask` bit index for `carrier`.
3. **Scatter key units & delayed-return LRQ route schedule (Audit §3):** `LU §1.2` still referenced reverse bank map at `s3`; `MB §3.1 #3` compared local destination byte `b` against global element bounds; `LRQ.mb_link` was 9b (`4 + 5`), not 10b; delayed PL2 vector returns lacked a bank-local route prefetch schedule against replay launches.
4. **PSQ grant matrix & repeated-STA assert (Audit §4):** `PSQ §0` and `§3.2` disagreed on paired scalar `write_data` vs. fresh `write_addr` priority; `PSQ §3.1` raised on any second STA presentation after release, falsely rejecting legal batched cross-line appends.
5. **Parked `VStd` promises outside `(V, old psq_resv_ptr]` (Audit §5, Potential Deadlock):** A younger 8-field ordered chunk parked at dispatch (beyond `old psq_resv_ptr`) could hold all 8 `vstd_free_credits`, deadlocking an older ordinary vector store `V` cancelled by PSQ retreat after freeing its `vstd` slot.
6. **`L1DCache §3.5` Phase-1 clock-edge snapshot (Audit §6):** Sampling `release_queue_count` before accounting for `upstream_push`, `absent_push`, and `lsq_pop` on the final upstream transfer could snapshot `0` and miss the transferring notice.
7. **Residual width & testbench stimulus contracts (Audit §7):** `ADR-0014` still stated 6-bit `sib_remaining_exit`, 12-bit sparse stamp, and 24-chunk / 64-chunk data loads; `LSQv2_TestbenchInjection_Spec.md` still assumed `uopNum_max = 64` data uops and `VLEN/max(EEW, SEW)` for segment flows.

## Mechanism Landed & Hardware Cost Delta

| Queue ID | Mechanism Landed | HW Delta vs. `d32e1b8` | Common-Case Perf |
|---|---|---|---|
| **LSQ-119** | **Next-cycle `skid_next_busy`, pre-extended split skid, shared W5 grant, LRQ `s4` sweep:** Gates `s3` scalar PSQ forward pinning on `¬skid_next_busy` (`(V ∧ ¬D) ∨ C`; vector forwards bypass scalar skid; cache-only refused results stay in `L1DCache.ResponseBuffer`). Stores pre-extended 64b scalar data + `{is_split, is_frag1, split_cut(3b)}` in `s4_wb_skid[3]` (setting `state_split_done` only on accepted partial RF write). Shares 1 scalar grant/lane on W5 between skid drain and live bypass. Sweeps remaining `LRQ` `s3` references to `s4` and fixes `14 → 15` causes. | **0 new bits** (reuses 32b skid metadata). | **0** (direct C4 bypass when WB ready). |
| **LSQ-120** | **8-bit `settled_mask`, universal retry hold, clean post-delivery invariant, 1b `carrier_alias_old`:** Replaces 4b `sib_unsettled` with 8b `settled_mask` (+128b, 43b fault row, 1T MB total `4,464b`) so unrestricted non-FOF traps check exact older-sibling settlement `(settled_mask & ((1 << uop_idx) - 1)) == ((1 << uop_idx) - 1)` without `next_release_chunk`. Applies fault-capable retry hold to **every** vector load release (discard-only echoes do not block) and deletes obsolete post-delivery mutation text in `MB §3.4 #9`. Latches 1b `carrier_alias_old` in `state_carrier_info[tid]` (`13b`). | **+130 bits** (`+128b` `settled_mask` + `2b` `carrier_alias_old`). | **0** (non-FOF clean traffic stays unrestricted). |
| **LSQ-121** | **Destination-byte scatter units, 9b `LRQ.mb_link`, bank-local delayed-return route prefetch:** Aligns `LU §1.2` and `MB §3.1 #3` to `s4` local destination bytes (`b < VLENB`), deriving global element `chunk_idx · (VLEN/data_bits) + floor(b / data_bytes)`. Fixes `LRQ.mb_link` to 9b (`4 + 5`). Delayed PL2 vector returns prefetch `route_slice` via a 1-bit fair turn against replay launches on that bank (0 extra LRQ ports). | **+3 bits** (1b turn × 3 banks). | **0** (fast C4 hits & scalar untouched). |
| **LSQ-122** | **Unified PSQ grant matrix & scoped repeated-STA assert:** Unifies `PSQ §0` and `§3.2` priority (`resolution > sticky vstd_write_aged & atomic paired scalar with 1b pair_write_aged > fresh write_addr > ordinary cflow > early park`). Scopes `PSQ §3.1` repeated-STA assert strictly to duplicate `release_call` (`phase != reserved`) or `addr_arrived_cnt > psLsElem_latched`. | **+1 bit** (`pair_write_aged`). | **0**. |
| **LSQ-123** | **Revoke parked younger unbound `VStd` promises & joint promotion gate:** Extends unbound `vstd_free_credits` revocation to parked younger stores up to `state_enq_ptr` (checking `state_ord_store_fence[tid]` with 1b `ord_vstd_revoked` while keeping the age fence active, never touching PSQ credits outside `psq_resv_ptr`). Requires joint PSQ and `vstd_free_credits` grant at `Parent §3.6` promotion. | **+2 bits** (1b `ord_vstd_revoked` × 2T). | **0**. |
| **LSQ-124** | **Post-transfer `L1DCache §3.5` Phase-1 snapshot & stable owner:** Binds 5b departure hold (`phase` 1b + `rem` 4b) to one stable `ResponseBuffer` index until `retry = 1` acceptance. Loads post-transfer `down_next := down_old + upstream_push + absent_push − lsq_pop` on final upstream transfer (simultaneous up + down starts in Phase 0). | **0 new bits**. | **0**. |
| **LSQ-125** | **9b sparse W46 stamp, 3b `ADR-0014` pending count & `TestbenchInjection` RVV §7.8 alignment:** Narrows sparse sibling-0 W46 stamp to 9b (`1 + 5 + 3`) and aligns `ADR-0014` to 3b `sib_remaining_exit`. Aligns `ADR-0014` qualification and `LSQv2_TestbenchInjection_Spec.md §0/§3` to `MaxDataUops = 8`, `MaxIndexBeats = 64`, and `VLEN/data_bits` segment flow count. | **−3b/ROB slot** (−96b at 32 slots). | **0**. |

## Qualification Cases Owed

* `LSQ-119`: `(V, D, C) = (0, 0, 1)` and `(1, 1, 1)` consecutive scalar forwards under WB refusal verifying `skid_next_busy` triggers `C_PSQ_BANK` without overflowing `s4_wb_skid`; split-load half refusal setting `state_split_done` only on accepted partial RF write; 3 skid drains + 3 live bypasses sharing W5.
* `LSQ-120`: 2-register non-segment non-FOF load with chunk 1 completing first and chunk 0 trapping via `settled_mask`; universal retry hold blocking clean slot release until fault-capable retry settles; carrier firing with latched `carrier_alias_old`.
* `LSQ-121`: Chunk 1 local byte 0 (`VLEN = 128, SEW = 32`) passing `b < VLENB` and mapping to global element 4; delayed PL2 vector return contending with replay launch on LRQ bank 0 under 1b fair turn.
* `LSQ-122`: Batched cross-line scalar store releasing on low half and appending high half after bank denial; 2-residual-slot bank arbitrating paired scalar write vs. fresh `write_addr` vs. sticky `vstd_write_aged`.
* `LSQ-123`: Older `W` holding residency, ordinary `V` freeing `vstd`, younger 8-field ordered chunk parked beyond `psq_resv_ptr` holding all 8 promises, `W` cancelling `V`, revoking the parked group (`ord_vstd_revoked`), and completing deadlock-free.
* `LSQ-124`: Single upstream `evict_notify` match transitioning into empty `ReleaseQueue` with `down_next = 1` (and with concurrent `absent_push` + `lsq_pop`).
* `LSQ-125`: 9b sparse W46 stamp and 3b `sib_remaining_exit` across `C = 8` wrap; `TestbenchInjection` illegal >8 data-uop rejection and `VLEN/EEW` segment flow count at `EEW = 8, SEW = 32`.
