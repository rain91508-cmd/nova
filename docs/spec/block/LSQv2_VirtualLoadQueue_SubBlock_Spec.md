# LSQv2_VirtualLoadQueue (VLQ) — the load program-order ledger — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Decisions in Force. 1. Interfaces (1.1 CalleeIfcCL. 1.2 Combinational reads. 1.3 CallerIfcCL outputs). 2. Internal State. 3. Functionalities (3.1 Dispatch allocation. 3.2 Completion marking. 3.3 Completion-driven dequeue. 3.4 Redirect cancel and recovery. 3.5 `pop_by_retire_pos`. 3.6 Exports and observability). 4. Timing (4.1 Intra-pass order. 4.2 Layer mapping and latencies. 4.3 Recovery timeline). 5. Simplifications / Out of Scope.

> **Parent spec:** Block §2 (sizes), Block §3 (call discipline), Block §4 (sub-block map)
> **Wiring parent:** Parent §1.2b rows W1, W5, W12, W13, W17, W22 (MergeBuffer → VLQ `dst_initialised_set`), W38 (`release_amo_hold`)
> **Consumes:** dispatch router `enq_alloc` (W1). LoadUnit and MergeBuffer `mark_committed` (W5). MergeBuffer `dst_initialised_set` (Parent §1.2b W22). Squash fan-out `cancel_after` (W13). Parent `release_amo_hold` (W38). Commit router `pop_by_retire_pos` (W12).
> **Produces:** no calls — the combinational reads of §1.2 only
> **Implementation:** `pymtl3/o3/lsq_v2/virtual_load_queue_cl.py`

The VLQ stores no data and judges no violations. The VLQ is the single authority on load program order at uop granularity. The VLQ holds one entry for each load uop. A scalar load is one uop and takes one entry. The VLQ allocates each entry at dispatch, in program order. The VLQ marks completion on the entry. The VLQ frees each entry at uop completion. Entries leave in program order, driven by completion, never by ROB commit.

Cflows never enter the VLQ. The LRQ houses the cflows (LRQ §0). The VLQ exports its dequeue pointer as `ld_wb_ptr` (§1.2). RAR and the LRQ consume this program-order reference point.

In this file, `committed` means committed-executed. The entry executed and its result is valid. The word has no relation to ROB commit. The LRQ mark `entries[i].committed` is the distinct committed-retired sense (LRQ §2). Every use of the word commit in this file means completion. This file spells ROB retirement as retire.

## 0. Decisions in Force

The LSQv2 variant is declared at Block §0. This file follows that declaration.

- **One entry for each load uop.** The VLQ allocates one entry for each load uop at dispatch, in program order. The VLQ frees the entry at uop completion. The shape mirrors the per-uop shape of the VSQ.
- **The AMO load-half exception.** A store replay-free does not deallocate a live AMO load half. The entry is held past completion and keeps its original `lq_idx`, so no completed corner exists (§3.4). No second `enq_alloc` call is made for the load half.
- **One ROB entry for each uop.** Sibling uops of one vector instruction occupy consecutive ROB slots. The `rob_idx` is unique for each uop. The functional key of an entry is its own allocation position, the `lq_idx` that `enq_alloc` returns. The entry carries `rob_idx` for flush filtering and debug only.
- **Widths.** `VLQSize` comes from Block §2.2. `LQIdxW` is the slot index. `LQIdW = IdxW(VLQSize / NumEnabledThreads) + 2` is the load age key. Block §2 defines both widths in its one width home table. No local width constant exists in this file. The VLQ does not consume `nsLsElem`. No range arithmetic exists here.
- **Interface rate.** At most one call for each interface in each cycle. A payload can carry multiple entries. Behavior is deterministic (`det = 1`). All walks iterate by entry index.
- **First in the squash fan-out.** The VLQ is first in the squash fan-out (Parent §3.2 order 1). The VLQ mark completes LQ recovery.
- **The cancel range.** `cancel_after` takes a range argument: the fan-out emits the boundary ROB slot's stored `lq_snap` as `boundary_pos`, with `include_inst`. The derivation and the step 1 predicate stand at §3.4.
- **One mark cycle for the squash.** The squash contributes one cycle: the mark. The parent `state_recovery` FSM drives the exit timing (Parent §4.2). The admission NACK behavior during recovery also comes from that FSM.

## 1. Interfaces

All CalleeIfcCL inputs buffer into `pending_*` (Layer 1). The VLQ applies the inputs in its single `@update_once` pass (§4.1).

Block §2 defines `LQIdxW` and `LQIdW` once, in its one width home table. This file cites the widths and defines neither locally. `LQIdxW` is the slot index: the allocation counter's position `mod (VLQSize / NumEnabledThreads)`. The slot is a projection of the counter, never of the age key (Block §2). `LQIdW` is the load age key. The returned id itself is the extended position. The compares use its ring projection at `LQIdW` (Block §2).

A stored reference can outlive the VLQ entry it names: a RAR registration stores an `lq_idx`. The age compares therefore run at `LQIdW`, over a safe distance of `2^(m−1)`. The internal pointers are extended counters in the `LQIdW` age-key space. An age key is a modulo-`2^m` sequence. Compares use the sign of the subtraction (Block §0).

The physical slot wrap is legal. Extended arithmetic handles the wrap: the slot is `ptr mod (VLQSize / NumEnabledThreads)`. The monotone counter is the wrap-aware sequence number above the slot. The `2·(VLQSize / NumEnabledThreads)` form of the safe distance holds only when the per-thread depth is a power of 2. At the stated configuration the depth is 120, so `2^(m−1) = 256 ≠ 240`. At `NumEnabledThreads = 2` the depth is 60, `m = 8`, and the safe distance is 128, not 120.

