---
kind: landing
date: 2027-01-02
topic: nova-lsqv2-revised-architecture
queue-id: LSQ-113..LSQ-118
blocks: [LSQv2_Block, LSQv2_LoadUnit, LSQv2_LoadQueueReplay, LSQv2_MergeBuffer, LSQv2_StoreUnit, LSQv2_PhysicalStoreQueue, LSQv2_VectorLSQ, LSQv2_LSQParentCL, L1DCache, ROB, Commit]
supersedes: [landing_2027-01-02-lsqv2-lsq106-112-closure.md]
---

# LSQv2 Independent Audit Closure (`LSQ-113`–`LSQ-118`)

Human-directed 2027-01-02 ("land, commit, and push") closing all 8 technical findings and §9 area/timing catches in `audit_2027-01-02-nova-lsqv2-lsq106-112.md` (commit `0b22370`) with net area savings (~−358 bits vs. `3e56812`), zero new CAMs or array ports, and zero latency or throughput penalty on common cacheable hits and scalar/unit-stride traffic. Baseline Nova `0b22370`.

## Problem Context

`audit_2027-01-02-nova-lsqv2-lsq106-112.md` audited `3e56812` (`LSQ-106`–`LSQ-112`) and identified:

1. **Consecutive writeback refusals & `s3`/`s4`/W40 edges (Audit §1, Blocking):** Stopping `s0` on WB refusal left scalar `B` already in `s3` able to reach `s4` while scalar `A` occupied `s4_wb_skid`. `LU §2` also conflated `winner_pin` release, actual cache-echo W40, and WB-acceptance effects, and `LRQ` still placed several enqueue/data references at `s3`.
2. **FOF release, trap progress & late-retry carrier (Audit §2, Blocking):** `MB §3.4 #6a` advanced `next_release_chunk` on carrier enqueue rather than final-field transfer; `MB §3.4 #6a` all-siblings wording conflicted with `§3.4 #2` trap finality on an element-0 trap with an admitted younger chunk; `MB §3.4 #9` allowed a retry fault after clean delivery fire, leaving the lowest-faulting sibling with no slot or queue record.
3. **Both directions of byte routing & LRQ route ports (Audit §3):** `SU §1.2` omitted `psLsElem` and `release_call`; `SU §2/§3.5` retained `elem_set` / `reuse_elem_set`; `MB §1.1` and `§3.1 #2` disagreed on who scatters load bytes; `LRQ` needed explicit separation of narrow `{mb_index, fs_idx}` from bank-local `route_slice`.
4. **N-bank PSQ generalization & `VStd` replay deadlock (Audit §4, §5):** `PSQ §3.2` hardcoded `F0 + F1 == 0` and 3 writes/bank (breaking `PsqBanks = 4`). An older ordinary vector store `V` cancelled by PSQ retreat after freeing its `vstd` record could deadlock against a younger 8-field ordered chunk holding all 8 unbound `vstd_free_credits`.
5. **External request tuples & 2-phase departure hold (Audit §6, §7):** `Block §0/§3.1` omitted `is_split` from `LoadToDCacheReq`/`StoreToDCacheReq` and limited `excl` to NC/device; `SU §3.4 #2` needed `sc_failed` granted terminal pop wording; `L1DCache §3.5`'s combined 4-bit departure count could decrement to zero early if a new absent-line event entered `ReleaseQueue` ahead of a transferring upstream `evict_notify`.
6. **RVV §7.8 `MaxDataUops = 8` envelope, `is_multi_uop` carrier & area/timing (Audit §8, §9):** `Block §2.1` and `ADR-0014` still mixed 64-chunk / 24-uop data runs with `MaxDataUops = 8` (RVV §7.8 `(nf + 1) × max(1, data_EMUL) ≤ 8` vs. `MaxIndexBeats = 64`); `LU`/`LRQ` omitted `is_multi_uop` from their payload lists; `s4_wb_skid` needed only 64b scalar data, `first_elem` could overlay into `route_slice`, `MB`/`W46` counters narrowed to `3b`/`4b`, and non-carrier `MB` Fire needed to avoid 2 dependent array reads.

## Mechanism Landed & Hardware Cost Delta

