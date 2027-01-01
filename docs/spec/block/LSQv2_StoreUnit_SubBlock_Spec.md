# LSQv2_StoreUnit — STA/STD pipelines + folded VStd + the AMO package — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Decisions in Force. 1. Interfaces (1.0 Stage contract. 1.1 CalleeIfcCL. 1.2 CallerIfcCL outputs. 1.3 Combinational reads). 2. Internal State. 3. Functionalities (3.1 STA s0. 3.1a Vector-STA cflow computation. 3.2 STA s1. 3.3 STD and the AMO package. 3.4 SC. 3.5 VStd. 3.6 Scalar misaligned store. 3.7 Ordering rules. 3.8 Translate Nack. 3.9 Kill / redirect discipline). 4. Timing. 5. Simplifications / Out of Scope.

> **Parent spec:** Block §0 (cflow concept). Block §2 (ports and sizes). Block §3.3. Block §3.4 (E2/E3 memoryType). Block §3.5(c) (STD routing). Block §5 (memoryType authority). Block §6.3 (LR/SC walk). Block §6.4a (vector store walk).
> **Wiring parent:** Parent §1.2b rows W2, W4, W4a, W4b, W13, W14, W16, W19, W19b, W27, W42, W45, W47, W48, Parent §3.3 (`nonSpecInstReady` SC branch sets `sc_verdict_pending` on the VSQ entry)
> **Consumes:** PSQ (`write_addr` one cflow slot per call, `write_data`, entry ids), RAW (`store_addr_writeback`), StoreSetCL (`mark_store_addr_ready`, ready events), LoadUnit (`set_reservation`, `amo_old_value`), VSQ (VSQ-id age key)
> **Implementation:** `pymtl3/o3/lsq_v2/store_unit_cl.py`

StoreUnit executes both halves of every store. The STA pipeline (`storeAddrPorts` + `VStoreAddrPorts` shared instances) translates stores and drives speculative effects. For a vector store uop, STA computes cflows by line-membership coalescing and bank-conflict splitting using the port operands and uop shape. STA allocates PSQ entries (`write_addr`, one call per cflow), releases credit over-reservation, builds the per-entry element-to-cflow map, and fires RAW queries (one slot per cflow).

The STD pipeline (`storeDataPorts` + folded VStd) delivers store data. A uop-granular `execute_store_data` call latches a pooled `vstd` record (§2), and a per-cflow `write_data` loop routes bytes through each entry's element set. All STA, STD, and VStd instances are shared across threads, with every pass carrying its own `tid`. StoreUnit also owns the per-thread LL/SC reservation registers and the AMO package (two-write RMW, RMW completion, and SC verdict).

## 0. Decisions in Force

The LSQv2 variant is declared at Block §0. This file follows that declaration.

