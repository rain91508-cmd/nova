---
kind: landing
date: 2027-01-01
topic: nova-lsqv2-revised-architecture
queue-id: LSQ-72..LSQ-76
blocks: [LSQv2_Block, LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit, LSQv2_LoadUnit, LSQv2_VirtualStoreQueue, LSQv2_VirtualLoadQueue, LSQv2_LoadQueueReplay, LSQv2_LoadQueueRAW, LSQv2_LoadQueueRAR, LSQv2_MergeBuffer, L1DCache]
supersedes: [landing_2027-01-01-lsqv2-audit-hw-refinement.md]
---

# LSQv2 Follow-Up Audit Closure (`LSQ-72`–`LSQ-76`)

Human-ruled 2027-01-01 ("yes, and push main") closing every finding in `audit_2027-01-01-nova-lsqv2-closure.md` (commit `7a2550c`) with minimal area and zero latency/throughput impact on common cacheable hits and unordered vectors. Baseline Nova `5af9aef`.

## Problem Context

`audit_2027-01-01-nova-lsqv2-closure.md` independently audited `5f9ca26` (`LSQ-49`–`LSQ-70`) and identified:

1. **Ordered indexed segment deadlocks, bypass forwarding hole, and VA re-translation (`3a`, `3b`, `3c`, `4`, `5`):**
   * `PSQ §3.5a` held `psq_cmt_ptr` until `ord_drained`, deadlocking Commit → `canWB` → activation (`SU §3.5a`); `SU §3.5a` also required a free sequencer at activation even though STA already claimed it, and younger `execute_store_data` could starve an 8-field chunk for `VStdEntries = 8`.
   * Bypass stores fired RAW without a PSQ slot and allowed younger load `L` to hit older resident `A` past bypass `B` (`PSQ §3.3` rule 2).
   * Ordered device loads deadlocked between `LU` `chunk_base_rob_idx == rob_head` and `LRQ` individual `rob_idx == rob_head` / `committed` checks; `vloxei` (`nf = 0`) left ordered IO unordered.
   * `VSQ §3.2 #3` trap `vstart = chunk_idx·(VLEN/data_bits)` could rewind below a nonzero incoming `vstart`.
   * Re-translating stored VAs after `chunk-safe` was vulnerable to TLB eviction, PTE updates, and post-chunk-safe TLBI; early field-0 free could erase `canWB` authorization evidence.
2. **Queue & pipeline alignment defects (`7`, `8`, `10`, `11`, Physical):**
   * Empty-participation vector loads never called `W50a`, leaving `VLQ.cflow_gen_done = False` forever.
   * Splitting W3 `disposition_return` across `s3` (`revoke`) and `s4` (`disposition_done`) allowed up to 6 concurrent returns on 3 lanes.
   * Registered RAW bank-queue enqueue + zero-count retire takes `P0Slots + 4` (8) cycles, not `P0Slots + 3` (7).
   * `MergeBuffer` fill reservation throttled `s2` launches at cycle `N` instead of gating on `s3` vector hits entering `s4` at `N+1`; scanning 16 of 32 `state_completion_q` entries could miss an older record in the other half; simultaneous 8-field segment release lacked paced enqueue.
   * `PSQ §3.1` victim `replay_free` freed up to 16 nodes in 1 cycle; frontier walks replicated 5-bit comparators; `PSQ §3.5a` retained stale `resp_owed`/`owed_next` wording.
3. **Composed-interface gaps (`Comp 1`, `2`, `5`, `6`, `7`):**
   * `LoadUnit §1.0/§3.3` retained stale `s2` PA-read/echo wording contradicting `C1` paired demand.
   * `L1DCache §3.5` returned PL2 miss bytes without the 12-entry departure-queue check applied to tag publication.
   * `StoreUnit §3.3/§3.4` and `PSQ §3.5` did not bind composed cacheable AMO/SC to the coherent transaction.
   * `VSQ §3.6 #8` overwrote one held fence, held even older loads inside occupied `s2` lanes, and omitted `FENCE r,r` older-load completion.
   * 5-bit `order_id` risked wrap under a slow peripheral, was absent on `StoreToDCacheReq`, and page-crossing NC `frag0` could issue before `frag1` verified non-device type.

## Mechanism Landed & Hardware Cost Delta