| Queue ID | Mechanism Landed | HW Delta vs. `3e56812` | Common-Case Perf |
|---|---|---|---|
| **LSQ-113** | **Pre-pin `s3` skid reservation, 64b scalar `s4_wb_skid`, edge split, LRQ s4 alignment:** At `s3`, a PSQ forward hit requires `skid_free := ¬s4_wb_skid[lane].valid ∨ wb_skid_draining[lane]` before pinning (else structural `C_PSQ_BANK` replay). Narrows `s4_wb_skid[3]` to 64b scalar data + 32b metadata (`288b` total). Separates `winner_pin` capture, actual-echo W40, and WB-accept architectural effects. Aligns `LRQ §1.1/§2/§3.1/§3.4` to `s4`. | **−192 bits** (`480b → 288b`); 0 new ports. | **0** (direct C4 bypass when WB ready). |
| **LSQ-114** | **Unified FOF release, trap older-only finality, no post-delivery retry fault, fast MB Fire:** Clean, covered, and partial-success `carrier` fields all transfer via `chunk_enq_pending` with `next_release_chunk` advancing only on final-field transfer. Trap finality checks `chunk_idx == next_release_chunk` + chunk `field_ready_mask` + `state_fault_detail[tid]` (never waiting on younger chunks). Clean slot release holds until all fault-capable retries settle, making post-delivery retry faults unreachable (`§3.4 #9` becomes a defensive drop/assert sink). Non-carrier `MB` Fire decodes `kind == dest_alias_old` directly; only the active `carrier` pre-reads `instr_fault_state[state_carrier_info[tid].fs_idx]` in parallel with VLQ. | **0 new bits**; removes 2-array-read FO4 risk on MB Fire. | **0**. |
| **LSQ-115** | **Unified LU scatter, `first_elem` overlay, bank-local `route_slice`, SU cleanup:** Aligns `SU §1.2` (`psLsElem`, `release_call` consumed on grant only) and `SU §2/§3.5` (`bank_to_elem` / `reuse_bank_to_elem`). `LoadUnit` is the sole scatter owner feeding destination-indexed `dst_byte_en` + `data` to `MergeBuffer`. Overlays `ElemIdxW` `first_elem` (relative to line intersection before masking) into low `route_slice` bits. Splits narrow 10b `{mb_index, fs_idx}` from bank-local `route_slice`. | **−240 bits** (`first_elem` overlay); 0 return bank conflicts. | **0**. |
| **LSQ-116** | **N-bank PSQ generalization & retreat-revoked unbound `VStd` promises:** Generalizes `PSQ §3.2` to `PsqBanks ∈ {2, 4}` (reserve fixed-bank writes first, steer fresh across all banks, Nack/search only on `∀b, F_b == 0`, park reuse at 0 free rows). Binds sticky `vstd_write_aged[bank]` to held request. PSQ retreat revokes younger unbound `vstd_free_credits` promises in `(V, psq_resv_ptr]` (including unbound ordered chunks, keeping `state_ord_store_fence` active) so older victims re-promote deadlock-free. | **0 new bits**. | **0**. |
| **LSQ-117** | **External tuple `is_split`/`excl`, SU fast-fail pop, 2-phase 5b departure hold:** Adds `is_split` to `Block §0/§3.1` `LoadToDCacheReq`/`StoreToDCacheReq`, includes coherent cacheable SC in `Block §3.1` `excl`, specifies `LoadToDCacheReq.idx = lq_idx` at `LU §1.2`, and clarifies `SU §3.4 #2` fast-fail via `sc_failed` granted terminal pop. Replaces `L1DCache §3.5` combined count with a 2-phase 5-bit serialized hold (Phase 0 upstream `evict_notify` transfers → Phase 1 `ReleaseQueue` count + 1 cycle). | **+1 bit** (`5b` vs. `4b` cut); 0 new CAMs. | **0**. |
| **LSQ-118** | **RVV §7.8 `MaxDataUops = 8` envelope, narrowed MB/W46 counters, live `is_multi_uop`:** Aligns `Block §2.1` and `ADR-0014` to RVV §7.8 `(nf + 1) × max(1, data_EMUL) ≤ 8` (`MaxDataUops = 8` vs. `MaxIndexBeats = 64`). Narrows `MB.instr_fault_state` counters to `3b`/`4b` (`39b`/entry, **−224b**, 1T MB total `4,335b`) and `W46` `sib_remaining_exit` to `3b` (**−6b**). Explicitly lists 1b `is_multi_uop` in `LU §1.1` W2/reissue and `LRQ §1.3/§2` (`+60b` in LRQ, net −36b vs. deleted 96-row RAR bit). | **−170 bits** (`−224b` MB − `6b` W46 + `60b` LRQ). | **0**. |

## Qualification Cases Owed

* `LSQ-113`: 3 consecutive scalar forwards under WB bank refusal verifying `s3` `skid_free` triggers `C_PSQ_BANK` without overflowing `s4_wb_skid`; forward hit + delayed miss firing W40 only on actual echo; squash during skid hold.
* `LSQ-114`: 4-field FOF chunk transferring `carrier` first and advancing `next_release_chunk` on 4th field; element-0 trap with admitted younger chunk firing without waiting on chunk 1; clean slot release held until fault-capable retry settles.
* `LSQ-115`: Unequal widths (`SEW = 32, idx_eew = 64`) on both store and load; unit-stride starting at offset 60 with masked elements 4–5 keeping `first_elem = 4`; bank-denied `write_addr` `release_call` retry; 3 simultaneous returns from LRQ bank 0.
* `LSQ-116`: `PsqBanks = 4` with `(0,0,1,0)` free slots; older ordinary vector `V` cancelled by PSQ retreat after `vstd` free revoking younger unbound 8-field ordered `vstd_free_credits` promise and completing deadlock-free.
* `LSQ-117`: `L1DCache §3.5` upstream `[U1, U2]` (`U2` matching) with intervening absent-line event `A` transitioning Phase 0 → Phase 1 and holding until `U2` LSQ accept + 1; `order = 0` split pairing via `idx = lq_idx`; `SU` local SC fast-fail under W20 refusal.
* `LSQ-118`: Single-uop vs. sibling-0 multi-uop vector load RAR classification across LRQ replay and park requery; `MaxDataUops = 8` decode/MB admission assert with 64 index operand beats.
