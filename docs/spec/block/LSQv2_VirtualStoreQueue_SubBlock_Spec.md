# LSQv2_VirtualStoreQueue (VSQ) — the store order ledger + barrier placeholders — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Decisions in Force. 1. Interfaces (1.1 CalleeIfcCL. 1.2 Outputs to PSQ. 1.3 Combinational reads. 1.4 CallerIfcCL Outputs). 2. Internal State. 3. Functionalities (3.1 Dispatch allocation. 3.2 Retire walk and the FREE/DEALLOC step. 3.3 Redirect cancel and recovery. 3.3a `sq_snap`. 3.3b The no-alias condition. 3.4 Exports and status. 3.5 Uop retire walk. 3.6 VSQ-only barrier placeholders). 4. Timing (4.1 Intra-pass order. 4.2 Latencies). 5. Simplifications and Explicitly Out of Scope.

> **Parent spec:** Block §0 (concepts and invariants), Block §2 (sizes and credits), Block §3 (call discipline), Block §6.4a, Block §6.5 (the walks)
> **Wiring parent:** Parent §1.2b rows W1, W12, W13, W17
> **Body:** PSQ (cflow entries, `set_can_wb`, `redirect_clean`)
> **Implementation:** `pymtl3/o3/lsq_v2/virtual_store_queue_cl.py`