### 1.1 CalleeIfcCL (called by the parent / siblings)

| Port | Caller (parent row) | Payload | Per-cycle bound | Semantics |
|---|---|---|---|---|
| `enq_alloc` | Dispatch router (W1) | `(tid, reqs: [(tid, rob_idx, isvec, is_amo, fs_idx)] ≤ LoadInsertPorts)` | 1 call | All-or-nothing per-uop allocation. The VLQ admits the call only while not recovering and while `free_count_reg ≥ len(reqs)`. `free_count_reg` is the registered, pre-scan free count (§4.1). On admit, the VLQ allocates one extended position for each request. One request is one load uop: a scalar load is one uop and one entry. The VLQ returns the per-request entry ids (`lq_idx`) combinationally. On NACK, no state changes. The port is dispatch-only. The NSQ re-promotion never allocates a fresh `lq_idx` (§3.4). Each element carries its own `tid` as the first tuple field. The caller asserts `element.tid == entry.tid`. A vector-load request carries the instruction's MergeBuffer fault-record index as `fs_idx`. The index is allocated at the instruction's first-sibling accept. The index is presented on every sibling's request. The VLQ stamps `fs_idx` into the entry (§2). Scalar and AMO requests carry `fs_idx` invalid. |
| `mark_committed` | LoadUnit s3 (scalar, W5) / MergeBuffer (vector per-uop, W5) | `(tid, marks: [(tid, lq_idx, rob_idx)] ≤ LoadPorts + VLoadPorts)` | 1 call | Uop completion mark: the call sets `committed` on each named entry. Scalar: LoadUnit s3 marks a completing scalar uop, and the caller asserts finality (LoadUnit §3). A replay-needed load is not marked. The load re-marks only after its successful re-execution. Vector: the MergeBuffer marks at per-uop completion, when the uop's bitmap fills (MergeBuffer §3). The mark includes the zero-participation uop, which completes vacuously (§3.2 #2). This port carries no store-side obligation. A zero-participation store allocates no VLQ entry and marks nothing here. The store's vacuous completion is the StoreUnit coalesce-stage `set_executed` against the VSQ (StoreUnit §3.1a). A never-completing uop holds its entry open: a parked pass, or a bitmap that never fills (§3.2 #2). A faulting access completes and marks. Each element carries its own `tid` as the first tuple field. The caller asserts `element.tid == entry.tid`. The `lq_idx` is the uop's VLQ entry, this structure's functional key. The `rob_idx` alone is not uop-unique (§0). The `rob_idx` rides for the §3.2 flush and assert check. The LoadUnit scalar mark is the one-element case of this list form. The MergeBuffer W5 edge carries the same triple list. |
| `dst_initialised_set` | MergeBuffer (Parent §1.2b W22) | `(tid, lq_idx)` | 1 call | First-arrival delivery: on receipt, sets `dst_initialised[lq_idx]` for the initialized destination. The set is guarded by `allocated ∧ ¬marked`; a stale target is dropped. MergeBuffer produces this edge at first-arrival initialization (MergeBuffer §1.2, §3). |
| `cancel_after` | Squash fan-out (W13, order 1) | `(tid, boundary_rob_idx, boundary_pos, include_inst)` | 1 call | The call delivers the mark, not the free. The marked entries die logically at once. Section 3.4 step 1 clears their fields in this pass, and they read dead to every test. Physical free is asynchronous. Dequeue advance and free-pool return (§3.3) wait until every D-Cache response under the entry's cflows lands and drops. The enqueue pointer does not roll back. Allocation stays forward-only, behind the marked entries (§3.4 step 2). A ring that is transiently full of marked entries gives capacity backpressure on `free_count`. The cancel is range-keyed: the call cancels every uop entry in the range the fan-out names. `boundary_rob_idx` names the boundary ROB slot. `boundary_pos` carries that slot's stored `lq_snap`, the range start. `include_inst` is the start-source selection from the emission. §3.4 step 1 states the predicate over this queue's own positions, up to `state_enq_ptr`. The cancel is uop-granular. No range-split rule exists. A canceled uop's in-flight cflows die at the LRQ kill filter (LRQ §3.5). The range derivation stands at §3.4. `lq_snap = None` is a hard error. Name note: this live `boundary_pos` is a different argument from the frozen `ic_squash` port's third argument of the same spelling (Block §3.1). The frozen port's argument carries nothing and defaults to `None`. The live bound rides this call's own payload. |
| `release_amo_hold` | Parent (W38) | `(tid, lq_idx)` | 1 call for each drained AMO store | AMO-hold release: on receipt, the VLQ clears `amo_hold` on the named entry. The clear is guarded by `allocated ∧ ¬marked`; a stale target is dropped. The entry becomes freeable by the dequeue scan on the next pass, if the entry is committed. The hold does not block the squash fan-out. A squashed AMO load's entry is freed by the squash in any case, and no release is necessary for it. |
| `pop_by_retire_pos` | Commit router (W12) | `(tid, retire_pos)` | 1 call | Compatibility sink for the frozen `commit_loads` port. The call does not free entries (§3.5). The call advances the retire watermark and enforces the retire-ordering assertions. |

### 1.2 Combinational reads (read by parent W17, RAR, LRQ, and dispatch)

| Read | Consumer | Value |
|---|---|---|
| `ld_wb_ptr` | RAR (registration and release), LRQ (`C_RAR` unblock, oldest-first selection) | `state_deq_ptr[tid]` — the allocation position of the oldest entry not yet dequeued, that is, the oldest load uop that has not yet completed. The value is monotone non-decreasing. The value stays per-thread. Pooled consumers, such as RAR, read the entry-owner's instance of this export. |
| `entry_allocated(tid, lq_idx)` | RAR §3.3 #4 (liveness gate) | The `allocated` bit of the named VLQ entry. The slot is `lq_idx` modulo the partition depth (§2). RAR reads this bit before its age compare, one bit-read for each compare. A clear bit names a stale or cancel-marked target. |
| `free_count` | Dispatch router (via `rdy()`), status aggregation (W17) | `(VLQSize / NumEnabledThreads) − valid_count[tid]`: the reading thread's partition depth minus its valid count. Entries freed in this cycle count from the next edge (§4.1). |
| `valid_count` / `empty` / `full` | Status aggregation | `enq_ptr − deq_ptr` / `== 0` / `== VLQSize / NumEnabledThreads`. The depth is the per-thread partition depth (§2). The pointers are per-thread. |
| `recovering` | Dispatch `rdy()` | True while the parent `state_recovery[tid]` is `recovering`. The parent's FSM is the sole source of this value. This structure holds no local recovery state. The VLQ exports the view so that the §3.1 #1 admission term and the dispatch `rdy()` agree on one value. |

### 1.3 CallerIfcCL Outputs

None. The VLQ never calls out. The redirect report (§3.4 step 3) is a combinational read by the dispatch router. Dequeue events are observable through the exported counters (§3.6).

Latency, per port. `enq_alloc` returns combinationally, because dispatch consumes the indices in the same cycle. The VLQ is the single source of the indices. No precompute exists for the VLQ to check against. `mark_committed` is fire-and-forget: one edge to visible. `cancel_after` is consumed in the same cycle's pass. The squash fan-out runs before the dequeue scan (§4.1). The NSQ re-promotion consumes the same held load index in the same cycle, to latch the fresh pending record. The held entry is the replay-free case of §3.4. `pop_by_retire_pos` is bookkeeping only. Its latency has no correctness role.

## 2. Internal State

The state is per-thread: `state_vlq[tid] = { entries, enq_ptr, deq_ptr, retire_pos, free_count_reg }`.

The VLQ is one array of `VLQSize` entries in total. The array is statically partitioned among the enabled threads. The `state_vlq[tid]` bundle is thread `tid`'s partition, with ring depth `VLQSize / NumEnabledThreads`. The bundle's forms are the partition's forms. Every size-keyed quantity in this file — the ring range, the free count, the slot modulus — is a partition-depth quantity. The `lq_idx` stays a per-thread value. A shared structure that stores an `lq_idx`, such as a RAR entry or a pending structure, carries the owner `tid` with the value. The LRQ is the exception in form only. The LRQ keys its entries by the global `lrq_idx`. An LRQ entry stores `lq_idx` as a payload field, with the owner in `uop.tid`.

The VLQ holds no recovery state of its own. The three steps of §3.4 are driven by the parent's `state_recovery[tid]` FSM. That FSM owns the one-cycle mark pass and the exit to `None` (Parent §2, §4.2). The `recovering` read (§1.2) is this structure's view of that FSM. The view is not a local counter.

| Field | Reset | Set / cleared by | Meaning |
|---|---|---|---|
| `entries[i]` for `i ∈ [0, VLQSize / NumEnabledThreads)` | `{allocated=False}` | `enq_alloc` (the admission-edge birth), `mark_committed`, `cancel_after`, the dequeue scan, `release_amo_hold`. Each field has exactly one writer in each pass (§4.1 order). The free edge is the dequeue scan (completion, §3.3) or `cancel_after` (squash, §3.4). Both clear `allocated`. The cancel's clear is the mark's logical death. The slot's physical free — the dequeue advance and the free-pool return (§3.3) — is asynchronous and waits for the echo hold. The remaining fields are stale until re-allocation overwrites them (mutation discipline below). | The physical ring: one entry for each load uop. |
| `entries[i].allocated` | `False` | `enq_alloc` sets the bit. The dequeue scan and `cancel_after` clear the bit. The dequeue scan skips `amo_hold` entries (§3.3). The `cancel_after` clear makes the entry logically dead at once. The clear does not make the entry recyclable. The `lq_idx` is not re-allocatable, and `free_count` does not return the slot, until the physical free lands at the dequeue scan under the echo hold. Window invariant: every position in [`state_deq_ptr`, `state_enq_ptr`) is either allocated-live or a cancel-marked hole. A cancel-marked hole is logically dead and physically present until its free lands (§3.3). | The entry is occupied and not yet marked dead. |
| `entries[i].rob_idx` | — | `enq_alloc` only, set at the admission edge. No clearer exists. The free edge is the dequeue or `cancel_after` clear of `allocated` (§3.3, §3.4). The value is stale until re-allocation overwrites it (mutation discipline below). | The owning load uop's ROB index. All uops of one vector instruction share the index (§0). The value is a flush-consistency and debug key. The value is not a unique uop key (§0). |
| `entries[i].isvec` | `False` | `enq_alloc` only, set at the admission edge. No clearer exists. The free edge is the dequeue or `cancel_after` clear of `allocated` (§3.3, §3.4). The value is stale until re-allocation overwrites it (mutation discipline below). | Vector uop marker, for statistics and debug. |
| `entries[i].fs_idx` | invalid | `enq_alloc` only, stamped at the admission edge from the request. The value is stale until re-allocation, like `rob_idx`. | The entry's copy of its instruction's MergeBuffer fault-record index (MergeBuffer §2), for a vector load. The record's consults run through the MergeBuffer slot's latched copy. The value is invalid on scalar and AMO entries, which own no record. |
| `entries[i].amo_hold` | `False` | `enq_alloc` sets the bit from the request's `is_amo`: set for an AMO load half, clear otherwise. `release_amo_hold` (W38) clears the bit. | The AMO hold bit. While the bit is set, the dequeue scan does not free the entry (§3.3). The entry stays allocated past completion until the store half resolves. The release trigger stands at §3.3. The hold's squash behavior stands at §1.1 (`release_amo_hold`). |
| `entries[i].committed` | `0` on allocation | `mark_committed` sets the bit, for scalar and vector callers alike. The bit is born cleared at the admission edge: `enq_alloc` writes `0`. No other clearer exists. | Executed, with the result valid (§0). Nothing clears the bit except re-allocation. |
| `entries[i].dst_initialised` | `False` on allocation | `enq_alloc` clears at admission (§3.1 #2). `dst_initialised_set` sets on receipt (§1.1, Parent §1.2b W22). | Records that the renamed destination is initialized. MergeBuffer sets this via `dst_initialised_set` on first-arrival initialization, fault initialization, or vacuous completion (MergeBuffer §3.1 #2, §3.2 #1, §3.4 #1). Record-only here: no VLQ rule gates on this bit. MergeBuffer reads its own slot-local `dst_initialised` copy (MergeBuffer §2) to separate first-arrival fills from follow-up merges. |
| `entries[i].retired` | `False` on allocation | `enq_alloc` clears the bit at the admission edge (§3.1 #2): a recycled entry is born un-retired. `pop_by_retire_pos` (§3.5) sets the bit when the retire watermark advances over the entry's position. | Records that this entry's uop retired. Entries normally dequeue at completion, before the watermark reaches them. The set therefore commonly lands on an already-dequeued slot. On that slot, the bit records that the slot's previous occupant retired. For a still-allocated entry at retire — an echo-held fault entry (§3.5) — the set lands on the live entry. The bit is cleared only at re-allocation, never at free or cancel. A cancel never sets the bit: a canceled entry's bit stays `False`. Record-only: no mechanism gates on this bit. The dequeue is completion-driven (§3.3). The retire watermark is an assert oracle (§3.5). |
| `entries[i].debug_paddr` | — | `mark_committed`, optionally. No admission-edge write and no clearer exist. The value is a debug-only aid. The value is stale after free, like every field except `allocated` (mutation discipline below). | Differential-testing aid. |
| `state_enq_ptr` | `0` | `enq_alloc` advances the pointer by the request count. `cancel_after` does not move the pointer: allocation is forward-only, behind the marked entries (§3.4 step 2). | The monotone extended allocation frontier, in the `LQIdW` age-key space (§1). The physical slot is `ptr mod (VLQSize / NumEnabledThreads)`. The wrap is legal (§3.1 #2). |
| `state_deq_ptr` | `0` | The dequeue scan only. | The monotone extended dequeue frontier. The pointer is `ld_wb_ptr`. The pointer is an `LQIdW` age key, not a slot index: the slot is the position `mod (VLQSize / NumEnabledThreads)`. The partition depth is not a power of two, so no low-bits slice names the slot. Consumers compare in the age-key space: RAR's `deq_not_block` and the LRQ's `C_RAR` unblock. |
| `state_retire_pos` | `−1` | `pop_by_retire_pos` only. | The watermark of ROB-retired positions. The watermark is an assert oracle (§3.5). The per-entry `entries[i].retired` bit is the per-entry record of this watermark's advance. |
| `pending_*` | — | Layer 1 buffers. | This cycle's buffered calls. |
| `free_count_reg` | `VLQSize / NumEnabledThreads` | The VLQ's own scan. The scan computes the value inside `@update_once`. The value commits at `@update_ff` (§4.1 step 6). The field has one writer. | The registered, pre-scan free count. The value is the §1.2 `free_count` — the partition depth minus the valid count over committed pointers — as taken at the previous `@update_ff`. The admission test reads the value before this pass's scan runs. Entries freed in this cycle are therefore not allocatable in this cycle (§3.3). The field is a snapshot of the §1.2 export, not a second free-count owner. `free_count` stays the single published value. |

**Mutation discipline.** Pointers move only inside the VLQ's `@update_once`. Exactly one mark port writes `committed`. Nothing outside the VLQ ever touches `entries`. A freed slot's fields, except `allocated`, are stale until re-allocation overwrites them. A reader checks `allocated` first. One exception exists: `retired` is the one field the §3.5 retire pass can write on an already-dequeued slot, the retire record (§2). The bit is cleared only at re-allocation.

## 3. Functionalities

### 3.1 Dispatch allocation (`enq_alloc` — per-uop)

1. **Admission:** the VLQ NACKs unless not recovering and `free_count_reg ≥ len(reqs)`. The admission is all-or-nothing across the whole payload. A partial payload never allocates (Parent §3.1 #3). The Block-level load admission conjunction also includes the MergeBuffer `mb_free_count` (Block §3.6). That Block-level check is the dispatch router's check, not this structure's check. No per-instruction record term exists in the conjunction.
2. **Allocation:** the VLQ allocates one extended position for each request, from `state_enq_ptr`. The VLQ writes `allocated`, `rob_idx`, and `isvec`. The VLQ sets `amo_hold` from the request's `is_amo`: set for an AMO load half, clear otherwise. The VLQ clears `committed`, `dst_initialised`, and `retired` on each new entry (§2). A recycled entry is born uninitialized and unretired. The `retired` set edge is the `pop_by_retire_pos` retire pass (§3.5). The physical wrap is legal. Extended arithmetic on the monotone counters handles the wrap.
3. **Index return:** the VLQ returns the per-request entry id (`lq_idx`) combinationally. This id is the uop's identity inside the load side. The LRQ entry and the AMO pending table key on this id.
4. **Defensive asserts (hard raise):** no entry the call writes was already `allocated`. Admission guarantees this property, and the VLQ checks the property in any case. The request's `rob_idx` is not flushed by the active redirect. The dispatch router filters same-cycle enqueue-cancels. This assert is the backstop for that filter.

### 3.2 Completion marking (`mark_committed` — scalar and vector per-uop)

1. For each `(lq_idx, rob_idx)`: the entry must be `allocated`, not yet `committed`, and `rob_idx`-matching. A mismatch is a hard raise. Same-cycle cancel precedence: a mark on an entry that this same pass cancels is dropped silently. The load was killed, and its writeback is moot. The killed entry's free is the §3.3 echo hold, not this mark's concern. A mark on an entry that an earlier cycle canceled is a hard error. LoadUnit guarantees that kills precede s3 (LoadUnit §3).
2. **Vector per-uop completion, vacuous uops, and holds.** MergeBuffer marks a vector uop's single entry when its bitmap fills over LoadUnit §3.1a #1's participation set. Per-uop atomicity is entry-granular by construction.
   - **Zero-participation uops:** when `vstart ≥ vl`, all slice elements are masked, or the uop range lies outside the window, zero cflows exist. MergeBuffer completes the uop vacuously at the `alloc_slot` / `vec_exec_context` edge with policy-initialized `old_vd` (MergeBuffer §3.2 #1, #3), firing `mark_committed` so the entry dequeues normally.
   - **Never-completing holds vs. faults:** only a never-completing uop holds its entry open (a parked LoadUnit pass or a vector uop whose bitmap never fills). A faulting scalar or vector access completes with a fault payload and marks normally (LoadUnit §3.4 row 2, MergeBuffer §3.4). A below-`vstart` resume uop completes via MergeBuffer §3.5.
   - **`vstart` three-case (Block §0):** redirect or RAW nuke re-executes with `vstart = 0`. Trap resume uses `vstart = chunk_idx·(VLEN/SEW)` (re-executing the faulting chunk idempotently, LoadUnit §3.1a #4). Mid-drain interrupts drain first, then take the interrupt.

### 3.3 Completion-driven dequeue (the load uop leaves at completion, in program order)

**The scan.** In each cycle, the dequeue scan walks from `state_deq_ptr`. The scan reads the committed state: marks that arrive in this cycle take effect in the next cycle (§4.1). The scan frees the maximal contiguous prefix of passable entries. To free an entry, the scan clears `allocated`. The scan advances `state_deq_ptr` by the freed count. Walk positions are extended age-key positions. An entry's slot is its position `mod (VLQSize / NumEnabledThreads)` (§2). The partition depth is not a power of two at `VLQSize = 120`, so the slot is the modulo, not a low-bits slice.

**Bound and stop condition.** The scan examines at most the valid window in one pass: the positions from `state_deq_ptr` to `state_enq_ptr − 1`. The window holds at most `VLQSize` entries. No `allocated` entry lies outside the window. The scan advances entry by entry in the three-class walk:

- **Class 1 (normal):** `allocated ∧ committed ∧ ¬amo_hold`. The scan frees the entry in order.
- **Class 2 (cancel-marked hole):** `allocated` is clear from the §3.4 step 1 mark, and the entry still sits in the window. The scan passes the entry only after its echo hold clears (below). Until that pass, the entry stops the walk.
- **Class 3 (`amo_hold`-held):** `allocated ∧ committed ∧ amo_hold`. The scan passes the entry only in a pass after a W38 `release_amo_hold` clears the hold. The entry then frees as class 1.

The scan stops at the first entry in none of the three classes. An entry that is `allocated` and not yet `committed` stops the walk. The freed prefix is contiguous in the walk's passable classes. The freed count is at most `VLQSize`. The PSQ drain cursor frees at most `DcacheWritePorts` entries in each cycle (PSQ §3.5). This bound is this structure's analog of that cursor bound. Block §9 states the prefix-walk convention. The predicate and the bound above are this site's form of that convention.

**The free rule's hold.** An entry's free waits for one condition. The entry, and with it the `lq_idx`, is held: not freed, not recyclable. The hold lasts until every D-Cache response issued under that uop's cflows lands and drops. While the hold binds, `state_deq_ptr` does not advance over the entry. `free_count` does not return the entry's slot. Normal completion is unaffected. A completed uop's bitmap is full, so no response is outstanding and the hold is a no-op. The ordinary path of the completion-driven dequeue is unchanged. A cancel-marked entry's asynchronous physical free waits for this same condition. The §3.4 step 1 field-clears are the entry's logical death, effective at once. The physical free lands only after the hold clears, never in the marking pass. The physical free is the dequeue advance past the entry and the free-pool return. A marked entry stays inside the window until its free lands. Its slot is not re-allocatable. The `lq_idx` is lifetime-protected, not window-bounded.

The delivery form needs no counter and no new port. Every LRQ entry knows its `lq_idx` from its birth write. Each LRQ entry is itself held until its echoes drop. The last of the uop's LRQ entries to free is therefore exactly the event this hold waits for. The LRQ delivers that event as the `lq_free_edge(lq_idx)` condition (LRQ §3.5). A uop can have no LRQ entry at all: a uop squashed after dispatch, before cflow generation. For such a uop, the parent squash fan-out delivers the same edge with nothing to wait for: for each cancelled pending-table record at or after the squash load frontier, the parent fires `deliver_lq_free_edge` for that entry (Parent §3.2). The delivery batch capacity is at least `VLQSize`, so one squash delivers every cancelled entry in one pass. The fresh-cancel stop stands: a hole marked in the current pass stops the scan that pass, and the delivered edge is visible from the next pass. No echo was ever issued, so the hold is satisfied at once. No in-LSQ echo counter exists: LRQ §3.5 owns the echo hold and delivers `lq_free_edge(lq_idx)`.

Visibility: an `lq_free_edge` delivered in a pass satisfies this hold for the §4.1 scan only from the next pass. The scan reads the condition as the condition stood at the pass head. An edge delivered in the marking pass never frees its entry in that pass. The hold, its setter, and its condition do not change. Only the pass from which a delivered edge is visible to the scan is pinned here.

The hold is a completion-prefix and echo condition, not a mark. The hold reads the delivered edge and the committed marks. A store-side replay-free is a PSQ free kind, not a load mark. A replay-free therefore neither satisfies nor disturbs the hold. The dequeue pointer and the exported writeback pointer do not change at a replay-free.

The AMO hold is separate. An AMO load half's entry is held past completion: the dequeue scan does not free the entry while `amo_hold` is set. The entry stays held until the store half resolves. The parent fires `release_amo_hold` (W38) when the store half's VSQ entry is freed by drain. The held entry stops the prefix walk like an echo-held entry. The entry's pass condition is class 3's. The hold's squash behavior stands at §1.1 (`release_amo_hold`).

The `ld_wb_ptr` stall behind a completed-but-held entry is accepted. The stall is not permanent. The hold releases at W38 when the paired store drains. A squash frees the entry in any case. The wait therefore ends at the drain or at the squash. Only the duration of the wait is unbounded. No second pointer exists. The RAR registration count is bounded by `RARSize`. The NACK and `C_RAR` replay mechanism is the backstop (RAR §3.1 #4, §3.5).

- **Completion-driven frontier (`ld_wb_ptr`).** `ld_wb_ptr` tracks the oldest unfinished load uop, matching RAR's registration release and LRQ's `C_RAR` unblock frontier.
- **Same-cycle redirect masking.** The pass applies `cancel_after` before the scan (§4.1). An entry that this cycle cancels is invisible to the scan. The scan cannot carry the pointer away over the entry. The entry's physical free never lands in the marking pass.
- **Freed entries return at the next edge.** `free_count` is registered, so a freed entry returns to the free pool at the next edge. The rule is the freed-slot-next-cycle rule. The rule matches the LQSupport free list rule for each drained slot (LQSupport §1.1, §3). That free list drains at most `free_width` slots in each cycle.

### 3.4 Redirect cancel and recovery (`cancel_after` — uop-granular boundary, per-uop marking)

**The squash delivers the mark.** The fan-out writes the mark to every child in one parallel pass. No multi-step parent-driven squash phase exists. The VLQ's own participation is three logical effects. The parent's `recovering` state drives the timing of the effects (Parent §4.2). The FSM, not this structure, times the exit.

| Step | Action |
|---|---|
| 1. cancel-MARK | Clears `allocated` on every entry at position `≥ boundary_pos` up to `state_enq_ptr` (both `include_inst` arms, Commit §3.7). Logical death is immediate from this pass (§3.2 #1, §3.3). Physical free waits asynchronously for the echo hold (§3.3) and never lands in the marking pass. For marked uops with zero LRQ entries, LRQ §3.5 delivers a vacuous `lq_free_edge` in the marking pass so the scan clears them next pass. Single-pass bound: `state_enq_ptr − boundary_pos ≤ VLQSize` with dispatch NACKed. In-flight cflows die at LRQ with `cause = C_KILLED` (LRQ §3.5). |
| 2. forward-only — NO ROLLBACK | The enqueue pointer does not roll back. New dispatch allocates forward-only, behind the marked entries. The cancel count stays as the window's bookkeeping, in uop entries. The count is not a pointer move. Marked entries that are not yet freed stay inside the window. A ring temporarily full of marked entries is capacity backpressure on `free_count` (§1.2), not a gate. No new allocation is in flight while the mark walk runs. Dispatch is NACKed during recovery. This closed window is the asserted precondition of step 1's bound. |
| 3. redirect report | The VLQ exposes the recovered `state_enq_ptr` to the dispatch router. The exposure is a combinational read. This read is this structure's only report edge (§1.3). The VLQ calls out nothing. No recovery-done output exists. The parent's `recovering` then clears on its one-cycle mark pass. The parent FSM times the exit (Parent §4.2). |

**Cancel-range derivation.** Every squash boundary is a ROB slot (`boundary_rob_idx`, with no `uop_idx`). Each ROB entry stores exclusive post-dispatch frontiers `vsq_snap` and `lq_snap` (Block §2, §6.6). Commit §3.7 emits the range start as `boundary_pos`: the anchor's frontier when `¬include_inst`, or the boundary's pre-dispatch frontier when `include_inst`.

Step 1 marks `[max(boundary_pos, state_deq_ptr), state_enq_ptr)` directly over VLQ positions in both arms, with no `rob_idx` CAM, pair expansion, or parent lookup (`boundary_rob_idx` is diagnostic only). If `boundary_pos` lies below `state_deq_ptr`, the walk marks every resident entry from `state_deq_ptr` onward. Because VLQ allocates one entry per load uop in dispatch order (§3.1 #2), position order equals program order.

The VLQ's squash participation is the one-cycle mark. No multi-step squash phase exists for this structure. Any recovery timeline in the parent `recovering` FSM is Parent §4.2's. `state_deq_ptr` never moves during recovery. The dequeue restarts against the recovered state in the next cycle. A marked entry's pass still waits for its echo hold (§3.3).

**Replay-free: no VLQ kill.** A store replay-free does not kill this structure's entry. The re-issue does not invalidate the VLQ entry. A live AMO load half keeps its original `lq_idx`. Its entry stays allocated across the replay-free. The Parent §3.7 handler fires `replay_kill` to the LRQ only (LRQ §3.5). The handler frees the load half's cflow and invalidates the pending record. The VLQ entry is untouched. No completed-corner exception exists. An AMO load half's entry is held past completion (§0). The dequeue scan therefore never frees the entry before a replay-free. The re-issue always keeps the original `lq_idx`.

### 3.5 `pop_by_retire_pos` — the frozen `commit_loads` compatibility sink

The external `commit_loads(tid, youngest_seqnum, retire_pos)` port stays frozen and callable (Block §3.1). The parent routes the port here (W12). In this set, the port has no freeing effect. The completion-driven dequeue (§3.3) does the free work. Three items remain:

1. **Watermark:** the pass sets `state_retire_pos := retire_pos`. The new value must be at or after the old value. An equal value is a legal no-op. Per-call jump bound: one call's `retire_pos` is the youngest retired load position of one cycle's retirements. The testbench makes one `commit_loads` call in each cycle for each thread. A cycle retires at most `commitWidth` instructions (Block §2.1). An instruction contributes at most `uopNum_max` load uops, at one VLQ position each (§3.1 #2). The range one call sets over therefore spans at most `commitWidth` × `uopNum_max` positions. The span is 8 at the current `commitWidth` = 1 instantiation. The span never exceeds `VLQSize`. Retire record: on a successful advance, after item 2's assertion passes, the pass sets `entries[i].retired` for every position in `(old watermark, retire_pos]`. The set is a record-only write. The set is not a free, a clear, or a pop. The pass sets each position's bit exactly once. An equal-watermark re-delivery is a no-op and does not re-set a bit. No mechanism gates on the bit (§2).
2. **Retire-ordering assertion (hard raise):** every position in `(old watermark, retire_pos]` must satisfy `retire_pos < deq_ptr_after_this_pass` unless covered by one of four exemptions:
   - **Fault-path exemption:** a fault-completed entry waiting on its echo hold (§3.3, §4.1 step 2).
   - **AMO-hold exemption:** an entry held by `amo_hold` awaiting Parent §1.2b W38 after store drain.
   - **Cancel-hole exemption:** a cancel-marked hole awaiting its echo hold (§3.4 step 1).
   - **Commit-gated exemption:** an IO/device load or NC LR retired on s1 diversion (Parent §3.3, LRQ §3.3). It stands `allocated ∧ ¬committed` until post-commit `mark_committed` (LoadUnit §3.4 row 6).

   Any non-exempt position still un-dequeued at cycle end raises. `mark_committed` is visible to the scan at N+1 (§4.2), and ROB retirement reads registered completion state. Every normal completed uop is therefore visible before retirement. Never-completing uops cannot retire.
3. `youngest_seqnum` is a diagnostic mirror. The port ignores the value functionally (Block §3.1).

`is_not_before` is Block §0's predicate form. This file cites the form and does not redefine the form. The form is a wrap-aware cyclic half-range test. The form reads `(frontier, reference)`: the frontier reached or passed the reference. This file instantiates the form over VLQ ids, in the `LQIdW` age-key space. The half-range is 256 at the current sizing (§2).

No `older_stores_scanned` commit-hold exists here. The at-risk window is carried by LoadQueueRAW registration instead. An at-risk load stays registered in LoadQueueRAW until the visibility condition holds: `is_not_before(visibility_frontier, sq_snap)`. PSQ §3.8 defines the condition. RAW §3.2 #1 uses the condition as its release key.

**`commit_loads` frees nothing.** The frozen port's role in this set is exactly the items above. The role is the watermark, the assertion, the retire record, and the `youngest_seqnum` diagnostic mirror. No entry is freed, cleared, or popped here. The free work is completion-driven (§3.3). A never-completing uop holds its VLQ entry open (§3.2 #2). A zero-participation uop is not a hold case. The uop has no cflow to arrive. Its vacuous completion stands at §3.2 #2: the uop marks here, and the entry then frees by the ordinary §3.3 dequeue. This section states the ledger's half: the mark and the free are ordinary.

### 3.6 Exports and observability

Exports: `ld_wb_ptr` (`state_deq_ptr`), `free_count`, `valid_count`, `empty`, `full`, `recovering`, and recovered `state_enq_ptr` (§3.4 step 3). Always-on counters: `deq_per_cycle`, `enq_per_cycle`, `cancel_count_total`, and same-cycle cancel-dropped marks.

## 4. Timing

### 4.1 Intra-pass order (one `@update_once`, deterministic, `det = 1`)

1. Apply `pending_cancel_after`: the mark clears `allocated`, the entry's logical death. The mark takes one cycle. No multi-step parent-driven squash sub-steps exist (§3.4).
2. Run the dequeue scan on committed-state entries. This cycle's marks are excluded. This cycle's cancels are included: a fresh cancel-marked hole stops the scan. The hole passes only after its echo hold clears, as read at the pass head (§3.3). An `lq_free_edge` delivered in this pass is first visible to the next pass's scan. A fault-completed entry's dequeue advance waits for the same hold (§3.3). The step gives `deq_ptr_next` and the freed count.
3. Apply `pending_pop_by_retire_pos`. The step's asserts read `deq_ptr_next`.
4. Apply `pending_mark_committed`. A mark on an entry that this cycle cancels is dropped (§3.2).
5. Apply `pending_enq_alloc`. Admission checks read `free_count_reg`, the pre-scan count. Entries freed in this cycle are not allocatable in this cycle (§3.3).
6. At `@update_ff`, commit the entries, the pointers, the watermark, and `free_count_reg`.

This order closes four same-cycle hazards. A cancel lands before the scan (§3.3). The retire assert reads this pass's scan result (§3.5). A mark after a cancel is dropped (§3.2). An allocation does not see a slot that this cycle frees.

### 4.2 Layer mapping and latencies

| Operation | Latency |
|---|---|
| `enq_alloc` → entries visible / indices returned | Combinational return. State commits at next edge. |
| `mark_committed` → `committed` visible to the dequeue scan | next cycle (1 edge) |
| `mark_committed` → entry freed (if prefix contiguous) | +1 cycle for a non-fault completion. The echo hold is a no-op on that path: the uop's bitmap is full and no response is outstanding (§3.3). A fault completion is different. The fault marks at the minimum-fault arrival, with the bitmap not full and sibling echoes still in flight (MergeBuffer §3.4 #4, #5). The echo hold binds on that path. The entry frees only after those echoes land and are matched or dropped (§3.3). |
| `cancel_after` → dispatch re-admitted | The mark lands in one cycle. Any recovery timeline in the parent FSM is Parent §4.2's: the parent clears `recovering` after the marks are written. |
| `pop_by_retire_pos` | same-pass bookkeeping |

| Concern | Layer/site |
|---|---|
| Intake (`pending_*`) | Layer 1 |
| Scan / allocation / cancel-mark / asserts | `@update_once` |
| State commit | `@update_ff` |

### 4.3 Recovery timeline (matches Parent §4.2)

Cycle 1: the cancel-mark (§3.4 step 1). The mark walk is single-pass. The mark is this structure's whole squash contribution. No rollback exists: allocation is forward-only (§3.4 step 2). No later cycle exists in this timeline. The recovery state clears in the mark cycle itself (Parent §4.2). Inserts NACK in that cycle only.

## 5. Simplifications / Out of Scope

- **No `LSQEnqWidth` precomputed pointer vector.** The CL model allocates single positions arithmetically from one monotone pointer. One pass allocates the positions. No pointer vector exists to keep coherent.
- **The dequeue walk bound is `VLQSize`.** A single-pass walk frees the whole contiguous completed prefix. The walk examines at most the valid window: `enq_ptr − deq_ptr` entries, at most `VLQSize`. The walk stops at the first hole (§3.3). The bound is safe because every `ld_wb_ptr` consumer is combinational. A cycle-parity comparison against a width-capped walk must note this bound. Cost: the walk is one pass in each cycle over the valid window. The walk examines each window entry at most once. The examination count is at most `VLQSize`: 120 at parity, 24 at minimal. Each entry's test is the §3.3 three-class test over latched state: `allocated`, `committed`, `amo_hold`, and the hold-clear condition. The test has constant size for each entry. The freed prefix length is an encode over at most `VLQSize` passable bits. The encode depth is logarithmic in `VLQSize`. `state_deq_ptr` advances by the freed count in the same pass. The walk completes in the cycle the scan runs. No second pass and no multi-cycle term exists. No new parameter exists. The §3.5 watermark jump bound is a different quantity. This section does not restate that bound.
- **No cflow state.** Cflows never enter the VLQ (§0). Per-cflow residency and replay live on the LRQ entry (LRQ §2). RAR registrations live in RAR (RAR §2), and early-fired dedupe records live in LoadUnit (LoadUnit §2). The VLQ stays a pure order ledger. Two consequences touch this ledger's exported pointer. First, a RAR registration has a lifetime independent of the LRQ entry. The registration is RAR-owned. `deq_not_block` against `ld_wb_ptr` releases the registration (RAR §3.3). This independence is one reason `ld_wb_ptr` means completion and not retire (§3.3). Second, the VLQ never holds, frees, or observes the registration. The VLQ's only role in the lifecycle of the registration is the export of the frontier that retires the registration.
- **No `debug_mmio` bit.** The `debug_paddr` field covers the differential-testing aids.
- **No dedicated `lqDeq` event port.** The dispatch router reads `free_count` and `enq_ptr` combinationally (§3.6). The router has the same information, with one registered path fewer.
- **Out of scope:** any data path (LoadUnit), violation judgment (RAR and RAW), retry scheduling and per-cflow residency (LRQ). Snoop handling (E1, at RAR) and the MergeBuffer are also out of scope.
