# LSQv2_LSQParentCL — the LSQ parent and router — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

Contents: §0 Decisions in Force · §1 Interfaces · §2 State · §3 Behavior · §4 Timing and Layers · §5 Scope Limits

> **Parent spec:** Block §0 (concepts and invariants, part of this spec by inclusion), Block §3 (external contract), Block §4 (child map)

> **Children:** the twelve child sub-blocks of Block §4 rows 4–15

> **Implementation:** `pymtl3/o3/lsq_v2/lsq_parent_cl.py`

The parent instantiates the twelve child sub-blocks. The parent owns the direct data TLB dedicated lanes and tracker. No parent queue exists and no translation block sits between the lanes and the data TLB (MMU §1, §6). The parent owns every external port of Block §3. No child owns an external port. The parent owns dispatch, execute, commit, and squash fan-in and fan-out. The parent owns status aggregation. The parent owns the mark-pass recovery condition (§4.2). The parent owns the NSQ (§3.6). The parent owns the store admission test. The admission test is a combinational read of the PSQ-owned `free_credits`. The parent holds no credit flip-flop. The parent owns the status publication table (§3.4). The parent owns the violation class-pending arbiter (§3.5). The parent holds no per-entry queue state beyond the NSQ holders (§2). One W46 pending register stands for each thread (§3.7 point 6). The load dispatch marks live in the VLQ entry (§3.7).

Shared vocabulary is Block §0 by inclusion. A `cflow` is the vector-STA/LDU output unit. A cflow holds all active element bytes of one uop in one 64 B line. A cflow is one dcache beat. StoreUnit STA computes store cflows. The LoadUnit and Vector-LDU coalesce stage computes load cflows. VectorLSQ computes no cflows. The terms `flow`, `nsLsElem`, and `psLsElem` have the Block §0 meanings. A VSQ id is `sq_phys_idx`. The VSQ id is the per-uop store age key. The predicates `is_before` and `is_not_before` have the Block §0 meanings.

## 0. Decisions in Force

