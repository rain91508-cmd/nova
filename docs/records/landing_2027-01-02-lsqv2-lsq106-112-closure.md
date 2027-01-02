---
kind: landing
date: 2027-01-02
topic: nova-lsqv2-revised-architecture
queue-id: LSQ-106..LSQ-112
blocks: [LSQv2_Block, LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit, LSQv2_LoadQueueReplay, LSQv2_LoadUnit, LSQv2_VectorLSQ, LSQv2_LSQParentCL, LSQv2_MergeBuffer, LSQv2_LoadQueueRAR, L1DCache, ROB, Commit]
supersedes: [landing_2027-01-02-lsqv2-lsq100-105-closure.md]
---

# LSQv2 Independent Audit Closure (`LSQ-106`–`LSQ-112`)

Human-directed 2027-01-02 ("land, commit, and push") closing all 8 technical findings and §9 area catches in `audit_2027-01-02-nova-lsqv2-lsq100-105.md` (commit `a019bd9`) with minimal area and zero latency or throughput penalty on common cacheable hits and scalar/unit-stride traffic. Baseline Nova `a019bd9`.

## Problem Context

`audit_2027-01-02-nova-lsqv2-lsq100-105.md` audited `f5be2c2` (`LSQ-100`–`LSQ-105`) and identified:

1. **Bank-to-element route mismatches (Audit §1, §9):** `PSQ §2` used `n mod (EEW/8)` instead of normalized `data_bytes` (`VectorLSQ §2`); `SU §2` still listed 16b `reuse_elem_mask` and a stale 384b saving; `SU §1.2`/`PSQ §1.1, §2`/`Block §2.1` retained `elem_set`; `LRQ §1.1`/`LU §3.2` still rewrote `bank_map` at translation hit; `LRQ.bank_to_elem` needed separation from the replay address readout to keep replay at 450 wires.
2. **PSQ allocation & write-aging contradictions (Audit §2):** `PSQ §3.2` retained stale post-compaction park-offset text; `vstd_write_aged[bank]` claimed 4 denials with 1 bit and no counter; `drain_reserve_bank` lacked 1-cycle lead time and output-latch readiness.
3. **`VStd` credit ownership (Audit §3):** Ordered chunks could release `vstd_free_credits` at `set_executed` while physical `vstd` records remained occupied until drain end; ordinary `replay_free` after `vstd` free lacked re-acquisition priority; `SU §2/§3.5a` retained stale empty-ordered text.
4. **Refused forwarded result writer (Audit §4, Blocking):** `LU §2` assigned WB-refused PSQ forward hits to cache-owned `L1DCache.ResponseBuffer`, which has no forwarding write path and can still owe a delayed cache echo. `Parent W6b` and `LRQ` retained s3 / missing AMO-precheck text.
5. **Non-segment FOF finality deadlock + `uop_idx` lookup (Audit §5, Blocking):** A 2-register unit-stride FOF with a positive-index fault in chunk 0 deadlocked chunk 1 waiting on `next_release_chunk` because only segment carriers enqueued into `state_completion_q`. `MB §3.2 #3` indexed `alias_old_mask[uop_idx]` without `uop_idx` in `state_completion_q`.
6. **Coherent atomic protocol conflicts (Audit §6):** `PSQ §1.3` restricted `excl = 1` to NC SC; `PSQ §3.5` listed NC inside pre-retirement `Coherent SC`; `SU §2` listed 4 `state_rsv` mutators; `SU §3.3 #3` popped composed AMO on response; `Block §6.3a` completed cacheable SC at poll; `Parent §2` decremented `stores_to_wb` at accept rather than terminal grant.
7. **`is_split` propagation & moving departure count (Audit §7):** `LU §1.2` and `L1DCache §1.8` omitted `is_split`; `PSQ §0/§1.3` hard-wired `is_frag1 = 0` on drain; separate 4b + 3b counts in `L1DCache §3.5` could lose an upstream `evict_notify` notice when it transferred into an empty `ReleaseQueue`.
8. **RAR classification & width contract (Audit §8, §9):** `RAR §2` stored `is_multi_uop` on 96 resident rows instead of carrying it on the live querying pass `Q`; `Block`/`ADR-0014` mixed `MaxDataUops = 8` with `MaxIndexBeats = 64`; `MB §2` listed 19 instead of 20 added 2T control bits.

## Mechanism Landed & Hardware Cost Delta