- **STA/STD split.** Stores always decompose into STA and STD. STA receives `execute_store_addr` (from AddressCalcFU via IQ) and `execute_vec_store` (Block §3.5(a)). STD receives `execute_store_data` from ReadOperand, bypassing IQ and FUPool. Both halves arrive order-independently, and drain self-gates on PSQ per-entry state (PSQ §3.4, §3.5).
- **Vector operand set and uop shape.** `execute_vec_store` carries `base_vaddr`, `stride` (signed), `idx_operand[≤VLEN]`, and `vma_mask[VLEN]` from ReadOperand Phase A, plus the dispatch-latched uop shape `(vecMode, sew, eew, nf, vl, vstart, nsLsElem, field_idx, chunk_idx, ordered, idx_eew)`. This block never reads a register file or dispatch-time register values. Because the IQ entry lifetime ends on the last sibling accept (VectorLSQ §2), each accept carries its own shape.
- **Allocation and credit release.** STA allocates `psLsElem` PSQ entries (one per cflow) and releases `nsLsElem − psLsElem`. For every scalar store, `nsLsElem` is the static literal `2` (cross-line worst case, Block §0 I15), so no scalar port field is needed (§3.2 #1a). For vector uops, `nsLsElem` rides the execute-port shape (§1.1). Drain is VSQ-program-order. Issue is at most `DcacheWritePorts` beats per cycle in total, shared across entries and threads (PSQ §3.5) (PSQ-owned).
- **RAW shape and intra-uop guard.** RAW queries are line-granular, one slot per cflow. The intra-uop guard (Block §0 I16) applies at match sites only: the forward CAM and the RAW violation query (P1).
- **Alignment and no UnalignQueue.** The s0 alignment three-way adds a vector term. Any vector element address not naturally aligned to EEW raises `addr_misaligned` with no split (§3.1 #2c). Scalar in-line misalignment (including 16 B-crossing within one 64 B line) forms one bank-mapped cflow. Scalar non-atomic line-crossing forms two ordinary cflows linked under one VSQ entry. Each cflow has its own line PA and `memory_type`. The pair drains in VSQ link-list order (§3.6). No `uq`, `xhold`, or high-side `is_frag1` pass exists.
- **E2/E3 memory type.** `memory_type` arrives with `translate_result` (Block §3.3, §5). STA records it into the PSQ entry in `write_addr` before firing the RAW query (PSQ §3.1).
- **Privilege.** `priv` on `write_addr` is the privilege this pass's own translation was performed under. The pass produces it locally. No separate input carries it.
- **AMO-DRAIN.** Dispatch marks an atomic's load half `aq_class`, holding its PA read via `C_ST` until `drain_frontier ≥ sq_snap` in VSQ ids (Block §0 I17). The SQ half is a real one-cflow PSQ entry that holds frontiers like any store (§3.3 #3, §3.4).
- **Endpoint rule.** Every store readiness event fires at the `write_addr` or `write_data` edge, never at `fsm = 'executed'` or ROB release.
- **Reservation partitioning.** Per-thread LL/SC reservations (`state_rsv[tid]`) live here (§3.4). LoadUnit calls `set_reservation` at LR writeback. Squash clears reservations in the marked range at the mark (§3.4 #4).
- **AMO pair.** An AMO is an LQ+SQ pair linked through the parent's `lq_idx`-keyed pending table. Dispatch allocates the SQ half first (§3.3 #3).
- **Ports and determinism.** At most one call per interface per cycle per instance, with `det = 1`. Block §2 counts (`storeAddrPorts = 2`, `storeDataPorts = 2`, `VStoreAddrPorts = 1`, `VStoreDataPorts = 1`, `VStdEntries`) are global totals across all threads (§2).

## 1. Interfaces

Widths follow Block §2: `SQIdxW` (VSQ slot index, low `n` bits), `VSQIdW` (VSQ age key, `n + 2` bits), `ReqTagW`, `BankAddrW`, `BytePresentW = 64`, `NsLsElemW`, and `ElemIdxW`. All CalleeIfcCL inputs buffer into `pending_*` (Layer 1) and apply in `@update_once`.

From-dispatch references key on the VSQ id (`sq_phys_idx` ≡ `vsq_id`, Block §0). A PSQ entry id (`ps_idx`) exists only post-STA as a chain link returned by `write_addr`, never as a dispatch-time key. Per-uop records key on `uop_id := (vsq_id, uop_idx)` (Block §0): sibling `rob_idx` values are consecutive (ADR-0011), and the key names the sibling position, prefixed with `tid` in pooled tables (`(tid, vsq_id, uop_idx)`, §2).

### 1.0 Stage contract

| Stage | Function (one STA instance, one pass) |
|---|---|
| **STA s0** | Source arbitration (table below), scalar VA and byte-set computation, or vector cflow receipt from s0a (§3.1a, one cflow per cycle with `is_last`). Runs the alignment three-way with vector term (§3.1 #2). Allocates a `tlb_txn` slot and issues `translate_req` (`is_sq = 1`, `is_frag1 = 0`, `tlb_hint`, no stamp). Cross-line scalar holds s0 for two cycles, one request per cycle (§3.6). Barrier uops short-circuit (§3.1 #4). |
| **STA s1** | Receives `translate_result` (3-way, E2, attributed by `tlb_hint`). Hit fires §3.2 #1 (`write_addr` → `store_addr_writeback` → `mark_store_addr_ready`). Miss writes a Nacked PSQ entry for entry-driven re-translation (§3.2 #3, no IQ re-issue). Fault writes `fault_latch` and fault-marked `write_addr` (§3.2 #4). |

STD is single-stage (accept → §3.3). VStd is a per-uop delivery loop feeding the STD path (§3.5).

**STA s0 source arbitration (fixed priority, high to low):**

| Priority | Source | Interface |
|---|---|---|
| 1 | Vector store-address uop | `execute_vec_store` (operand set plus uop shape, §3.1a) |
| 2 | New scalar STA | `execute_store_addr` (Parent §1.2b W2) |

No high-side pass exists to inject. A cross-line scalar store derives both lines from one EA at s0 and issues two cflows in one pass (§3.6).

### 1.1 CalleeIfcCL

| Port | Caller (parent row) | Payload | Bound | Semantics |
|---|---|---|---|---|
| `execute_store_addr` | Issue router (Parent §1.2b W2) | `(tid, vsq_id, vaddr_operands, size, rob_idx, pc, flags{is_sc, is_atomic, is_acquire, is_release, is_cbo, cbo_class, barrier}, lq_snap, cluster_id, iq_local_id)` | 1 call / instance | New scalar STA into s0. `vsq_id` is the dispatch echo (VSQ §1). No `ssid` field exists (`mark_store_addr_ready` takes `(tid, vsq_id)` only, StoreSetCL §3.3). `barrier` is dispatch-latched from `insert_store` and drives §3.1 #4's short-circuit. No `nsLsElem` field rides this port because scalar `nsLsElem` is always `2` (§0). |
| `execute_vec_store` | Vector issue router (Parent §1.2b W2, Block §3.5(a)). The lane is ready while the pending latch and the skid are empty (Block §2.3 lane contract). A held uop starts when the active plan drains or is killed. | `(tid, rob_idx, uop_idx, base_vaddr, stride, idx_operand[≤VLEN], vma_mask[VLEN], vecMode, sew, eew, nf, vl, vstart, nsLsElem, field_idx, chunk_idx, ordered, idx_eew, cluster_id, iq_local_id)` | `VStoreAddrPorts` / cycle | Vector STA into s0a/s0. Carries ReadOperand Phase A operands, `uop_idx` (sibling position; consecutive `rob_idx`, ADR-0011), dispatch-latched uop shape, and `cluster_id` / `iq_local_id` (Block §3.5(d)). §3.1a uses the shape for mode-keyed flow enumeration, participation bounds, and `nsLsElem − psLsElem` release. |
| `execute_store_data` | ReadOperand path (not IQ/FUPool) | scalar: `(tid, vsq_id, data, squashed=False)`. vector: `(tid, uop_id, vs_value[VLEN])` with `uop_id := (vsq_id, uop_idx)` | 1 call / port | STD data for one scalar store (§3.3) or one vector store uop delivery trigger (§3.5, one call per uop). |
| `set_reservation` | LoadUnit s3 (LoadUnit §3.9) | `(tid, paddr, size, rob_idx)` | ≤ `LoadPorts` calls. One call comes from each completing lane. Same-cycle sets compose under the age guard in lane order. | Sets `state_rsv[tid]` on cacheable LR completion (§3.4 #1). Replaces only if `state_rsv[tid]` is invalid or the incoming LR is younger-or-equal (`is_not_before`). Ignores late older LRs so `sc` always pairs with the latest `lr` (RISC-V `Zalrsc`). NC LR never calls this port. |
| `amo_old_value` | LoadUnit s3 (Block §3.6) | `(tid, sq_phys_idx, data, size)` (`sq_phys_idx` = `vsq_id`) | ≤ `LoadPorts` calls. One call comes from each completing AMO lane. Each call names a distinct entry and is consumed on arrival. | Delivers the `is_amo_half` load value. Consumed on arrival to compute the RMW and issue the resolution `write_data` in the same cycle (§3.3 #3). |
| `nc_sc_verdict` | PSQ response consumption (Parent §1.2b W42) | `(tid, vsq_id, exok)` | 1 call / NC SC beat | Delivers the system monitor's `exok` verdict on an NC SC drain beat (PSQ §3.5). Consumed by §3.4 #2's NC arm. |
| `snoop_inv` | L1D snoop (Block §3.2 E1) | `(snoop_addr)` | 1 call | Clears `state_rsv[tid]` when `snoop_addr` matches the reserved set (§3.4 #5). Same E1 signal marks RAR released. |
| (redirect kill filter) | Global redirect (Parent §1.2b W13, order 3c) | Committed redirect register `state_redirect_rob_idx[tid]` + `ic_include_squash_inst` (Parent §2, §1.2a) | — | Read every pass. Drops any pass whose instruction is in the marked range (`≥` if `ic_include_squash_inst`, `>` otherwise, §3.9). Parent's fan-out mark also clears `state_rsv[tid]` in the marked range (§3.4 #4). |

**TB producer:** the translate responder (TestbenchInjection §4 #3) produces `translate_result` carrying PMA-derived `memory_type` (E2) for STA s1.

### 1.2 CallerIfcCL outputs

| Port | Consumer (row) | Payload | Fired |
|---|---|---|---|
| `translate_req` | Parent dedicated direct data TLB lane (one per STA lane) | `(tag, vaddr, tid, cmd ∈ {st, atom_w, cbo_m}, tlb_hint, force_virt)` (CA-3: `cbo_m` for `cbo.{clean,flush,inval}`). Tag bit field sets `is_sq = 1`, `is_frag1 = 0`, `idx = vsq_id`. `force_virt` comes from the VSQ entry. | STA s0 (both lines of a cross-line scalar pass across cycles, §3.6). `tlb_hint` comes from `alloc_tlb_txn` and attributes responses off-tag (`ReqTagW` unchanged, Block §2.1). No stamp rides this port. A response for a squashed or killed pass drops under the echo hold (PSQ §2). PSQ owns entry-driven re-translation on Parent §1.2b W4a (PSQ §1.3). |
| PSQ `alloc_tlb_txn` | PSQ (Parent §1.2b W27) | `(tid, vsq_id, is_frag1)` → `tlb_hint` or no id (PSQ §1.1 verbatim). `tid` is redundant on the global table, and `is_frag1` is always `0`. | STA s0, once per `translate_req` issue (§3.1 #3). Table full or same-cycle PSQ re-issue priority yields no id, retrying at s0. This port never frees slots. PSQ §3.9 frees at response landing, and kill never recycles. |
| PSQ `write_addr` | PSQ (Parent §1.2b W4) | `(tid, vsq_id, nsLsElem, slot: (vaddr, line_paddr, bank_map, elem_set, size, memory_type, has_exception, nack, cbo_class, is_sc, force_virt, priv))` → `ps_idx` or no id (PSQ §1.1 verbatim, one slot per call) | STA s1 (§3.2 #1a), at most `storeAddrPorts + VStoreAddrPorts` calls per cycle (`FlowIssueRate = 1`). `elem_set` holds ascending element indices (`MaxFlowNum` slots of `ElemIdxW` bits, empty for scalar). `nack:1` selects retry-producer, `has_exception:1` selects fault, neither selects addressed slot. Credit release `nsLsElem − psLsElem` fires once on allocation-beginning (batched) or marked (streaming) call. Empty free list triggers PSQ replay search (§3.2 #1a). |
| RAW `store_addr_writeback` | RAW (Parent §1.2b W4) | RAW §1.1 payload, one line-granular slot per cflow, intra-uop guarded (I16) | STA s1 for site 1 (allocated hit cflows, §3.2 #1b). PSQ owns site 3 on Parent §1.2b W4b (PSQ §3.9). |
| StoreSetCL `mark_store_addr_ready` | StoreSetCL (Parent §1.2b W4) | `(marks: [(tid, vsq_id)] ≤ DependentBroadcastWidth)`, one vec call per cycle. Each mark is per-uop, never per-cflow. No `ssid` or `storeSetHit` exists. | STA s1 when this landing completes the uop's translated set (§3.2 #1c, StoreSetCL §3.3). Never populates the LFST. |
| VSQ `set_executed` | VSQ (Parent §1.2b W19) | `(tid, uop_id, fault)` with `uop_id = (vsq_id, uop_idx)`. `fault` is `none` on normal completion, else faulting cflow identity + `elem` + `FaultInfo` (VSQ §1.1). | Sole store-side producer with five arms across four paths. Fires at scalar `write_addr` (§3.2 #1c), AMO RMW (§3.3 #3), or SC resolution / NC head gate (§3.4 #2). Vector uops fire at delivery (§3.5 #3) or zero-participation coalesce (§3.1a). Vector completion shares the edge with `set_store_delivery_done(tid, uop_id)` on Parent §1.2b W19b (Block §3.6, VectorLSQ store-record free). Placeholders use VSQ `set_barrier_processed`. |
| Ready events | StoreSetCL / parent (W14 context) | `(vsq_id)` addr-ready (uop-granular) | At the `write_addr` edge. |
| PSQ `write_data` | PSQ (Parent §1.2b W2/W4) | PSQ §1.1 verbatim. Cflow: `(tid, form=cflow, entry_id, byte_lanes, data)` + trailing (`sc_outcome`, `amo_outcome`, `cbo_zero`). Resolve: `(tid, form=resolve, entry_id, sc_outcome)`. Park: `(tid, form=park, vsq_id, vs_value[VLEN])` → `nack`. | STD/VStd accept (§3.3 #1, §3.5 #2), `amo_old_value` (§3.3 #3), and cacheable SC resolution (§3.4 #2a). Only `form=park` returns a 1-bit `nack` when the PSQ free list is empty. |
| STA response | Issue router | `accept` or `fault(FaultInfo)` (no store-side Nack response) | STA s1 (§3.2 #2, #4). |
| SC completion | WriteBack / IQ / scoreboard via parent bridges | `lsq_execute_resp` (`rd = 0` success / `1` fail), `fu_real_complete` (joins parent cycle completion mask, Block §3.1), `sb_setReg` | §3.4 #2 SC resolution (cacheable poll or NC `nc_sc_verdict`). |

**RAW fire-site attribution.** Each cflow fires `store_addr_writeback` once per settle event at one of two sites:
- **Site 1 (StoreUnit, Parent §1.2b W4):** fired at STA s1 (§3.2 #1b) for every hit cflow that allocates a PSQ entry.
- **Site 3 (PSQ, Parent §1.2b W4b):** fired at PSQ §3.9's fresh post-Nack result for Nacked cflows, once for each fresh-result landing that clears `no_valid_translation`.

No discriminator is needed because every allocated hit cflow is PSQ-resident and every Nacked cflow is known directly from `translate_result`. Parent §1.2b W4a carries only PSQ's entry-driven `translate_req` re-issue to DTLB.

### 1.3 Combinational reads

This block reads the following surfaces combinationally:
- **Own reservations and kill filter:** `state_rsv[tid]` (§3.4) and committed `state_redirect_rob_idx[tid]` / `ic_include_squash_inst` (§3.9).
- **PSQ transaction table state:** the matched slot's hold state (PSQ §2) for §3.2 #1's drop test.
- **AMO and SC operands:** PSQ entry `data` buffer by `entry_id` (AMO `rs2`, §3.3 #3). Also VSQ `amo_op` and `dest_phys_reg` by `(tid, vsq_id)` (VSQ §2, §3.3 #3, §3.4 #2). Nothing is latched at STA s1 for the SC poll. The verdict delivery's live read is sound. The VSQ entry cannot be freed while its verdict is pending (VSQ §3.2 #1a).
- **Chain-resolution surface:** VSQ `link_head` and PSQ `link_next` / element sets, plus first-byte entry `line_paddr`, `memory_type`, and `addrValid`. Shared by §3.3 #1 scalar STD accept, §3.5 #2 VStd loop, and §3.4 #2 SC poll. The SC poll reads no PSQ state outside this declared chain walk.
- **Parent-published status:** `cflow-arrived` for `(tid, vsq_id)` (PSQ §3.4, park-first checks §3.3 #1, §3.5 #2), `sc_verdict_pending[tid]` (Parent §3.4, §3.4 #2 poll). PSQ `free_credits` / `psq_resv_ptr` (§3.2 #1a) complete the set.

**Timing note:** scalar STA is two stages (s0 → s1). Vector STA adds s0a coalesce (+1 cycle to first `write_addr`, §3.1a). STD accept iterates the uop's ≤ 2-entry chain in one cycle. SC resolution is edge-delivered so PSQ drain reads it on the next cycle (PSQ §4).

## 2. Internal State

STA and STD latches (`sta[inst]`, `std[port]`) are shared transient latches carrying each pass's `tid`. `vstd` is a pooled array keyed by `(tid, vsq_id, uop_idx)` bounded by `VStdEntries` in aggregate across threads. `fault_latch` is keyed by `(tid, vsq_id)`. Reservations stay per-thread control as `state_rsv[tid]`. No `amo_rec`, `uq`, or `xhold` state exists (§3.3 #3, §3.6).

| Field | Reset | Set / cleared by | Meaning |
|---|---|---|---|
| `sta[i].s0_l` / `s1_l` | invalid | Stage edges | Shared STA instance `i` transient latches (carry pass `tid`): uop, `vaddr`/`byte_set`/flags or vector operands, translate outcome `{kind, paddr, memory_type, fault_info}`. |
| `std[p]` | free | `execute_store_data` accept → PSQ write | Shared STD port `p` pending scalar STD slot (carries pass `tid`). Holds deferred port-1 cross-line accepts (§3.3 #1). |
| `vstd[(tid, vsq_id, uop_idx)]` | free | Vector `execute_store_data` allocates. Delivery completion or replay-free frees (§3.5 #3). | Pooled per-uop VStd delivery record `{uop_id, vs_value[VLEN], delivered, reuse_elem_set}` bounded by `VStdEntries`. Holds delivery state and one park-reuse set latch. Element sets otherwise live in PSQ `data` buffers, §3.1a). Keyed with `tid` and `uop_idx` so sibling uops and threads never collide. |
| `state_rsv[tid].valid / addr / rob_idx` | invalid | `set_reservation` sets (guarded, §3.4 #1). SC resolution, squash, or snoop clears. | Per-thread LL reservation (never pooled). Names the aligned `2^LRSCReservationSetSizeExp`-byte block containing `addr` (Block §2.3). No size is stored. |
| `fault_latch[(tid, vsq_id)]` | invalid | Each faulting cflow's s1 folds `{elem}` in (§3.2 #4). The latch keeps the smallest element offered. First STA s0 arrival clears (§3.1). | Per-uop fault latch holding derived SEW-unit index `elem = ⌊e·EEW/SEW⌋` (VectorLSQ §2) for `set_executed`'s fault leg and trap `vstart`. |

**Mutation discipline:** stage latches mutate only in their own stage. `state_rsv[tid]` has four mutators: guarded `set_reservation`, SC resolution, squash clear, and snoop clear. `vstd.delivered` is set-only per occupancy per pooled key and resets on replay-free (§3.5 #3). This block holds no IQ re-issue state for Nacks (PSQ §3.9 owns Nack retry, and NSQ owns PSQ-full replay).

## 3. Functionalities

### 3.1 STA s0 — arbitration, address, alignment, translate issue

**First-arrival clear.** On the first STA s0 arrival that opens a uop's run, clear `fault_latch[(tid, vsq_id)]`. Later cflows of the same run do not re-clear. Every recycled `vsq_id` and every replay-free re-STA starts clean before any s1 fault latches.

1. **Arbitration and address.** Arbitrate per §1.0. For scalar stores, compute `vaddr` from address operands (AddressCalcFU computes EA) and the byte set from `size`. Run the alignment three-way and supply static `nsLsElem = 2` (§0). For vector stores, receive active flows and cflows from s0a (§3.1a) and run the alignment three-way with the vector term.
2. **Alignment three-way (scalar and vector):**
   - a. **Scalar aligned or in-line misaligned:** one bank-mapped cflow (including 16 B-crossing within one 64 B line) and one `translate_req`.
   - b. **Scalar line-crossing (non-atomic):** two ordinary cflows (one per line) delivered as two one-slot `write_addr` calls under one `vsq_id` (§3.6). Each carries its own line PA and `memory_type`. No `uq`, `xhold`, or high-side pass exists.
   - c. **Vector misaligned (and misaligned AMO/SC, CA-3):** any vector element not naturally aligned to EEW raises `FaultInfo(addr_misaligned)` at s0; any misaligned `AMO` or `SC` raises Store/AMO Access Fault (`cause = 7`, `tval = vaddr`) at s0 with no split and no second translate. The faulting element index `elem` is known at s0 and rides to s1's `fault_latch` (§3.2 #4).
3. **Translate issue and `tlb_hint`.** Call PSQ `alloc_tlb_txn(tid, vsq_id, is_frag1=0)` combinationally at s0 to obtain `tlb_hint` (§1.2, PSQ §1.1). If the 16-slot table is full or a PSQ re-issue wins priority (PSQ §2), `alloc_tlb_txn` returns no id. Stage s0 then holds and retries until granted. No NACK, drop, or counter applies. With `tlb_hint` in hand, issue `translate_req(tag, vaddr, tid, cmd, tlb_hint, force_virt)` with `is_sq = 1`, `is_frag1 = 0`, `idx = vsq_id`, and `cmd = st` (or `atom_w` for non-LR atomic/SC, or `cbo_m` for `Zicbom` `cbo.{clean,flush,inval}`, CA-3). No stamp rides the request. During translation, `tlb_txn[tlb_hint].location` names this s0 pass. No later write rewrites the field (§3.2 #1a). The slot outlives any kill and frees only when its response lands and is matched-and-dropped (PSQ §3.9). A line-crossing scalar store issues two translates across two s0 cycles with the same `idx`, `is_frag1 = 0`, distinct line `vaddr`, and distinct `tlb_hint` (§3.6). Re-STA after replay-free calls `alloc_tlb_txn` normally.
4. **Barrier short-circuit.** A `barrier`-flagged pass (§1.1) short-circuits at s0 with no translation, `write_addr`, PSQ slot, credit, RAW, LFST, or `set_executed`. VSQ `set_barrier_processed` handles placeholders.

### 3.1a Vector-STA cflow computation

Using the execute-port operands and uop shape (`vecMode, sew, eew, nf, vl, vstart, nsLsElem, field_idx, chunk_idx, ordered, idx_eew`, §1.1), compute active flows per addressing mode (`UNIT_STRIDE`, `WHOLE`, `STRIDED`, `INDEXED`, `SEGMENT`, `SEGMENT_STRIDED`, `SEGMENT_INDEXED`). Participation applies LoadUnit §3.1a #1's formula with the uop's own range `[chunk_idx·(VLEN/SEW), (chunk_idx+1)·(VLEN/SEW))` alongside instruction-level `vl` and `vstart`. Masked-off flows are inactive and allocate nothing. Whole-register stores carry decode overrides (`vl = VLMAX`, `vstart = 0`, all-ones mask, VectorLSQ §2). For `INDEXED`, element `e` reads bits `[e·idx_eew, (e+1)·idx_eew)` of `idx_operand` (VectorLSQ §3.4).

Coalesce active element bytes by 64 B line membership (not contiguity), at most one byte per dcache bank per beat. Any bank conflict within a line splits into a new cflow. Worst-case cflow count equals the flow count.

**Ordered formation.** An ordered uop enumerates its flows from the lowest element up. One cflow merges one continuous run of elements of its line only. A line entered again after the enumeration moved on starts a new cflow. The affine modes meet the run bound by construction. Only the indexed modes can split a line into runs. The `write_addr` calls issue in enumeration order. The append leaves the link list in ascending element order (PSQ §3.5).

**Staging fork (s0a + s0).** Store s0 splits into s0a (coalesce) feeding s0 (STA), mirroring LoadUnit §3.1a. Deterministic modes register their plan at accept. Other modes stream one cflow per cycle. s0a marks the last cflow of a uop's enumeration with `is_last`. STA starts pipelined on the first cflow (+1 cycle to first `write_addr` vs. scalar), and the `write_addr` run stays `psLsElem` cycles.

**Zero-participation uop (vacuous completion).** When the participation set is empty (`vl = 0`, `vstart ≥ vl`, or all slice elements masked off), `psLsElem` is `0`. This stage issues no `translate_req` and no `write_addr`. Instead, s0a fires `set_executed(tid, uop_id, fault=none)` on Parent §1.2b W19 (§1.2). That same edge triggers PSQ's W19 listener to release the full `nsLsElem` reservation (PSQ §3.0) without setting `sta_done` (PSQ §2, §3.8). The uop retires and frees through the normal VSQ walk (VSQ §3.2 #1b).

**`vstart` three-case (Block §0).** This block consumes the port's `vstart` as the participation lower bound. (1) Redirect or RAW nuke carries `vstart = 0`. (2) Trap resume carries `vstart = chunk_idx·(VLEN/SEW)` computed by VSQ (never here). (3) Interrupt mid-drain uses drain-then-interrupt.

**Element-to-cflow map ownership.** StoreUnit STA is the sole builder of the element-to-cflow map (Block §4 rows 12–13). VectorLSQ holds shape only and never builds or carries the map (VectorLSQ §3.3 #2).
- **Per-entry storage:** each `write_addr` call writes that cflow's `elem_set` into the allocated PSQ entry's `data` buffer (§1.2, PSQ §2). A park-reused entry keeps its parked bytes and takes no element-set write.
- **No uop-level map:** VStd reads `elem_set` directly from each PSQ entry (§3.5 #2). One exception holds. A park-reused entry keeps its parked bytes in the buffer. Its set is latched in the pooled `vstd` record at the reuse call. The routing loop reads the set from that record. The map outlives the IQ and VectorLSQ records with no deadlock.

### 3.2 STA s1 — translate result and the effect set

LoadUnit §3.1a #1 defines the participation formula, §3.1a computes it, and this section applies its results.

1. **Hit.** Attribute `translate_result` by `tlb_hint` (§3.1 #3), never by `tag`. A response for a killed pass drops matched-and-dropped. The slot is held until the response lands. No later pass consumes the response. Otherwise consume the payload. PSQ §3.9 frees the `tlb_txn` slot on response landing, never here and never on kill. Fire in deterministic order:
   - **a. PSQ `write_addr`.** Single-phase allocation, one slot per call, `psLsElem` calls total (`≤ storeAddrPorts + VStoreAddrPorts` calls/cycle), using PSQ §1.1's exact signature `(tid, vsq_id, nsLsElem, slot: (...))`. The returned `ps_idx` is the pass link for later calls. The value does not rewrite `tlb_txn[tlb_hint].location` (PSQ §2). `memory_type` is written before RAW fires (Block §5.3). Credit release `nsLsElem − psLsElem` fires once on the allocation-beginning (batched) or marked (streaming) call. The release decrements the outstanding counter (PSQ §2). For zero-participation uops, s0a fires the release with `psLsElem = 0` (§3.1a). For scalar stores, release equals `2 − psLsElem` (1 aligned, 0 cross-line).
     **Replay-search trigger:** if the PSQ free list is empty at `write_addr`, do not park or write a Nack mark. Immediately issue PSQ §3.1's `replay_search(tid, psq_resv_ptr, vsq_id)` in the same pass. A victim is replay-freed and re-issues from IQ NSQ. On an empty result, this store self-replays. Its pass aborts. It re-issues from IQ NSQ at re-promotion.
   - **b. RAW `store_addr_writeback` (site 1).** Fire one line-granular slot for each hit cflow that allocated a PSQ entry. Clean, flush, and inval CBOs pass an all-ones `byte_present` bitmap. Ordinary cflows pass their STA address footprint regardless of data arrival (PSQ §2). Site 1 fires once for each hit cflow landing. Re-STA after replay-free is a fresh detection run. PSQ owns site 3 for Nacked cflows (PSQ §3.9).
   - **c. StoreSetCL `mark_store_addr_ready(marks)`.** One vec call per cycle carries every completing mark. This pass adds its mark only when this landing completes the uop's translated set (PSQ §3.5). For streaming stores, the marked last call completes the set. Earlier hits, Nacks, `has_exception=True`, and PSQ-full search triggers fire nothing. When no STA landing completes the set, PSQ §3.9's retry-success edge or re-STA carries the duty.
     **SC / AMO / `set_executed`:** SC records nothing at STA s1 (the §3.4 #2 poll reads live VSQ and chain state). AMO SQ half is a normal one-cflow PSQ entry. Scalar stores fire `set_executed` at this edge. AMO waits for RMW (§3.3 #3), and cacheable SC waits for §3.4 #2 resolution. NC SC fires at the head gate without the verdict (§3.4 #2 NC arm).
2. **Pass completion.** Return `accept` to the issue router (FUPool owns ROB-side completion, §5).
3. **Miss (translate Nack).** No IQ re-issue runs for a translate Nack. If the PSQ free list is empty, take #1a's replay-search trigger instead of allocating a Nacked slot. Otherwise allocate a PSQ entry with pre-translation s0 fields (`vaddr`, `bank_map`, `size`, `cbo_class`), `nack:1`, and `has_exception:0`, skipping `line_paddr` and `memory_type`. Fire no RAW or StoreSetCL call. Keep the `tlb_txn` slot held until its walk response lands (PSQ §3.9 issues its own retry on a separate slot via Parent §1.2b W4a).
4. **Fault.** At the faulting cflow's s1, fold `elem` into `fault_latch[(tid, vsq_id)]` (§2). A smaller element replaces the value held. The value is final when the enumeration completes. Use the s0 element for misalignment (§3.1 #2c), or the cflow's first element for a TLB fault. If the faulting cflow's element mask is non-empty, its slot carries `has_exception:1` and `nack:0`. It still counts as a Hit landing for #1c. The outcome bits select the PSQ arm (PSQ §3.1). A `0,0` slot would read as a hit landing. That arm sets `addrValid`. The element mask is the uop's mask-operand bits over this cflow's element range. The fault arm is keyed on `elem`. A TLB fault’s `elem` is the cflow’s first element, so its mask is empty and the `has_exception` arm applies by construction. The non-empty arm governs mid-cflow faults on hit translations. In the degenerate empty-mask case (TLB fault or NC/MMIO atomic), issue `write_addr(has_exception=True)` with translated-so-far fields and never fire `mark_store_addr_ready`. Neither form's slot sets `addrValid` (PSQ §2). The non-empty-mask form records the translation's `line_paddr` and `memory_type`. The degenerate form writes neither field. No faulting entry is a forwarding supplier or a check key. Return `fault(FaultInfo)` to the issue router. An unordered vector cflow with an NC or device translation outcome takes this fault arm. Its `FaultInfo` is a store access fault. Its `elem` is the cflow's first element. No beat of the uop drains. Ordered uops are exempt. Scalar stores are exempt. Fire no RAW or LFST call: PSQ §3.4 treats `has_exception` as vacuously `raw_check_complete` once `sta_done` is set at STA (never pre-STA). A faulting store never commits or drains (VSQ §3.2 #1b) and is freed on trap squash. Non-LR NC/MMIO atomics and SCs complete the SQ half with `write_addr(has_exception=True)` (no RMW, no-op pop if retired). On replay-free, `fault_latch` clears at re-STA s0 and fault state is not a replay-search criterion.
5. **Mixed hit/Nack vector uop (per-slot rule).** Within one pass, hit slots take #1b (site-1 RAW fire). Nacked slots take #3 (mark, no RAW or LFST, PSQ retry). The same rule governs a one-hit/one-Nack scalar cross-line pair (§3.6 #2). Per-uop `mark_store_addr_ready` waits until the whole translated set completes, via this pass or PSQ §3.9's retry-success edge. On replay-free, the whole uop re-issues fresh with no surviving per-slot cursor.

- **Once for each hit cflow landing:** §3.2 #1b.
- **Fire-site attribution:** §1.2 note (site 1 on W4, site 3 on W4b, PSQ re-issue on W4a).

### 3.3 STD — scalar data delivery (chain-iterating accept) + the AMO package

1. **Scalar accept (`execute_store_data`, `squashed=False`).**
   - **Park-first (scalar arm):** before iterating, read parent-published `cflow-arrived` for `(tid, vsq_id)` (§1.3, PSQ §3.4), including same-pass STA s1 allocations (§4 step 2 before step 3). If the chain is null or partial, take one PSQ data-only park holding the whole value instead of iterating. A complete chain with a Nacked cflow is not parked. The accept iterates and writes into the entries as they stand. Issue `write_data(tid, form=park, vsq_id, vs_value)` (PSQ §3.2), reused at STA. One-cflow stores (aligned scalar, AMO, SC) have no partial case.
   - **Chain iteration:** if the chain is complete, iterate from VSQ `link_head` (§1.3, no `vsq_id → entry` map exists). Issue one `write_data` per entry (≤ 2 entries) in the accept cycle. Cross-line stores split data at the 64 B line boundary (`vaddr` to line end, then remainder, no `elem_set`) across two distinct lanes.
   - **Cross-line scalar STD accept cap:** at most one cross-line scalar STD accept runs per cycle across the two scalar STD ports (preserving the `≤ storeDataPorts + VStoreDataPorts = 3` bound). If both ports present cross-line stores in one cycle, port 0 accepts and port 1 defers in `std[1]` to the next cycle. Aligned scalar accepts and VStd are unaffected.
   - **Call form and CBO:** per entry, call `write_data(tid, form=cflow, entry_id, byte_lanes, data, sc_outcome=none, cbo_zero)` (PSQ §1.1 order, extras trailing). `cbo.zero` sets `cbo_zero=True` (forces zeros, PSQ §3.2). Non-zero CBOs (`clean`, `flush`, `inval`) deliver a marker write (data do-not-care) so the entry reaches `allValid`.
2. **Data-ready edge.** The `write_data` edge is the store-data-ready event. PSQ frontier facts advance at the next edge (PSQ §4), and ready events ride to StoreSetCL (W14) in the same pass. No event keys on executed or ROB release.
3. **AMO (`is_atomic`) — the RMW package (no `amo_rec` stored here):**
   - **STD accept captures `rs2`:** resolve the single aligned cflow from VSQ `link_head` (#1) and call `write_data(tid, form=cflow, entry_id, byte_lanes, rs2_bytes, amo_outcome=none)` (PSQ §3.2 two-write discipline). Bytes land in the PSQ buffer with `dataValid` held clear (forwards as `data_invalid`, not drain-eligible). If STA is not complete, take `form=park` (§3.3 #1).
   - **Load-half gate:** the `is_amo_half` load PA read waits for both STD accept (Parent §3.7 marks `amo_std_done`) and `C_ST` release (LoadUnit §3.3 #1). `C_ST` releases at `drain_frontier ≥ sq_snap` in VSQ ids (strictly older stores only, Block §6.3). Neither gate subsumes the other.
   - **Compute on arrival:** when LoadUnit fires `amo_old_value(tid, sq_phys_idx, data, size)` (§1.1), compute `new = f(old, rs2)` in that cycle. `old` comes from `data` (consumed on arrival, never stored), and `size` comes from the call. `rs2` reads the PSQ data buffer by `entry_id` (resolved from `link_head`, §1.3), and `amo_op` reads VSQ `entries[vsq_id].amo_op` (VSQ §2). Issue `write_data(tid, form=cflow, entry_id, byte_lanes, new, amo_outcome=resolved)` to set `dataValid`. Once-only is enforced by PSQ §3.2's `dataValid` assert.
   - **AMO `set_executed`:** fires at the resolution write edge. The AMO cannot retire until the RMW lands.
   - **Replay:** a replayed AMO re-executes fully as a fresh atomic attempt. The load half keeps its held `lq_idx` with a fresh LRQ entry, and `amo_old_value` routes by `(tid, vsq_id)`. No AMO state survives replay-free.
4. **SC STD.** The first `write_data` to an `is_sc` entry carries `sc_outcome=none` and leaves `dataValid` clear (PSQ §3.2 two-write discipline). It forwards as `data_invalid` until resolution.
5. **Once-per-entry.** Any second `write_data` outside the SC and AMO resolution forms is a hard error (PSQ §3.2 assert). Section 3.5 enforces once-per-cflow for vectors. Re-STD after replay-free writes a fresh occupancy and is legal (§3.7).
6. **Zero-participation uop.** A zero-participation store (`vl = 0` or `vstart ≥ vl`, §3.1a) produces no cflow and issues no `write_data`. Its sole completion is s0a's `set_executed` (§3.1a), and it retires and frees via the normal VSQ walk (VSQ §3.2 #1b).

### 3.4 SC — reservations and the release resolution

1. **`set_reservation` (from LoadUnit).** Set `state_rsv[tid].{valid, addr, rob_idx}` only if `state_rsv[tid]` is invalid or the incoming LR is younger-or-equal (`is_not_before(incoming.rob_idx, rsv.rob_idx)`, Block §0). Ignore late older LRs so `sc` always pairs with the latest `lr` in program order (RISC-V `Zalrsc`). No reservation queue exists.
2. **SC verdict poll (Parent §3.3, ROB head).** The parent's ROB-head walk sets `sc_verdict_pending` on the head SC's VSQ entry (idempotent latch, VSQ §1.1, §2). Each cycle, this block polls the parent-published pending entry per thread (Parent §3.4).
   - **Gate and live reads:** the poll fires when `sc_verdict_pending` is set and the §1.3 chain walk finds the SC's first-byte PSQ entry with `addrValid` set. Under append, the first-byte entry is the chain head. If not yet valid, the poll waits and retries next cycle. All verdict inputs (`line_paddr`, `memory_type`, VSQ `dest_phys_reg`, VSQ `rob_idx`, `(tid, uop_id)`) are read live from the walked first-byte entry and VSQ entry.
   - **Cacheable SC (`isCacheable(memory_type)`):** compute the three-term verdict (#3) and fire (a)–(d) together:
     - a. **Resolution write:** PSQ `write_data(tid, form=resolve, entry_id, sc_outcome=success|failed)` (`byte_lanes` and `data` absent, PSQ §1.1, §3.2, `entry_id` from `link_head`). Sets `sc_state` and `dataValid`. `success` drains its PA request, and `failed` pops as a no-op (PSQ §3.5).
     - b. **SC completion:** emit `lsq_execute_resp` (`rd = 0` success / `1` fail), `fu_real_complete`, and `sb_setReg` through parent bridges.
     - c. **Clears:** clear `state_rsv[tid]` (on success or fail) and clear VSQ `sc_verdict_pending` via Parent §1.2b W45.
   - d. **Executed:** fire `set_executed(tid, uop_id, fault=none)` for the VSQ entry. The SC's `executed` fires at its resolution.
   - **NC SC (`¬isCacheable(memory_type)`):** the beat precedes resolution. When the poll gate first passes, fire `set_executed` once without the verdict (exception to §3.2 #1c) and keep `sc_verdict_pending` set. Issue no PSQ resolution write (entry pops at accept, PSQ §3.5) and clear no local reservation (NC LR sets no `rsv`). When `nc_sc_verdict(tid, vsq_id, exok)` arrives (Parent §1.2b W42), emit `lsq_execute_resp` (`rd = 0` if `exok = 1`, else `1`), `fu_real_complete`, and `sb_setReg(dest)` post-commit. Read `dest_phys_reg` from the VSQ entry and clear `sc_verdict_pending` (Parent §1.2b W45).
   - **Dest-release hold (NC SC):** at `nc_sc_verdict`, test VSQ `dest_release_pending` (Parent §1.2b W47, mark-first on same-cycle mark, Commit §3.4 step 3). If set, fire `dest_release_push(tid, dest_phys_reg)` (Parent §1.2b W48) so Commit queues the displaced register (Commit §1.5, §3.10). If clear, push nothing, and W45 removes the entry from the held-dest list (Parent §3.4).
   - **Replay:** a replayed SC frees its chain, re-STAs, and re-polls fresh. No SC verdict survives replay-free.
3. **Cacheable SC verdict (three terms).** `rsv.valid ∧ same_set(rsv.addr, first_byte_entry.line_paddr) ∧ is_after(vsq_entry.rob_idx, rsv.rob_idx)` (Block §0). `first_byte_entry.line_paddr` carries the full unmasked byte PA (LoadUnit §3.2 #1). `same_set(a, b)` tests equality above bit `LRSCReservationSetSizeExp` (aligned `2^n`-byte block, `n ∈ 3..6`, configured `3` = 8 B, Block §2.3). The age guard requires an older LR.
4. **Squash (at the mark).** Parent §3.2 order 3c clears `state_rsv[tid]` when the reservation's instruction is in the marked range (Block §0). The range test is `is_not_before(rsv.rob_idx, state_redirect_rob_idx)` under `ic_include_squash_inst`, else `is_after(rsv.rob_idx, state_redirect_rob_idx)`. The clear fires synchronously at the mark (one-cycle non-conserved effect). No `uop_idx` is stored on `state_rsv[tid]`. In-flight SC passes die via §3.9, and already-resolved SC entries are post-gate and cannot lie in a cancel window.
5. **Snoop (at the input).** When `snoop_inv(snoop_addr)` (Block §3.2 E1) matches `same_set(rsv.addr, snoop_addr)`, clear `state_rsv[tid]` in the same cycle. External snoops and own evictions both clear (`is_resp` does not gate). Within §4 step (5), snoop-clear runs before the SC verdict poll so a same-cycle snoop fails the SC. Snoop-clear also wins over a same-cycle `set_reservation` against the newly set `rsv.addr`. RAR `released` never substitutes for this clear.

### 3.5 VStd — the folded VStdExeUnit

1. **Trigger.** A vector `execute_store_data` call (once per uop, ReadOperand path) allocates a pooled `vstd[(tid, vsq_id, uop_idx)]` record `{uop_id, vs_value[VLEN]}`. Occupancy is bounded by `VStdEntries` in aggregate across threads. When full, the ReadOperand call stalls.
2. **Per-cflow routing loop and park-first (vector arm).**
   - **Park-first check:** before routing, read parent-published `cflow-arrived` for `(tid, vsq_id)` (§1.3, PSQ §3.4). If the chain is null or partial, issue one whole-uop data-only park via `write_data(tid, form=park, vsq_id, vs_value)` (PSQ §3.2). A complete chain with a Nacked cflow is not parked. The loop routes into the entries as they stand. At STA, the first unallocated cflow (in cflow order) reuses this park in place. Parked bytes then route out after `write_addr` writes the other entries' element sets (PSQ §2 `data` row).
   - **Normal routing:** when the chain is complete, iterate from VSQ `link_head` at `VStoreDataPorts` pace (adding to scalar `storeDataPorts` within PSQ §1.1's `≤ storeDataPorts + VStoreDataPorts` aggregate bound). Read each entry's own `elem_set` from its PSQ buffer (§3.1a) and issue `write_data(tid, form=cflow, entry_id, byte_lanes, routed_bytes)`. The park-reused entry holds no set in its buffer. The loop routes that cflow from `reuse_elem_set` in its `vstd` record. The loop issues that cflow's routed write last among the uop's routings. Masked-off flows route nothing. On replay-free, any early-STD park is re-created by re-STD, never retained.
3. **Once-per-cflow, `set_executed`, and `vstd` free.** `delivered` is set-only per pooled key `(tid, vsq_id, uop_idx)` within one occupancy, so a re-triggered uop skips already-delivered cflows. Replay-free ends the occupancy and resets the `vstd` record and `delivered` bitmap so re-STD delivers into the fresh entries. A second write to a `dataValid` entry is a hard error (PSQ §3.2).
   - **Completion and free:** when all cflows' `write_data` calls finish and STA lands, fire VSQ `set_executed(tid, uop_id, fault_latch[(tid, vsq_id)] outcome)` once per uop. On that same edge, free the `vstd` record and fire `set_store_delivery_done(tid, uop_id)` to VectorLSQ (Parent §1.2b W19b).
   - **Zero-participation guard:** a zero-participation uop (§3.1a) fires `set_executed` once at the coalesce stage. This arm must not fire a second time when its empty delivery lands.
4. **Park Nack and retry.** If a vector `form=park` hits an empty PSQ free list, it Nacks (PSQ §3.2). The Nack triggers the PSQ replay search with the parking uop as `W`. STD acts like STA here and debits `eorn` by the uop's claim (PSQ §3.0). A Nacked park is not a delivery, so `delivered` stays unset. On a victim hit, the victim replay-frees a slot and VStd re-presents the park at ordinary cadence with `vstd` persisting. On an empty result, the parking uop replays into the NSQ. The `vstd` record cancels, `psq_resv_ptr` retreats to `pre-W`, and the VStd lane frees (never held polling). The uop then re-promotes fresh (STA and STD together).

### 3.6 Scalar misaligned store — in-line native / cross-line = TWO cflows

1. **In-line (any bank pattern within one 64 B line, including 16 B-crossing).** One bank-mapped cflow, one translate, one `write_addr` slot, one beat.
2. **Line-crossing (two ordinary cflows, non-atomic stores only).** An AMO or SC never takes this path (PSQ §0). s0 derives both line addresses from EA and `size` and issues one `translate_req` per line across two cycles (§1.2, §3.1 #3). Both carry the same `idx` (`vsq_id`) and `is_frag1 = 0`, distinct line `vaddr`, and distinct `tlb_hint`. The `write_addr` run is two one-slot calls under one `vsq_id` (2 cycles occupancy, §3.7), each with its own line PA and `memory_type`. The low line arrives first and appends as `link_head`. The pair drains low line first. Credit release (`2 − 2 = 0`) fires on the first call. Each line handles faults, Nacks, and hits independently. A faulting line takes §3.2 #4's degenerate `has_exception=True` form without fault-marking its sibling. One-hit/one-Nack follows §3.2 #5's per-slot rule. `mark_store_addr_ready` fires at the pair's last successful landing (or PSQ §3.9 retry-success). On replay-free, both cflows re-issue together as a fresh run. The high-side `vaddr` derives modulo 2^64 from the next-line base; a 1-bit carry-out latch beside the derivation forces the high side to fault (Store Access Fault, `cause = 7`) when the derivation carries out of the address space, even if the wrapped page is mapped. The wrapped address never translates.
   - **Absent UnalignQueue machinery:** no `uq`, `xhold`, high-side priority-1 pass, or low-versus-high Nack distinction exists. Both lines hold PSQ entries and use PSQ §3.9 entry-driven retry on Nack.
3. **Drain.** Both cflows drain via ordinary PSQ VSQ-link-list drain (PSQ §3.5).
4. **Vector misaligned.** Caught at s0 (§3.1 #2c) and never reaches here.

**Cross-line pass structure.** Both line addresses derive at s0 in one STA pass. `s0_l` holds for two cycles (line 1 request in cycle 1, line 2 request in cycle 2), occupying that instance's s0 until cycle 3. No second pass, holding register, extra tag space, or extra DTLB port exists (`DTLBPorts = 7` holds verbatim, Block §2.3).

### 3.7 Ordering rules (normative)

- **STA/STD order-independence.** STA and STD run in either order. STD-before-STA uses PSQ data-only parks (§3.3 #1, §3.5 #2).
- **Park Nack and retry (scalar).** A Nacked scalar `form=park` (§3.3 #1, PSQ §3.2) does not consume the delivery. It triggers the PSQ replay search with the parking uop as `W` and debits `eorn` (PSQ §3.0). On a victim hit, STD re-presents after the search at ordinary cadence. On an empty search, the lane frees, `psq_resv_ptr` retreats to `pre-W`, and the uop replays into the NSQ to re-promote fresh (STA and STD together). Any SC/AMO resolution write waits until capture accepts.
- **STA pipeline occupancy.** A uop holds its STA pipeline for `psLsElem` cycles (≤ 2 scalar, ≤ `MaxFlowNum` vector). This is a latency property, not an admission term.
- **Drainability and retired ≠ freed.** PSQ §3.4/§3.5 owns drainability. VSQ's retire walk fires `set_can_wb` (VSQ §3.2 #1b), never StoreUnit. Retired entries stay `allocated` until PSQ reports drained, freed, and all responses arrived (VSQ §2, §3.2).
- **Double-STA / double-STD versus replay.** Double-STA or double-STD on one live allocation is a hard error (PSQ asserts). Re-STA and re-STD after replay-free resets the allocation facts are legal fresh occupancies (§3.5 #3).
- **No cross-instance reorder.** STA instances never reorder `write_addr` effects into another instance's same-cycle RAW query beyond RAW §3.3 #5's oldest-wins merge.

### 3.8 Translate Nack

A cflow whose translate Nacked keeps `no_valid_translation` in the PSQ entry. The PSQ structure drives the re-translation. The re-issue rides Parent §1.2b W4a (PSQ §1.3). This block never issues a second request for a marked entry. One owner serves each path. Responses match by `tlb_hint`, never by `tag`. An external TLBI marks no pass here. The TLBI squashes uncommitted instructions instead (Block §6.7). A squashed pass dies under §3.9.

**Orphan-discard on replay.** Re-STA after replay-free allocates a fresh `tlb_txn` slot and `tlb_hint`. Any late response to the freed run's old slot lands on a dead consumer and drops. The held-until-landing slot rule (§3.1 #3) guarantees no alias.

### 3.9 Kill / redirect discipline

Any STA, STD, or VStd pass dies when its instruction lies in the marked range (Parent §2, §3.2 order 3c). An STA or STD pass also dies when its uop stands under the `replay_freed` mark (PSQ §2). The pass issues no further translation for that uop. It fires no further allocation or data call for that uop. The range tests `state_redirect_rob_idx[tid]` under `ic_include_squash_inst` (`≥` or `>`). The mark is the death sentence, and physical frees drain asynchronously at each child.

- **Silent drop, no `set_executed`, and SC kill compensation (CA-1).** A killed pass drops silently with no `write_addr`, `write_data`, RAW, or StoreSetCL effects. **No `set_executed` may fire for a killed pass** (VSQ §3.2 #5's hole assert relies on this rule). For every squashed in-flight `SC` (`MemUopType::Sc`) that has entered LSQ without yet resolving, emit one unconditional compensating `fu_real_complete(cluster_id, iq_local_id)` (no `sb_setReg`) so `MemIQ` never leaks an `in_flight` slot. Already-allocated PSQ entries cancel via VSQ `cancel_after` → PSQ `redirect_clean` (Parent §1.2b W13, Parent §3.2).
- **Pass identity and STD drop.** The kill filter matches `uop_id = (vsq_id, uop_idx)` for VStd and dispatch-reserved `vsq_id` for scalar STA/STD. Survival is judged from the pass latch's `(tid, rob_idx)`, never from a PSQ entry. `squashed=True` STD calls drop unconditionally.
- **Slot hold and reservation clear.** A kill never frees the pass's `tlb_txn` slot (§3.1 #3, held until its response lands and drops). Reservation squash-clear follows §3.4 #4 (Parent §3.2 order 3c). A replayed store's re-STA is a fresh pass judged against any new redirect.

## 4. Timing

| Operation | Latency |
|---|---|
| STA s0 accept → s1 | 1 cycle |
| `translate_req` (s0) → `translate_result` (s1) | 1 cycle (registered) |
| STA s1 `write_addr` → `addrValid` / frontier facts | Call edge / next cycle (PSQ §4) |
| STA s1 `store_addr_writeback` → `nuke_out` | +3 cycles (RAW §4 P0→P3) |
| Vector STA: coalesce (s0a) → s0 → allocation + RAW (s1…s1+`psLsElem`−1) | 2 cycles to first `write_addr` (+1 vs. scalar, §3.1a). Uop holds STA pipeline for `psLsElem` cycles total. |
| Free-list-empty → PSQ replay search → replay-free → NSQ re-issue | Search runs in same pass after failed allocation. Victim replay-free and re-issue timing belong to PSQ §3.1 and IQ. |
| Whole-run re-issue after replay-free | Fresh STA pass latencies under §3.2. No resume cursor survives replay-free. |
| Orphaned translate response (freed run) | Dropped at landing with no effect (§3.8). |
| Re-STA after replay-free | Legal only after replay-free resets allocation facts (§3.7). Timed as fresh STA pass. |
| Nacked cflow: PSQ §3.9 fresh result → RAW site 3 → `raw_check_complete` | PSQ-owned clock. Settles +3 cycles (RAW P0–P3), then VSQ retire gate opens. Carries `sta_done` conjunct (false pre-STA). |
| Cross-line scalar pass: line 1 s0 (cycle 1) and line 2 s0 (cycle 2) → two one-slot `write_addr` calls | Each slot fires at its own line's result (credit release on first call). Line 1 s1 and line 2 s0 share cycle 2 within the pass, while s0 stays occupied until cycle 3 (§3.6). |
| STD accept → `dataValid` | Call edge / next cycle (PSQ §4) |
| VStd: uop trigger → first cflow routed | Next cycle, paced at `VStoreDataPorts` |
| `sc_verdict_pending` set → resolution visible | ≥ 1 cycle (polled first cycle bit is set and first-byte entry is `addrValid`) |
| `amo_old_value` → compute + resolution `write_data` + AMO `set_executed` | Same pass (Layer 2–4) |
| `set_executed` → VSQ retire gate opens | Fire edge. VSQ walk reads at N+1. |
| Nack mark → entry-driven re-translate | ≥ 2 cycles (PSQ-issued on Parent §1.2b W4a, no IQ round trip) |

**Intra-pass order (det=1):**
1. Kill filter (§3.9).
2. STA s1 effects in §3.2 #1 order (`write_addr` → RAW → StoreSetCL `mark_store_addr_ready` and ready events).
3. STD and VStd accepts (VStd priority, then scalar ports in index order, with §3.3 #1's cross-line cap).
4. `rsv` squash-clear and snoop-clear, `set_reservation`, `amo_old_value`, and §3.4 #2 SC verdict poll and resolution. Clears win over same-cycle `set_reservation` and run before the SC verdict poll, so a same-cycle snoop fails the SC.
5. Stage edges commit at `@update_ff`.

## 5. Simplifications and Explicitly Out of Scope

- **No UnalignQueue.** Cross-line scalar non-atomic stores are two ordinary cflows under one VSQ entry (§3.6). They share `idx` and `is_frag1 = 0`, differ by `vaddr` and `tlb_hint`, use two one-slot `write_addr` calls, and drain in VSQ link-list order. No `uq`, `xhold`, or high-side pass exists. `is_frag1` stays 0 on every store request.
- **No `youngCrossHead` kill.** Both cross-line cflows derive in one STA pass and drain in VSQ link-list order (PSQ §3.5). No page-cross ordering guard is needed.
- **No `waitStoreS2`.** E2 classifies at translation (Block §3.3).
- **No store replay queue for translate Nacks.** PSQ §3.9 owns entry-driven re-translation on Parent §1.2b W4a, with no IQ round trip.
- **Store replay on PSQ-full.** Only PSQ-full triggers replay from IQ NSQ (§3.2 #1a). Single credit ownership stays at PSQ. IQ and Parent own replay notification port shape and NSQ arbitration.
- **No AtomicsUnit block.** RMW is the PSQ two-write package plus `amo_old_value` inside the LSQ (§3.3 #3).
- **No `mmioStout` commit-time store writeback.** MMIO and CBO ROB completion rides the normal STA response. NC/MMIO AMOs fault (§3.2 #4), and NC LR/SC use the monitor path (§3.4 #2 NC arm).
- **No `staNukeQueryReq` broadcast.** RAW P0's same-pass bypass covers same-cycle registrations locally (RAW §5).
- **Out of scope:** FUPool store-uop completion (StoreUnit returns `accept` or `fault` only), StoreSetCL internals, and PSQ drain/forwarding internals. VSQ ledger, VectorLSQ flow address formulas (VectorLSQ §3), and pending-table dispatch writes are also out of scope.