| Queue ID | Mechanism Landed | HW Cost (Parity) | Common-Case Perf |
|---|---|---|---|
| **LSQ-72** | **Ordered indexed segments & restart (`3a`–`3c`, `4`, `5`):** `ord_bypass` passes `psq_cmt_ptr` at `ord_validate` (vacuous RAW); `state_ord_store_seq[tid]` claims at field-0 dispatch (`IDLE → VALIDATING → DRAINING`), backpressures younger `execute_store_data` until `nf + 1` `vstd` slots hold, and stores `MaxFlowNum` validated PA pairs (`16 × 94b = 1,504b`/thread, deleting drain-time DTLB re-translation); younger loads park in LRQ `C_ST` behind `ord_base_vsq_id`; `state_ord_seq[tid]` holds `{ord_dev_lrq_idx(6b), ord_dev_granted(1b)}` bypassing LRQ `head_gated`/`C_SO` (also covering `vloxei` `nf = 0`); `VSQ` sets `trap_vstart = max(incoming_vstart, chunk_base)` and adds 10b/thread `state_chunk_auth[tid]`. | **+~753b/thread** net vs. prior VA table (**still 4.6× smaller** than deleted 6,912b `vstd[8]` PA array); 0 CAMs/ports; deletes bypass RAW queries & drain DTLB re-translate. | **0** (common unordered vectors & scalars untouched). |
| **LSQ-73** | **Empty-vector `gen_done`, s4-aligned W3, RAW bound (`7`, `8`, `10`):** Empty-participation and fault-halted vector `s0a` emit `(tid, lq_idx, count = 0, gen_done = True)` on the idle vector `W50a` slot (`W = 4` unchanged). LoadUnit carries 1b `s4_is_revoke` per lane (+3b) so all W3 `disposition_return` fire from `s4` (`≤ LoadPorts = 3` exact). `PSQ` `alloc_gen` widens formula to `max(4, ceil(log2(P0Slots + 5)))` (4b at defaults) with `2^alloc_gen_w > P0Slots + 4` and `RawSettleGroupDepth >= P0Slots + 4` asserts. | **+3 bits** total; 0 new ports. | **0**. |
| **LSQ-74** | **MB s3-gated fill reserve, 32-entry scan, PSQ detached replay-free & ready flags (`11`, Physical):** `vrf_fill_read` grants in cycle `N` only when `s3_vec_hit_count <= LoadPorts - 1`, deferring 1 cycle with 1b `fill_throttle_s2` when all 3 `s3` lanes hold vector hits (0 extra data latches, 0 C4 backpressure). `MergeBuffer` preselect scans all 32 local records (`32 × 11 = 352 ≤ 512`, global oldest, `R = 1` VLQ recheck at fire) and paces multi-field chunk enqueue at `≤ LoadPorts` (3)/cycle. `PSQ` victim `replay_free` frees `≤ PsqCleanNodesPerCycle` (4) nodes immediately and detaches any tail to 7b `detached_free_cursor`; adds 4b/owner decoded ready flags (`512b`) for the 7 frontier walks. | **+520 bits** total; 0 new CAMs/ports. | **0** (full 3/cycle vector returns with no fills, 2+1 with continuous fills, global-oldest clean fire). |
| **LSQ-75** | **C1 paired demand sweep & Comp 2 PL2 miss-response guard:** Sweeps `LoadUnit §1.0/§3.3` so paired cacheable demand + `dcache_echo_issued` fire at `s1` (`C1`) and `s2` `dcache_load_pa_req` serves independent PA reads only. `L1DCache §3.5` checks the 12-entry pending departure/release queues before returning PL2 miss bytes to LSQ. | **0 bits** (reuses existing 12-entry departure check). | **0** (L1 hit path untouched). |
| **LSQ-76** | **Comp 5 coherent AMO/SC, Comp 6 oldest-FENCE LRQ park, Comp 7 8b `order_id` & NC page-cross gate:** Binds composed cacheable AMO/SC in `StoreUnit §3.3/§3.4` + `PSQ §3.5` to single head-authorized coherent transaction on `dcache_store_pa_req` (standalone local RMW/rsv scoped to TB mode). `VSQ §3.6 #8` + `LoadUnit §3.3 #1` hold the oldest unresolved FENCE (`~20b`/thread) and park strictly younger loads in LRQ `C_ST` before `C1` (fixing `s2` lane deadlock & `FENCE r,r`). Widens `order_id` to 8b per hart on both `LoadToDCacheReq` and `StoreToDCacheReq`; holds page-crossing NC `frag0` PA issue until `frag1` clears `s1`. | **+~13b/thread**; 0 new CAMs/ports. | **0** on common cacheable loads/stores. |

## Qualification Cases Owed

* `LSQ-72`: 2-field ordered indexed store at head with empty PSQ reaching first beat (3a); inverse STD readiness with full `VStdEntries = 8`; `older resident A → bypass B → younger L` all to `x` reading `B` (3b); 8×16 ordered device load with 24 LRQ slots + `vloxei` 2-read device order (3c); store trap at element 5 with incoming `vstart = 3` preserving `0–2` (4); TLB eviction/PTE remap during ordered drain using latched PA pairs + field-0 early free under `state_chunk_auth` (5).
* `LSQ-73`: All-masked / `vl = 0` / `vstart ≥ vl` vector load dequeuing from VLQ head via zero-count W50a close (7); simultaneous 3-lane `s3` replay + `s4` completion emitting ≤ 3 fused `disposition_return` from `s4` (8); 8-cycle bank-enqueue-to-pulse span and elaboration assert sweep (10).
* `LSQ-74`: 3/cycle vector arrivals with no fills and 2+1 with continuous fills under `s3_vec_hit_count` + `fill_throttle_s2`; sparse far-half record in `state_completion_q[32]` selected as global oldest; 8-field chunk paced enqueue; 16-node replay-free victim detaching 12-node tail to `detached_free_cursor`.
* `LSQ-75`: `s2` RAR denial after `C1` continuation capturing `C3` status, discarding `C4` data, and reissuing independent PA read; held departure notice blocking PL2 miss-response byte delivery until LSQ accept + 1.
* `LSQ-76`: 2-hart concurrent `AMOADD` + snoop racing SC; `FENCE r,r` with delayed older load, `FENCE rw,rw` store buffering, and 3 younger loads parked in LRQ while older miss retries; 8-bit `order_id` stall at 127 span; page-crossing NC/device fault with zero `frag0` side effect.