- This spec is the v2 parent variant. The code is a clean-room package `lsq_v2/`.
- Each uop takes one VSQ entry or one VLQ entry. Each store uop takes `nsLsElem` PSQCredits at the admission edge (Block §0 I1).
- A squash is uop-granular. The squash boundary is a ROB slot naming one uop. Each queue cancels the allocation range from the boundary slot's emitted frontier (§3.2).
- One ROB entry holds one uop. Sibling uops occupy consecutive ROB slots. A `rob_idx` alone names one uop.
- Each interface carries at most one call in each cycle (Block §0 I5). The limit holds on parent-to-child edges too. A call payload can carry multiple entries. A row whose bound names lanes, beats, responses, or overwriters carries one call per named unit on that unit's interface. The rows are W4, W5, W24, W36, W37, and W47. The row bound is the operative rate for those rows.
- A store retires only under four conditions. The store is executed. Its cflows are PSQ-resident. Its RAW check is complete. Its instruction is committed. The parent publishes the last two facts inside `retire_ready` (§3.4).
- The sets `squash` and `canWB` are disjoint.
- The `violation_signal` kinds are `{raw_nuke, rar_flush_after, breaker}`. The signal is sticky. The receiver acknowledges the signal.
- A FENCE anchor and an aq-load anchor are VSQ-only placeholders: one VSQ entry, no PSQ slot, no credit, never in the NSQ. An rl-store and an aq-AMO keep a real PSQ entry (§3.1 #1b).
- Vector uops enter through the E4 ports at uop granularity (Block §3.5(a)). The parent never sees flows or cflows. StoreUnit §3.1a is the store-side cflow computation home. LoadUnit §3.1a is the load-side cflow computation home.
- An external TLBI squashes all uncommitted instructions of the tid (Block §6.7). The parent publishes `tlb_walk_done` (§3.4). The parent aggregates `tlbi_sync_comp` (W16). The aggregate condition stands at Block §6.7.

## 1. Interfaces

Widths are symbolic per Block §2 and Block §3. The external ports are the Block §3.1 table. This section does not restate the external port signatures.

### 1.1 External (Block §3 — owned here, no child touches them)

The parent buffers CalleeIfcCL inputs into `pending_*` (Layer 1). The §3 routing consumes the buffers. The parent fires CallerIfcCL outputs from `@update_once` (Layers 2–4) only. One output is combinational. The `snoop_resp` output is the same-cycle acknowledgment of `snoop_inv`.

### 1.2a The read mesh

Mesh numbers are stable ids. Number 3 is retired and is never reused. Rows 5 and 6 name the two distinct `rob_head` readers. The mesh covers cross-child reads. The parent's own aggregation reads and admission reads are not cross-child reads. The parent's own reads are `vsq_free`, `empty`, and `recovering` from the VSQ, and the `lq_free_edge` event condition.

| # | Datum | Producer | Readers and rule |
|---|---|---|---|
| 1 | The VLQ entry marks `entry_marks(tid, lq_idx)` (VLQ §1.2) | The VLQ | LoadUnit reads the ordering gate and `amo_pending`. StoreUnit reads the AMO pair's `amo_std_done` mark. The vector path reads the per-uop gate. The parent presents the marks on `enq_alloc` at the insert edge (W18a). Reads are combinational (W18b). The five vector ordering marks `sq_snap`, `ss_dep{valid, sq_idx, strict}`, `aq_class`, `aq_ref`, and `strictly_ordered` ride the entry. The AMO `sq_phys_idx` pairing rides the entry. The `VecLSQUop` payload is shape-only, so the marks need this carrier. |
| 2 | `state_redirect_rob_idx[tid]` (§2) | The parent | LoadUnit and StoreUnit read the register as a kill filter. The parent latches the register at the `ic_squash` edge in `@update_ff`. The filter matches the pass's own `rob_idx` against the boundary ROB slot. The comparison is ≥ or > per `ic_include_squash_inst`. A pass dies if and only if its instruction is in the squashed range. This register is the mark's content for these readers. |
| 4 | The six VSQ-id frontiers | The parent publication table (§3.4) | The frontiers are `st_addr_ready`, `drain`, `visibility`, `retire_ready`, `data_ready`, and `resp_frontier`. The parent computes the frontiers from VSQ and PSQ committed state. RAW keys registration and release on `visibility`. RAW's `st_addr_ready` read is diagnostic only. The count six is load-bearing. |
| 5 | `rob_head` | The parent publication table (§3.4) | LoadUnit reads `rob_head` at the C_SO site. |
| 6 | `rob_head` | The parent publication table (§3.4) | The VSQ reads `rob_head` at the retire-walk site. |
| 7 | `sq_empty[tid]` | The parent publication table (§3.4) | The LRQ reads `sq_empty[tid]` at the `C_FF`, `C_MA`, and `C_ST` wakes. The parent derives the value from exact counters (§3.4). No walk derives the value. |
| 8 | `translate_result` | The DTLB, through the parent fan-out | The LRQ reads the result at the `C_TM` wake. LoadUnit and StoreUnit read the result as an input. PSQ §3.9 handles the result. The deferred RAW fire reads the result. A consumer matches the result by `tlb_hint` against the entry's or pass's `tlb_hint_id`. No consumer matches by `tag`. The parent fans the result out with every field unmodified. On the load side `tlb_hint` is `lrq_idx`. On the store side `tlb_hint` is a `tlb_txn` slot id. The parent also publishes the result as carrier (i) of the publication table (§3.4). |
| 9 | `tlb_walk_done[tid]` | The parent | The level means only that the outstanding walk set is empty. The level carries no epoch. No re-arm wake reads the level. The store side does not consume the level. |
| 10 | `ld_wb_ptr` | VLQ | The parent routes the pointer. The parent never owns the pointer. RAR §3.1 reads the pointer. The LRQ reads the pointer at the `C_RAR` wake. |
| 11 | `st_addr_ready` | The parent publication table (§3.4) | RAW §1.4 reads the frontier. The value is a VSQ id. The read is diagnostic. |
| 12 | PSQ `free_credits` | PSQ | The dispatch router reads the counter at the admission test (§3.1 #2) only. The PSQ owns the counter. No StoreSet path reads a PSQ free counter. |
| 13 | SSIT and LFST tables | StoreSetCL | StoreSet `check_inst` reads the tables combinationally at W1c. StoreSet `alloc_store` reads the tables buffered at W1d. |
| 14 | `age_matrix(a, b)` | VSQ (VSQ §1.3, VSQ §3.4) | The PSQ consumes the matrix for the youngest match. The PSQ never owns the matrix. |
| 15 | `psq_cmt_ptr[tid]` | The PSQ bundle (PSQ §2, §3.8) | Commit reads the fold at the ROB commit gate (§3.4). The NSQ-holder release reads the fold (§3.6). |
| 16 | `psq_resv_ptr[tid]` | The parent publication table (§3.4) | The IQ scheduling gate reads the pointer. The PSQ reads the pointer for its §3.1 search window. |
| 17 | `sc_verdict_pending[tid]` | The parent publication table (§3.4) | The StoreUnit §3.4 #2 poll reads the per-thread pending id. The VSQ produces the per-entry bit (VSQ §2). |
| 18 | `nc_sc_held_dests[tid]` | The parent held-dest edge register (§2, §3.4) | Commit §3.4 step 3 reads the singleton register at the free trigger’s compare. No fold over the VSQ stands. |
| 19 | direct data TLB lanes | Each requester edge | Each requester edge has a dedicated lane (§3.4). No parent queue exists. A load lane holds in s0 until its lane accepts. An L1 hit or fault bypasses the tracker. A miss notice allocates a tracker entry. A PSQ re-issue retries while the tracker table is full. No accepted request drops. |
| 19a | direct data TLB tracker | The parent | One entry for each L1-miss walk. The entry carries `valid`, the hint key `(is_sq, tlb_hint)`, the owner `tid`, and the allocation age. No incarnation identity stands in the entry. No tag, vaddr, or cmd field exists. The tracker does no duplicate detection. Duplicate suppression is the MMU's duty. The MMU emits exactly one miss notice for each accepted request incarnation. The MMU emits exactly one walk answer for each accepted request incarnation. A re-presentation of a tracked incarnation is MMU-internal. A re-presentation of a tracked incarnation emits no second notice. A walk answer frees the oldest entry whose hint key it matches. The requester slot that owns the hint is held until its echo is matched and dropped, so no two live incarnations share one hint key. `tlb_walk_done[tid]` holds when no tracked walk for the thread is outstanding. An L1 hit or fault allocates no entry and is never counted. A miss notice allocates the entry, load and store together. Every accepted miss notice allocates a fresh entry from the free list. No allocation path compares the notice against live entries. The per-thread outstanding count and the allocation age are the tracker's only derived state: the count drives `tlb_walk_done[tid]`, and the age orders slow-channel answers. The depth is `DtlbTrackerEntries`, default 16 at every tier (Block §2.2). The lane count bounds presentation rate only. A walk holds its entry across many presentation cycles. A full tracker does not accept a miss notice: a load lane holds in s1 with its walk answer held, and a store re-issue retries. No accepted request drops. Walk answers land on `SlowWalkChannels` slow channels (Block §2.3), at most one answer for each channel in each cycle. The tracker entries bound the channels. When more answers are ready than channels stand, the oldest tracked walks answer first. Age is miss-notice allocation order. A younger ready answer holds in the MMU. No answer drops. A hit answer may overtake an older miss answer. Each answer matches its own hint. Three accept events are distinct. A lane accepts a `translate_req` at issue. The MMU accepts that request incarnation for translation. The tracker accepts a miss notice when it allocates an entry. A full tracker accepts no miss notice, and the request holds at its lane or retries. An L1 hit or fault answer allocates no entry. One incarnation is one accepted request issue. A re-presentation of that issue before its walk answer is the same incarnation. The hint hold is the requester slot. On the load side, the hint hold is the LRQ entry, held under its echo bits (LRQ §3.5). On the store side, the hint hold is the `tlb_txn` slot. The `tlb_txn` slot is freed only at its `translate_result` landing, never on kill (PSQ §2). Age is miss-notice allocation order. The age orders the oldest-match free and the slow-channel answer arbitration. |
| 19b | `mb_free_count` | MergeBuffer | Load admission reads the count (§3.1 #2). |
| 20 | `rar_full`, `rar_bank_full[bank]` | RAR | LoadUnit s2 reads the per-request bank judgment. The LRQ reads the own-bank flag at the `C_RAR` wake. Each flag is `available[bank] == 0` (RAR §3.5). `rar_full` is every bank full in that form. The wake term is a hint. The woken lane re-arbitrates. |
| 21 | `raw_full`, `raw_bank_full[bank]` | RAW | LoadUnit s2 reads the per-request bank judgment. The LRQ reads the own-bank flag at the `C_RAW` wake. Each flag is `available[bank] == 0` (RAW §3.1 #4). `raw_full` is every bank full in that form. The wake term is a hint. The woken lane re-arbitrates. |
| 22 | `vsq_free`, `empty`, `recovering` | VSQ (VSQ §1.2, §1.3) | The parent reads the values at the dispatch `rdy()` (§3.1 #2) and at status aggregation (W17). These reads are parent reads, not cross-child reads. |
| 23 | `lq_free_edge(lq_idx)` condition | LRQ §3.5 delivers the condition | VLQ §3.3 consumes the condition at its hold. The condition is not a port and not a read. The consumer consumes the condition at pass head. An edge delivered in a pass satisfies the hold for the VLQ scan from the next pass. A vacuous delivery satisfies the hold too. |
| 24 | The continuation capture state `cont_fs_idx`, `cont_release_rob_idx`, `cont_release_valid` (MergeBuffer §2, §3.6) | The MergeBuffer | The parent reads the state at a sibling-0 retire presentation whose stamp names `cont_fs_idx`. The read transfers the awaiting state or the release index into the pending register (§3.7 point 6). |
| 25 | `state_fence_hold[tid]` (VSQ §2, §3.6 rule 8) | The VSQ | LoadUnit reads the hold with `resp_frontier[tid]` at its fence gate (LoadUnit §3.3 #1). The read is combinational. No fold over the VSQ stands. |

Routing of a `translate_result` is by `tlb_hint`. Routing of a D-Cache response is by `cflow_hint` or the transaction tag. An identification tag's `idx` names the uop's entry for identification only. No field of the tag names a generation. A tag is never a routing key.

### 1.2b The wiring table

The table holds 64 rows. Each row is one call. Each row carries at most one call per port per cycle. A row marked multi-entry carries multiple entries in one call. Every merged vector call carries the owner `tid` as the first field of each element tuple. The outer `tid` stays as the call's primary thread. Each consumer asserts `element.tid == entry.tid`. Row number W30 is retired. It is never reused. Two parent-internal calls carry no W-row by design. The calls are `replay_kill` (§3.7 point 8) and `set_barrier_processed` (§3.4). Two ruled direct child-to-child edges also carry no W-row. One edge is the RAW settle pulses to the PSQ (RAW §1.3). The other edge is StoreUnit `replay_search` to the PSQ (PSQ §1.1). Block §9 states the exception list.

| W# | Caller → Callee | Call and payload | Rule |
|---|---|---|---|
| W1a | Dispatch → VSQ | `enq_alloc` with the insert payload, including `amo_op`, `amo_pair_lq_idx`, `dest_phys_reg`, `sew`, `ordered`, and the `chunk_idx` latch rules | A placeholder takes one VSQ entry and no credit. The PSQ listens on this edge. It clears its per-key records for each allocated id. |
| W1b | Dispatch → VLQ | `enq_alloc` | Dispatch is the only caller. No second caller exists. |
| W1c | Dispatch → StoreSetCL | `check_inst(tid, pc)` | The call is combinational. |
| W1d | Dispatch → StoreSetCL | `alloc_store`, bundled per tid per cycle | The bundle carries at most `StoreInsertPorts` stores. The argument `is_vector_uop` is a real router-set argument. |
| W1e | Dispatch → IQ and children | `accept_vec_uop`, plus the dispatch echo role | The call accepts a vector uop at dispatch. |
| W1f | Parent → PSQ | `reserve_credits(tid, [(vsq_id, nsLsElem)] ≤ StoreInsertPorts)` | Admission draws and NSQ-promotion draws share the one running `avail`. The counter is the PSQ's `free_credits` flip-flop. A store that takes no credits parks in the NSQ. |
| W1g | Dispatch router → IQ | `iq_dispatch_echo(cluster_id, iq_local_id, entry_id, mb_index, dest_vec_reg, fs_idx)` | The call echoes the dispatch allocation to the IQ. The record index rides this echo. The dispatch router stamps the ROB entry with the same value. |
| W2 | Issue router and NSQ re-promotion → LoadUnit, VectorLSQ, StoreUnit | `execute_load`, `execute_vec_load`, `execute_store_addr`, `execute_vec_store`, `execute_store_data`, with the frozen payloads including the shape-field tuple | The router issues loads, stores, and vector uops. NSQ re-promotion issues through the same calls. Each execute lane has valid and ready with a one-entry skid (Block §2.3 lane contract). A held valid retries in the next cycle. Squash kills a held valid. |
| W2a | Parent → MergeBuffer | `vec_exec_context`, fired with `execute_vec_load` | The mask carries this uop's own chunk slice. The slice bits are in chunk order. No destination value rides the call. |
| W3 | LoadUnit s2/s3 → RAR, RAW, PSQ | `alloc_and_query`, `register`, `forward_query`; s3 return `revoke`, `disposition_done` | The calls are combinational within the pass. The responses are registered. Consumers consume the responses at s3 in the common case. A forwarding overflow stalls the load lane (PSQ §3.3). The overflow return is combinational. A RAR bank-port denial holds the lane's whole s2 bundle for that cycle (RAR §0, LoadUnit §3.3 #2). The grant return is combinational. |
| W4 | STA s1 → RAW, PSQ, StoreSetCL | RAW `store_addr_writeback` (per-cflow slots), PSQ `write_addr` (one slot per call), StoreSetCL `mark_store_addr_ready(marks)` | The `write_addr` bound is at most `storeAddrPorts + VStoreAddrPorts` calls per cycle. The credit release re-homes to the first call of a uop's allocation. The release decrements the PSQ outstanding counter (PSQ §3.0). `mark_store_addr_ready` fires per uop at the last successful landing. The RAW fire here is site 1 only. RAW returns a per-slot accept mask (RAW §1.1). A slot with a clear accept bit holds at its STA lane and presents again in the next cycle. The accept edge pushes the PSQ settle pair into that cycle's STA accepted group (PSQ §2, RAW §3.3 #6). A clear accept bit also stands on a full STA settle-group FIFO. |
| W4a | PSQ entry → DTLB | `translate_req` re-issue, payload (`tag`, `vaddr`, `tid`, `cmd` ∈ {st, atom_w}, `tlb_hint`, `force_virt`) | A Nacked PSQ entry fires the re-issue. No stamp rides the call. The call takes a fresh `tlb_txn` slot. The flag `is_frag1` is 0. The call routes onto the dedicated re-translation lane. The lane is the +1 of the `DTLBPorts` census. A full table is a retry. The requester schedules the retry. A full table never drops a translate. |
| W4b | PSQ → RAW, StoreSetCL | `store_addr_writeback`, site 3 only, plus StoreSetCL `mark_store_addr_ready(marks)` when the fire completes the translated set | Site 3 is the deferred re-query (PSQ §3.9). The bound is one call per cycle. Sites 1 and 3 share the call. Site 3 produces at most one slot per cycle. Site 3 fires once for each fresh-result landing that clears `no_valid_translation`. A store with `has_exception` never fires. Its check is vacuously complete. A replayed store re-fires as a site-1-class fire on W4. The deferred-fire mark leg rides this row. W4 carries the STA-landing leg. One mark fires per uop in total (PSQ §3.9). A slot with a clear RAW accept bit stays pending and presents again in the next cycle. The mark and the settle pair ride the acceptance edge. The pair joins that cycle's deferred accepted group (RAW §3.3 #6). A clear accept bit also stands on a full deferred settle-group FIFO. |
| W5 | LoadUnit → VLQ | `mark_committed` | The bound is at most `LoadPorts + VLoadPorts` calls per cycle. The callee arity is authoritative. |
| W6a | LoadUnit and VectorLSQ → LRQ | `generation_alloc`, one combined call per cycle over the union of all sources' generation sets | The call stands in admission order: age order in each thread, round-robin across threads (LoadUnit §3.1a #3). Partial accept is the longest prefix that fits. A refused cflow is re-presented in the next cycle, in that cycle's fresh admission order. The return is combinational and positional: one verdict for each presented element, in presentation order, an `lrq_idx` or a refusal in place. No verdict is keyed by `lq_idx`. Birth writes identity only and no address. The row also carries the `write_resolved_addr` s1 edge statement. |
| W6b | LoadUnit s3 → LRQ | `enqueue` | The call is the s3 fate edge. The call never allocates. |
| W7 | RAW → Parent and StoreSetCL | `violation(tid, store_vsq_id, load_pc)` | The call is a training call. RAW supplies `load_rob_idx`. On a nuke the parent fires `violation_signal[tid]` with kind raw_nuke on the firing thread's own port. The parent resolves the load PC from the ROB entry that `load_rob_idx` names. It presents `(tid, store_vsq_id, load_pc)` to StoreSetCL. No LSQ entry or wire carries the load PC. StoreSet trains per presented payload. The parent issues at most one training call in each cycle. Two calls owed in one cycle alternate between the threads. No owed call drops. |
| W8 | Parent → Commit | `violation_signal[tid]` | The signal is the firing thread's own port. The signal is sticky with acknowledgment. The signal carries kind rar_flush_after. Commit §3.7 reads the boundary `rob_idx` for that kind. |
| W9 | Parent-internal | The class-pending arbiter (§3.5) | One arbiter serves each thread. The arbiter is not a port. Its outputs ride W7 and W8. |
| W10 | PSQ → D-Cache | `dcache_store_pa_req` (external) | Calls follow VSQ program order. Each call carries one cflow beat. At most K = `DcacheWritePorts` beats per cycle drain in total and within one VSQ entry. `DcacheWritePorts` equals `storeDataPorts + VStoreDataPorts`, 3 at parity. The L1D Sbuffer absorbs the vec (external, L1DCache-owned). |
| W11 | PL2 → Parent routing | Response routing by `idx` and `is_frag1` | Attribution is the `cflow_hint` match against `pass.lrq_entry_id`. Attribution is never the routing `idx`. The flag `is_frag1` is the frozen load-only splice selector. No UnalignQueue mechanism exists. A cross-line scalar store is two ordinary cflows under one VSQ entry. The cflows drain in VSQ link-list order. |
| W12 | Commit router → VLQ, VSQ, PSQ | `commit_loads` → VLQ `pop_by_retire_pos`, and `commit_stores` → VSQ retire walk → PSQ `set_can_wb(tid, vec[vsq_id])` | The `pop_by_retire_pos` call is advisory. The retire walk is one vec call per cycle. The call carries every retiring head instruction, at most commit width. `set_can_wb` is one vector call per cycle. The canonical spelling is `set_can_wb`. |
| W13 | Parent → every child | The squash fan-out (§3.2) | The fan-out delivers one mark to every child in one pass. |
| W14 | Parent → IQ | `mdp_wakeup`, one bundled call per cycle, `(tid, vsq_ids)` per group | The bundle carries at most `MaxThreads` groups. The total `vsq_ids` count is at most `DependentBroadcastWidth`. |
| W15 | MergeBuffer → WriteBack | Per-uop `create_vec_load(...)`, the vector scoreboard set, and `fu_real_complete` | The call completes a vector load uop. |
| W16 | TLBI controller → parent | `tlbi_inv(tid)` | The call notifies the parent sync-aggregation arm. The parent asserts `tlbi_sync_comp(tid)` under the Block §6.7 condition. Commit reports the squash done. The LSQ holds no uncommitted entries for the tid. No in-flight walk echo for a squashed entry of the tid stands, and no lane-held L1 answer for the tid stands. The squash trigger itself goes to Commit. The trigger does not ride this row. |
| W17 | Parent-internal | The status aggregator and publication table (§3.4) | The aggregator is not a port. The aggregator runs in every cycle. |
| W18 | LoadUnit → StoreUnit | `amo_old_value(tid, sq_phys_idx, data, size)` | The pairing rides the VLQ entry's `amo_sq_phys_idx` (VLQ §2). The read key is `lq_idx` (W18b). |
| W18a | Dispatch → VLQ | The dispatch marks on `enq_alloc` (W1b): `sq_snap`, `ss_dep`, `aq_class`, `aq_ref`, `strictly_ordered`, `amo_sq_phys_idx`, `force_virt`, `load_execute` | The parent computes the marks at the insert edge (§3.7 point 2). The VLQ latches the marks in the entry. The insert calls return `lq_idx` or `sq_idx`. No second latch exists. A re-promoted AMO load half keeps its entry and its marks. The re-promotion sets `pair_live` (W18c). |
| W18b | VLQ → LoadUnit, StoreUnit | The `entry_marks(tid, lq_idx)` read (VLQ §1.2) | Reads are combinational and keyed by `lq_idx`. LoadUnit reads `amo_pending`. LoadUnit §3.3 #1 reads the ordering gate. The vector uop's marks ride the same entry. StoreUnit reads the AMO-pair reach. LoadUnit s0 reads `force_virt` and `load_execute` from the entry. |
| W18c | Parent → VLQ | `set_amo_std_done(tid, sets ≤ storeDataPorts + VStoreDataPorts)` and `set_pair_live(tid, sets ≤ 2)` | The STD accept routes through the VSQ entry's `amo_pair_lq_idx` (§3.7 point 4). The replay-free clear and the re-promotion set ride `set_pair_live` (§3.7 point 8). Each write is guarded by `allocated ∧ ¬marked` (VLQ §1.1). |
| W19 | StoreUnit → Parent | `set_executed(tid, uop_id, fault)`, one fire per store uop | A scalar store fires at the StoreUnit completion edge. A vector store fires at the VStd delivery completion. A zero-participation store fires at the coalesce stage with `fault = none` and no preceding `write_addr`. This edge is also the fan-out of the PSQ zero-participation credit release. The release is the whole reservation, with `psLsElem = 0`. The sibling edge is `write_data` (W24). |
| W19b | StoreUnit → VectorLSQ | `set_store_delivery_done(tid, uop_id)` | The call is free-internal. The call fires once per store uop at the VStd delivery completion. StoreUnit is the sole producer. The VectorLSQ record free is the sole consumer. |
| W20 | PSQ → Parent → VSQ | `uop_drained(tid, vec[vsq_id] ≤ DcacheWritePorts)`, one vector call per cycle | Drain pops at most `DcacheWritePorts` beats per cycle, three per cycle at parity. Each id's last beat popped in that cycle. The beat bound therefore bounds the id count. The call fires once per entry on the pop of the last entry of its link list. The fire sets the entry's `resp_sealed` bit (VSQ §2). No later beat can start for that owner. The fire is trigger (a) of two for VSQ FREE/DEALLOC. Trigger (b) is the retire edge for a no-cflow entry. Trigger (b) needs no parent W-row. This row stays out of trigger (b). |
| W21 | Parent-internal | The identity seam | The pair `(rob_idx, uop_idx)` resolves to `lq_idx` once. The `mb_index` echo rides the same resolution. Both ride the `execute_vec_load` payload (W2). The IQ dispatch echo is the dispatch-edge latch (W1g). The ordering and pairing reads are W18b. This row resolves identity only and adds no second read surface. Operand values never ride the entry marks. |
| W22 | MergeBuffer → VLQ | `dst_initialised_set(tid, sets ≤ LoadPorts)` | MergeBuffer produces one vec call per cycle. The VLQ applies every element in parallel. Each vector load uop contributes one element at first arrival. The width equals the first-arrival rate. The functional consumer is the MergeBuffer's own per-slot state. |
| W23 | LoadUnit → IQ, through the parent | `fu_real_complete(mask[IQSize])` | The bound is one call per cycle. The parent assembles the mask as the OR of every producer's completions of the cycle. The call is an end-of-pass edge. The edge fires after both squash fan-out deliveries (LRQ order 5, MergeBuffer order 6). A kill's whole owed set fires in the squash cycle's mask. Nothing queues. A uop named by both the kill notification and the MergeBuffer drop naming sets one bit. The bit fires exactly once. |
| W24 | StoreUnit → PSQ | `write_data`: cflow `(tid, form, entry_id, byte_lanes, data ≤ VLEN bits)`, resolve `(tid, form, entry_id, sc_outcome)`, early `(tid, form, vsq_id, vs_value[VLEN])` → `nack` | The bound is at most `storeDataPorts + VStoreDataPorts` calls per cycle. |
| W25 | LRQ → LoadUnit, through the parent | `kill_cflow(tid, kills: [(tid, lrq_idx, lq_idx, uop_idx, isvec, cluster_id, iq_local_id)] ≤ LRQSize)` | The bound is one call per cycle. The LRQ notifies. The LRQ fires no compensation itself. |
| W26 | LoadUnit s3 → RAR and RAW | `revoke(tid, entry_ids: [(tid, entry_id)] ≤ LoadPorts)` | The bound is one call per callee. |
| W27 | StoreUnit STA s0 → PSQ | `alloc_tlb_txn(tid, vsq_id, is_frag1)` | The return is the allocated `tlb_txn` slot id, or no id on a full table. The return is combinational. The `tid` argument stays. The argument is redundant. The table is one global table. |
| W28 | LoadUnit → StoreUnit | `set_reservation(tid, paddr, size, rob_idx)` | The call is guarded. The call replaces the live reservation only if the reservation is invalid or the incoming LR is older-or-equal. A younger LR's set is ignored. |
| W29 | LRQ → LoadUnit | `lrq_reissue`, with `lrq_idx`, the entry's cflow payload | The cflow re-enters at s0. |
| W31 | Parent → MergeBuffer | `alloc_slot(...)` | The Parent is the sole producer. The call serves vector load uops only. A scalar load takes no MergeBuffer slot and fires no `alloc_slot`. The Parent fires the call at dispatch insert. The call carries `prev_vec_reg`, the previous physical register for the destination slice, from the dispatch payload. Admission and allocation stay atomic. The return is the slot handle. The return is combinational. At sibling 0 the call allocates the instruction's fault record. The return then carries `fs_idx`. VectorLSQ keeps the sibling `fs_idx` latch echo only. VectorLSQ produces no `alloc_slot` call. |
| W32 | LoadUnit Vector-LDU s3 → MergeBuffer | The cflow return beat and the cflow return fault | The bound is one beat per completing cflow. The bound is one fault per faulting vector cflow. |
| W33 | PSQ and NSQ → IQ, through the parent | `replay_notify(tid, vsq_id, instruction_ref)` | The call is not a port. The call fires once per replay. A replay is a PSQ-full search victim selection or an issuing store self-replay. The re-issue rides promotion form through W2 and W4. |
| W34 | PSQ → Parent and StoreSetCL | `replay_free(tid, vsq_id)` | The call fires at the PSQ §4 step 4 replay-free edge. StoreSet's handler clears addr_ready. StoreSet's handler resurrects the LFST row. The parent's §3.7 handler is the second listener. The handler clears `pair_live` through W18c. The VLQ entry is not killed. The bound is one call per replay-freed uop. The victim and self-replay calls fire in the search pass. A window-cancel call fires at walk arrival (PSQ §3.1), at most `PsqWalkChunk` calls in one cycle. Each handler runs once for each named uop in that cycle. |
| W35 | LoadUnit s1 → LRQ | `write_resolved_addr(tid, resolved_addr_writes: [(tid, lrq_idx, resolved_addr, memory_type)] ≤ LoadPorts)` | The call applies at the head of the LRQ intra-pass order (LRQ §4 step (0)). The call applies before the step-(1) free evaluation. Sole LRQ address writer. The NC/IO diversion is selectable only from the next pass. |
| W36 | Retired (no port) | — | Retired. PSQ tracks beat accepts directly in `beats_accepted` (`W = DcacheWritePorts = 3`, PSQ §2, §3.5). |
| W37 | Retired (no port) | — | Retired. PSQ tracks response consumptions directly in `beats_responded` (`W = DcacheWritePorts = 3`) and exports derived `beats_accepted == beats_responded` to `resp_frontier` and VSQ FREE/DEALLOC (PSQ §3.5, VSQ §3.2 #1a). |
| W38 | Parent → LoadUnit path | `release_amo_hold(tid, releases ≤ DcacheWritePorts)` | One vec call per cycle carries every AMO store half whose VSQ entry frees by drain in that pass. The VLQ clears each named load half's `amo_hold` bit in parallel. The width equals the drain rate `DcacheWritePorts`, not the VSQ free-notify width. An AMO store half frees only by drain. A backlog free (cancel-marked or link-less) releases no hold. |
| W39 | LoadUnit → LRQ | `dcache_echo_issued`, the SET edge | The bound is at most `LoadPorts` per cycle. The edge is combinational within the pass. |
| W40 | D-Cache path → LRQ | `dcache_echo_landed`, the CLEAR edge | The bound is at most `LoadPorts` per cycle. |
| W41 | LoadUnit and PSQ → Parent | `excl_in_flight` set and clear, payload `(tid)` | The call is not a port. LoadUnit sets the flag at an NC LR's post-commit read issue. LoadUnit clears the flag at the exok=0 completion. LoadUnit marks the read response landed at s3 completion. LoadUnit clears the flag at the orphan condition. The PSQ clears the flag at an NC SC beat's Comp consumption. The parent's own squash clear (§3.2 order 7d) has no row. |
| W42 | PSQ → StoreUnit | `nc_sc_verdict(tid, vsq_id, exok)` | The call fires at the PSQ response-consumption step. The call fires for a beat with the beat-table nc_sc bit set. StoreUnit §3.4 #2's NC arm consumes the verdict. |
| W43 | LoadUnit → LRQ | `tlb_echo_issued`, the SET edge | The bound is at most `LoadPorts` per cycle. It fires on a miss notice only. No L1 hit or fault fires it. |
| W44 | DTLB path → LRQ | `tlb_echo_landed`, the CLEAR edge, vector form at most `min(LoadPorts, SlowWalkChannels)` | The call is one call per cycle. The call carries every entry with a walk answer landed in that cycle. No L1 hit or fault fires it. |
| W45 | StoreUnit → VSQ | `clear_sc_verdict_pending(tid, vsq_id)` | The bound is at most one call per cycle. The call clears at the cacheable resolution. For NC the call clears at the `nc_sc_verdict` delivery. The parent sees the same edge: a clear that names the held-dest register's `vsq_id` clears the register (§3.4). |
| W46 | Parent → MergeBuffer | `fault_state_free(tid, frees: [(tid, fs_idx)] ≤ max(commitWidth, SquashWidth))` | One vec call in each cycle frees each named fault record. `SquashWidth` is the ROB squash-walk presentation width (external). The parent fires each free exactly once for each vector load instruction, under §3.7 point 6. Commit never calls this row. Only vector loads own a record. A presentation source backpressures when its frees exceed the vec width. No free drops. A free and an allocation of the same `fs_idx` in one cycle order free before allocation, or the allocation excludes the freeing slot. |
| W47 | Commit → VSQ | `mark_dest_release_pending(tid, marks ≤ commitWidth)` | One vec call per cycle carries every held-dest register match of the cycle's committing overwriters. Commit §3.4 step 3 fires the call on a held-dest register match. The width equals the commit width. Commit never throttles on this port. |
| W48 | StoreUnit/LoadUnit → Commit | `dest_release_push(tid, dest_phys_reg)` | The call is not a port. Two producers fire it. StoreUnit §3.4 #2's NC arm fires at verdict delivery. LoadUnit fires the load-side release at commit-gated writeback completion (§2, LRQ `release_owed`). The fire condition is the entry's W47 mark. Commit accepts the push into its pending-release holding. Commit pushes the register into its deferred-free FIFO tail. |
| W49 | LoadUnit s1 → PSQ | `forward_prefilter(tid, reqs ≤ LoadPorts)` | Stage one of the staged forwarding search (PSQ §3.3). The call latches one candidate mask for each slot. A pass held before the query grant refires the call in each held cycle. A park pass fires no second call (LoadUnit §3.5). |
| W50a | LoadUnit generation → VLQ | `cflow_live_birth(tid, births: [(tid, lq_idx, count, gen_done)] ≤ LoadPorts)` | Birth plane of the split W50. One vec call in each cycle carries the accepted generation births of the cycle, aggregated for each `lq_idx`. The width is the reachable generation rate. No birth drops. A `gen_done` element states that generation for the entry is complete (VLQ §1.1, §3.3). |
| W50b | LRQ pending-free drain → VLQ | `cflow_live_return(tid, returns: [(tid, lq_idx, count)] ≤ free_width)` | Return plane of the split W50. One vec call in each cycle carries the returns of the LRQ slots that the pending-free drain pops in that cycle, aggregated for each `lq_idx`. The drain rate bounds the width. No return drops. A counter that reaches zero under the VLQ §3.3 edge rule delivers `lq_free_edge` (LRQ §3.5). |
| W51 | MergeBuffer → Parent | `cont_capture(tid, fs_idx)` | One call at a split-replay capture (MergeBuffer §3.6). A pending register that names `fs_idx` enters the awaiting-regeneration state (§3.7 point 6). No other pending register changes. A notice that matches no pending register is not lost. The continuation record holds the capture state until the sibling-0 retire presentation captures it (MergeBuffer §3.6). |
| W52 | MergeBuffer → Parent | `cont_release(tid, fs_idx, release_rob_idx)` | One call when a regenerated suffix is fully accepted (MergeBuffer §3.6). `release_rob_idx` names the regenerated last sibling. A pending register that names `fs_idx` in the awaiting state re-targets to `release_rob_idx` and leaves the awaiting state. A notice that matches no awaiting register leaves the release state in the continuation record. The sibling-0 retire presentation captures `cont_release_rob_idx` from there (MergeBuffer §3.6). |
| W53 | LoadUnit → LRQ | `pass_kill_settled(tid, settled: [(tid, lrq_idx)] ≤ LoadPorts)` | One vec call per cycle carries every kill settlement presented in that cycle. LoadUnit creates one settlement duty at each held killed lane pass's drop edge (LRQ §3.5). The element presents in that cycle when width remains. Otherwise the element queues in LoadUnit in drop-edge order. Queueing delays presentation only. The pass issues no echo after its drop edge. The element states that the pass is discarded and issues no further echo. Settlements owed above the width queue in LoadUnit. No settlement drops. The LRQ clears the named entry's pass bit only when the entry is allocated, holds `cause = C_KILLED`, and matches the element `tid`. |

### 1.3 External outputs

The parent fires every Block §3.1 CallerIfcCL row. A child can fire a row only through a parent-provided bridge. The outputs are `lsq_execute_resp`, `violation_signal`, `translate_req`, `dcache_load_pa_req`, and `dcache_store_pa_req`. The paired outputs are `ext_paired_prologue` and `ext_paired_continuation` (Block §3.1 `dcache_paired_prologue` / `dcache_paired_continuation`, L1DCache spec §1.1/§1.4). The paired status returns on the `paired_status` input. No separate PA-probe or probe-cancellation output exists. The outputs include `fu_real_complete`, `fu_early_complete`, `fu_nack`, and `sb_setReg` (with the vector variant, W15). The outputs include `tlbi_sync_comp`, `bc_contribution`, and `snoop_resp`. The parent receives `translate_result` as an input. The parent fans the result out (§1.2a).

The `translate_req` port is one bundled port of width `DTLBPorts`. Each requester edge has a dedicated lane. No lane is aliased. No arbitration exists on the port. The command set is `cmd ∈ {ld, st, atom_w, cbo_m, ld_x}`. No era stamp rides the port in either direction. Freshness is structural at the consumers (Block §3.3). The width is `DTLBPorts = LoadPorts + storeAddrPorts + VStoreAddrPorts + 1`. The width is 7 at current values.

## 2. State

| State | Meaning and rule |
|---|---|
| `state_recovery[tid]` ∈ {None, recovering} | Marks written in a pass set the condition. The mark pass is one cycle. The condition clears as §4.2 states. |
| `state_stores_to_wb[tid]` | The count of canWB-marked, not-yet-drained uops with owner field equal to this tid, over the one shared PSQ. The count increments when `set_can_wb` marks a uop of this tid. It decrements when that uop's last cflow pops at drain accept. A link-less or zero-participation uop never enters the count. The count drives `has_stores_to_wb`. |
| `state_free_lq[tid]`, `state_free_sq[tid]` | Latched per-cycle snapshots of child free counts for the backward bus. The value `state_free_sq` publishes `min(VSQ_free[tid], free_credits_global)`. The tight count is `min(VSQ_free[tid], ⌊free_credits_global/2⌋)`. The published figure is the looser minimum. The published figure is an early-indication gate only. The authoritative gate is §3.1 #2. |
| `state_nsq[tid][slot]` | The per-thread NSQ ring (§3.6). The ring is partitioned per thread like the VSQ. One slice holds `VSQSize / NumEnabledThreads` slots. The slices total `NSQSize = VSQSize`. The slot index is the low `SQIdxW` bits of the holder's `vsq_id`. One slot exists for each VSQ position. Each slot carries `valid`, the full `vsq_id` tag, the held store uop's Instruction reference with its STA and STD halves together, and its pre-decoded `nsLsElem`. No owner field exists. The slice index is the owner. No parked or admitted state bit exists. Parked, admitted, live, and released are derived (§3.6 rule 4). A placeholder position writes no slot. The position is a hole. A stale slot at a hole position fails the tag compare. `state_nsq_head[tid]` is the promotion-head candidate position. The candidate is empty exactly at the VSQ enqueue frontier. The candidate advances by the chunked skip of §3.6 rule 2. Promotion never dequeues a slot. Entries hold register ids only. Entries never hold register values. |
| `state_dtlb_tracker[DtlbTrackerEntries]` | The direct data TLB tracker (§1.2a row 19a). The default depth is 16. One entry holds one L1-miss walk. An L1 hit or fault holds no entry. The entry carries `valid`, the hint key `(is_sq, tlb_hint)`, the owner `tid`, and the allocation age. No incarnation identity, tag, vaddr, or cmd field exists. Allocation takes a free-list entry with no compare against live entries. A walk answer frees the oldest entry whose hint key it matches. Duplicate suppression is the MMU's duty (row 19a). |
| `state_redirect_rob_idx[tid]` | The boundary ROB slot `rob_idx` plus the include bit. The publisher is the parent. The register latches at the `ic_squash` edge. It holds until the next squash latch overwrites it or reset clears it. No other clear exists. Readers compare only their own in-flight pass `rob_idx` against it (mesh row 2). |
| `state_w46_pending[tid]` | The W46 pending register (§3.7 point 6). One register stands for each thread. The register carries `valid`, `fs_idx`, `release_rob_idx`, and `awaiting_regen`: 17 bits at parity. The register captures at the sibling-0 retire presentation. The register fires `fault_state_free` (W46) and clears when the retire head passes `release_rob_idx`. The awaiting state disables the release compare. No custody queue stands. |
| `state_nc_sc_held[tid]` | The held-dest edge register (§3.4). One register stands for each thread. The register carries `valid`, `vsq_id`, `dest_phys_reg`, and `held`. The §3.3 head walk captures `vsq_id` and `dest_phys_reg` on the set edge. The capture fires only when the register is empty or names the same `vsq_id`. The NC arm's `set_executed` fire sets `held`. The W45 clear that names the register's `vsq_id` clears the register. No fold over VSQ entries stands. |
| `state_store_continuation[tid]` | The split vector-store continuation register (§3.9). One register stands for each thread. The register carries `valid` (1), `template` (112), `vl` (`VlmaxW`, 8 at parity), `vstart` (`VlmaxW`, 8 at parity), and `next_ordinal` (7) at parity. The register also carries `attempt` (2), `owner_base_rob_idx` (`ROBIdxW + 2`, 10 at parity), `sib_total` (7), and `nf` (3): 158 bits at parity. `sib_total` stores the sibling count itself. `sib_total` does not store the count minus one. `next_ordinal` stores an ordinal value. Capture at squash fan-out order 1b sets `valid` and latches every field (§3.2, §3.9). Acceptance of the regenerated last sibling clears `valid`. A whole kill, a capture blocked by an executed prefix fault, reset, or thread exit also clears `valid`. Clearing `valid` retains the other fields. A retained field has no consumer while `valid` is clear. `owner_base_rob_idx` names the original sibling-0 ROB position for capture classification and disposition joining. The frontend presentation does not carry `owner_base_rob_idx`. No pool, CAM, or per-entry field stands. The MergeBuffer holds no store continuation state. |
| `excl_in_flight[tid]` | The NC exclusive monitor is distinct from the cacheable reservation state (`state_rsv`, StoreUnit §3.4). Neither mechanism substitutes for the other. The flag resets to False. The set and clear edges are W41 and §3.2 order 7d. The flag record carries the LR's `rob_idx`. The record carries a read-response-landed bit. The bit sets at the NC LR's s3 completion. The bit resets when a new LR sets the flag. The bit clears with the flag on any clear. One outstanding exclusive transaction exists per hart. LoadUnit blocks a new NC LR read while the flag is set. The SC beat is not blocked. Any NC SC beat's Comp from the hart clears the flag. The orphan clear fires under two conditions. The flag's LR read response lands. The drain frontier passes the held LR's `sq_snap`, `is_not_before(drain, uop.sq_snap)`. |
| `state_violation_hold[tid]` | The sticky violation payload register, its `kind`, and the RAW and RAR class-pending bits (§3.5). A second, breaker-dedicated payload register per thread holds a `kind=breaker` presentation (§3.5 rule 6). |
| `state_train_hold[tid]` | The owed-training carrier (§3.5 rule 4). The record holds one `store_vsq_id` and one `load_rob_idx`, plus an owed bit. The record is written at a RAW presentation whose W7 call cannot issue in its own cycle. The W7 call reads the record when the call issues. The issue clears the owed bit. The carrier holds at most one owed call per thread. The alternation serves an owed call within `MaxThreads` cycles. The parent presents no second RAW payload for a thread while that thread's owed bit is set. The class-pending hold keeps it unpresented until the owed call issues. The bound is one RAW presentation per thread per owed-service window. No presentation overwrites a held pair. |
| `state_train_turn` | The W7 alternation state (§3.5 rule 4). The state names the thread the shared training call served most recently. A cycle owing both threads serves the other thread. |
| `pending_*` | Layer 1 buffers. One buffer exists for each external CalleeIfcCL input. |

The parent holds no LQ or SQ entries. The parent holds no CAMs. The parent holds no pointer pairs beyond the NSQ head candidates. The load dispatch marks are VLQ entry state (§3.7), not parent state. The age matrix is VSQ-owned. The parent only cross-references the age matrix. No epoch counter exists. Freshness is structural. A response for a squashed pass drops under the echo hold (Block §6.7).

Mutation discipline is fixed. Code mutates `state_*` only in `@update_ff`. CalleeIfcCL methods buffer into `pending_*`. Code in `@update_once` computes routing and next state. Code in `@update_once` fires outputs. No interface call fires inside `@update_ff`.

## 3. Behavior

### 3.1 Dispatch and admission

1. **Scalar inserts.** A scalar load takes one VLQ entry. A scalar store takes one VSQ entry. StoreSet prediction is W1c. Both insert ports carry `{cluster_id, iq_local_id}`. Dispatch computes the pair after IQ allocation returns the local index. A scalar store takes 2 PSQCredits at the admission edge. The take is `nsLsElem = 2`, the cross-line worst case. An aligned store releases 1 at STA. The release is `nsLsElem − psLsElem`. A `free_credits` reading below `nsLsElem` parks the store in the NSQ. Dispatch creates the NSQ holder at this edge in both branches. Scalar admission uses the same conjunction as vector admission (#2). The value `its_takes` is 2 if the store is admitted. The value is 0 if the store is parked.

1b. **Placeholders.** A FENCE anchor and an aq-load anchor take only a VSQ entry. A placeholder takes no PSQ slot. A placeholder takes no credit. A placeholder never enters the NSQ. The parent routes a placeholder as a store insert with the placeholder ctrl bits. An aq-load anchor shares the load's `rob_idx`. The parent samples `sq_snap` before the anchor's VSQ entry reserves (§3.7 point 2). The sample rides the load entry's marks (W18a). The anchor therefore lands at a VSQ id at or after `sq_snap`. Placeholders are scalar-only. An rl-store and an aq-AMO keep a real PSQ entry.

2. **The admission conjunction.** The parent evaluates the conjunction per request in program order. The evaluation uses a running `avail`. The parent seeds `avail` from the registered `free_credits` value sampled at the start of the admission cycle. A credit return in that cycle does not fund admission or promotion in that cycle. The return is visible in the next cycle. No same-cycle return bypass exists. Each admitted request decrements `avail` by its take. The per-cycle order is fixed. Dispatch admissions run first. The NSQ-promotion edge (§3.6 rule 2) runs second against the remaining `avail`. Dispatch proceeds if and only if `VSQ-free`. A stall is `VSQ-full` only. The holder writes the slot of its own VSQ position. The position is unique among live VSQ entries. No NSQ-full state exists. An assert guards the slot write. The slot tag is invalid, dead-derived, or exactly one slice depth older than the incoming `vsq_id`. The store is admitted under four conditions. The conditions are `own-head-empty`, `avail ≥ nsLsElem`, the floor-reserve term, and no global credit-blocked parked head (§3.6 rule 6). Each thread has an admission floor of `MaxFlowNum` credits. One maximal run always fits the floor. A take passes the floor-reserve term under one condition. The post-take balance must cover every other thread's unmet floor. The PSQ owns the per-thread outstanding counter (PSQ §3.0). The unmet floor of another thread is `max(0, MaxFlowNum − outstanding_credits[other])`. The post-take balance must cover the sum of those unmet floors. A thread below its floor always finds the floor preserved. Its head store admits ahead of shared-pool contention. Takes above the floor stay first-come. The pool stays one aggregate counter. The floor partitions the pool in effect at the floor sum. The guarantee needs `PSQCredits ≥ NumEnabledThreads × MaxFlowNum` (Block §2.6). An admitted holder takes credits via `reserve_credits` (`its_takes = nsLsElem`). A parked store takes `0` and parks on credit shortfall, own parked head, or global park. Every dispatch writes a holder slot. Parked and admitted are derived from `psq_resv_ptr` (§3.6 rule 4). The dispatch edge writes no holder state bit.

   The same `reserve_credits` call advances `psq_resv_ptr[tid]` monotonically past each admitted `vsq_id` in VSQ order, never passing a parked head. A directly admitted store schedules in the IQ once the pointer passes it, while younger entries stay gated. Credit admission is global and first-come across threads above the per-thread floor. Each thread has an admission floor of `MaxFlowNum` credits (§3.1 #2). Outstanding reservations stay at most `PSQSize + eorn` (`free_credits ≥ IORN − eorn`), where global `eorn` initializes to `IORN = ORBSize` (PSQ §3.0).

2 (load uops). The load gate is `VLQ-free ∧ MergeBuffer-slot-free`. The count `mb_free_count` is part of the admission conjunction. The count `mb_free_count` is net of segment chunk-group reservations. A segment load's chunk-start field requires `mb_free_count ≥ nf+1` and reserves its chunk group (≤ 8 slots) (VectorLSQ §3.1 #2, MergeBuffer §1.1). Later fields consume the reservation (VectorLSQ §3.1 #2, MergeBuffer §1.1).

2 (participation). The participation formula home is LoadUnit §3.1a #1. This item is the admission-conjunction home. This item is not the formula home.

3. **Capacity.** The parent admits an insert only while `state_recovery[tid]` is None and the per-kind conjunction holds. The method `rdy()` reflects the conjunction. An over-capacity insert past the broadcast is a hard raise inside the method. The admission read uses committed child state sampled at the start of the admission cycle. The credit frontier values (`free_credits`, `outstanding_credits`, `eorn`) are that sample. Takes in the cycle decrement the running `avail`. Returns in the cycle do not increment it. The edge for the credit test is the edge for the credit take. No latched parent value exists. No second counter exists.

4. **Index return.** The index return is combinational. The return is a read of the child's allocation head. A multi-insert bundle returns one index per request, in payload order. Each return names that request's allocated entry.

### 3.2 Squash fan-out

The fan-out is mark-and-drain. The LRQ alone delivers `lq_free_edge(lq_idx)` (LRQ §3.5). Its last-entry free delivers the edge for a resident load. Its vacuous squash delivery covers a cancelled load with no LRQ entry. The parent fires no second delivery. A double delivery would free the VLQ entry before its echoes drop. Commit emits one squash emission. The parent writes the mark to every child in the same pass. The orders keep their numbers as delivery targets. The orders are not a sequence. The canonical emission spelling is `(boundary_rob_idx, vsq_snap, lq_snap, include_inst)`. Callee spellings differ by design. The VSQ and PSQ rows spell the flag `include`. The VLQ row spells its range bound `boundary_pos`. The value `boundary_pos` is the emitted `lq_snap`. The LRQ row is `squash_cancel(tid, lq_snap, include_inst)`. The LRQ row carries no `boundary_rob_idx`.

The boundary is a ROB slot. The value `ic_squash_rob_idx` is in the extended form `m = ROBIdxW + 2`. The ROB entry stores the exclusive post-dispatch frontiers `vsq_snap` and `lq_snap`. The frontiers are two fields, not an array. The emission drives the range start on Commit's sidebands `squash_vsq_snap[MaxThreads]` and `squash_lq_snap[MaxThreads]`. The emission does not drive the range start as `ic_squash` arguments. The bit `ic_include_squash_inst` selects the start source at the emission. Without the bit the start is the anchor's own stored frontier. With the bit the start is the boundary's pre-dispatch frontier. The fan-out applies ≥ start in both arms for range rows. The ≥/> selection survives only in the `rob_idx`-membership rows. The membership rows are orders 3b, 3c, 4, 6, and 7. Each row takes a range argument in its own key space. The emission carries the argument directly. No pair-to-key expansion exists. No parent resolution exists. No `vsq_id_of` lookup exists in the fan-out. No `uop_idx` appears in the fan-out. No CAM over `rob_idx` exists in the fan-out. The port `ic_squash` gains no source field. The kill path is source-independent. Block §0's `vstart` three-case rules give `vstart = 0` on a redirect and on a RAW nuke. A taken trap is the only `vstart` setter. The source-dependent behavior lives in the `vstart` of the re-execution.

| Order | Callee and call | Rule |
|---|---|---|
| 1 | VLQ `cancel_after(tid, boundary_rob_idx, boundary_pos, include_inst)` | The VLQ takes the `lq_snap` range directly. The test is `alloc_pos ≥ boundary_pos` in both arms. The VLQ walks its own indexed pointers. No pointer rollback occurs. Marked slots free asynchronously. |
| 1b | Store continuation capture (not a port) | The parent classifies the boundary against a split vector store before the VSQ and PSQ cancel ranges apply (§3.9). A boundary inside the instruction with a non-empty surviving prefix captures `state_store_continuation[tid]`, unless a surviving prefix uop holds an executed fault. A segment boundary inside a chunk rounds `next_ordinal` down to the chunk start. The order 2 and order 3 cancel starts then extend to the chunk-start VSQ position. The surviving fields of that chunk therefore cancel with the killed suffix. An ordinal-0 boundary captures nothing and clears a standing register. No `canWB` entry enters the extended range. A boundary inside an authorized chunk is an illegal presentation (§3.9): the cut defers to the chunk end, and capture sets no partial-chunk `next_ordinal`. |
| 2 | VSQ `cancel_after(tid, boundary_rob_idx, vsq_snap, include)` | The VSQ takes the `vsq_snap` range. The test is ≥ start in both arms. No enqueue-pointer rollback occurs. Placeholder entries cancel like any VSQ entry. |
| 3 | PSQ `redirect_clean(tid, boundary_rob_idx, vsq_snap, include)` | The call latches the range in the PSQ clean queue. The PSQ clean walk clears `allocated`, `addrValid`, and `dataValid` for every cflow of a cancelled VSQ entry (PSQ §3.7). The PSQ clean walk also clears the remaining fields `has_exception`, `no_valid_translation`, and `in_flight` for every cflow of a cancelled VSQ entry (PSQ §3.7). The PSQ clean walk advances at most `PsqWalkChunk` range positions in each cycle (PSQ §3.7). Logical death stands at the order 2 VSQ mark. An empty set walks zero times. No special case exists. No credit payment occurs at the mark. The cancel return pays only at the VSQ entry's free edge (order 8c). The PSQ pays the outstanding counter's remainder itself (PSQ §3.7). Each per-entry free decrements the counter by 1. A closed life pays 0. A parked entry that took no credits pays 0. The parent computes no credit arithmetic of its own. Entries with canWB are untouched. A canWB entry inside the cancelled range is a hard raise on the PSQ side. The `tid` is the callee's owner filter over the shared PSQ. |
| 3b | LoadUnit (not a port) | The kill is stateless and per-pass. The kill reads the redirect register. In-flight cflows die through the redirect kill filter. |
| 3c | StoreUnit (not a port) | The `rsv` clear tests the boundary-instruction range (StoreUnit §3.4 #4). The `vstd` records of squashed uops invalidate on the same range. A squashed AMO's residue is two items. The residue is its PSQ entry, cancelled on the ordinary `redirect_clean` path. The residue is the VLQ entry's `amo_std_done` and `pair_live`, cleared at order 7c. |
| 4 | RAR and RAW `squash_cancel(tid, boundary_rob_idx, include_inst)` | The callees free entries with an instruction in the range. RAW's willRevoke mask prevents a just-freed entry from firing. Both instances are shared. The `tid` is each callee's owner filter. |
| 5 | LRQ | LRQ `squash_cancel` marks each allocated live entry in the `lq_snap` range. The mark sets `cause = C_KILLED`. The mark clears neither `scheduled` nor `pass_in_flight`. The mark frees no entry contents. An entry enters the free mask in the mark pass only when both pass bits and both echo bits are clear. Otherwise the entry stays allocated under the echo hold (LRQ §3.5). LoadUnit later presents `pass_kill_settled` for each held killed lane pass. Each issued echo later lands and drops against the held `lrq_idx`. The entry enters the free mask in the first pass in which the last of the four bits clears. Physical free is the later drain pop. The `tid` is the owner filter. |
| 6 | MergeBuffer `squash(tid, boundary_rob_idx, lq_snap, include_inst)` | The call releases slots of cancelled instructions' uops by `boundary_rob_idx` and purges `state_completion_q` locally by `lq_snap` with zero VLQ reads. The `tid` is the owner filter over the shared instance. |
| 7 | VectorLSQ `squash(tid, boundary_rob_idx, include_inst)` | The call cancels in-flight cflow generation. The record's test is its `rob_idx`. One record exists per instruction. A stalled generator holds no LRQ entry. A stalled generator blocks no wake producer. |
| 7b | NSQ (not a port) | No entry drop runs. No range clear runs. No tail rewinds. Squashed holders are logically dead through the VSQ `marked` bit (order 2). The derived liveness test reads that bit (§3.6 rule 4). One pointer action runs. A head candidate inside the squashed range resets to the VSQ enqueue frontier. The whole parked suffix died with the candidate. A candidate older than the range is untouched. A parked entry owes no return. An admitted entry's reserve returns through the cancel-return at its free edge (order 8c). The return does not occur at this mark. |
| 7c | VLQ marks and W46 duty (not a port) | No invalidation walk runs. The order 1 VLQ mark kills the entries. The marks die by derivation through the `marked` bit. A squashed AMO pair clears `pair_live` and `amo_std_done` through W18c. The W46 free duty does not move. The pending register and the sibling-0 stamp carry the duty (§3.7 point 6). No `rob_idx` scan runs over the load entries. |
| 7d | `excl_in_flight` (not a port) | The parent clears the flag when the squashed range contains the LR's `rob_idx`. The clear is dead for the flag's LR. The flag sets only at the post-commit read issue. A committed `rob_idx` is behind every squash boundary. The live content is a negative invariant. No squash may clear a live registration's flag. The orphan clear is §2 and W41. |
| 8 | StoreSetCL `squash(squashed_sq_idx, tid, include)` | The call is the LFST invalidation. The invalidation is an unconditional clear_lfst. The value `squashed_sq_idx` is the emitted range start. The test is ≥ in both arms. A name seam exists by design. Block §6.6's fan-out signature spells the argument `squashed_num`. StoreSetCL §1.1 declares `squashed_sq_idx`. The payload is the same. No rename occurs. |
| 8b | StoreSetCL `free_store(tid, vsq_id)` | The call fires on the VSQ entry's FREE/DEALLOC event. The event is the drain-path dealloc or the cancel-path free of a squashed pre-STA uop. Three triggers exist. Trigger (a) is the drain path. Trigger (b) is the retire edge. Trigger (c) is the cancel landing. The call reads the event directly. The call does not reuse W20. The call is not ordered against the cancel rows. The listener queue depth is at least the free-notify width. A burst wider than one notify batch spreads over successive passes at the VSQ (VSQ §3.2 #1a pacing). No `free_store` is dropped or duplicated. |
| 8c | PSQ `cancel_return(tid, vsq_id)` (not a port) | The call fires on the same FREE/DEALLOC event. The call fires on every free. The frees include the squash async-free and the retire-edge free. The PSQ pays the outstanding counter's remainder to `free_credits` (PSQ §3.7). The PSQ then clears the counter. A closed life pays 0. A parked entry that took no credits pays 0. The call carries a key only. The call carries no amount. The call carries no VSQ-supplied total. The listener queue depth is at least the free-notify width. A burst wider than one notify batch spreads over successive passes at the VSQ (VSQ §3.2 #1a pacing). No `cancel_return` is dropped or duplicated. |

This table is the fan-out contract home. Other sections cite the table by order number.

Loads with an issued but incomplete LDA get a compensating `fu_real_complete`. Early-completed cflows get the LoadUnit-deduped compensation. Kill compensation and kill settlement are separate duties. Compensation settles `fu_real_complete` once for each qualifying scalar uop or dying vector uop. Kill settlement clears the LRQ pass bits once for each held killed cflow lane pass. Neither duty discharges the other. The LoadUnit dedupes by its persistent record. A `boundary_pos` of None is a hard error. Every row delivers a mark, not a free. The parent writes the mark to every child in the same one-cycle pass. Covered entries are logically dead at the mark landing. Physical frees and their credits drain asynchronously. Non-conserved side effects fire at the mark. The side effects are the six-frontier skip, StoreSet's LFST and storeList clear at order 8, wake releases, and the logical effect of `redirect_clean` and `cancel_after`. Liveness reads are mark-or-freed.

### 3.3 Commit routing

The call `commit_loads` routes to VLQ `pop_by_retire_pos(tid, retire_pos)`. The call is an advisory watermark. The authoritative key is the youngest `rob_idx`. The field `seqnum` is a frozen pass-through echo. The field `seqnum` is never a functional match key.

A commit-gated load uop reaches the walk with no completion. A commit-gated load uop is an IO/device load or an NC LR (LRQ §3.3). Its eligibility fact is the diversion report. LoadUnit declares the uop retire-ready under LoadUnit §3.2 #5 at the s1 diversion for a scalar pass. For a vector uop, LoadUnit declares the uop retire-ready under LoadUnit §3.2 #5 only when generation is done. For a vector uop, LoadUnit declares the uop retire-ready under LoadUnit §3.2 #5 only when every cflow has diverted or completed with none faulted. The declaration rides as the entry's standing diverted state in the LRQ. On that report the walk retires the uop's ROB entry in program order. The retire uses the retire's ordinary accounting. One exception exists. The destination-register release is deferred to the LSQ. The deferral rule is §3.4's load-side companion. The retire sets the `committed` mark on every resident diverted LRQ entry of the uop, matched by `(tid, rob_idx)`. **Commit-mark form**. The mark is a broadcast predicate match over all `LRQSize` entries. At most `commitWidth` retiring heads present match keys in one cycle. Each entry compares its own `tid` and `rob_idx` against those keys. No chunk walk and no direct index stands on this mark. The set count is at most `commitWidth` times `MaxFlowNum` in one cycle. Generation-done guarantees no entry is born after the retire. This walk is the mark's producer. The LRQ gate releases the read on the mark.

The call `commit_stores` routes to the VSQ retire walk. The walk is rob-keyed. The walk reads the head value from the published `rob_head` through the §1.2a mesh. A store retires only under the §0 four conditions. For fence placeholders the executed condition is `barrier_processed`. The PSQ-resident conjunct and the check conjunct do not apply to placeholders. A zero-participation store retires through this ordinary walk. Its `executed` bit sets by the coalesce-stage `set_executed` (W19). No `write_addr` precedes that fire. The walk then routes to PSQ `set_can_wb`. The call covers the retired uop's cflow link list. The VSQ entry holds the link head. No physical-range arithmetic exists.

The signal `nonSpecInstReady(rob_idx)` routes to the VSQ placeholder entry with that `rob_idx`. The parent's rob-keyed ROB-head walk fires one vec `set_barrier_processed(tid, sets ≤ commitWidth)` call naming every matching placeholder in the cycle's head batch. On the SC branch the same walk resolves each head SC's `vsq_id`. The walk fires one vec `set_sc_verdict_pending(tid, sets ≤ commitWidth)` call. The widths equal the head batch width. No head waits a cycle for a scalar setter. The walk re-runs in each cycle. The re-run is idempotent. **Head walk form**. The walk examines at most `commitWidth` heads in each cycle. One head batch stands in each cycle. Every matching barrier or SC head sets in that cycle. The retire walk examines at most `VsqWalkChunk` VSQ entries in one call (VSQ §3.2 #1b). An unconsumed head stays latched and presents again in the next cycle. StoreUnit polls the published pending entry. StoreUnit clears the bit at the resolution (W45). For an NC SC the bit still sets. The NC verdict is event-driven on the PSQ's `nc_sc_verdict` delivery (W42). That delivery clears the bit. The NC SC's `set_executed` fires at the head without the verdict. The SC release path is two items only. The path is `barrier_processed` on the VSQ plus the `sc_verdict_pending` bit. The head-early drain follows Block §6.4a step 5. The same set edge captures the held-dest register (§2). When the register is empty, the walk latches that `vsq_id` and the entry's `dest_phys_reg`, read by direct index. When the register names the same `vsq_id`, the walk latches that `vsq_id` and the entry's `dest_phys_reg`, read by direct index. When the register names an older SC, the younger head SC's bit sets in the VSQ and the register does not change. The poll publishes the register's entry only. The younger SC therefore takes no `set_executed`. The younger SC therefore holds the ROB head until the older verdict clears the register. The walk re-runs in the next cycle and captures the younger SC then. At most one retired, unverdicted NC SC stands for each thread, by this serialization. The register is therefore a singleton, exact in every cycle.

### 3.4 Status aggregation and the publication table

The output `bc_contribution` fills in every cycle. The field `bc_free_lq_entries[tid]` is `state_free_lq[tid]`. The field `bc_free_sq_entries[tid]` is `min(VSQ_free[tid], free_credits_global)`. The field `bc_iew_has_stores_to_wb` is the aggregate of `state_stores_to_wb > 0 ∨ ¬sbuf_empty`. The signal `sbuf_empty` is L1DCache §1.17's combinational status output. The signal is 1 if and only if no Sbuffer entry is live. The predicate `has_stores_to_wb` is the same count form: `state_stores_to_wb > 0` OR the Sbuffer is not empty. Rename's contract on refusal is fixed. A refused ready signal backpressures dispatch. A refusal is never a raise. The hard raise fires only for an over-capacity insert past the broadcast (§3.1 #3). `M(x)` names the mutation edge of call `x`. `U(x)` names the use of value `x` in the fill. Two ordering constraints hold. The constraints are `M(s.commit_stores) < U(bc_contribution)` and `M(s.store_complete) < U(bc_contribution)`. The field `update_next_cycle` is a PSQ head pop in this cycle. The canonical spelling is `bc_contribution`.

ROB commit is gated past `psq_cmt_ptr`. The gate is literal. The gate is all-commit. The gate is per thread. The gate composes by starvation. No new term enters Commit's conjunction. The head case dissolves by waiting. Drain consults canWB, never commit. Resident older entries drain while the gate holds. The same-instruction case is covered by the head grant (VSQ §3.2 #1b). The count published here is not Commit's fence.i release gate. That gate is commit-ordered. That gate reads no count. While the gate holds, commit-time physical-register reclamation for the gated thread is zero. The fold now carries the check class (PSQ §3.8). A store does not commit until its RAW check settles. In-order commit holds every younger instruction behind the store. The gate covers the RAW check's latency. A violation fires on the same edge as its settle. The violation is presented no later than the first cycle in which the gated store can commit. A presented violation is acted on before any younger instruction of that thread commits. The store's own commit in that cycle is unaffected. The younger load is squashed. The younger load never commits. The added hold is bounded by the check's fixed latency. The added hold does not depend on drain. The head case still dissolves by waiting.

The gate reads the published `psq_cmt_ptr` fold through the §1.2a mesh. No dedicated commit-gate port exists. No new term exists beyond the literal all-commit predicate. Trap delivery does not ride this gate. ROB-head trap delivery fires from the head walk’s trap step (PSQ §3.5) for the faulting instruction’s uops, without the fold. A faulting store never commits. The fold reaches the faulting entry on older entries only.

The publication table is per tid. Consumers read the table through the §1.2a mesh. Frontiers stay per-thread values. The VSQ stays per-thread. PSQ-side facts come from owner-filtered reads of the one shared PSQ. An owner-filtered read tests `entry.tid == tid`. The frontier count is six. This table is the publication home. The operative fold definitions are PSQ §3.8's. The vocabulary is Block §0's. The skip term applies to every frontier row. The seven folds are stored pointers. Each fold examines at most `PsqWalkChunk` entries per cycle over its own chunk-width ready mask (PSQ §3.8). The published value is the exclusive first-unproven position F of PSQ §3.8: the holder itself, the first unexamined position when the chunk budget runs out, or the enqueue position when no holder stands. No minus-one adjustment applies. A published frontier can lag the true fold. Each consumer test stays conservative under the lag. A marked entry never holds a frontier. The marked-range register jumps the walk over the oldest marked range. The dealloc clamp keeps each pointer at or past `state_dealloc_ptr`. The ring-distance non-alias condition is VSQ §3.3b's. The parent adds no mechanism for that condition.

| Published value | Consumer and meaning |
|---|---|
| `st_addr_ready_frontier` | The consumer is `C_MA` alone among the gates. Strict mode tests the snapshot bound: `is_not_before(st_addr_ready, sq_snap)`. Non-strict mode tests the named predicted store: `is_after(st_addr_ready, block_ref)`. RAW §1.4 reads the frontier for diagnosis only. The value is the oldest VSQ entry with store bytes not yet fully address-visible. The value is a VSQ-id prefix pointer. The frontier holds at a barrier VSQ entry until `barrier_processed`. The frontier advances on the cflow's STA-complete or on its drain. The frontier is monotone. A squash re-bases the frontier by the I19 minimum rule. The skip term applies. |
| `drain_frontier` | The consumers are AMO-DRAIN and `C_ST`, the drain half of the `C_SMF` wake, and `has_stores_to_wb`. The term `drained` is PSQ §3.5's definition. This row cites the definition. This row does not restate the definition. The frontier holds at a barrier entry until `barrier_processed`. The frontier advances on two conditions. The entry's whole cflow link list is drained and freed. For a placeholder `barrier_processed` holds. The frontier is monotone. A squash re-bases the frontier by the I19 minimum rule. The skip term applies. |
| `visibility_frontier` | The consumers are the RAW registration and release key, and the PSQ replay re-fire (site-1 class). The visibility condition is PSQ §3.8's. This row cites the condition. The condition carries the barrier clause (Block §0 I18). The frontier advances on a store's check-complete or drain. The frontier is monotone. A squash re-bases the frontier by the I19 minimum rule. The skip term applies. |
| `retire_ready_frontier` | The consumer is the VSQ retire walk. The walk ANDs its own `executed` conjunct. The value is the oldest VSQ entry with store bytes and an unpassed retire gate. The predicate `retire_ready` is ¬(sta_done ∧ PSQ-resident ∧ check-complete). The candidate set excludes entries settled out as drained, freed, or retired. The predicate `visibility` is `retire_ready ∧ ¬drained`. The two folds coincide in value on every entry. The two folds must not be deduplicated. The distinction is consumer identity and formula presentation. The PSQ produces the per-entry facts `cflow-resident` and `raw_check_complete`. The parent publishes the facts as this frontier. The retire gate is VSQ §3.2 #1b's. The frontier condition and the settled escape are PSQ §3.8's. A zero-cflow placeholder is outside the candidate set. No barrier clause applies to this frontier (PSQ §3.8). The frontier advances on two events. The entry's last cflow becomes PSQ-resident and its RAW check reaches its outcome. The entry settles through FREE/DEALLOC. The frontier is monotone. A squash re-bases the frontier by the I19 minimum rule. The skip term applies. |
| `psq_cmt_ptr` | The consumers are the ROB commit gate (Commit §3.2) and the derived NSQ-holder release (§3.6 rule 4). The value is the exclusive first-unproven position F (PSQ §3.8): the oldest entry that holds the fold, or the enqueue position when none holds. Every entry strictly older than F has its cflows allocated to the PSQ or drained. The commit gate blocks at F itself. A named entry X is commit-clear exactly when `is_after(psq_cmt_ptr, X)` holds. The pointer advances only over two entry classes. An entry has `sta_done` set and all cflows currently PSQ-resident. An entry is drained. Five entry classes hold the pointer. The classes are pre-STA, Nacked, replay-limbo, partial-run, and check-pending entries. A check-pending entry is resident and not drained. Its RAW check is not yet complete. A `has_exception` entry's check is vacuously complete. That entry does not hold the pointer on this class. Zero-cflow placeholders and barriers are outside the candidate set. A hold is commit-only. The retire walk stops. STA and STD issue continue. Drain of older entries continues. The hold clears by STA progress. Drain feeds the STA progress. The check-pending hold clears when the check outcome lands. That hold does not depend on drain. The pointer is stored state. The chunked walk advances it (PSQ §3.8). The commit gate and the derived NSQ-holder release read this same published pointer. The pointer needs no squash re-base. |
| `psq_resv_ptr` | The consumers are the IQ scheduling gate (§3.1 #2, §3.6), the PSQ-full search window (PSQ §3.1), and the derived NSQ parked test (§3.6 rule 4). The pointer initializes to 0 at reset. Any entry younger than the pointer may not schedule in the IQ. The pointer advances per §3.1 #2 and §3.6 rule 0 and rule 2. The pointer retreats only on the PSQ-full search. The retreat target is pre-victim. The retreat target is pre-waiter on an empty search. A squash re-bases the pointer by the I19 minimum rule. The search window is (W, psq_resv_ptr]. The bound W is at-or-younger than `psq_cmt_ptr`. The comparison is non-strict. The pointer lives in the PSQ bundle (PSQ §2). |
| `data_ready_frontier` | The sole consumer is the LRQ `C_FF` wake. The frontier condition is PSQ §3.8's. This row cites the condition. The producer is the PSQ. The fact `dataValid` is a PSQ entry fact. The pointer is stored state (PSQ §3.8). The `C_FF` wake is `is_after(data_ready_frontier, block_ref) ∨ sq_empty`. The strict form applies because `block_ref` names the covering store itself. The `drain` disjunct does not exist in the wake. The frontier is a wake datum. The frontier is never a hold. The skip term applies. |
| `resp_frontier` | Consumers are the CBO and barrier-entry issue gates. The LoadUnit fence gate is a further consumer (LoadUnit §3.3 #1, VSQ §3.6 rule 8). Consumers also include the FENCE barrier terms of the `drain` and `visibility` folds (PSQ §3.5, §3.8). The LRQ `C_SMF` snapshot wake is a further consumer (LRQ §3.2). The condition is `resp_sealed ∧ (beats_accepted == beats_responded)` for each older entry (PSQ §3.8). Counter equality alone certifies nothing. Local Sbuffer absorb holds for ordinary stores, and a store-to-load FENCE requires Sbuffer coherence-drain sync (PSQ §3.5). The skip term applies. |
| `rob_head` | The consumers are the LoadUnit C_SO wake and the VSQ retire walk. The value is the ROB head's slot number. A strictly-ordered load completes only when the load is the head. |
| `sc_verdict_pending[tid]` | The consumer is StoreUnit §3.4 #2's poll through §1.2a. The value is the held-dest register's `vsq_id` when the register is valid, or none. Only the §3.3 walk captures the register, on the set edge. A marked entry is never published. The register names the oldest pending SC. A younger pending SC publishes after the older verdict clears the register and the walk re-runs (§3.3). |
| `nc_sc_held_dests[tid]` | The consumer is Commit §3.4 step 3's free-trigger compare. The value is the singleton held-dest register `state_nc_sc_held[tid]` (§2): one (`vsq_id`, `dest_phys_reg`) pair, published only while `held` stands. The `held` bit sets at the NC arm's `set_executed` fire. The register therefore names the SC in its own retire batch and holds the destination until the W45 verdict clear. At most one retired, unverdicted NC SC stands for each thread. A younger head SC takes no `set_executed` while the register names an older SC (§3.3). While the register names an older SC, the younger head SC holds the ROB head until the older verdict clears (§3.3). No list and no VSQ fold stand. A compare match names the one register item. The skip term applies. **Load-side companion (skip-and-release).** No list is published for loads. A commit-gated load with no landed writeback is protected by its own LRQ entry. A commit-gated load is an NC LR or a device load (LRQ §3.3). The LRQ entry holds its `dest_phys_reg` until the writeback. The free trigger's compare also ranges over the hart's live commit-gated LRQ entries. A physical register that is such an entry's destination is not pushed. The trigger sets the entry's `release_owed` mark (LRQ §2) instead. **Compare form**. The compare is a broadcast match over all `LRQSize` entries. At most `commitWidth` committing overwriters present destination keys in one cycle. Every matching live commit-gated entry sets `release_owed` in the trigger pass. No chunk walk stands between the trigger and the set. The bit lives on the LRQ entry and clears at entry free (LRQ §2). The LSQ performs the release itself at the writeback completion. The LSQ fires the destination into Commit's custody on the W48 edge. If the writeback lands before any overwriter commits, no skip engages. The later overwriter's commit frees the destination normally. |
| `translate_result` and `tlb_hint_id` match, carrier (i) | The consumer is the LRQ `C_TM` wake. Store-side consumers are the LoadUnit and StoreUnit s1 match and the PSQ §3.9 handler. The match datum is `tlb_hint`. The match datum is not `tag`. The published datum is the DTLB response itself. The response carries `tlb_hint` echoed from the request it answers (MMU §3.1, §3.2). The parent's fan-out routes the response (§1.2a). The LRQ entry's `tlb_hint_id` is `lrq_idx`. The id names one outstanding request. On the store side the id is a `tlb_txn` slot. Consumers match by `tlb_hint`. Consumers never match by a slot id. |
| `mb_free_count` | The consumer is load admission (§3.1 #2). The value is the MergeBuffer free slot count. |
| `sq_empty[tid]` | The consumers are the LRQ `C_FF`, `C_MA`, and `C_ST` wake disjuncts, and the over-reserve counter's empty-queue reset (PSQ §3.0). The value `sq_empty[tid]` is (the thread has no live VSQ entry with store bytes) ∧ (no VSQ entry is held at the drain gate). A drain-gate hold is an entry at or after `drain` with `barrier ∧ ¬barrier_processed`. Both conjuncts are exact counters, never a walk result. The parent counts resident store-byte candidates for the thread. The count rises at a store-byte insert. The count falls at the FREE/DEALLOC edge. The parent counts resident barrier entries with `barrier_processed` clear. That count rises at a barrier insert. That count falls when `set_barrier_processed` lands or the entry frees. The value `sq_empty` is true exactly when both counts are zero. A pre-STA store is a drain candidate. The value `sq_empty` is false while a pre-STA store lives. A cancel-marked entry stays a candidate. The value `sq_empty` stays false until the entry's physical free lands. A zero-participation store reads `drained`. A zero-participation store is not a candidate. Each counter moves once for each entry. The store-byte count rises once for each inserted store-byte uop, never once for each cflow. A zero-participation store that the count took at insert leaves the count at its `set_executed` declaration, before its free. Its free does not decrement the count again. The barrier count falls at the first of `set_barrier_processed` and the entry free. It never falls twice for one entry. An insert and a free in one cycle net in that cycle's counter update. The barrier counter counts every resident unprocessed barrier entry. It does not test the entry position against the lagging `drain` frontier. The counter zero test is therefore exact for the counter form and conservative for the position form. A cancel-marked store-byte entry counts until its physical free. The word live in the value definition does not remove it early. Each counter is wide enough for the per-thread VSQ partition depth. A decrement at zero is a hard assert. |
| `cflow-resident`, `raw-check-complete` | The consumers are the VSQ retire walk and StoreUnit's park-first predicate (StoreUnit §3.3 #1). The values are per-VSQ-entry facts. The definition home is PSQ §3.4. |

The zero-participation-store rule has one declared home. This paragraph is that home. The phrase "(with store bytes)" means the settled cflow count `psLsElem > 0`. A zero-participation store has `vl = 0`, or `vstart ≥ vl`. A zero-participation store forms no cflow. Its `set_executed` fires with no `write_addr`. Its `sta_done` never sets. The predicate `drained` reads true for the store. The store's link list is empty. No `uop_drained` or pop ever exists for the store. The empty list lets `visibility` pass the store through the ¬drained escape. The frontiers `retire_ready`, `st_addr_ready`, and `data_ready` drop the store from their candidate sets. A pre-STA store has no settled count. A pre-STA store is not excluded. The `sta_done` term holds a pre-STA store. The carve-out covers only one entry class. The class is an entry that the coalesce stage completes with an empty participating set. The test is PSQ §3.8's `executed ∧ ¬sta_done ∧ link list empty`. The uop retires and frees on the ordinary path (§3.3).

### 3.5 Violation arbitration

Each thread has its own sticky `violation_signal[tid]` port. Each port has its own payload register. The parent holds RAW and RAR class-pending bits for each thread. The rules below apply to each thread independently. One thread's presentation never waits on another thread's.

1. Detectors never drop their own detections. The drop moves to the output side. The RAW `nuke_out` always fires. The RAR `resp.violation` always fires.
2. Within one thread, same-cycle priority is RAW over RAR. A nuke also kills the RAR window. The loser is held sticky. The loser re-asserts in the next cycle. The loser is never dropped.
3. A same-class retry is dropped only under a coverage condition. For RAW the condition is a pending anchor older-or-equal to the retry's load. A covered RAW retry drops. A RAW retry with a load older than the pending anchor is held. The held retry is sticky. The held retry is never dropped. The held retry presents when the pending presentation clears. The held retry fires its own nuke with its own anchor. A further uncovered RAW retry merges against the held one. The merge is oldest-wins. The merge stays within the retry's own thread. For RAR the condition is an older-or-equal pending anchor only. A younger RAR retry is held. Same-cycle RAR first presentations need one more rule. The rule applies when the class is not pending and the hold register is empty. The arbiter loads the oldest presenter's payload. The arbiter compares per-thread `rob_idx` age over the payloads at its inputs. The arbiter adds no new state. The younger presenters stay sticky. The pending older anchor covers the younger presenters. The younger presenters drop. The younger presenters never present. Exactly one redirect results. The selection sits at the arbiter. The selection does not sit in a detector.
4. StoreSet trains per presented payload. Each payload presented on `violation_signal` trains once. One exception exists. A `kind=breaker` presentation is non-training. A breaker presentation fires no training call. A covered-and-dropped retry does not double-train. A held loser trains when the loser later presents. The training call is one shared call. The parent issues at most one training call in each cycle. Calls owed to both threads in one cycle alternate between the threads. No owed call drops. The owed call's carrier is `state_train_hold[tid]` (§2). The alternation state is `state_train_turn` (§2). The training call's store operand is `store_vsq_id`. StoreSetCL resolves the PC (§3.2 #0 there). The id `vsq_id` is the one store identity at every RAW fire site.
5. The frozen sticky-and-ack port is untouched. Nothing is ever silently lost.
6. The kind `breaker` is its own class. The kind is exempt from violation class-pending. The arbiter forwards a breaker without a wait on violation ordering. No class-pending bit sets for a breaker. StoreSet does not train on a breaker. The breaker presentation loads the breaker-dedicated payload register (§2), never the RAW/RAR register. A pending RAW or RAR presentation therefore neither blocks nor is overwritten by a breaker, and no acknowledgment-independence premise is needed. One breaker presentation is outstanding per thread: `breaker_pending` (LRQ §3.9) gates re-firing until its covering squash. Presentation priority on the shared port is breaker first, because the breaker unblocks the LRQ jam. Unless its anchor lies inside the breaker squash range, the held RAW/RAR presentation presents after the breaker acknowledgment. Unless its anchor lies inside the breaker squash range, the held RAW/RAR presentation is never dropped. If its anchor lies inside the breaker squash range, the held RAW/RAR presentation drops as covered. Training fires once, at first presentation. Acknowledgment attribution is part of the contract. The acknowledgment `violation_ack(tid)` retires the presentation the receiver sampled. A breaker preemption between sample and acknowledgment does not transfer the acknowledgment to the breaker. The Commit-side sentence fixing this attribution is owed with the Commit spec. Until it lands, this clause is the LSQ-side requirement on that contract.

A breaker request comes from the LRQ. Detection and selection are LRQ §3.9's. The parent presents the breaker on the W8 form, sticky with acknowledgment. The kind is `breaker`. The payload anchors at the victim load. The payload carries `rob_idx` and `sre_id`. The victim is the LRQ §3.9 selection. If the stalled thread has an uncommitted commit-gated non-head entry, the victim is its oldest such entry. When no such entry stands, the victim is its oldest non-head blocking waiter. The parent does not select the victim. The parent presents the payload the LRQ fire names. The presentation is complete when the breaker payload register loads. The acknowledgment retires the presentation. The acknowledgment does not gate the LRQ candidate or the `breaker_pending` latch (LRQ §3.9). The flush boundary is the victim's `rob_idx`. The flag `include_inst` is True. Commit receives the breaker as an IEW-originated squash (Commit §3.7). No new port exists. No new W-row exists.

### 3.6 The NSQ

Every dispatched store writes an NSQ holder slot at dispatch. The store parks under two conditions. The sampled registered `free_credits` reading is below `nsLsElem`. The store's own thread already has a parked head. The store is admitted with credits sufficient and no own-thread parked head. In both branches the uop's STA and STD halves stay together in the holder. The NSQ is a per-thread ring indexed by `vsq_id` (rule 4). No identity scan exists. Every holder access is a direct slot index or a head-candidate read. Every slot holds the full Instruction object reference for replay. Release is derived from the commit pointer. Replay re-issues ride promotion form through W2 and W4.

**Rule 0 — WAIT-BEHIND.** The head is the admitting thread's own promotion head. The head is the thread's oldest live parked holder (§2, rule 4). The term `own-head-empty` reads the head candidate. The term holds exactly when the candidate stands at the VSQ enqueue frontier. A candidate still skipping holes reads not-empty. The lag parks an arrival conservatively. The lag never admits an arrival past a parked head. A newly dispatched store is admitted only when its own thread has no parked entry. The admission conjunction gains `own-head-empty` (§3.1 #2). A parked head parks the arrival behind the head. The head's claim is exclusive. The per-cycle order is fixed. Dispatch admissions run first. The promotion edge runs second against the remaining running `avail`. No second credit-like quantity exists. The head's share survives either order. The dispatch outcome follows the published order. Small arrivals do not flow while a head is parked. Priority becomes a convoy while the head waits. Younger stores promote one per cycle at the grant rate until the head promotes. The bound is fixed. Under rule 2's in-order promotion the head promotes within a bounded window from credits becoming available. Rule 6's liveness does not depend on the arrival stream's shape. The term is vacuous when the admitting thread has no parked entry. The reservation gate extends the rule: the `psq_resv_ptr` advance stands at §3.1 #2.

**Rule 1 — all-store.** Every dispatched store creates its NSQ holder at dispatch (§2, rule 5). A scalar store with a failed 2-credit reservation is created parked. The scalar store does not stall its scalar IQ's dispatch path. A store with credits sufficient is created admitted.

**Rule 2 — promotion.** Promotion is per-owner in VSQ order. Promotion arbitrates across owners by work-conserving round-robin. The arbiter picks between the per-tid promotion heads in round-robin order. The arbiter skips a thread with an unready head. The arbiter skips a thread with no parked entry. An unready or absent head never burns the promotion slot. Within an owner promotion reads the head candidate's slot by direct index. The promotion fire checks the slot first. The slot must be valid, tag-matched, live, and parked-derived. A failed check fires no promotion and takes no credits. After a promotion the candidate advances one position. The candidate then skips by the chunked walk. Each cycle examines at most `NsqWalkChunk` positions from the candidate. The skip passes placeholder holes, dead slots, released slots, and admitted slots. The skip stops at the oldest live parked holder or at the enqueue frontier. A lagging candidate delays promotion only. The lag is conservative. The same skip runs after dispatch writes and after a squash or retreat candidate reset. A promotion fires only when the running balance covers the selected head's `nsLsElem`. The take must also pass the floor-reserve term (§3.1 #2). The balance test is `avail ≥ selected-head.nsLsElem`. The post-take balance must cover every other thread's unmet floor. The balance is the remaining running `avail` after the dispatch pass. The STA and STD halves promote together. Credits are taken at the promotion edge through `reserve_credits`. The call key is `(tid, [(vsq_id, nsLsElem)])`. The draw comes from the same `avail`. One grant exists per cycle. The arbiter grants a single promotion head per cycle. This one-per-cycle rate is a named serialization. This one-per-cycle rate is accepted as the recovery rate only. Dispatch admission bypasses promotion when the own-thread head is empty. The common case therefore never pays it. No widened or per-thread grant exists. The pointer `psq_resv_ptr` advances past exactly that head. Each entry keeps its pre-decoded `nsLsElem` requirement without recomputation, with no partial promotion (§3.4 `psq_resv_ptr`).

A replayed store re-issues through W2 and W4 like a fresh dispatch, including promotion form. For a replayed AMO, the NSQ holder re-issues the load half via `execute_load` (W2) against the same held `lq_idx` (no second `enq_alloc`). It sets `pair_live` on the held VLQ entry (W18c) and enters LoadUnit s0 (`generation_alloc`, W6a) at zero PSQ credit. The marks stay latched in the entry. `amo_std_done` is clear until the re-STD accept.

**Retreat removal:** a `psq_resv_ptr` retreat logically cancels any promoted-unissued, dispatch-admitted unissued, or issued-non-draining entry in the retreat window. The PSQ window-cancel mask latches in the commit cycle (PSQ §3.1). Logical cancel is immediate at the mask bit. Physical cancel, credit return, and the W34 fan-out land progressively at walk arrival, at most `PsqWalkChunk` positions in each cycle (PSQ §3.0, §3.1). The arrival payment extinguishes the counter. A later order-8c `cancel_return` pays 0. The NSQ holder survives and re-promotes fresh (STA and STD together) on pointer re-advance, after walk arrival. The retreat re-parks the window by derivation. The head candidate resets to the oldest re-parked position, the victim position on a hit and the waiter position on an empty search. The chunked skip then resolves the candidate. A promotion head with a standing mask bit is unready: the arbiter skips that thread until the walk clears the bit. The walk arrival clears the VSQ entry's `executed`, `fault`, `validated`, and `link_head` before re-promotion (VSQ §3.3b). The PSQ per-key records clear at the same arrival (PSQ §3.1). Entries that began draining are excluded and drain normally.

**Rule 3 — backpressure.** Dispatch store backpressure follows §3.1 #2's conjunction and stall condition. The head term parks. The head term does not stall. No NSQ-full stall exists. The holder slot is the store's own VSQ position. The parent's `insert_store` `rdy()` for store uops reflects the dispatch gate `VSQ-free`.

**Rule 4 — sizing and derived state.** The size is `NSQSize = VSQSize`. The total is 128 at parity and 32 at the minimum. Block §2.2 is the single source of the value. The ring is partitioned per thread. One slice holds `VSQSize / NumEnabledThreads` slots. The slot index is the low `SQIdxW` bits of `vsq_id`. A shared ring is unsound. Two threads hold live entries with equal low bits. Partitioning loses no capacity. No holder outlives its VSQ entry. The per-thread live holders are bounded by the per-thread VSQ depth. Each slot stores `valid`, the full `vsq_id` tag, the Instruction reference, and `nsLsElem`. Every read compares the tag. A holder is live exactly under one conjunction. The slot is valid. The tag equals the read position. The VSQ entry is allocated and not marked. The position is not before `psq_cmt_ptr[tid]`. A live holder is parked exactly when `psq_resv_ptr[tid]` is before its `vsq_id`. A live holder is admitted exactly when `psq_resv_ptr[tid]` is not before its `vsq_id`. Release is the commit pointer passing the position. No release walk runs. No slot clear runs. A lagging published commit pointer extends liveness conservatively. Slot reuse follows VSQ dealloc. The dealloc implies drained. The true commit fold passed the entry. The entry stands outside every replay window. Overwriting the stale slot is safe. The tag compare rejects the stale slot before reuse. Dispatch writes at most `StoreInsertPorts` distinct slot indices in one cycle. A placeholder writes no slot.

**Rule 5 — holder form.** The slot holds the full Instruction object reference. The parent captures the reference at dispatch. The write lands at the slot of the store's own `vsq_id`. Replay reads the slot by direct index from the named `vsq_id`. The segment validation probe (rule 7) reads parked chunk fields at consecutive slot indices. The capture precedes the IQ entry free. Register ids are held. Register values are never held. Values re-read from the physical register file at replay. On promotion the uop issues through W2 and W4 like a fresh dispatch. The pass tid is the entry's owner tid. The VSQ entry already exists. No second VSQ allocation occurs. The entry holds no translated address. The entry holds no store data. Address and data recompute and re-read at replay. Neither value is retained.

**Rule 6 — liveness and release.** Post-commit per-uop drain frees credits on the store's commit (Block §6.4a step 5). That mechanism eventually promotes every parked uop. Head priority (rule 0) is the other half. The per-owner bound is fixed. The head's promotion window is bounded by the drain rate. The window is not bounded by its own thread's arrivals. Rule 0 claims no bound against the other thread's arrivals. A global park exists. The park condition is any thread's NSQ head parked waiting for credits. A parked per-tid head with the running balance below its pre-decoded credit need activates the park. A head candidate still skipping holes counts as a parked head for the park test. The lag activates the park conservatively. The lag never spends the head's claim in another thread. Under the park all following store dispatches park too, in all threads. No dispatch admission takes credits while the park is active. Credits are spent only through the round-robin promotion (rule 2). The park covers store dispatch admissions only. Loads take no PSQ credits. Loads are not blocked. Placeholders never trigger the park. A placeholder's credit need is zero. No deadlock exists. Promotion and drain continue under the park. Parked heads promote one per cycle. The park lifts when no thread has a credit-blocked parked head. Release is derived from the commit pointer (rule 4). A holder is dead-derived when `psq_cmt_ptr` passes the entry. No drop action runs. The derivation has no holder-presence conjunct. The search window (W, psq_resv_ptr] never reaches a released store. The window invariant holds. Every unreleased store in the search window holds a surviving NSQ entry. The over-reserve threshold cross-reference is §3.1 #2 and PSQ §3.0.

**Rule 7 — segment chunk validation probe.** A parked segment-store uop is one whose chunk is the thread's ROB-head store chunk. Such a parked segment-store uop validates without promotion, unless a chunk position holds a standing window-cancel mask bit (PSQ §3.1). That chunk waits for walk arrival. It validates on the fresh run. The parent re-issues its STA half in validate form (translation enumeration only, no `write_addr`, no credit draw, no data half). StoreUnit fires `set_validated` (VSQ §1.1). The chunk leg names the chunk range `[base, base + nf + 1)`. One range broadcast set validates each fault-free entry in the range. A faulting entry takes no set. It sets its VSQ `fault` bit and offers the detail to the per-thread fault detail record, oldest fault wins (VSQ §2). At most `nf` parked fields probe per chunk, in field order. Ordinary scalar STA completion validates on the enumerated scalar leg of the same call. The scalar leg width is `storeAddrPorts`. No producer throttle exists. A redirect or TLBI epoch change clears `validated` only in the cancel range, extended to an ungranted chunk start (§3.9). The epoch clear does not reach an authorized chunk. An ungranted chunk revalidates before any grant. This breaks the credit cycle: admitted fields wait for validation, parked fields validate without the credits their drain would free.

Squash pointer rules are fixed. No NSQ entry drops. No tail rewinds. VSQ allocation is forward-only across squash. A rewound tail would misplace re-dispatched stores. Squashed holders die by derivation through the VSQ `marked` bit. Section §3.2 order 7b states the one pointer action. A head candidate inside the squashed range resets to the VSQ enqueue frontier. The reservation pointer re-bases by the I19 minimum rule. The rule is frontier := min(frontier, redirect_boundary), in VSQ-id space, per tid. The pointer skips dead entries as the pointer advances. The commit pointer needs no re-base. The commit gate reads the recomputed fold with no recovery rule.

### 3.7 Load marks in the VLQ entry

The parent is the sole dispatch router. The parent computes the marks at the dispatch edge. The VLQ entry latches the marks. Block §3.6 assigns the carrier to the VLQ entry. No separate pending table exists. This section states the latch site, the read edge, the pair edges, and the W46 free duty.

1. **State.** The state is the VLQ entry's mark fields (VLQ §2). One entry stands for each in-flight load uop. The count is bounded by `VLQSize`. The fields hold no address. The fields hold no data. The fields are routing state in the queue entry. The fields live for the entry's lifetime. A cancel-marked entry's marks read dead through the `marked` bit. No invalidation walk runs. An AMO load half holds past completion until the W38 release. The marks live that long too. Overlap with the old table form is deleted. The `valid` field derives from `allocated ∧ ¬marked`. The index is `lq_idx`. The fields `rob_idx`, `isvec`, and `fs_idx` are entry fields already. The fields `uop_idx` and `mb_index` ride the IQ dispatch echo (W1g).
2. **Latch site.** The latch is W18a on the W1b `enq_alloc` call. The parent decodes from the frozen insert payload plus two dispatch-time products. The product `sq_snap` is the instruction's pre-own-reserve VSQ allocation frontier. The parent samples `sq_snap` before this instruction's own SQ and LQ halves reserve. W1a allocates the SQ half first. The SQ half's VSQ id presents as `amo_sq_phys_idx` on the load request. The product `ss_dep` is the W1c `check_inst` echo. The field `aq_class` decodes from `is_atomic` and `is_acquire`. The field `strictly_ordered` is the frozen flag. The field `force_virt` and the field `load_execute` come from the insert payload. No dispatch-time register value is used. No re-promotion latch exists. A re-promoted AMO load half keeps its entry and its marks (point 8).
3. **Read edge.** The read edge is W18b, the VLQ `entry_marks(tid, lq_idx)` read (VLQ §1.2). Reads are combinational and keyed by `lq_idx`. LoadUnit `amo_pending` reads `amo_sq_phys_idx`, `amo_std_done`, and `pair_live`. LoadUnit §3.3 #1's gate reads `sq_snap`, `ss_dep`, `aq_class`, `aq_ref`, and `strictly_ordered`. The gate serves the scalar path and the vector path alike. StoreUnit's AMO-pair reach reads the same entry. LoadUnit s0 reads `force_virt` and `load_execute` at first issue. The read publishes through the §1.2a mesh row 1.
4. **Carrier reason.** The dispatch and execute boundary keeps the `VecLSQUop` payload shape-only. The marks are not frozen insert arguments. A dispatch-latched entry field set is the only correct carrier. The same entry carries the AMO pair transport. The parent sets `amo_std_done` through W18c at one edge. The edge is the SQ half's STD accept transit through the parent routing. The accept names a `vsq_id`. The parent reads that VSQ entry's `amo_pair_lq_idx` by direct index and names the load entry in `set_amo_std_done`. No match scan runs. LoadUnit's STD gate (§3.3 #1 there) reads the mark through `amo_pending`. The atomic's load half does not start its read until `rs2` is resident in the SQ half's entry (StoreUnit §3.3 #3). The mark is pair state. The mark dies with the entry.
5. **Squash.** The squash is §3.2 order 7c. No clear walk runs. The order 1 VLQ mark kills the entries in range. The marks die by derivation. The index `lq_idx` reuses only after the dequeue advance passes the marked entry. A new uop therefore never reads a dead uop's marks. No leak exists. The entry count is the VLQ count.
6. **W46 free duty.** No custody queue stands. The free duty has three states for each fault record: stamped, pending, and freed. Exactly one state is the free source at each time. **Stamp.** The dispatch router stamps the sibling-0 ROB entry (Block §3.1). The stamp carries `fs_idx` and `sib_total − 1` at the sibling-0 accept (Block §3.1). The stamp width is `valid` plus `IdxW(FaultRecordEntries)` plus 6 bits for `sib_total − 1`. Younger sibling entries carry no stamp. Regenerated suffix entries carry no stamp. While sibling 0 is unretired, the stamp is the only free source. **Pending.** The sibling-0 retire presentation captures `state_w46_pending[tid]` (§2) with the stamp `fs_idx`. The capture retires the stamp as a free source in the same edge. `release_rob_idx` is the sibling-0 `rob_idx` plus `sib_total − 1`, in extended `rob_idx` space. Retire is in order for each thread, so at most one vector load is partially retired and one register is sufficient. The register fires the W46 free and clears when the authoritative retire head passes `release_rob_idx`. The advisory `retire_pos` is never the compare operand. Retire-batch exit events process in program order as a sequence: a fire precedes a capture in the same batch. A whole vector load inside one batch captures and fires in that order. Several whole vector loads in one batch fire several frees. The several frees are in the one vec call. **Whole squash.** A squash boundary at or before sibling 0 kills the whole instruction. The ROB squash walk presents the sibling-0 stamp. The presentation is atomic with the walk `reclaimed` mark, or the walk backpressures on parent acceptance. The `fs_idx` presentation is exempt from any walk `can_commit` gate: a squashed sibling 0 that never issued still presents its stamp. The parent fires the free from the stamp. A delayed walk fire is safe. No other arm fires for an unretired sibling 0. The record does not re-allocate before the presentation. **Fault-retire and interrupt.** The head is sibling 0 or a younger sibling. A sibling-0 head fires from the stamp. A younger-sibling head fires from the pending register and clears it. The trap squash boundary excludes the head, so no second fire stands. **Partial squash and truncation.** A boundary inside the sibling range presents no stamp. The pending register fires when the head passes `release_rob_idx`, after the surviving prefix commits and the killed tail drains. The fire is later than the last surviving sibling commit and never earlier. An undisturbed-tail truncation takes the same delayed form: no carrier event stands, and the tail entries carry no stamp. An agnostic tail retires every sibling and fires at the last sibling retire. **Detail-loss re-latch.** The re-latch squash boundary names the younger instruction's sibling 0. No younger uop retires before the older disposition, and that proof covers the re-latch target's sibling 0. The boundary therefore names a live, unretired entry. The walk therefore presents its stamp. **Split-replay capture.** A capture with a non-empty surviving prefix enters the awaiting-regeneration state (MergeBuffer §3.6). An ordinal-0 nuke is a whole kill, not a capture: the walk presents the stamp and the refetch allocates a fresh record. The continuation record holds `cont_fs_idx` and the release state until the pending register captures them. A capture notice (W51) sets `awaiting_regen` on a pending register that names the same `fs_idx`. The awaiting state disables the release compare. At a sibling-0 retire presentation whose stamp names `cont_fs_idx`, the parent reads the continuation capture state (mesh row 24). At a sibling-0 retire presentation whose stamp names `cont_fs_idx`, an incomplete regeneration captures the pending register in the awaiting state. At a sibling-0 retire presentation whose stamp names `cont_fs_idx`, a complete regeneration captures `cont_release_rob_idx` as the release index. A release notice (W52) re-targets an awaiting pending register to the regenerated last sibling and clears the awaiting state. A second capture re-enters the awaiting state by the same notice. A whole kill before sibling-0 retire fires from the stamp and cancels the continuation (MergeBuffer §3.6). A whole kill of the regenerated suffix after sibling-0 retire is a partial kill of the instruction. It fires by the pending head-pass, never by the walk. **Reset and thread exit.** Reset clears the pending register with no fire. The pool invalidates as a whole. Thread exit fires a standing pending free. Thread exit then clears the register. **Reliance.** The pending fire at the last sibling retire rests on the MergeBuffer custody claim. No sibling retires while its retry cflow is unsettled. No sibling retires while its fault disposition is unsettled. The custody claim stands at MergeBuffer §3.4 #6a, #9. **External conformance.** Commit, ROB, and the dispatch router present the exit events for each thread. The presentation is in program order for each thread. The exit events are retire-batch sibling-0 stamps with `sib_total − 1` and squash-walk sibling-0 stamps. The remaining exit event is the fault or interrupt head stamp. No Commit, ROB, or Dispatch file changes in this landing. The presentations are owed on those sides. Commit never calls W46. **State table.** The awaiting state is a
sub-state of pending, not a fourth free source.

| State | Free source | Exit event | Next state |
|---|---|---|---|
| stamped | sibling-0 ROB stamp | sibling-0 retire presentation | pending |
| stamped | sibling-0 ROB stamp | whole-squash walk, fault or interrupt head | freed |
| pending | `state_w46_pending[tid]` | retire head passes `release_rob_idx` | freed |
| pending, awaiting | `state_w46_pending[tid]`, compare disabled | W52 release notice | pending |
| pending | `state_w46_pending[tid]` | W51 capture notice | pending, awaiting |
| pending | `state_w46_pending[tid]` | younger-sibling fault or interrupt head, thread exit | freed |
| freed | none | record reallocation under a new stamp | stamped |

The release index is inclusive. `release_rob_idx` names the last
sibling itself. The head passes it only after that sibling retires.
A head equal to `release_rob_idx` has not passed it. A whole vector
load in one retire batch captures and then fires inside that batch
sequence. Each vec item carries its own `tid`. The pending register
is per thread, so one thread holds at most one pending free. A
presentation source backpressures past the vec width
`max(commitWidth, SquashWidth)`. No free drops. Reset clears the
pending register and fires nothing. The fault-record pool invalidates
as a whole at reset, so no stamped or pending duty survives reset.
**External presentations.**

| Presenter | Event | Payload | Order |
|---|---|---|---|
| dispatch router | sibling-0 accept | stamp `fs_idx`, `sib_total − 1` | dispatch order |
| Commit and ROB | retire batch | sibling-0 stamps in the batch | program order, fire before capture |
| ROB squash walk | whole squash | sibling-0 stamp, atomic with `reclaimed` | walk order, backpressured |
| Commit | fault or interrupt head | head stamp, or the pending register | head only |
7. **Identity resolution.** The pair `(rob_idx, uop_idx)` resolves to `lq_idx` exactly once (W21). The store side has `vsq_id_of(rob_idx, uop_idx)` (VSQ §1.3) as the identity seam. That seam is not a squash resolver. On the load side the resolution rides the IQ dispatch echo (W1g) and the `execute_vec_load` payload (W2). No VLQ `lq_idx_of()` export exists. The entry marks carry no identity copy. The read surface is W18b (point 3). This point adds no second read surface. Operand values never ride the marks. The values `base_vaddr`, `stride`, `idx_operand`, and `vma_mask` are register-sourced. The values reach the coalesce stage on the execute port. ReadOperand Phase A reads the values.
8. **Replay-free kill.** The handler runs on `replay_free(tid, vsq_id)` receipt (W34, second listener, at PSQ §4 step 4). A window-cancel receipt lands at walk arrival (PSQ §3.1). The AMO load-half kill and the `pair_live` clear therefore lag the mask latch by the walk span. The lag is bounded by the chunk count. The load half re-issues on re-promotion and overwrites its destination. No atomic drain stands before that re-issue: the store half holds no `canWB` in the window. Step (i) reads the VSQ entry keyed by `vsq_id`. The read takes the paired load index from `entries[i].amo_pair_lq_idx`. That field latches at the dispatch carve (VSQ §2, VSQ §3.1 #2). No associative search exists. No separate reverse map exists. A victim with no AMO matches nothing. The handler is then a no-op. Step (ii) clears `pair_live` and `amo_std_done` on the held VLQ entry through `set_pair_live` (W18c). The marks stay latched. No presenter reads the marks in the replay window. The LRQ entry dies at step (iii). Step (iii) fires `replay_kill(tid, lq_idx)` to the LRQ only, in the same pass. The call `replay_kill` is parent-internal. The call carries no W-row. The VLQ entry is not killed. A live load half keeps its original `lq_idx`. Step (iv) states the re-promotion. The NSQ holder re-issues the load half through W2 (§3.6 rule 2). The parent sets `pair_live` through W18c at that edge. `amo_std_done` stays clear until the re-STD accept sets it (point 4). Step (v) states a non-case. No completed-load-half corner exists. The entry holds past completion. The entry is still live at replay-free. The read in step (i) matches. The re-issue always keeps the same `lq_idx`. No fresh index is ever taken.

### 3.8 Memory-type matrix (summary)

This section states no gate of its own. This section is a summary only. The home governs where the summary and a home disagree.

| Class | Loads | Stores |
|---|---|---|
| Cacheable | No diversion exists. No commit gate exists. The path is the ordinary pipeline path. A line-crossing load splits into two cflows (LoadUnit §3.1 #1). | The drain is ordinary. Eligibility is the retire mark `canWB`. Eligibility is never commit (PSQ §3.5). |
| Plain NC, not an LR | No diversion exists. The load does not wait (LoadUnit §3.2 #5, LRQ §3.3's scope). The load is one cflow. The load makes one `dcache_load_pa_req` per attempt. A non-accepted attempt latches `C_DM`. The attempt re-issues under the channel-ready gate (LRQ §3.2, LRQ §3.3). A page-crossing NC access executes only when both pages are NC (LoadUnit §3.2 #6). | No gate exists. NC is handled as cacheable for visibility. The store drains on the same retire mark. A page-crossing plain NC scalar store is two cflows, one per line. Each cflow classifies on its own page. An NC SC's beat carries `excl` on the uniform drain path. Its verdict and completion arrive post-commit on the drain Comp (PSQ §3.5, StoreUnit §3.4, W42). |
| NC LR | Diversion occurs at s1, on the same edge as the device class. The commit mark alone gates the load. No drain term exists (LRQ §3.3). Its `excl=1` read issues only post-commit (LoadUnit §3.9). | — |
| IO/device | Diversion occurs at s1 to the LRQ as a commit-gated pending entry (LoadUnit §3.2 #5). The load is a candidate only under two conditions. Its `committed` mark is set. The drain frontier passes its `sq_snap` (LRQ §3.3). Exactly one access occurs, post-commit. A page-crossing device access faults at s1 (LoadUnit §3.2 #6). | The drain path is uniform (PSQ §3.5). A faulted NC/IO drain completion emits the `nc_store_comp` async record (Block §3.8). |

Forwarding is not a gate. A younger load's forward query against a type-blocked older store is disposed by the query's own class. A memory query takes the `C_SMF` replay. A device query takes `miss` (PSQ §3.3).

### 3.9 Split vector-store replay continuation (LSQ-12, human-ruled 2027-01-01)

**Context.** A vector store dispatches as several uops.
The uops carry ordinals 0 to `sib_total − 1` in `uop_idx`.
Example: one instruction has 8 store uops, ordinals 0 to 7.
A squash boundary falls after ordinal 2.
Ordinals 0 to 2 survive the boundary.
Ordinals 3 to 7 die at the boundary, dispatched or not.
The surviving prefix may already have retired.
The surviving prefix may already have drained bytes to memory.
Replay from PC plus instruction length skips ordinals 3 to 7.
Complete re-expansion repeats ordinals 0 to 2.
A repeated prefix is wrong after a prefix drain.
A repeated device prefix is a second side-effecting access.
The correct form regenerates ordinals 3 to 7 only.
The frontend regenerates the suffix as ordinary dispatch.
The LSQ does not re-execute the instruction.
The parent register supplies the boundary state to the frontend.
The regenerated suffix then takes ordinary LSQ admission.

**Home.** The home is `state_store_continuation[tid]` (§2).
One register stands for each thread.
Capture squashes every younger instruction of the thread.
Regeneration occupies dispatch before new thread dispatch.
Two pending captures for one thread therefore cannot stand.
A re-capture of the same instruction replaces the register.
No continuation pool stands.
The MergeBuffer record stays load-only (MergeBuffer §3.6).
No `fs_idx` names a store continuation.
Store fault detail stays in the VSQ record (§3.9 point 3).
Pinning sibling 0 in the VSQ is not the form.
Sibling 0 may retire, drain, and free before capture.

**Chunk authorization (LSQ-53).**
Context: a segment chunk can exceed PSQ capacity.
Parked fields validate by probe (rule 7, §3.6).
Admitted fields can then grant and drain.
A later cut inside that chunk is unsafe.
The drained field has no VSQ entry to join.
A regenerated suffix can repeat a device effect.
A late fault can restart at the chunk start.
That restart can also repeat the drained field.
Purpose: make the chunk indivisible at authorization.
The rule moves the cut, not the drain.
Physical drain can take many cycles.
No globally atomic vector store is promised.
Another hart can observe a partial chunk.
Younger same-thread order keeps VSQ order.
Fence order keeps the response certificate gate.

A segment chunk is `nf + 1` field uops.
The fields share one `chunk_idx` and one `nf`.
The fields hold consecutive `uop_idx` ordinals.
The fields hold distinct consecutive `rob_idx` values.
The fields hold consecutive VSQ positions.
Authorization is the first `set_can_wb` grant.
The grant names any one field of the chunk.
The producer is the VSQ grant walk (VSQ §3.2).
The sources are retire, head grant, and trap grant.
Consumers are Commit, ROB, Rename, and IQ.
Consumers are also VSQ, PSQ, and the MMU epoch.
Timing: authorization lands at the grant edge.
No drain beat of the chunk accepts before it.
Drain requires `canWB` (PSQ §3.5).
Lifetime: `canWB` is the authorization evidence.
The evidence stands until the chunk is safe.
Chunk-safe means every field holds `canWB`.
For the ordered form, activation is chunk-safe.
Activation requires every field `canWB` (StoreUnit §3.5a).
After chunk-safe, drain and responses can continue.
The cut can then stand at the chunk end.

No first grant stands unless five terms hold.
Term 1, present: every field is dispatched.
Every field is allocated and unmarked.
Every NSQ holder stands at its VSQ position.
Term 2, final checks: every field is validated.
Each `validated` bit is set.
Each `fault` bit is clear.
Validation enumerated each active element.
Validation checked address and permission.
The probe uses the STA command and privilege.
The probe uses the STA translation context.
Term 3, non-speculative: the grant source proves it.
Retire proves the field commits in order.
Head grant proves the instruction is ROB head.
Trap grant proves the chunk is below the fault.
No older redirect can still cut the chunk.
No older fault can still cut the chunk.
No older serialization can still cut the chunk.
Term 4, reserve to finish: the finish path is held.
Parked fields are the oldest parked fields.
Own-head and global park stop younger credit takes.
The per-thread floor is `MaxFlowNum` credits.
Each field needs at most `MaxFlowNum` credits.
Granted fields drain and free credits in order.
Promotion then takes parked fields in VSQ order.
No field needs simultaneous PSQ residency.
The ordered form holds its group reservation.
That reservation is `nf + 1` `vstd` records.
Source registers stay held until disposition.
Term 5, no same-cycle cut: the cut wins.
Cancel marks land before the retire walk.
A marked field takes no grant in that pass.

Before authorization, a cut can round down.
A boundary inside the chunk rounds to its start.
The whole chunk cancels with the killed suffix.
The frontend regenerates the whole chunk.
No field holds `canWB` before authorization.
No field has retired or drained.
That statement is an assert at capture.
Epoch clear covers the whole ungranted chunk.
Epoch clear clears `validated` and probe `fault`.
The regenerated chunk validates again.
After authorization, no cut stands inside the chunk.
Interrupt, redirect, and TLBI cuts defer.
The deferred boundary is the chunk end ordinal.
The boundary is the first ordinal after the chunk.
Deferral ends at chunk-safe.
A presented intra-chunk cut is illegal.
Capture does not repair that presentation.
The presenter must re-present at the chunk end.
Rollback state moves as one cut.
ROB, Rename, IQ, VSQ, and PSQ use that cut.
No partial rollback state stands.

Fault before authorization traps at chunk start.
Trap `vstart` keeps the chunk form (VSQ §3.2 #3).
No byte of that chunk has drained.
Fault after authorization is not a precise fault.
Final checks and serialization exclude it.
A late precise fault offer is an assert.
A drain response fault is asynchronous.
That fault uses `nc_store_comp` (Block §3.8).
That fault causes no `vstart` restart.
That fault causes no chunk regeneration.
A fault in a later chunk traps there.
The authorized chunk is below that `vstart`.
The authorized chunk completes its drain.

TLBI before authorization clears the chunk epoch.
The whole ungranted chunk revalidates.
TLBI after authorization defers to chunk-safe.
The epoch clear does not reach the chunk.
The `validated` bits stand through issue.
Parked-field STA completes under that context.
Probe validation is binding only under this rule.
If the MMU cannot defer the invalidation, stop.
Authorization must wait for serialization then.
No grant stands on a non-binding probe.
`tlbi_sync_comp` waits for chunk-safe.
Existing sync conditions then govern (Block §6.7).
A younger serialization effect orders after disposition.
Its speculative execution changes no chunk context.

A second cut before authorization re-captures.
Capture rounds to the same chunk start.
`attempt` increments at that re-capture.
A second cut after authorization coalesces.
All deferred cuts take the chunk-end boundary.
The oldest deferred disposition wins.
A cut after chunk-safe is ordinary.
Capture then starts at or after chunk end.
Interrupt latency has no fixed cycle bound.
The form is remaining chunk work plus drain.
Remaining work is at most `nf + 1` fields.
Each field holds at most `MaxFlowNum` cflows.
Ordinary drain takes `DcacheWritePorts` beats.
Ordered drain takes one beat in each cycle.
Ordered beats also wait for each response.
Credit, data, walk, and response waits add latency.
Those waits need existing fairness assumptions.
Interrupt also keeps the drain gate.
The gate is `!iew_has_stores_to_wb[tid]`.
That count can fall between chunk fields.
Commit deferral covers that gap.
The LSQ count alone does not prove deferral.

Example: `nf = 7`, chunk 2 is ordinals 16 to 23.
A boundary at 18 before authorization rounds to 16.
Fields 16 to 23 cancel and regenerate.
Field 16 then validates with fields 17 to 23.
The first grant to field 16 is authorization.
Field 16 can drain and free its VSQ entry.
A boundary at 18 after that grant defers.
Fields 17 to 23 grant in VSQ order.
The cut stands at ordinal 24 at chunk-safe.
Fields 18 to 23 do not regenerate.
Field 16 does not drain a second time.
A TLBI after the field 16 grant also defers.
No field revalidates under a new mapping.
No translation fault in field 20 can arise.
Only an asynchronous drain fault can arise.

External conformance: Commit selects legal cuts.
ROB and Rename hold chunk state to chunk-safe.
IQ holds unissued fields to chunk-safe.
The frontend regenerates whole ungranted chunks.
The MMU defers TLBI epoch to chunk-safe.
No Commit, ROB, Rename, IQ, or MMU file changes here.
Those cut and epoch forms are owed there.
A zero-participation chunk has no drain effect.
Authorization is vacuous for that chunk.
An `nf = 0` chunk is one uop.
Its grant is already indivisible by `canWB`.

1. **Capture.** Fan-out order 1b classifies the boundary (§3.2).
   The boundary must fall inside a split vector store.
   The surviving prefix must be non-empty.
   No surviving prefix uop may hold an executed fault.
   An executed fault is a set `fault` bit with `executed` set.
   Capture then latches the register in the mark pass.
   The ROB or Decode template source presents the template.
   The source also presents `vl`, `vstart`, `nf`, and `sib_total`.
   The source also presents the sibling-0 `rob_idx`.
   The register latches that value as `owner_base_rob_idx`.
   The register sets `next_ordinal` to the first killed ordinal.
   The register increments `attempt` at each capture.
   The surviving prefix is the ordinals below `next_ordinal`.
   No surviving-ordinal map stands.
   An ordinal-0 boundary is a whole kill, not a capture.
   A whole kill captures nothing.
   External conformance: the template source survives prefix retirement.
   The source presents the same facts for a regenerated sibling.
   No template latches at sibling-0 dispatch.
   **Segment chunk form.** Segment dispatch is chunk-major (Block §3.5(a)).
   A boundary inside a chunk rounds `next_ordinal` down.
   The rounded value is the chunk-start ordinal.
   Example: fields 0 and 1 of chunk 2 survive.
   Fields 2 to 7 of chunk 2 die at the boundary.
   Capture sets `next_ordinal` to the chunk 2 field 0 ordinal.
   The surviving fields of chunk 2 cancel with the suffix.
   Fan-out orders 2 and 3 extend to the chunk-start position.
   Their chains, credits, and NSQ holders die by existing paths.
   Each credit returns exactly once by those paths.
   Rounding applies only before chunk authorization.
   No field then holds `canWB`.
   No field has retired or drained.
   A `canWB` field at capture is an assert.
   That presentation cut an authorized chunk.
   Capture sets no partial-chunk `next_ordinal`.
   Regenerated fields never join a drained field.
   The whole regenerated chunk validates again.
   Example: `nf = 7`, chunk 2 starts at ordinal 16.
   A boundary at ordinal 18 rounds to 16.
   That rounding stands only before authorization.
   With field 16 drained, no capture stands at 18.
   The cut defers to ordinal 24.
   Fields 18 to 23 do not regenerate.
   A boundary inside chunk 0 can round to ordinal 0.
   That capture is not a whole kill. The pre-round prefix
   is non-empty, `valid` sets, and regeneration uses the
   template. A whole kill is a boundary at or before
   sibling 0 before any rounding.
   Regenerated chunk fields take consecutive fresh VSQ positions.
   The fields keep the original `chunk_idx` and field order.
   The range validation form therefore stands unchanged.
   **Faulting prefix.** An executed prefix fault blocks capture.
   A blocked capture clears a standing `valid` register.
   The frontend stream for that register cancels by `attempt`.
   The instruction then takes the trap disposition at the head.
   The killed suffix does not regenerate before that trap.
   Architectural resume re-executes from the trap `vstart`.
   A probe fault alone does not block capture.
   A probe fault is a set `fault` bit with `executed` clear.
   The redirect epoch clears that fault in the same fan-out.
   The regenerated chunk revalidates after regeneration.
   A live fault then re-latches by the ordinary probe form.
2. **Regenerate suffix only.** The template is opaque to the LSQ.
   The LSQ stores and presents the template bits only.
   The frontend defines the template contents.
   Expansion facts other than `vl`, `vstart`, `nf`, and
   `sib_total` ride the template. The captured `vstart` is
   original expansion context. The captured `vstart` is not
   the suffix start. Element ranges derive from each ordinal
   with the original `vl` and `vstart`. The frontend does
   not reset `vstart` to zero for the suffix. The frontend
   does not skip by `vstart` a second time.
   The parent presents one tuple while `valid` stands.
   The tuple is `(tid, template, vl, vstart, next_ordinal, attempt)`.
   The tuple also carries `sib_total` and `nf`.
   The frontend re-expands from `next_ordinal` only.
   The frontend does not refetch the whole instruction.
   Each regenerated uop re-runs Rename from architectural sources.
   Each regenerated uop takes a fresh ROB entry.
   Each regenerated uop takes a fresh VSQ and NSQ identity.
   Each regenerated uop reserves fresh PSQ credits.
   Admission is the ordinary conjunction (§3.1).
   NSQ parking is the ordinary form (§3.6).
   The `uop_idx` of a regenerated uop is its ordinal.
   The `sib_total` value is the original sibling count.
   Surviving prefix uops do not re-dispatch.
   Their mappings, PSQ chains, and drained effects stand.
   No new instruction of the thread dispatches first.
   The parent observes regenerated dispatch accepts in ordinal order.
   Acceptance means dispatch admission takes the regenerated
   uop. Acceptance includes an NSQ-parked store uop.
   Acceptance does not mean NSQ promotion or STA issue.
   Each regenerated accept carries the presented `attempt`.
   The parent matches accepts by thread, `attempt`, and
   expected ordinal sequence. Acceptance of ordinal
   `sib_total − 1` clears `valid`.
   Stale trace or IQ work cancels by `attempt` mismatch.
   The attempt form matches the load continuation bound.
   Neither PC plus length nor complete re-expansion is legal.
3. **One disposition.** The instruction has one architectural disposition.
   Prefix uop retirements are internal progress only.
   Regenerated uop retirements are internal progress only.
   Architectural retirement stands at the last sibling retirement.
   The last sibling is ordinal `sib_total − 1`.
   That sibling is original or regenerated, by the boundary.
   The ROB `uop_idx` and `sib_total` form joins the disposition.
   The parent register is not the disposition carrier.
   The register may clear before the last sibling retires.
   A later capture may then reuse the register.
   A faulting sibling traps at the ROB head instead.
   VSQ `state_fault_detail[tid]` holds the fault detail.
   Trap `vstart` keeps the chunk form (VSQ §3.2 #3).
   A suffix fault after regeneration traps by that form.
   The trap boundary then kills the younger suffix.
   No second architectural retirement or trap stands.
   External conformance: Commit counts the disposition once.
   Commit reads the ordinal form on original siblings.
   Commit reads the same form on regenerated siblings.
4. **Second nuke, whole kill, reset.** A second boundary may fall inside the suffix.
   Before full suffix acceptance, capture re-runs at order 1b.
   The new `next_ordinal` is the new first killed ordinal.
   Segment rounding applies again at the new boundary.
   Rounding stands only before chunk authorization.
   An authorized chunk defers the cut to its end.
   The prefix then holds original and regenerated survivors.
   `attempt` increments again at the re-capture.
   After full suffix acceptance, a fresh capture runs instead.
   The template source presents the facts at that nuke.
   A boundary at or before sibling 0 is a whole kill.
   The whole kill clears `valid` and regenerates nothing.
   The frontend refetches the whole instruction.
   No prefix entry holds `canWB` at a whole kill.
   Retire, trap grant, and head grant each imply a later boundary.
   Capture therefore never cancels a `canWB` entry.
   Reset clears `valid` with no presentation.
   Thread exit clears `valid` and cancels the frontend stream.
   **External conformance.** ROB and Decode present capture facts.
   The frontend regenerates from `next_ordinal`, not from PC.
   Rename re-renames suffix sources at the restored boundary state.
   Commit takes one disposition by the ordinal form.
   No ROB, Decode, Rename, or Commit file changes here.
   Those presentations and forms are owed on those sides.
   The presentation tuple has no new LSQ port in this landing.
   The frontend port form is owed with that conformance.

## 4. Timing and Layers

### 4.1 CL layer mapping

| Concern | Layer or site |
|---|---|
| External CalleeIfcCL intake | Layer 1 buffers |
| Routing, arbitration, fan-out, all CallerIfcCL outputs | `@update_once` (Layers 2–4) |
| State commit | `@update_ff` (Layer 5). The committed state is `state_recovery`'s `recovering` condition (§4.2), status latches, the sticky violation and class-pending bits, `state_nsq`, `state_redirect_rob_idx` (§2), and `state_w46_pending` (§3.7). No credit flip-flop is committed here. The `PSQCredits` counter is the PSQ's `free_credits`. The parent reads the counter combinationally. The parent never commits the counter. |
| Child state | The children's own `@update_ff`. The parent never mutates child state directly. Children expose CalleeIfcCL. The parent calls that interface. |

### 4.2 Recovery staggering

The parent writes the mark to every child in the one `@update_once` pass of §3.2. The pass is one cycle. No step sequence exists. The condition `state_recovery[tid]` clears in the cycle the marks are written. Marks written implies `recovering` clears. The clear is one event read at three points. The three points are the flip-flop write in the mark cycle and the visible clear in the next cycle. The third point is re-admission in the cycle after the mark pass. No site's timing differs. During the single recovering window inserts NACK. The method `rdy()` is false in the window. Execute and commit calls are buffered. Buffered calls apply after recovery. Responses apply normally. Physical frees and their credits drain asynchronously behind the mark. No completion-counter handshake exists. No dispatch gate waits on a free. Allocation is forward-only behind the marked entries. Admission never waits on a free. Eventual physical free is a liveness property. Exit returns the condition to None.

A nuke is a squash plus a refetch. A nuke is a fresh dynamic instance with a fresh LRQ entry. The stored-VA replay is the live-entry LRQ kind only (LRQ §3.2a).

### 4.3 Per-cycle phase ordering

The order is `@update_ff` first, then `@update_once`. In `@update_ff` children commit, the recovery condition advances, and status latches commit. In `@update_once` status aggregation reads committed state, violation arbitration runs, this cycle's buffered inputs route, and CallerIfcCL outputs fire. A same-cycle hazard rule holds. A store committed at edge N is visible to `bc_contribution` at edge N+1's `@update_once`. The rule holds by construction for the backward bus (§3.4).

### 4.4 Operation latencies

| Operation | Latency |
|---|---|
| insert → child reservation visible | 1 cycle (edge commit) |
| NSQ head → promotion | The latency is bounded by the credit-drain rate, not by arrivals (rule 0's priority, §3.6). A younger store is admitted only when its own thread has no NSQ head. The own head's claim on freed credits cannot be taken from the head. The promotion itself is one edge (§3.6 rule 2). Credits are taken through `reserve_credits` at the promotion edge. Credits draw from the running `avail`. |
| squash → children marked and inserts re-admitted | 1 cycle for the mark pass (§3.2). Every child is marked in the one pass. The condition `recovering` clears in the next cycle. Dispatch resumes forward-only behind the marked entries. The PSQ clean walk, physical frees, and credits drain asynchronously behind the mark. None of them gates admission. |
| violation detection → `violation_signal` asserted | Same cycle (Layer 4). The signal is sticky until ack. |

## 5. Scope Limits

- No Sbuffer exists in the LSQ. No O3-to-PL2 wiring exists. No Uncache queue exists (Block §0 I10, I11). Drain is direct PA and TB-served. The L1D-owned Sbuffer is not an LSQ structure. The parent consumes only its `sbuf_empty` status (§3.4).
- No UnalignQueue exists. No cross-line store special case exists. A scalar store across a 64 B line is two ordinary cflows under one VSQ entry. Each cflow has its own line PA. Each cflow has its own `memoryType`. Each cflow is forwardable. Each cflow is RAW-checkable. The cflows link with the low line as the head. The issuing pass presents the low line first. The low side arrives first and appends as the link head. The drain order is the VSQ link-list order. The pair drains low line first. No parent-side sequencer is needed. The parent holds no `uq` or `uq_pending` state. The parent routes no high-side `translate_req` `is_frag1` pass. Each cflow classifies independently at STA on the one `translate_req` wire (§1.3).
- Partitioning is fixed. The VLQ, the VSQ, the NSQ ring, and per-thread control stay per-thread. The PSQ, LRQ, RAR, RAW, MergeBuffer, and the unit pipelines are shared single instances. The field `tid` is an entry field or a pass field on the shared instances. The values `lq_idx` and `vsq_id` stay per-thread values. The value `lrq_idx` is global.
- The parent performs no data-path computation. The parent performs no forwarding. The parent performs no address math. The parent performs no mask merging. Those functions live in LoadUnit, StoreUnit, PSQ, and MergeBuffer.
- No bus side-effect modeling exists (Block §0 I11). An IO/device load waits in the LRQ until its `committed` mark is set and the drain frontier passes its `sq_snap` (LRQ §3.3). The load issues one access post-commit. Plain NC does not wait (discriminator is PMA side-effect, not `¬isCacheable`).
- No `preCommitPtr` exists. No pre-commit drain exists anywhere.