| Queue ID | Mechanism Landed | HW Delta (Parity) | Common-Case Perf |
|---|---|---|---|
| **LSQ-106** | **Normalized `data_bytes` route & LRQ return-side slice:** `src_byte = local_ord * data_bytes + (n mod data_bytes)`; aligns `SU`, `PSQ`, `Block` to `VLENB × ElemIdxW` `bank_to_elem` / `reuse_bank_to_elem`; writes `LRQ.bank_map` once at birth; splits `LRQ.bank_to_elem` (192 return wires) off `resolved_addr` (450 replay wires) and adds 4b `first_elem` for unaligned unit-stride. | **0 new bits** over `LSQ-100`; replay readout stays **450 wires**. | **0**. |
| **LSQ-107** | **Clean PSQ allocation & 1-bit sticky write-aging:** Removes stale `PSQ §3.2` park-offset text (stall 1 cycle on bandwidth denial when `F0 + F1 > 0`, Nack/search only on `F0 + F1 == 0`, `write_addr > park`); 1b sticky `vstd_write_aged[bank]` sets on 1st write denial (0 counters); `drain_reserve_bank` reserves 1 cycle ahead with output-latch readiness. | **0 new bits**. | **0**. |
| **LSQ-108** | **Exact `VStd` credit conservation:** Conforms `SU §2/§3.5a` to empty-ordered vacuous W19/W19b; enforces `vstd_free_credits + promised_unbound + occupied == VStdEntries` (ordered credits release only on actual group-source free, never `set_executed`; ordinary replay after free re-acquires at NSQ promotion ahead of younger dispatches). | **0 new bits**. | **0**. |
| **LSQ-109** | **Per-lane `s4_wb_skid[LoadPorts]` & s4 W6b alignment:** Keeps `L1DCache.ResponseBuffer` strictly cache-owned; adds 1-entry per-lane LoadUnit `s4_wb_skid` (`3 × 160b = 480b`, 0-cycle C4 bypass when WB ready, pauses s0 on refusal); mirrors AMO s1 precheck in `Parent W6b`; aligns `LRQ` to s4; unifies `LU` future-slot throttle across C1/s2/s3 forwards before pinning. | **+480 bits** (`3 × 160b` lane skid); **0 new ports**. | **0** (direct C4 bypass when WB ready). |
| **LSQ-110** | **Unified queued-carrier for all multi-dest FOF & derived `uop_idx`:** Extends `MB §3.4 #6a` queued `carrier` enqueue + `next_release_chunk` advance to every multi-destination FOF partial-success fault (breaking 2-register unit-stride FOF deadlock); derives `uop_idx = (rob_idx - owner_rob_idx)` at Fire to index `alias_old_mask` (0 queue bits); fixes `MB §2` 2T control delta (`19 → 20b`). | **0 new bits**. | **0**. |
| **LSQ-111** | **Single coherent atomic protocol cleanup:** Removes NC from pre-retirement `Coherent SC` in `PSQ §3.5`; aligns `PSQ §1.3` `excl = 1`, `SU §2` 5 mutators, `SU §3.3 #3` retain-until-retire, `Block §6.3a` composed vs. standalone SC completion, `PSQ §3.2` standalone TB scope, and `Parent §2` `stores_to_wb` terminal grant. | **0 new bits**. | **0**. |
| **LSQ-112** | **Split propagation, single 4b combined departure count, live RAR `is_multi_uop`, `MaxDataUops`:** Adds `is_split` to `LU §1.2` and `L1D §1.8` and fixes `PSQ §0/§1.3` NC split `is_frag1`; replaces `L1D §3.5` 4b+3b counts with one 4b combined count (`0..12`, decremented only on LSQ `snoop_inv` accept, −3b); deletes 96-row `RAR.is_multi_uop` (−96b) and carries on live query/LU pass; defines `MaxDataUops = 8` separately from `MaxIndexBeats = 64`. | **−99 bits** (`−96b` RAR + `−3b` L1D) + 1 wire bit (`is_split`). | **0**. |

## Qualification Cases Owed

* `LSQ-106`: Unequal indexed widths (`SEW = 32, idx_eew = 64`), mask holes, nonzero chunk, translation replay, park reuse, and unaligned unit-stride second-line origin.
* `LSQ-107`: PSQ `(1,0)` simultaneous STA + park stalling 1 cycle without Nack; 1-bit sticky `vstd_write_aged` under continuous 3-write pressure; 1-cycle-ahead `drain_reserve_bank` with output-latch stall.
* `LSQ-108`: 8-field ordered validation + blocked drain with other-hart `VStd` allocations; ordinary `replay_free` after `vstd` free re-acquiring credit at NSQ promotion.
* `LSQ-109`: PSQ forward hit + delayed cache miss under WB bank refusal into `s4_wb_skid`; consecutive refused hits; squash during skid hold.
* `LSQ-110`: 2-register non-segment unit-stride FOF with element-1 fault under both `vta = 0` and `vta = 1`; derived `uop_idx` indexing `alias_old_mask` at Fire.
* `LSQ-111`: Same-core other-hart coherent write breaking SC before issue, after L1D accept, and after PL2 accept; delayed NC SC after head movement; simultaneous mark + pop net-zero `stores_to_wb`.
* `LSQ-112`: Page-crossing NC store halves carrying `is_split = 1, is_frag1 ∈ {0,1}` across `255 → 1`; upstream `evict_notify` transferring into empty `ReleaseQueue` under 4b combined count; `RAR` sibling-0 multi-uop vs. single-uop on requery.