A store that becomes visible outside the core cannot be undone. It leaves only in program order after it is safe. Safety requires `executed` (fault-resolved) at the ROB head, all cflows PSQ-resident, RAW check complete, and instruction commit (§3.2 #1b).

The VSQ is the store per-uop program-order ledger, safety registrar, and store-side age space. It holds one entry per store uop, allocated in order at dispatch alongside `nsLsElem` PSQ credit reservation. The VSQ id is the age key for forwarding, RAW, and the six ordering frontiers (Block §0 I17). A rob-keyed ROB-head retire walk retires executed uops and releases their cflows to drain. A later uop's fault takes the trap grant and post-`vstart` cancel (§3.2 #3, #4). The VSQ holds no store data (PSQ owns data) and houses the VSQ-only barrier placeholders (FENCE and aq-load anchors).

## 0. Decisions in Force

The LSQv2 variant is declared at Block §0. This file follows that declaration.

- **Post-commit per-uop drain.** At the ROB head, each safe store uop retires and its cflows drain after the uop's own commit release, in uop order. `squash ∩ canWB = ∅`: a `canWB` mark never cancels. Each uop holds its own ROB entry, and the head retire walk runs per uop. `sq_snap` is sampled pre-own-reserve before an instruction's own SQ and LQ halves reserve, so an AMO's SQ half lands at `vsq_id ≥ sq_snap` (§3.1 #2, §3.3a).
- **Retire precondition (no separate load gate).** Store retirement requires the four-conjunct gate of §3.2 #1b, reading parent-published `retire_ready` alongside `executed` and the uop's commit release. Placeholder, `has_exception`, and zero-participation carve-outs stand at §3.2 #1b. Below-fault uops receive `canWB` from the trap grant (§3.2 #3). The grant waits for settled cflows and the data condition (PSQ §3.4).
- **Retire and FREE/DEALLOC are distinct.** Retirement sets `canWB` and `retired` and advances `state_retire_ptr` without clearing `allocated`. The separate FREE/DEALLOC step (§3.2 #1a) clears `allocated` and advances `state_dealloc_ptr`, following retirement for every class (`state_dealloc_ptr ≤ state_retire_ptr`). The retire pointer skips marked head entries in every pass. No-alias requires both the ring-distance bound and the liveness gate (§3.3b).
- **Dispatch allocation and credits (Block §0 I1).** Dispatch allocates one VSQ entry per store uop in order. The PSQ listens on the W1a `enq_alloc` edge (Parent §1.2b). It clears its per-key records for the allocated id in the same pass. A parked occupant therefore reads born-clean before promotion. Store uops reserve `nsLsElem` PSQ credits at admission (or at NSQ promotion if parked, Parent §3.1 #2, §3.6 rule 2). Scalar stores reserve `nsLsElem = 2` (1 released aligned, 0 cross-line). Vector stores use static `nsLsElem = flowNum(vecMode, VLEN, EEW, SEW, nf)` (Block §0 I15). A unit-stride store reserves the cflow bound instead (Block §0 I15). Pure placeholders take one VSQ entry and 0 credits. Loads take no PSQ credits.
- **Six VSQ-id ordering frontiers (Block §0 I17).** Parent publishes `st_addr_ready`, `drain`, `visibility`, `retire_ready`, `data_ready`, and `resp_frontier` per thread (Block §3.6, PSQ §3.8). VSQ consumes `retire_ready` alone and contributes `{executed, barrier, barrier_processed}` (§1.3). VSQ neither produces nor consumes `data_ready`.
- **Barrier hold (Block §0 I18).** `visibility` holds at a barrier VSQ entry until `barrier_processed` is set, and for FENCE until `resp_frontier` passes it. An aq-load anchor holds on `barrier_processed` alone. The entry stores `is_fence` at the carve. The bit distinguishes a FENCE placeholder from an aq anchor.
- **Recovery (Block §0 I19).** After redirect, every surviving VSQ-space reference denotes an allocated or surviving-range entry. Ready frontiers re-base as `frontier := min(frontier, redirect_boundary)` in VSQ-id space.
- **Sizing (Block §2).** `VSQSize = 128` at parity and `32` at scaled tier (total array size, statically partitioned across enabled threads into depth `VSQSize / NumEnabledThreads`). No ROB-relative floor and no local constants exist.
- **Placeholders.** FENCE and aq-load anchors are scalar-only VSQ-only entries (no PSQ slot, no credit, never NSQ). An aq-load anchor shares its load's `rob_idx`. `rl`-stores and `aq`-AMOs keep real PSQ entries. A FENCE placeholder frees on the retire edge once `barrier_processed` is set and `resp_frontier` passes it (§3.6).
- **Rate, determinism, and cancel order.** At most one call per interface per cycle, `det = 1`. Parent §3.2 fans out squash marks in one parallel cycle, with cancel ordered ahead of PSQ clean. Parent §4.2 owns recovery timing.

## 1. Interfaces

`SQIdxW` is Block §2's slot-index width (`n = log2(VSQSize / NumEnabledThreads)`). The store age key (`VSQIdW`, Block §2) adds `e = 2` wrap bits, giving a modulo-`2^m` sequence number with `m = SQIdxW + 2` (at `VSQSize = 128`, `n = 7` and `m = 9`). The slot index is the same counter modulo the per-thread depth. Neither projection derives from the other (Block §2). Because references outlive slots, `e = 2` provides safe comparison distance `2^(m−1)`. Age comparisons use Block §0's sign-of-subtraction predicate. Slot indexing uses the low `n` bits. On squash, `state_enq_ptr` does not retract and allocation continues forward-only (§3.3 step 2), keeping ids contiguous.

### 1.1 CalleeIfcCL

| Port | Caller (parent row) | Payload | Per-cycle bound | Semantics |
|---|---|---|---|---|
| `enq_alloc` | Dispatch router (Parent §1.2b W1a) | `(tid, reqs: [(tid, rob_idx, uop_idx, nsLsElem, barrier, is_atomic, amo_op, amo_pair_lq_idx, force_virt, chunk_idx, sew, ordered, dest_phys_reg, is_release, lq_snap)] ≤ StoreInsertPorts)`. Scalar uops pass `chunk_idx = 0`. | 1 call | All-or-nothing virtual entry reservation (§3.1). Returns per-req VSQ id combinationally for `sq_snap` and Parent's paired PSQ `reserve_credits(tid, [(vsq_id, nsLsElem)] ≤ StoreInsertPorts)` call (Parent §1.2b W1f, PSQ §1.1). Latches all dispatch-decoded fields at the carve (§3.1 #2). VSQ holds no credit counter and computes no cancel credit return. |
| `retire_walk` | Commit router (Parent §1.2b W12, `commit_stores`) | `(tid, youngest_seqnum, retire_pos)` | one vec call per cycle, carrying the cycle's retiring heads | Runs the rob-keyed ROB-head retire walk (§3.2). Reads parent-published `rob_head` via Parent §1.2a as the authoritative key. `youngest_seqnum` is a diagnostic pass-through echo only, and `retire_pos` is an advisory assertion watermark (`retire_pos = −1` is a hard raise). No-op if no advance. |
| `cancel_after` | Squash fan-out (Parent §1.2b W13, order 2) | `(tid, boundary_rob_idx, vsq_snap, include)` | 1 call | Marks entries in the squashed range (`≥ vsq_snap` up to `state_enq_ptr` in both `include` arms, Commit §3.7) as logically dead (`marked = True`, §3.3). Physical free runs asynchronously (§3.2 #1a landing (c)). Does not roll back `state_enq_ptr`. Uses indexed pointers with no `rob_idx` CAM (`boundary_rob_idx` is diagnostic only) and no `uop_idx`. Computes no credit return (PSQ §3.7 owns cancel return). |
| `set_barrier_processed` | Parent ROB-head walk | `(tid, vsq_id)` | ≤ 1/cycle | Sets `barrier_processed` on a placeholder entry or a real barrier entry (§3.6). Parent's walk matches incoming `nonSpecInstReady(rob_idx)` against the oldest barrier entry with `barrier_processed` clear, in program order with no CAM or map. A real rl or aq entry takes the same setter. |
| `set_sc_verdict_pending` | Parent ROB-head walk | `(tid, vsq_id)` | ≤ 1/cycle | Sets `sc_verdict_pending` on the head SC's entry (§2). Mirrors `set_barrier_processed`: parent's walk resolves `rob_idx` in program order with no CAM or map. Re-runs are idempotent. |
| `clear_sc_verdict_pending` | StoreUnit (Parent §1.2b W45) | `(tid, vsq_id)` | ≤ 1/cycle | Clears `entries[i].sc_verdict_pending` at cacheable SC resolution or NC `nc_sc_verdict` delivery (StoreUnit §3.4 #2). Clearing an unset bit is a no-op. Sole clearer. |
| `mark_dest_release_pending` | Commit (Parent §1.2b W47) | `(tid, vsq_id)` | ≤ 1/cycle per committing overwriter | Sets `entries[i].dest_release_pending` when a committing overwriter matches this NC SC's `dest_phys_reg` on the held-dest list (Commit §3.4 step 3, Parent §3.4). Setting a set bit is a no-op. Sole setter. |
| `set_executed` | StoreUnit (Parent §1.2b W19, sole store-side producer) | `(tid, uop_id, fault)` where `uop_id = (vsq_id, uop_idx)`. `fault` is `none` on normal completion, else faulting-cflow identity + `elem` + `FaultInfo`. | ≤ 5/cycle per thread partition (5-wide vector port) | Sets `entries[i].executed` and writes `entries[i].fault` at uop completion (scalar STA, vector delivery, AMO RMW, SC resolution, or zero-participation vector coalesce at StoreUnit §3.1a). Five parallel slots cap the worst-case pass (2 scalar STA + 1 vector delivery + 1 AMO or SC + 1 zero-participation coalesce). Placeholders use `set_barrier_processed` instead. Separate from `set_store_delivery_done(tid, uop_id)` on Parent §1.2b W19b. |
| `set_resp_pending` | PSQ drain engine (Parent §1.2b W36) | `(tid, vsq_id)` | ≤ `DcacheWritePorts` / cycle | Sets `entries[i].resp_pending` on each accepted drain beat (PSQ §3.5). The set is guarded by `allocated ∧ ¬marked`; a stale target is dropped. Idempotent on an already-set bit. |
| `clear_resp_pending` | PSQ response consumption (Parent §1.2b W37) | `(tid, vsq_id)` | 1 call per last response | Clears `entries[i].resp_pending` when an entry's last outstanding response arrives or drops (PSQ §3.5). The clear is guarded by `allocated ∧ ¬marked`; a stale target is dropped. Releases both normal and cancel-marked resp-wait holds (§3.2 #1a). |

### 1.2 Outputs to PSQ (free internal interfaces, Block §3.6)

| Output | Payload | Per-cycle bound | Semantics |
|---|---|---|---|
| `set_can_wb` | `(tid, vec[vsq_id])` | 1 vec call per cycle, merging every retiring head's grants | Sets `entries[i].canWB` for each retired or granted uop (PSQ §1.1, §3.4). Fired by normal retire walk (when `executed` and `retire_ready` hold), trap-step fault grant (§3.2 #3), or head grant (§3.2 #1b). Never clears `allocated`. |
| `consumed_heads` | `(tid, vec[rob_idx] ≤ 16)` | 1 vec call per cycle, skid-paced | Rob heads the retire walk, grant, or marked skip consumed this pass. Parent clears its latched commit heads on this edge, so a recycled `rob_idx` inherits no stale head (DEV2-S4). The free-notify item carries `rob_idx`, `is_atomic`, and `amo_pair_lq_idx` beside `(tid, vsq_id, pos)`; the atomic free edge releases the paired load half's `amo_hold` (W38). |
| `redirect_clean` | `(tid, boundary_rob_idx, vsq_snap, include)` | ≤ 1/cycle (recovery) | Forwards the exact cancel range (`≥ vsq_snap` in both arms) to PSQ §3.7 to mark squashed entries and re-base frontiers. Carries no `credit_return` field. The PSQ pays its outstanding counter's remainder locally (PSQ §3.7). |
| `uop_drained` (input event edge from PSQ via Parent §1.2b W20) | `(tid, vec[vsq_id] ≤ MaxThreads)` | 1 vec call per cycle (≤ `MaxThreads` entries) | Trigger (a) of FREE/DEALLOC for drainable entries (§3.2 #1a). Fired once per VSQ entry at PSQ's last link-list accept-pop (PSQ §3.5), arming the entry's free until `resp_pending` clears. Never fires for link-less placeholders or zero-participation stores (which use trigger (b)). |
| `retire_ready` frontier (read) | Parent publication table (Block §3.6) | Every cycle | VSQ-id prefix pointer naming the oldest live entry not yet (`cflow-resident ∧ raw_check_complete`). The retire walk reads this pointer and ANDs it with `executed` (§3.2 #1b). |
| `cflow-resident` fact (per-entry diagnostic read) | PSQ per-VSQ-entry residency fact | Every cycle | PSQ-produced half of `retire_ready`: every cflow of the uop holds a real PSQ entry (none Nacked). Read for diagnostics. The walk consumes `retire_ready` (§4.2). |
| `raw_check_complete` fact (per-entry diagnostic read) | PSQ per-VSQ-entry check-complete fact | Every cycle | PSQ-produced half of `retire_ready`: RAW check settled via STA s1 or PSQ §3.9's deferred fire, or vacuous (`has_exception`). Read for `retire_hold_check_pending` diagnostics. The walk consumes `retire_ready`. |

### 1.3 Combinational reads

| Read | Consumer | Value |
|---|---|---|
| `vsq_free` | Dispatch `rdy()`, status (Parent §1.2b W17) | `VSQSize / NumEnabledThreads − valid_entries` (entries currently `allocated`). Parent computes backward-bus `min(VSQ_free[tid], free_credits_global)`. |
| `vsq_id_of(rob_idx, uop_idx)` / entry fields | RAW, VectorLSQ, StoreUnit (`amo_op`, SC poll) | Age-keyed lookup of a uop's VSQ id and entry fields. |
| `age_matrix(a, b)` | PSQ forwarding/RAW, frontier arithmetic | The age relation over `m = SQIdxW + 2` extended VSQ ids (§1). The relation is Block §0's predicate, exported combinationally. No matrix is stored. Owned and exported here, read by PSQ (PSQ §2, §3.3). Consumers apply §3.3b's liveness gate (`allocated ∧ ¬marked`) before any compare. |
| Frontier facts | Parent publication table (Block §3.6) | Per-entry `{executed, barrier, barrier_processed}` (3 fields). `retired` is not a frontier fact, and VSQ supplies no `data_valid` field (`data_ready` folds PSQ `dataValid`). |
| `sc_verdict_pending` | Parent publication table (Parent §3.4) → StoreUnit §3.4 #2 poll | Folded by parent to the oldest pending `vsq_id` per thread and the held-dest list (`dest_phys_reg`). Marked entries are never published (§3.3b). |
| `empty` / `recovering` | Status / dispatch | Partition emptiness and recovery flag. |

### 1.4 CallerIfcCL Outputs

None external.

## 2. Internal State

The VSQ is one `VSQSize`-entry array statically partitioned across enabled threads into per-thread partitions of ring depth `VSQSize / NumEnabledThreads`. Each partition holds `state_vsq[tid] = { entries, enq_ptr, retire_ptr, dealloc_ptr, recovery_step }`. Shared structures storing a per-thread `vsq_id` pair it with owner `tid`.

**Three stored pointers and two events:** `state_enq_ptr` (allocation frontier), `state_retire_ptr` (RETIRE frontier), and `state_dealloc_ptr` (FREE/DEALLOC frontier) are monotone extended counters. Retire and dealloc are distinct events, and `state_dealloc_ptr ≤ state_retire_ptr` holds for every class (§3.2).

**Derived commit pointer (`psq_cmt_ptr[tid]`):** housed and recomputed in the PSQ bundle (PSQ §2, §3.8), not stored in `state_vsq[tid]`. It advances over entries with `sta_done` set and all cflows PSQ-resident (or accept-released `drained`), skipping zero-cflow placeholders and cancel-marked entries. Pre-STA, Nacked, replay-limbo, and partial-run entries hold it (commit-only hold while older drain continues). Like `retire_ready`, `psq_cmt_ptr` waits on RAW check completion. A resident, undrained entry with an incomplete check holds the fold. The check of a `has_exception` entry is vacuous. The monotone-pointer rule here binds only VSQ's three stored pointers, not `psq_resv_ptr`.

| Field | Reset | Set / cleared by | Meaning |
|---|---|---|---|
| `entries[i].allocated` | `False` | Set by `enq_alloc`. Cleared by FREE/DEALLOC (§3.2 #1a). Never cleared by `retire_walk` or `cancel_after`. | Virtual entry occupied. Cancel-marked entries clear `allocated` only at their asynchronous physical free (§3.3). |
| `entries[i].marked` | `False` | Set by `cancel_after` (§3.3). Cleared at admission by `enq_alloc` (§3.1 #2). | Squash mark (immediate logical death while physical free runs asynchronously). Walk skips marked entries, liveness gate treats them as dead, and `vsq_free` waits for physical free. |
| `entries[i].rob_idx` | — | `enq_alloc` (only) | Retire and cancel key. Aq-load anchors share their load's `rob_idx`. |
| `entries[i].uop_idx` | — | `enq_alloc` (only) | Uop ordinal within instruction. Pair `(vsq_id, uop_idx)` forms `uop_id` (Block §0) for `set_executed` and `vstd[]`. |
| `entries[i].nsLsElem` | — | `enq_alloc` (only) | Static dispatch credit count: `2` scalar, `flowNum(...)` vector (the cflow bound for a unit-stride store), `0` placeholder (Block §0 I15). Dispatch record only (PSQ owns cancel-return accounting). |
| `entries[i].barrier` / `barrier_processed` | `False` | `enq_alloc` sets `barrier` and clears `barrier_processed`. `set_barrier_processed` sets `barrier_processed`. | Placeholder marker and processed flag (§3.6). On real barrier-flagged entries, also gates PSQ §3.5 drain issue until `resp_frontier` passes older entries. |
| `entries[i].sc_verdict_pending` | `False` | Cleared at `enq_alloc`. Set by `set_sc_verdict_pending` (parent walk). Cleared by `clear_sc_verdict_pending` (StoreUnit, Parent §1.2b W45). The bit gates FREE/DEALLOC (§3.2 #1a). | Latches head SC pending verdict for StoreUnit §3.4 #2 poll. Multiple NC SCs per thread can hold it simultaneously. Parent publishes the oldest plus the full held-dest list (Parent §3.4). |
| `entries[i].force_virt` | — | `enq_alloc` (only) | Two-stage translation bit read by StoreUnit STA s0 for `translate_req` and carried into PSQ `write_addr`. |
| `entries[i].amo_op` | — | `enq_alloc` (only) | AMO operation (meaningful for `is_atomic` uops only), read by StoreUnit §3.3 #3 at `amo_old_value`. |
| `entries[i].amo_pair_lq_idx` | — | `enq_alloc` (only) | Paired load `lq_idx` for `is_atomic` uops, read by Parent §3.7 at store replay-free to fire `replay_kill`. |
| `entries[i].dest_phys_reg` | — | `enq_alloc` (only) | Scalar SC destination register (meaningful for `is_sc` only), read by StoreUnit §3.4 #2 at SC completion. |
| `entries[i].dest_release_pending` | `False` | Cleared at `enq_alloc`. Set by `mark_dest_release_pending` (Commit, Parent §1.2b W47). No exit-path clear. | Records that a younger overwriter matched this NC SC's `dest_phys_reg` on the held-dest list. At `nc_sc_verdict`, StoreUnit §3.4 #2 fires `dest_release_push` (Parent §1.2b W48) if set (mark-first on same cycle). Does not gate FREE/DEALLOC. |
| `entries[i].chunk_idx` | — | `enq_alloc` (only) | Within-field chunk ordinal (`0` for scalar, `uop_idx` for non-segment vector). Read by §3.2 #3 head walk for trap `vstart = chunk_idx·(VLEN/SEW)`. SEW is the entry's latched `sew`. |
| `entries[i].sew` | — | `enq_alloc` (only) | The uop's register-element width. The §3.2 #3 head walk reads it for trap `vstart`. The dispatch router decodes it from the insert payload. |
| `entries[i].ordered` | — | `enq_alloc` (only) | The uop element-order completion bit. The PSQ drain cursor reads it at the entry walk. The dispatch router decodes it from the insert payload. |
| `entries[i].nf` | — | `enq_alloc` (only) | Segment field count − 1 (`0` non-segment). The chunk-validation gate (§3.2 #1b conjunct 5) expects `nf+1` sibling entries per chunk. |
| `entries[i].validated` | `False` | Cleared at `enq_alloc` and on a redirect/TLBI epoch change for entries without `canWB`. Set by `set_validated` (§1.1) or by `set_executed` with `fault = none`. | STA fault check complete for this uop, by ordinary STA or by the parked-field validation probe (Parent §3.6 rule 7). A faulting probe writes `entries[i].fault` and leaves `validated` clear. |
| `entries[i].link_head` | none | Cleared at `enq_alloc`. Written by PSQ `write_addr` on the first cflow allocation and advanced by PSQ drain pop (PSQ §2, §3.1, §3.5). Later cflows append at the chain tail. | Head `ps_idx` of this uop's PSQ cflow chain (low line first for cross-line scalar). Housed here, written and walked by PSQ alone. |
| `entries[i].executed` | `False` | Cleared at `enq_alloc`. Set by `set_executed` (§1.1) or `set_barrier_processed` (placeholders). | Retire gate conjunct 1 (single writer, never set by the walk). |
| `entries[i].retired` | `False` | Cleared at `enq_alloc`. Set by `retire_walk` (§3.2 #1b). Never cleared by FREE/DEALLOC or cancel. | Per-entry retire record read by the walk's candidate-set test (`entries[i].retired == False`). |
| `entries[i].canWB` | `False` | Cleared at `enq_alloc`. Set by `set_can_wb` (§1.2) from retire walk, trap grant (§3.2 #3), or head grant (§3.2 #1b). Never cleared by FREE/DEALLOC or `redirect_clean` (Block §0 I4). | Per-uop drain-eligibility bit read by PSQ §3.5 drain cursor. Survives every cflow pop until FREE/DEALLOC. |
| `entries[i].fault` | none | Cleared to `none` at `enq_alloc`. Written by `set_executed`'s `fault` leg (§1.1). | Per-uop fault record (`cflow` identity, SEW-unit `elem = ⌊e·EEW/SEW⌋`, `FaultInfo`) consumed by §3.2 #3 head walk. Distinct from PSQ's cflow-level `has_exception`. |
| `entries[i].resp_pending` | `False` | Cleared at `enq_alloc`. Set by PSQ at beat accept (Parent §1.2b W36). Cleared at last response (Parent §1.2b W37). | Tracks outstanding drain responses for `resp_frontier` (PSQ §3.8) and FREE/DEALLOC's resp-wait conjunct (§3.2 #1a). Clearing carries no credit or PSQ-slot effect. |
| `state_enq_ptr` | `0` | `enq_alloc` (forward-only, never rolled back by `cancel_after`, §3.3 step 2) | Extended allocation frontier. |
| `state_retire_ptr` | `0` | `retire_walk` (monotone, never moves backward) | Extended RETIRE frontier. |
| `state_dealloc_ptr` | `0` | FREE/DEALLOC step (§3.2 #1a: triggers (a), (b), and landing (c), monotone) | Extended FREE/DEALLOC frontier feeding `vsq_free` and `drain` frontier. |
| `recovery_step` | idle | Mark pass (§3.3) | Participation in parent `recovering` (`{None, recovering}`): one-cycle mark only. |

**Mutation discipline:** pointers mutate only in VSQ `@update_once`. Every per-occupancy field is written or cleared at `enq_alloc`'s 25-field carve (§3.1 #2: 14 written, 11 cleared), never relying on exit-path clears. During occupancy, `barrier_processed`, `executed`, `retired`, `fault`, `marked`, and `dest_release_pending` are single-writer. `sc_verdict_pending` and `resp_pending` have one setter and one clearer. `link_head` has PSQ `write_addr` and drain pop. All three stored pointers are monotone and never move backward.

## 3. Functionalities

### 3.1 Dispatch allocation (`enq_alloc`)

1. **Admission (all-or-nothing, Parent §3.1, Block §0 I1).** NACK unless `not recovering`, `vsq_free ≥ |reqs|`, and Parent §3.1 #2's admission conjunction holds per store request. Scalar stores carry `nsLsElem = 2`, placeholders carry `0`, and loads take no credit. Both scalar and vector stores enter the NSQ (Parent §3.6 rule 1). A parked store takes its PSQ credits at NSQ promotion (Parent §3.6 rule 2). PSQ owns `free_credits`. Parent reads it combinationally, and VSQ holds no credit FF.
2. **Carve.** For each request in payload order, allocate at `state_enq_ptr`. Write all 14 admission fields: `allocated`, `rob_idx`, `uop_idx`, `nsLsElem`, `barrier`, `is_atomic`, `amo_op`, `amo_pair_lq_idx`, `force_virt`, `chunk_idx`, `sew`, `ordered`, `dest_phys_reg`, `nf`. Clear all 11 lifecycle fields: `barrier_processed`, `canWB`, `executed`, `fault`, `link_head`, `marked`, `retired`, `resp_pending`, `sc_verdict_pending`, `dest_release_pending`, `validated`. Advance `state_enq_ptr += 1` and return each VSQ id combinationally. Parent threads those ids onto PSQ `reserve_credits` (PSQ §3.0).
3. **Asserts (hard raise).** `nsLsElem ∈ [0, MaxFlowNum]` (`0` only for placeholders), no overlap with an allocated entry, and defensive re-check of Parent §3.1 #2's admission conjunction.

### 3.2 Retire walk (`retire_walk` — the rob-keyed head walk) and the separate FREE/DEALLOC step

Each uop holds its own ROB entry, so the head walk runs per uop in uop order. RETIRE and FREE/DEALLOC are two distinct events on two pointers.

**1a. FREE/DEALLOC step (`state_dealloc_ptr`).** Each cycle, advance `state_dealloc_ptr` past entries whose free trigger or landing fires this cycle. No whole-ring scan runs. The step stops when this cycle's triggers and landings are consumed and resumes at monotone `state_dealloc_ptr`. Per-cycle bound: at most `MaxThreads` (trigger (a)) + `uopNum_max` (trigger (b)) + marked frees landed this cycle (landing (c), within closed window ≤ `VSQSize`).

**Free-notify pacing.** The FREE/DEALLOC step paces to the free-notify width. At most `VSQ_FREE_NOTIFY_MAX` (16) entries free in one pass across all triggers. An entry that does not fit stays allocated behind `state_dealloc_ptr`. The entry frees in a later pass. No FREE/DEALLOC edge is dropped. Every firing notifies both listeners (Parent §3.2 orders 8b and 8c) exactly once. Pacing changes free latency only. Logical death stays at the mark (§3.3 step 1). The landing-(c) rate is the smaller of the echo-drop rate and the notify width.
- **(a) `uop_drained` edge (drainable class):** PSQ drain pop fires Parent §1.2b W20 `uop_drained(tid, vec[vsq_id] ≤ MaxThreads)` on the entry's last accept-pop (PSQ §3.5), arming the free. Free lands when the full link list is drained, freed, and `resp_pending` clears (last response arrives). The free also waits for `sc_verdict_pending` to clear. A verdict-pending entry frees on the advance that consumes the clear.
- **(b) Retire edge (entries with no cflow link list):** covers pure placeholders and zero-participation stores (`vl = 0` or `vstart ≥ vl`, `psLsElem = 0`, StoreUnit §3.1a). FENCE requires the retire edge, `barrier_processed`, and `resp_frontier` past it. An aq-load anchor requires the retire edge and `barrier_processed` alone. With no link list or pop, the free condition holds vacuously and lands as a distinct FREE event. The retire cycle is the earliest landing cycle. The free-notify pacing rule above can defer the landing.
- **(c) Cancel-marked asynchronous physical free (echo-drop-paced):** a cancel mark (§3.3 step 1) is logical death only. Physical free fires on Parent §1.2b W37 `clear_resp_pending` when the last in-flight D-Cache response drops (PSQ §3.5). If `resp_pending` is already clear, it fires in a later pass. The free-notify pacing rule above sets the pass.

Each firing clears `allocated`, advances `state_dealloc_ptr`, and feeds `vsq_free` and the `drain` frontier. Triggers (a) and (b) also settle entries out of `retire_ready` (vacuous for placeholders and cancel-marked entries). `uop_drained` is never overloaded for link-less entries so it stays strictly the PSQ pop/settle event. RETIRE (`state_retire_ptr`, `retire_per_cycle`, `set_can_wb`) and FREE/DEALLOC (`state_dealloc_ptr`, `dealloc_per_cycle`, `vsq_free`) stay separate accountings.

**Ordering invariant (`state_dealloc_ptr ≤ state_retire_ptr` for every class):**
- **(i) Drainable entries:** PSQ §3.5 drain requires `canWB`. `canWB` is set only by retire walk, trap grant, or head grant. So drain and responses cannot precede retire.
- **(ii) Link-less entries (placeholders and zero-participation stores):** retire triggers free in step 2a, so free is at or after retire, never before it. Free-notify pacing can defer the free past the retire cycle.
- **(iii) Cancel-marked entries:** the mark advances neither pointer, and §4.1 order 2 → 2a ensures retire skips marked entries before dealloc passes them.

**1b. RETIRE (`retire_walk` — `state_retire_ptr`).** Walks from `state_retire_ptr` while `rob_idx` matches a retiring head in the call. The key is `rob_head` via Parent §1.2a. `youngest_seqnum` is diagnostic, and `retire_pos` is advisory. Bound: at most commit width × `uopNum_max` entries retire per call. Here `uopNum_max = 64` (Block §2.1). One vec call per cycle carries every retiring head. The call carries at most commit width heads. The bound counts retired entries, not visited entries. Visited entries are the retired entries plus the cancel-marked entries. The walk advances over the cancel-marked entries. That skip term is at most `VSQSize` entries. So one call visits at most commit width × `uopNum_max + VSQSize` entries. The walk resumes from monotone `state_retire_ptr`. It stops at the first entry failing conjuncts 1–3. It also stops outside the retiring heads. **Skip term:** cancel-marked entries are logically dead. The walk advances over them without evaluating conjuncts, setting `retired`, or firing `set_can_wb`. Neither stop applies to a cancel-marked entry. The skip is bounded by the closed cancel window, at most `VSQSize` entries. The walk visits each marked entry at most once.

**Four retire-gate conjuncts:**
1. **`executed`:** entry's `executed` bit (`barrier_processed` for placeholders).
2. **`cflow-resident` and (3) `raw_check_complete`:** consumed as one read of parent-published `retire_ready` covering the entry (PSQ §3.8).
4. **`commits`:** the uop commits (Parent §1.2b W12 `commit_stores`). Faulting stores trap and never commit, so this walk never sets `canWB` for a faulting uop.
5. **Chunk validation (segment stores, `nf > 0`):** all `nf+1` sibling entries of the uop's chunk (same `rob_idx`, same `chunk_idx`, chunk-major consecutive `uop_idx`) hold `validated` with `fault = none`. No field of a chunk drains before every field of that chunk validates, so a fault in any field traps with `vstart` at the chunk start and no same-chunk or later-chunk byte has drained. Validation needs no PSQ credit: a parked field validates by probe (Parent §3.6 rule 7), because a chunk's total credit need can exceed `PSQCredits`.

**Settled escape:** `retire_ready` folds only live entries (`entries[i].retired == False`, not freed or deallocated). Meeting an entry with `retired == True` at the walk head is a hard raise. FREE/DEALLOC settles drained entries out of the candidate set so post-pop `¬cflow-resident` never re-admits them.

**Normal retire action:** fire one `set_can_wb` vec call carrying all retired `vsq_id`s, set `entries[i].retired`, and advance `state_retire_ptr`. Do not clear `allocated` or advance `state_dealloc_ptr` here (link-less entries free in step 2a via trigger (b)). Feeds `stores_to_wb` and `fence.i` (Block §6.2 step 4).

**Commit gate interaction:** ROB-head advance blocks at `psq_cmt_ptr` per thread regardless of instruction type. While commit blocks at unallocated store `E`, older `canWB`-marked entries keep draining and free PSQ slots for `E`. The commit gate does not block the walk from visiting barrier placeholders (`set_barrier_processed` still fires, §3.6) or firing the head grant below.

**Carve-outs (placeholders, `has_exception`, zero-participation stores):**
- **Placeholder:** excluded from `retire_ready` (no cflow link list, no RAW check). Retires on `barrier_processed` alone and frees via trigger (b) (§3.6 #4). `rl`-stores and `aq`-AMOs hold real cflows and use normal gating.
- **`has_exception` store:** cflows are PSQ-resident (conjunct 2 holds) and RAW check is vacuously complete (conjunct 3 holds). If marked, it pops as a no-op. A faulting store traps without committing.
- **Zero-participation store (`vl = 0` or `vstart ≥ vl`):** forms no cflows, never calls `write_addr`, and never sets `sta_done`. StoreUnit §3.1a coalesce fires `set_executed(tid, uop_id, fault=none)` (conjunct 1). `retire_ready` excludes it as a settled `psLsElem = 0` non-candidate (PSQ §3.8, conjuncts 2 and 3). It retires normally, frees on trigger (b), and contributes no `stores_to_wb`.

2. **Walk holds.** An un-`executed`, un-resident, or check-pending head uop holds the walk at the ROB head. That hold blocks younger loads by program order until STA progress and check completion clear it.
3. **Store trap `vstart` and fault-edge grant.** On a faulting vector store uop at the ROB head, the head walk computes the internal `vstart = chunk_idx·(VLEN/SEW)` (§2, VectorLSQ §3.5 #3). Commit takes the architectural value once: `chunk_idx·(VLEN/EEW)` for an ordinary kind, `chunk_idx·(VLEN/SEW)` for an indexed kind. No second conversion stands downstream. Non-segment uops use `chunk_idx == uop_idx`. No `+ elem` term enters store trap `vstart` because the faulting uop never commits and writes no bytes. Resume re-executes the entire faulting uop from its first cflow. `entries[i].fault` records SEW-unit `elem = ⌊e·EEW/SEW⌋` (VectorLSQ §2) for fault identification only. **Trap grant:** at the trap, the head walk fires `set_can_wb` for every sibling uop in a chunk below the faulting uop's chunk. The granted set is exactly the uops fully below `vstart`. Those siblings retire and drain without committing. A sibling enters the grant only when its cflows are settled and its data condition holds (PSQ §3.4). A sibling failing either condition waits outside the grant. The grant fires again when the last condition lands. The trap grant and head grant fire under their own rules.
4. **Post-`vstart` cancel.** The trap cancels the VSQ entries and undrained cflows of every sibling in the faulting chunk or a chunk above it, pre-drain. A sibling in the faulting chunk re-executes from `vstart`. On re-execution from `vstart`, uops strictly below `vstart` are no-access no-ops, and the faulting uop restarts from its first cflow.
5. **Asserts (hard raise).** The covered retire range is disjoint from any live cancel window (Block §0 I4). The walk is monotone. Meeting an unallocated entry (hole) or an already-`retired` entry at the walk head raises. `state_dealloc_ptr ≤ state_retire_ptr` holds for every class with no exception.

**Head grant (third setter of `canWB`).** A thread's ROB-head uncommitted store instruction can have a younger uop blocked on PSQ entries. That uop is parked or replayed into NSQ after an empty search (PSQ §3.1, §3.2). The head walk then fires one `set_can_wb` vec call for the finished older sibling uops and advances `state_retire_ptr`.
- **Eligibility (all four must hold):** (1) the instruction is the thread's ROB-head uncommitted store instruction. (2) A younger sibling uop of that instruction is blocked on PSQ entries. (3) The granted uop is strictly older than the blocked uop (whole-uop prefix only, never partial). (4) The uop satisfies conjuncts 1, 2, 3, and 5 (`executed`, `cflow-resident`, `raw_check_complete`, chunk-validated, no fault), dropping only `commits`. The head grant never grants an unvalidated chunk.
- **Effect and safety:** granted uops drain normally (PSQ §3.5) and free PSQ slots so the blocked uop arrives and commits. Granted uops sit behind `state_retire_ptr` with `retired = True` (idempotent, no undo). Any later fault lands at or after the blocked uop, so the granted prefix is architecturally complete.
- **Interrupt composition:** while granted uops remain retired-but-undrained, `!iew_has_stores_to_wb[tid]` bars an interrupt take (Commit §3.11) under Block §0's drain-then-interrupt rule. The interrupt waits until the blocked uop arrives, commits, and drains. If the blocked uop faults, the fault trap takes precedence and the latched interrupt runs afterward.

**Slot holding and `free_store` listeners.** A drainable uop holds its VSQ slot until fully drained. At parity `VSQSize = 128` and `PSQSize = 64`. Because placeholders take 0 credits, the allocated window is not credit-bounded (§3.3b). Every FREE/DEALLOC edge notifies StoreSetCL `free_store(tid, vsq_id)` (Parent §3.2 order 8b) and PSQ `cancel_return(tid, vsq_id)` (Parent §3.2 order 8c, triggering the counter-remainder payment at PSQ §3.7).

### 3.3 Redirect cancel and recovery (`cancel_after` — one-cycle mark and parent `recovering` state)

| Step | Action |
|---|---|
| 1. Cancel mark | Set `marked = True` on all entries in the clipped window `[max(vsq_snap, state_dealloc_ptr), state_enq_ptr)` (both `include` arms, at most `VSQSize` entries in one pass, no resume state). Admission NACKs during recovery (§3.1 #1) so the window stays closed. Logical death is immediate from the next pass (skip in §3.2 #1b, dead in §3.3b). Never touches `canWB` entries (Block §0 I4). Physical free runs asynchronously (§3.2 #1a landing (c)). |
| 2. Forward-only (no rollback) | Do not roll back `state_enq_ptr`, `state_retire_ptr`, or `state_dealloc_ptr`. New dispatch allocates forward-only behind marked entries. `cancel_count = state_enq_ptr - max(vsq_snap, state_dealloc_ptr)` is bookkeeping only. Marked entries keep `allocated = True` until asynchronous physical free. A ring full of marked entries causes capacity backpressure on `vsq_free`, never a squash gate. |
| 3. Cancel fan-out | Fire `redirect_clean(tid, boundary_rob_idx, vsq_snap, include)` to PSQ §3.7 (identical range, mark semantics). VSQ computes no credit return. The PSQ pays the outstanding counter's remainder at the free edge (PSQ §3.7). The PSQ re-bases frontiers by Block §0 I19's min-rule. |
| 4. Mark delivery | PSQ receives its mark in the same one-cycle parallel pass as every other child. No multi-step squash sequence and no per-child ack gate exist. Parent §4.2 owns recovery exit timing. |

Retired entries (including retired-but-undrained entries) are never touched by cancel (`canWB` is squash-immune, Block §0 I4). **Frontier expiry (ADR-0014):** the ROB row sidecar holds one sticky expiry bit for this queue. The bit sets at or before deallocation reaches the row base plus 8. If the bit is set, the cancel start is the current deallocation position. The mark range is the intersection of `[vsq_snap, state_enq_ptr)` and `[state_dealloc_ptr, state_enq_ptr)`. A boundary below deallocation cancels each resident killed entry. It cancels not zero entries. An allocation accepted on the same edge is in the range only if its position is in that intersection. No committed or irrevocable owner is canceled. Age and physical slot are separate cursors: a resident allocation at offset `d` from deallocation maps to `(dealloc_slot + d) mod D`. Do not derive the slot from truncated age modulo `D`. A delayed reference checks the matching owner. A stale watermark never writes a recycled slot. Boundaries are ROB slots, and redirect or RAW nuke re-executes with `vstart = 0` (Block §0).

### 3.3a `sq_snap` (pre-own-reserve frontier)

`sq_snap` is `state_enq_ptr` sampled at an instruction's dispatch position before its own SQ and LQ halves reserve. Consumed by AMO-DRAIN `C_ST` and the forwarding window (Block §0, §6.3, LoadUnit, PSQ §3.3). VSQ produces the monotone frontier. Block §0, §6.3 own the pair-exclusion invariant. ROB-stored `vsq_snap` is a separate sample: the exclusive post-dispatch frontier (Block §0).

### 3.3b The no-alias condition — ring-distance bound and liveness gate

Holding a VSQ id from enqueue to free is necessary but not sufficient to prevent aliasing. An older store can commit and drain while a younger in-flight load still holds its `sq_snap`, letting a recycled id alias.

The sufficient condition pairs the `(n + 2)`-bit key (`2^(m−1)` safe distance, 2x partition depth) with a liveness gate and a hard assert (Block §0 I19):

> **Hard assert:** `max` over live VSQ-space references of `(sq_snap − state_dealloc_ptr) ≤ VSQSize / NumEnabledThreads` (128 at parity, with `2^(m−1) = 256` giving 2x margin). The non-strict `≤` holds when a load dispatches into a full ring. RAR registrations live in VLQ space and carry their own assert at RAR §3.3.

**Liveness gate (normative at every compare site).** A stale or cancel-marked target (`¬allocated ∨ marked`) is never compared. Before any age comparison, the consumer reads the target VSQ entry's `allocated` and `marked` bits. A dead target resolves the dependency immediately: `block_ref` fails, `ss_dep.sq_idx` releases, and RAR registrations release. This gate stands at LRQ §3.2, StoreSetCL §3, RAR §3.3, and LoadUnit §3.3. `sq_snap` is a frontier bound rather than a stored entry id and is exempt from this target-bit read.

**(i) Live-reference enumeration (five carriers):**
- **`sq_snap`:** LRQ `entries[i].uop.sq_snap` (LRQ §2) and RAW `entries[i].sq_snap` (RAW §2). Primary assert carrier, exempt from the liveness gate.
- **`block_ref`:** LRQ `entries[i].block_ref` (LRQ §2, VSQ id for `C_FF`/`C_SMF`, and `sq_snap` for `C_ST`).
- **`ss_dep.sq_idx`:** Parent `state_pending_lq[].ss_dep.sq_idx` (Parent §2, §3.7).
- **`mdp_wakeup` `vsq_ids`:** StoreSetCL broadcast payload (Parent §1.2b W14).
- **Live RAR registration:** RAR `entries[i].lq_idx` in VLQ space, governed by RAR §3.3's separate assert `max(lq_idx − ld_wb_ptr) < VLQSize / NumEnabledThreads`.

Derived compare operands (`C_ST`, `C_SMF`, `C_MA`, AMO-DRAIN) read from these five carriers and are not separate carriers. A reference stays live until its owning load frees its carrier.

**(ii) Pinning invariants:**
- **Drainable class:** `canWB` gates PSQ drain, so `state_dealloc_ptr ≤ state_retire_ptr`. Because the ROB-head walk runs in program order, every live load carrier satisfies `state_dealloc_ptr ≤ sq_snap`.
- **RAW registrations:** RAW releases at `is_not_before(visibility, sq_snap)` (RAW §3.2 #1). Because `visibility` includes check-complete and the `¬drained` escape (PSQ §3.8), every surviving RAW registration satisfies `state_dealloc_ptr ≤ sq_snap`.

**(iii) Residual classes (gate-enforced):**
- **(a) Placeholders:** free on trigger (b) at retire, adding no span beyond `state_retire_ptr`. Because placeholders cost 0 credits, the allocated window is bounded by `VSQSize / NumEnabledThreads`, enforced by the hard assert rather than credit math. No generation tag rides `sq_snap`.
- **(b) Cancel-marked entries:** no rule re-sets `allocated` after cancel, so `state_dealloc_ptr ≤ state_retire_ptr` holds across cancel too.
- **(c) Predicted-store carriers (`block_ref`, `ss_dep.sq_idx`):** may name a store that never allocates. The normative liveness gate (`allocated ∧ ¬marked`) resolves dead targets immediately at every compare site (LRQ §3.2, StoreSetCL §3, RAR §3.3, LoadUnit §3.3).

**Reservation-pointer interval reuse.** On the replay-free edge, the entry clears `executed`, `fault`, and `link_head`. The clear mask runs before re-promotion. PSQ §3.1's replay search reuses Block §0's wrap-aware predicate over `(W, psq_resv_ptr]` with non-strict assert `W ≥ psq_cmt_ptr`. VSQ supplies only the predicate and liveness gate. PSQ owns all search state and logic.

### 3.4 Exports and status

Exports: `vsq_free`, `vsq_id_of`, `age_matrix` (over `m = VSQIdW` keys, §1.3), frontier facts (`{executed, barrier, barrier_processed}`), `sc_verdict_pending`, `empty`, and `recovering`. Separate counters track `retire_per_cycle`, `dealloc_per_cycle`, `cancel_count_total`, per-uop retire-gate holds, and `retire_hold_check_pending` (separating check-pending holds from un-executed holds).

### 3.5 Uop retire walk (per-uop completion tracking)

Per-uop completion lives on each VSQ entry. `set_executed(tid, uop_id, fault)` (§1.1) is the single writer of `executed` and `fault` from StoreUnit's four store paths plus zero-participation vector coalesce (StoreUnit §3.1a, §3.5 #3). Placeholders use `set_barrier_processed`. The retire walk reads `executed` and never sets it. All per-uop tracking keys on `uop_id := (vsq_id, uop_idx)` (Block §0), never `rob_idx` alone. Trap `vstart` and SEW-unit `elem` follow §3.2 #3.

### 3.6 VSQ-only barrier placeholders

FENCE and aq-load anchors occupy a VSQ entry only (no PSQ slot, no credit, never NSQ). Six rules apply:
1. **`barrier_processed` setter:** Parent's rob-keyed ROB-head walk fires `set_barrier_processed(tid, vsq_id)` when `nonSpecInstReady(rob_idx)` matches the placeholder's `rob_idx` (no CAM or map). The commit gate does not block this visit (§3.2). No `sc_released` or `non_spec_release` field exists anywhere. `barrier_processed` and `sc_verdict_pending` are the sole store-side release-ordering bits.
2. **Addr-ready hold:** `st_addr_ready` holds at `barrier ∧ ¬barrier_processed` (PSQ §3.8).
3. **Visibility hold:** `visibility` holds at `barrier ∧ ¬barrier_processed` (plus `resp_frontier` past FENCE, Block §0 I18).
4. **Retire and free:** an unprocessed placeholder holds the retire walk. Once processed, it retires with its `rob_idx` and frees in the same cycle via §3.2 #1a trigger (b). `uop_drained` is never overloaded, and `retire_per_cycle` and `dealloc_per_cycle` stay separate.
5. **Scalar-only:** RVV vector memory carries no `aq`/`rl` flags (vector ordering uses FENCE).
6. **Real entries for `rl`-stores and `aq`-AMOs:** these carry store bytes and keep real PSQ entries.
7. **Rl load-completion gate:** each entry latches `is_release` and `lq_snap` at `enq_alloc`. `lq_snap` is the load-allocation frontier at dispatch. An `is_release` entry does not drain before `ld_wb_ptr` reaches `lq_snap`. PSQ §3.5 owns the drain-issue gate. The entry parks in the PSQ. No pipeline stall applies. No address compare applies. Store-to-store program order is unchanged.

**Commit-pointer vacuous pass:** `psq_cmt_ptr` skips zero-cflow placeholders by candidate exclusion (§2). Ordering stays enforced by the retire walk and `visibility` until `barrier_processed` sets. An aq-load anchor shares its load's `rob_idx`, and Parent §3.2 handles the squash fan-out.

## 4. Timing

### 4.1 Intra-pass order (`@update_once`, `det = 1`)

1. **`pending_cancel_after`:** applies §3.3's one-cycle mark in this pass. No multi-step recovery phase exists.
2. **`pending_retire_walk`:** advances `state_retire_ptr`, sets `retired`, and fires `set_can_wb` (clears no `allocated`). The marked skip runs at this step in every pass. It needs no commit event.
   - **2a. FREE/DEALLOC step (§3.2 #1a):** consumes this cycle's `uop_drained` edge (trigger (a)), step-2 link-less retires (trigger (b)), and async cancel-marked frees (landing (c)). Clears `allocated`, advances `state_dealloc_ptr`, and feeds `vsq_free`. Order 1 → 2 → 2a keeps cancel marks from freeing in their mark pass and keeps FREE behind RETIRE.
3. **`pending_enq_alloc`:** admits against committed free counts. Entries freed this cycle become allocatable at the next edge.
4. **`@update_ff`:** commits state.

Cancel-before-retire composes cleanly because retired entries are older than killed entries by `rob_idx`. Enqueue-last plus recovery NACK prevents new allocations from landing in just-canceled slots.

### 4.2 Latencies

| Operation | Latency |
|---|---|
| `enq_alloc` → VSQ id returned / state visible | Combinational return. State commits at edge. |
| `retire_walk` → `set_can_wb` fired / PSQ mark | Edge N. PSQ reads at N+1. |
| `set_executed` → retire gate opens | Edge N. Walk reads at N+1. |
| PSQ residency and `raw_check_complete` → `retire_ready` → retire gate | Fact change registers into `retire_ready` at next edge. Walk reads at next pass. `has_exception` is vacuously complete from entry. |
| RETIRE (`state_retire_ptr` advance) → `stores_to_wb` / `fence.i` | Edge N. |
| PSQ drained fact → FREE/DEALLOC (`state_dealloc_ptr`, `vsq_free`) | `uop_drained` fires at last PSQ accept-pop and arms free. Free lands when `resp_pending` clears at last response. Placeholders free via trigger (b) at or after their retire cycle (two counted events). Free-notify pacing (§3.2 #1a) can defer the free. |
| `cancel_after` → dispatch re-admitted | Mark lands in 1 cycle. Parent §4.2 owns any recovery FSM timeline. |
| `set_barrier_processed` → frontier clauses release | Next cycle (frontier facts are registered). |
| Walk bounds (§3.2 #1a, #1b, §3.3 step 1) | Retire walk: ≤ `uopNum_max` per call, one pass, resumes at `state_retire_ptr`. FREE/DEALLOC: ≤ `MaxThreads` (a) + `uopNum_max` (b) + landed marked frees (c) per cycle, no scan. Free-notify pacing caps the total at `VSQ_FREE_NOTIFY_MAX` per pass (§3.2 #1a). Cancel mark: ≤ `VSQSize` in one pass, closed window, no resume. |

## 5. Simplifications and Explicitly Out of Scope

- **No `preCommitPtr` or pre-commit drain:** store retirement requires `executed`, `retire_ready`, and the uop's commit release (Parent §1.2b W12 `commit_stores`). Faulting stores never retire. No pre-commit release feedback and no PSQ-side Sbuffer exist (Sbuffer is L1D-owned).
- **No `EnsbufferWidth`:** Sbuffer belongs to L1DCache (Block §0 I10).
- **No physical-slot arithmetic:** PSQ's free list allocates entries, frontiers walk VSQ ids (Block §0 I17), and §3.3 cancel restores no physical pointer.
- **No single `deq_ptr`:** retire and free are distinct events tracked by `state_retire_ptr` and `state_dealloc_ptr` (§2).
- **No credit accounting here:** PSQ owns `free_credits`, `reserve_credits`, and cancel-return accounting. VSQ supplies only the combinational `vsq_id` key at `enq_alloc` (§1.1). Parent owns admission conjunction and NSQ (Block §3.6).
- **STD-before-STA parks are PSQ-internal:** data-only parks (PSQ §3.2) do not change the VSQ entry lifecycle (allocation, retire, FREE/DEALLOC), and VSQ holds no park state.
- **Out of scope:** PSQ data path and drain gating, StoreSetCL, RAW/RAR frontiers, parent publication, and NSQ.
