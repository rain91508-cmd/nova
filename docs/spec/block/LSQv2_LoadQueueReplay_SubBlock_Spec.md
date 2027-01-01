# LSQv2_LoadQueueReplay (LRQ) — the load's per-cflow physical structure + retry scheduler — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Decisions in Force. 1. Interfaces (1.1 CalleeIfcCL. 1.2 Status reads. 1.3 Output. 1.4 CallerIfcCL Outputs). 2. Internal State. 3. Functionalities (3.1 Birth at generation and enqueue at s3. 3.2a The visibility frontier. 3.2 Blocking initial values and wake conditions. 3.3 Selection and re-issue. 3.4 Return path. 3.5 Squash. 3.7 Early-complete compensation. 3.8 Capacity and liveness. 3.9 LRQ-full squash-breaker). 4. Timing. 5. Simplifications and Explicitly Out of Scope.

> **Parent spec:** Block §2 (sizes), Block §3 (call discipline), Block §3.6 (publication table)
> **Wiring parent:** Parent §1.2b rows W6a, W6b, W8, W13, W14, W25, W29, W34, W35, W39, W40, W43, W44
> **Support library:** LQSupport §1.1 (FreeList)
> **Implementation:** `src/cl/lsq_v2/lrq.rs`

The LRQ serves two roles in one shared structure:
1. **Per-cflow load physical structure.** Every load cflow (scalar or vector) allocates one LRQ entry at generation and frees it out of order at completion. A replayed cflow reuses the same entry with a cause code. Scalar loads follow the same rule: one aligned scalar load is one cflow (one entry), and one line-crossing scalar load is two cflows (two entries).
2. **Retry scheduler.** A blocked cflow records its blocking cause and wait target on its entry. When the wait clears, banked selection re-issues the oldest ready cflow per bank by `lq_idx` (§3.3).

LRQ-full stalls cflow generation at the source (§3.8). No load-side NSQ and no load-side ORB exist.

## 0. Decisions in Force

The LSQv2 variant is declared at Block §0. This file follows that declaration.

- **Generation-side stall.** LRQ-full refuses the tail of `generation_alloc` at the source (§3.1, §3.8). `LRQSize` is an independent throughput parameter (Block §2.2, §2.6). Where all residents wait on an ungenerated ROB head (`C_SO`, `C_ST`, or IO/device), §3.9's squash-breaker discharges the cycle.
- **No `C_UNCACHE` and commit-gated IO/device.** No uncache queue exists. NC and device loads use the normal PA path (Block §5) and never early-complete, though their VA-indexed L1 probe still fires. Side-effecting IO/device cflows (`side_effect = bit2 ∨ bit1`) wait in the LRQ for `committed` and `drain`, while NC LR cflows wait for `committed` alone (§3.3). Plain NC (`memoryPbmtNc`) does not wait.
- **Sizes.** `LRQSize = 60` at parity and `24` at minimal (Block §2.2, §2.4). The scaled tiers take `VLQSize/2`. The floors are `LRQSize ≥ MaxFlowNum` and `LRQSize ≥ NumEnabledThreads × MaxFlowNum` (Block §2.6). This file states no local constants.
- **Cause set (12 values, 4 bits).** `C_FF = 0`, `C_TM = 1`, `C_MA = 2`, `C_ST = 3`, `C_SMF = 4`, `C_SO = 5`, `C_RAR = 6`, `C_RAW = 7`, `C_KILLED = 8`, `C_DM = 9`, `C_DONE = 10`, `C_AQ = 11`. LoadUnit s3 arbitrates multi-cause replays into one cause per entry. `C_KILLED` is the squash mark (§3.5). `C_DONE` is the complete-held mark (§3.1). Neither mark enters s3 arbitration. `C_DM` is the NC D-Cache non-accept retry cause. No `C_DR`, `C_BC`, `C_NK`, `C_WF`, or `C_MF` exists.
- **Predicates and VSQ-id frontiers.** `is_before` and `is_not_before` follow Block §0's sign-of-subtraction predicate over `(n + 2)`-bit extended keys (`(frontier, reference)` order, safe distance `2^(m-1)`). Parent publishes six VSQ-id frontiers (Block §3.6, PSQ §3.8). This structure consumes four: `st_addr_ready` (`C_MA`), `drain` (`C_ST`, `C_SMF`, §3.3 commit gate), `visibility` (`C_SMF`, `C_RAW`), and `data_ready` (`C_FF`). A zero-participation store (`psLsElem = 0`) never holds any of the four (PSQ §3.8).
- **Per-uop MDP wait.** Strict and non-strict `C_MA` waiters both poll `st_addr_ready` (§3.2). No `st_data_ready_vec` exists.
- **Rates and determinism.** At most one call per interface per cycle, with `det = 1`.
- **Parent W-rows.** Parent §1.2b W6a carries `generation_alloc` (birth edge with combinational `lrq_idx` return). Parent §1.2b W6b carries `enqueue` (s3 fate edge: free or reuse, never allocate). Parent §1.2b W13 order 5 carries `squash_cancel`. Parent §1.2b W14 carries `mdp_wakeup`.
- **RAR lifetime independence.** RAR owns its registration lifetime (RAR §3.3). This structure holds no `rar_reg` field and never frees a RAR registration at LRQ completion or squash.
- **Stored-address replay.** A live-entry replay departs from the entry's stored `resolved_addr` (VA, line PA, and `bank_map`, §2) without re-reading register operands. A RAW or RAR nuke is squash and refetch, not a stored-address replay (§3.2a, §3.5).
- **`scheduled` and `pass_in_flight`.** `scheduled` tracks the first pass (`generation_alloc` sets it, and s3 fate or s1 NC/IO diversion clears it). `pass_in_flight` tracks every re-issue (`reissue_out` sets it, and s3 fate clears it). Together, `¬scheduled ∧ ¬pass_in_flight` means no pass is in flight (§2, §3.3). LoadUnit owns all early-complete kill compensation via `kill_cflow` (§1.4, §3.7).

## 1. Interfaces

### 1.1 CalleeIfcCL

| Port | Caller (parent row) | Payload | Per-cycle bound | Semantics |
|---|---|---|---|---|
| `enqueue` | LoadUnit s3, and s1 on a miss notice (Parent §1.2b W6b) | `(tid, reqs: [(tid, lrq_idx, cflow, cause, block_ref, tlb_hint_id?)] ≤ LoadPorts)` | 1 call | The fate edge (never allocates). The s1 miss notice enqueues under `C_TM` and releases the lane (LoadUnit §3.2 #1). Every element carries its own `tid` asserted against `entries[lrq_idx].uop.tid`. Complete frees the LRQ slot only (never RAR). Replay reuses `lrq_idx`, rewrites `cause`, `block_ref`, and `tlb_hint_id` (`:= lrq_idx` on `C_TM`), re-evaluates `blocking`, and clears `scheduled` and `pass_in_flight` (§3.1). Flushed returns drop without rewrite or free (§3.5). |
| `generation_alloc` | LoadUnit / Vector-LDU coalesce and scalar s0 accept (Parent §1.2b W6a) | `(tid, cflows: [(tid, cflow, uop, cause, block_ref, mb_link?, cluster_id, iq_local_id)] ≤ MaxFlowNum)` | 1 call, combined partial accept | Birth edge (§3.1, §3.8). One combined call per cycle carries the union of all sources' generation events ordered by ascending `(lq_idx, tid)`. Accepts the longest prefix `m = min(k, free_count)` and refuses the tail (sources hold and re-present next cycle). Returns per-cflow verdicts `[(lq_idx, lrq_idx or refused)]` combinationally. Writes the born-clean birth census (§3.1) and sets `scheduled`. `tlb_hint_id` starts `None`. Birth `cause` and `block_ref` ride the payload. Birth writes identity only. Birth writes no address. Birth `blocking` is `False`. The `scheduled` bit gates selection until the first s3 fate or s1 diversion. `k > MaxFlowNum` is a hard raise. |
| `generation_hold` | LoadUnit / Vector-LDU coalesce | combinational read (`free_count`) | — | Read-only view of global `free_count` (§1.2). Not a call and not a pre-poll gate: sources always present on `generation_alloc` and follow its per-cflow refusal verdicts (§3.8). |
| `write_resolved_addr` | LoadUnit s1 (Parent §1.2b W35) | `(tid, resolved_addr_writes: [(tid, lrq_idx, resolved_addr, memory_type)] ≤ LoadPorts)` | 1 call | Sole writer of `resolved_addr`. Writes the full `{vaddr, line_paddr, bank_map}` plus 3-bit `memory_type` on every s1 translate HIT. When `memory_type` is side-effecting IO/device, or the entry is an NC LR (`uop.is_lr ∧ ¬isCacheable(memory_type)`), diverts the entry to commit-gated pending state and clears `scheduled` (§3.3). Plain NC non-LR entries do not divert. Applied at §4 step (0). Diversion selection visibility is the next pass. |
| `squash_cancel` | Squash fan-out (Parent §1.2b W13, order 5) | `(tid, lq_snap, include_inst)` | 1 call | Marks live entries with `uop.tid == tid ∧ is_not_before(uop.lq_idx, lq_snap)` (at `LQIdW`, in both `include_inst` arms) with `cause = C_KILLED` and notifies LoadUnit via `kill_cflow` (§1.4, §3.5). A `C_DONE` or already `C_KILLED` entry is not re-marked and fires no second `kill_cflow`. Holds the slot out of `free_list` while `echo_pending` or `tlb_echo_pending` is set (§3.5). Delivers vacuous `lq_free_edge(lq_idx)` for empty flushed positions and clears covering `breaker_pending` (§3.5). |
| `replay_kill` | Parent §3.7 handler (Parent §1.2b W34 second listener) | `(tid, lq_idx)` | 1 call | Frees the AMO load-half entry matching `uop.tid == tid ∧ uop.lq_idx == lq_idx` at store replay-free (§3.5). Uses the same echo hold, `kill_cflow` notification (if pass in flight), and `lq_free_edge` delivery as `squash_cancel`. |
| `mdp_wakeup` | StoreSetCL (Parent §1.2b W14) | `(tid, vsq_ids)` per group, at most `MaxThreads` groups, total `vsq_ids` ≤ `DependentBroadcastWidth` | 1 call | Bundled event wake for `C_MA` waiters (§3.2). A waiter hits when the group for its `tid` contains its `block_ref`. Applied at §4 step (0), and cleared waiters become selectable in the next pass (§4). Spurious-benign, with `st_addr_ready` poll as the backstop. |
| `dcache_echo_issued` | LoadUnit s2 (Parent §1.2b W39) | `(tid, issued: [(tid, lrq_idx)] ≤ LoadPorts)` | 1 call | Sets `entries[lrq_idx].echo_pending` on each accepted `dcache_load_pa_req` at §4 step (0), before step-(1) free evaluation. Asserts `element.tid == entry.uop.tid`. |
| `dcache_echo_landed` | LoadUnit s3 (Parent §1.2b W40) | `(tid, landed: [(tid, lrq_idx)] ≤ LoadPorts)` | 1 call | Clears `entries[lrq_idx].echo_pending` on every s3 `LoadDCacheResp` `cflow_hint` match (consumed or dropped) at §4 step (0), releasing the D-Cache echo hold in the same pass. |
| `tlb_echo_issued` | LoadUnit s1 (Parent §1.2b W43) | `(tid, issued: [(tid, lrq_idx)] ≤ LoadPorts)` | 1 call | Sets `entries[lrq_idx].tlb_echo_pending` on each miss notice at §4 step (0), before step-(1) free evaluation. No L1 hit or fault sets it. Asserts `element.tid == entry.uop.tid`. |
| `tlb_echo_landed` | LoadUnit (Parent §1.2b W44) | `(tid, landed: [(tid, lrq_idx)] ≤ min(LoadPorts, SlowWalkChannels))` | 1 call | Clears `entries[lrq_idx].tlb_echo_pending` on every walk answer landing (consumed or dropped) at §4 step (0). No L1 hit or fault clears it. Duplicate entries in one cycle are idempotent. |

### 1.2 Status reads (polled every cycle, blocking evaluation inputs)

| Read | Source | Consumed by cause |
|---|---|---|
| `st_addr_ready` frontier | Parent publication table (Block §3.6) | `C_MA` (per-uop gate for strict and non-strict entries). |
| `drain` frontier | Parent publication table (Block §3.6) | `C_SMF` (drain half), `C_ST` (including AMO-DRAIN), and §3.3 IO/device commit gate's drain term. |
| `visibility` frontier | Parent publication table (Block §3.6) | `C_SMF` (visibility half), `C_RAW` (second disjunct), and RAW registration/release (§3.2a). Not a load-completion gate. |
| `data_ready` frontier | Parent publication table (Block §0, §3.6, PSQ §3.8) | `C_FF` only (`is_not_before(data_ready_frontier, block_ref) ∨ sq_empty`, §3.2). Wake datum only, never a hold. |
| `rob_head[tid]` | Parent publication table (Block §3.6), per thread | `C_SO` (`uop.rob_idx == rob_head`) and §3.9 breaker head-sparing check. Not read by §3.3's commit gate (which reads `committed`). |
| `rar_full`, `ld_wb_ptr` | RAR / VLQ | `C_RAR` and `C_AQ`. |
| `raw_full`, `visibility` frontier | RAW / publication table | `C_RAW` only. |
| `translate_result` hint match (`tlb_hint`) | Parent §3.4 carrier (i) | `C_TM` per-request wake pulse (`entry.tlb_hint_id == translate_result.tlb_hint`, §3.2). `tlb_walk_done[tid]` keeps only its outstanding-set-empty meaning and is not a `C_TM` wake. |
| `sq_empty[tid]` | Parent publication table, per thread | `C_FF`, `C_MA`, and `C_ST` wake disjuncts (§3.2). |
| `dcache_load_pa_rdy[bank]` | LoadUnit instance `bank` | The level is LoadUnit instance `bank`’s `dcache_load_pa_req` port `rdy()`: the D-Cache intake ready. Its low at an attempt cycle is the `C_DM` non-accept. `C_DM` selection ready gate (§3.2, §3.3). |
| `free_count` | Internal (`free_list.free_slot_cnt`, LQSupport §1.1) | Single global exact non-prealloc count judging `generation_alloc` prefix acceptance (§3.1, §3.8). |

**Spurious-wake principle:** every wake may be spurious. A spurious wake costs one live-entry re-issue round trip from `resolved_addr` and never affects correctness. This principle applies only to live-entry replays, never to nukes (§3.2a).

### 1.3 Output (free internal interface, Block §3.6)

| Output | Payload | Per-cycle bound | Semantics |
|---|---|---|---|
| `reissue_out` | `(tid, lrq_idx, cflow payload with resolved_addr, uop.force_virt, uop.is_lr, uop.is_amo_half, uop.sre_id, uop.is_signed, cause echo, walk_fault?)` | 1/cycle per bank (`bank = lrq_idx mod LoadPorts`, up to `LoadPorts` set-wide) | Bank `b`'s selected winner goes directly to LoadUnit instance `b` s0 (`lrq_reissue`, LoadUnit §1.1), never to the issue router or W2. `tid` leads (from `uop.tid`). No `pc` rides the call. Identity is `uop.rob_idx` in the cflow payload. Departs from stored `resolved_addr` without re-reading operands. LoadUnit latches `lrq_idx` as `lrq_entry_id`. The winner is a normal replay, a commit-gated first IO/device issue, or a born-fault pass. A born-fault winner owns `state_walk_fault_detail[tid]` (§2). The `walk_fault` leg carries that record's `FaultInfo`. Selection consumes the record and clears the winner's bit (§3.3). No era stamp rides this port. |

### 1.4 CallerIfcCL Outputs

On `squash_cancel` (or `replay_kill` with a pass in flight), this structure calls LoadUnit `kill_cflow` (LoadUnit §1.1). Payload: `(tid, kills: [(tid, lrq_idx, lq_idx, uop_idx, isvec, cluster_id, iq_local_id)] ≤ LRQSize)`, 1 call per cycle. Each element carries its own `tid` asserted against `entry.uop.tid`. LoadUnit settles all owed `fu_real_complete` compensations from its own records (§3.7). This structure fires no compensation itself and fires no data writeback.

## 2. Internal State

One global shared structure `state_lrq = { entries, free_list }` of aggregate depth `LRQSize` with no per-thread admission floor. The SMT floor of Block §2.6 bounds the aggregate depth only. The floor reserves no per-thread share. Storage and allocation are global, while selection is banked by `bank = lrq_idx mod LoadPorts` (§3.3). `entries[i].uop.tid` is the owner field for every owner-filtered scan.

| Field | Reset | Set / cleared by | Meaning |
|---|---|---|---|
| `entries[i].allocated` | `False` | Set by `generation_alloc`. Cleared by s3 `enqueue` complete, post-hold squash free (§3.5), and `replay_kill` (§3.5). | Entry occupies one slot for one live load cflow. Never set at s3. |
| `entries[i].scheduled` | `False` | Set by `generation_alloc`. Cleared by any s3 fate (`enqueue`), s1 NC/IO diversion (`write_resolved_addr`), or squash mark (§3.5). | Tracks the first pass in flight. Selection never writes this bit. |
| `entries[i].pass_in_flight` | `False` | Set by §3.3 selection on `reissue_out`. Cleared by any s3 fate (`enqueue`), or entry free. | Tracks every re-issue pass in flight. Together `¬scheduled ∧ ¬pass_in_flight` means no pass is in flight. |
| `entries[i].committed` | `False` | Set by parent commit walk at `uop.rob_idx` retire (diversion-enabled retire for gated entries, Parent §3.3). Cleared at free. | Commit-gate release mark (§3.3) for IO/device and NC LR entries. Unread for other classes. This is the committed-retired sense. The VLQ `committed` mark means committed-executed instead (VLQ §0). |
| `entries[i].commit_priv` | — | Latched by parent commit walk with `committed` from committed CSR state (Commit §3.6). | Access privilege for a post-commit faulted response's async fault record (Block §3.8). |
| `entries[i].release_owed` | `False` | Set by parent when Commit's free trigger skips dest release on a younger overwriter (Parent §3.4). Cleared at free. | Read at writeback completion (LoadUnit §3.4 row 6) to fire the W48 dest-release custody edge. |
| `entries[i].uop` | — | Written at `generation_alloc`, and replay-varying fields rewritten at s3 replay `enqueue`. | Re-issue identity: `rob_idx`, `uop_idx`, `lq_idx`, `sq_snap` (VSQ id), `size`, `dest_phys_reg`, `tid`, `isvec`, `force_virt`, `is_lr`, `is_amo_half`, `sre_id`, `is_signed`. The last four ride every re-issue (LoadUnit §1.1). `sre_id` also names the §3.9 breaker victim. `uop_idx` is not a squash key (§3.5). No `pc` is stored or carried. One uop stands in each ROB entry, so `rob_idx` names the uop. |
| `entries[i].cflow` | — | Written at `generation_alloc`. | Cflow descriptor housed by this entry. |
| `entries[i].cluster_id` / `iq_local_id` | — | Written at `generation_alloc`. | IQ identity pair carried on `kill_cflow` (§1.4) so LoadUnit can fire `fu_real_complete` (§3.7). |
| `entries[i].resolved_addr` | invalid | Written only by `write_resolved_addr` (§1.1) at s1 HIT. Birth writes no address. Invalid until that write. A born-fault re-issue reads no address from this field. | Stored address `{vaddr, line_paddr, bank_map}` for live-entry replay. |
| `entries[i].memory_type` | invalid | Born invalid at `generation_alloc`. Written by `write_resolved_addr` (§1.1) at s1 HIT from LoadUnit `s1_l`. Cleared to invalid at free. | Whole 3-bit Block §5 `memory_type` (`b000` cacheable, `b001` `memoryPbmtNc`, `b010` `memoryPbmtIo`, `b101` `devicePbmtNc`, `b111` `deviceIo`). Consumers extract `side_effect = bit2 ∨ bit1`. |
| `entries[i].mb_link` | — | Written at `generation_alloc` (vector only). | Stored minimum `{mb_index, bank_map}`. Element-to-byte mapping is re-derived combinationally on return (LoadUnit §3.1a #4). No element-key set is stored. |
| `entries[i].cause` | — | Written at `generation_alloc`. Rewritten at s3 replay `enqueue`, at s3 complete `enqueue` (`C_DONE`), or at `squash_cancel` (`C_KILLED`). | One of 12 values (4 bits, §0). Asserted one-hot at free. |
| `entries[i].blocking` | Per-cause (§3.2) | Set at `generation_alloc` and s3 replay `enqueue`. Cleared by wake poll or `C_TM` hint pulse (edge-committed at `@update_ff`). | Blocked entries are not selectable. Set-only at enqueue, clear-only on wake. For `C_TM`, initialized to `tlb_echo_pending` at s3 `enqueue`. |
| `entries[i].block_ref` | — | Written at `generation_alloc`, rewritten at s3 replay `enqueue`. | Wait target: VSQ id for `C_MA`/`C_FF`/`C_SMF`/`C_ST`/`C_RAW`, `lq_idx` for `C_RAR`, unused for `C_SO`/`C_TM`/`C_DM`. |
| `entries[i].tlb_hint_id` | `None` | Written at the s1 miss-notice `enqueue` (`C_TM` only) as global `lrq_idx`. Never written at birth. | Per-request walk id polled by `C_TM` (`entry.tlb_hint_id == translate_result.tlb_hint`, §3.2). Globally unique across threads, held until response drops (§3.5). |
| `entries[i].walk_fault` | `False` | Born clear at `generation_alloc`. Set at the §4 step (0) `C_TM` wake on a fault outcome. Cleared at born-fault re-issue, at detail loss (below), and at free. A stale walk fault never reaches a reborn entry. | Per-cflow walk-fault bit only. No fault detail stands in the entry. A set bit with no detail ownership gates selection (§3.3). |
| `state_walk_fault_detail[tid]` | invalid | Written at the §4 step (0) `C_TM` wake on a fault outcome, under the oldest-wins rule below. Cleared at born-fault re-issue consumption (§3.3), when a squash or `replay_kill` marks its owner (§3.5), or on a TLBI epoch squash of its owner (Block §6.7; no separate epoch signal stands in this structure). | The one detailed walk-fault record per thread: owner `lrq_idx`, owner `uop.lq_idx`, and `FaultInfo`. **Oldest wins:** a fault offer writes the record only if the record is invalid or the offering entry is older than the recorded owner by `uop.lq_idx` at `LQIdW` (ties by `lrq_idx`). A younger fault sets its entry bit and does not overwrite. Fault offers in one cycle resolve to the oldest offering entry before the compare. An older fault arriving after a younger one replaces the record. **Detail loss:** when the record clears for any reason, every surviving younger entry of the thread with a set `walk_fault` bit clears that bit. Its detail was never stored. It re-issues as a normal replay, re-translates, and re-latches a live fault under this same rule. A squash range that marks the owner also marks every younger fault-bit entry, so that arm clears no survivor bit. |
| `entries[i].echo_pending` | `False` | Set by `dcache_echo_issued` (W39). Cleared by `dcache_echo_landed` (W40) and at free. | PL2 response outstanding for this `lrq_idx`. At most one response can be in flight per entry. A forward-hit completion marks the entry `C_DONE` with this bit set. No cancel is sent. The response lands and drops. The bit then clears and the slot frees. No rebirth window exists. |
| `entries[i].tlb_echo_pending` | `False` | Set by `tlb_echo_issued` (W43) on a miss notice only. Cleared by `tlb_echo_landed` (W44) and at free. | L1-miss walk outstanding for this `lrq_idx`. An L1 hit or fault never sets it. At most one walk can be in flight per entry. |
| `free_list` | `full` | LQSupport §1.1 (non-prealloc exact count) | Single global slot allocator of depth `LRQSize`. |
| `breaker_last_victim` | `0` | Written on §3.9 breaker firing with victim's `tid`. | Cyclic rotation state for multi-stalled breaker tie-break (Block §2.4a). |
| `breaker_pending` | invalid | Set by §3.9 breaker firing to `{tid, rob_idx, lq_idx}`. Cleared by covering §3.5 squash. | Gates §3.9 detection so one jam produces exactly one breaker firing. |
| `rr_last_served[bank]` | none | Written on bank `b` `reissue_out` fire with served winner's `tid` (skips do not write). | Per-bank cross-thread round-robin state (§3.3, Block §2.4a). |

No `rar_reg` field and no `early_fired` field exist on LRQ entries (§0, §3.7). `scheduled` and `pass_in_flight` remain two separate bits over disjoint pass windows.

## 3. Functionalities

### 3.1 Birth at generation and enqueue at s3 (the two edges)

**Birth (`generation_alloc`).** Every load cflow allocates its LRQ slot when generated. Vector cflows allocate at LoadUnit §3.1a #3 coalesce. A scalar load allocates at s0 accept. A line-crossing head allocates at its s0 accept. Its frag1 half allocates one cycle after head s1, at frag1 injection (LoadUnit §3.6 #2). No cycle births both halves. One combined call per cycle carries the union of all generation events ordered by ascending `(lq_idx, tid)`. Under `FlowIssueRate = 1` each LoadUnit instance presents at most one event. The reachable union is `k ≤ LoadPorts`. The declared width stays `MaxFlowNum`.

The LRQ partially accepts the longest prefix `m = min(k, free_count)` in one serialized decision and refuses the tail (§3.8). A refused frag1 half stays with its source for re-presentation next cycle. The accepted head proceeds. Each accepted cflow is born into the ordinary fate set of §3.4. It completes, replays under a latched cause, is flushed on a same-cycle redirect, or is killed. No accepted cflow has a fate outside §3.4’s rows. Birth is born-clean. Each born entry writes `uop`, `cflow`, `mb_link`, `cluster_id`, `iq_local_id`, `cause`, and `block_ref`. Birth writes identity only and no address. The birth `uop` carries no `pc`. `resolved_addr` starts invalid. It writes `blocking = False`, `pass_in_flight = False`, `committed = False`, `release_owed = False`, `echo_pending = False`, `tlb_echo_pending = False`, `walk_fault = False`, `memory_type = invalid`, and `tlb_hint_id = None`. It sets `scheduled = True` and `allocated = True`. No field of the previous occupancy survives birth. A stale device `memory_type` therefore never head-gates a reborn entry. The full address arrives only at s1 via `write_resolved_addr`, its sole writer. Masked-off flows allocate nothing. `k > MaxFlowNum` is unreachable by construction. A wider presentation is a caller-contract violation and raises a hard error. The refusal path never raises.

**Fate edge (`enqueue` at s3, or at s1 on a miss notice).** Never allocates. Both fate kinds clear `scheduled` and `pass_in_flight`:
1. **Complete (`¬is_replay` or `is_replay ∧ ¬need_rep`):** frees the LRQ slot `lrq_idx` and nothing else (RAR owns its own registration lifetime, RAR §3.3). If `echo_pending` still stands, the entry does not free. It is marked `cause = C_DONE`. The slot stays allocated and out of `free_list`. The PA response still arrives. It drops against the held `lrq_idx`. The drop does not suppress the fill install. That landing clears `echo_pending` at §4 step (0). The entry frees at step (1) of the same pass. A squash does not re-mark a `C_DONE` entry. It fires no `kill_cflow` for that entry.
2. **Replay (`is_replay ∧ need_rep`):** reuses `lrq_idx`, rewrites `cause`, `block_ref`, and `tlb_hint_id` (`:= lrq_idx` on `C_TM`), re-evaluates initial `blocking`, and clears `scheduled` and `pass_in_flight`. The next re-issue departs from stored `resolved_addr`.

Any s3 return whose `uop.lq_idx` lies in the flushed range drops with no rewrite and no free (§3.5). Killed passes drive no `enqueue` and free via `squash_cancel`.

### 3.2a The `visibility` frontier — RAW registration and release key

The `visibility` frontier is not a load-completion gate: no LRQ entry is held or parked on it, and no cause waits on it alone. Instead:
- **Store-side hold:** an invisible older store fails VSQ §3.2 #1b's retire gate and holds the ROB head in program order.
- **RAW key and nuke:** a load completing ahead of an invisible older store completes and frees its LRQ slot normally (§3.1 #1). Its RAW registration stays live until `is_not_before(visibility, uop.sq_snap)` (RAW §3.1 #1, §3.2 #1). If the store later violates it, RAW fires a nuke (squash and refetch, Parent §4.2). The load re-executes as a fresh instance with a new `generation_alloc` entry and re-reads operands. Stored-address replay applies only to live-entry LRQ replays, never to nukes.

### 3.2 Blocking initial values and wake conditions

Every frontier comparison below reads the entry owner's own per-thread frontier (`uop.tid`, Parent §3.6) using Block §0's `is_before` / `is_not_before` predicate.

| Cause | Waits for | `blocking` initial | Wake (clear `blocking`) |
|---|---|---|---|
| `C_FF` | Youngest covering store's data (`dataValid`) | `True` unless wake already holds | `is_not_before(data_ready_frontier, block_ref) ∨ sq_empty` (Block §0, §3.6, no `drain` disjunct). |
| `C_TM` | This request's DTLB walk response | `entries[i].tlb_echo_pending` at s3 `enqueue` (born clear if answer landed first) | Per-request `translate_result` pulse matching `entry.tlb_hint_id == translate_result.tlb_hint` (`tlb_hint_id := lrq_idx`). Pulse clears `blocking` directly, edge-committed at `@update_ff` (§4). Unmatched pulses drop. A fault outcome sets the entry `walk_fault` bit and offers its `FaultInfo` to `state_walk_fault_detail[tid]` under the oldest-wins rule (§2). The detail owner's re-issue is a born-fault pass. A younger fault-bit entry waits under the §3.3 gate. |
| `C_MA` | Predicted store's address (strict: `sq_snap`) | `True` unless wake already holds | `is_not_before(st_addr_ready, block_ref) ∨ mdp_wakeup-hit ∨ sq_empty` (strict and non-strict alike). `mdp_wakeup-hit` checks the bundled call's group for `uop.tid` containing `block_ref` at §4 step (0). A waiter created by the same pass's step-(2) `enqueue` reads that pass's step-(0) wake set at its step-(3) blocking evaluation. A hit there clears its initial `blocking`. The poll backstop covers every other ordering. |
| `C_ST` | All older stores drained (including AMO-DRAIN, with `block_ref = uop.sq_snap` pre-own-reserve) | `True` | `is_not_before(drain, uop.sq_snap) ∨ sq_empty`. |
| `C_SMF` | Blocking store visible (re-STA/STA) or drained | `True` | `is_not_before(drain, block_ref) ∨ is_not_before(visibility_frontier, block_ref)`. A blocker already visibility-passed at registration wakes on the drain term alone. The visibility term stands only for a blocker not yet visibility-passed. The drained-window exception (PSQ §3.3 rule 1) sets `block_ref = visibility_frontier + 1` at the query. Its wake is the visibility term: one visibility advance past the query-time frontier. |
| `C_SO` | Strictly-ordered load at ROB head | `True` | `uop.rob_idx == rob_head`. |
| `C_AQ` | Younger load after an aq atomic or aq load. `block_ref` is the aq load-half `lq_idx`, in `LQIdW` space. | `True` unless wake already holds | `is_not_before(ld_wb_ptr, block_ref + 1)` at `LQIdW`. The entry parks in this queue. No pipeline stall applies. No address compare applies. |
| `C_RAR` | RAR space or become oldest | `True` | `¬rar_full ∨ ¬is_after(uop.lq_idx, ld_wb_ptr)` (compared at `LQIdW`, RAR §2, §3.5). |
| `C_RAW` | RAW space or older stores visible | `True` | `¬raw_full ∨ is_not_before(visibility, uop.sq_snap)` (RAW §3.1 #4). |
| `C_DM` | Bank's D-Cache intake ready (`dcache_load_pa_rdy[bank]`) | `False` | No wake edge. Gated by §3.3's `ready_gated` selection check while `dcache_load_pa_rdy[bank]` is low. `block_ref` is unused. |

**Liveness gate on `block_ref`.** For `C_FF`, `C_MA` (non-strict), and `C_SMF`, read the target VSQ entry's derived `allocated` predicate and `marked` bit (VSQ §2) before evaluating `is_not_before(frontier, block_ref)`. If the target is stale (`¬allocated ∨ marked`), clear the wait immediately without comparing age (same rule at StoreSetCL §3, LoadUnit §3.3, RAR §3.3, and VSQ §3.3b). Frontier-bound operands (`uop.sq_snap` in `C_ST`, `C_RAW`, and strict `C_MA`, `block_ref` in `C_AQ`, and the drained-window `block_ref = visibility_frontier + 1` in `C_SMF`, PSQ §3.3 rule 1) are exempt from this gate because no target entry exists at the frontier value. Frontier comparisons rely on VSQ §3.3b's ring-distance assert.

### 3.3 Selection and re-issue (banked age selection)

**Candidate predicate:** `allocated ∧ ¬scheduled ∧ ¬blocking ∧ ¬pass_in_flight ∧ ¬head_gated ∧ cause ∉ {C_KILLED, C_DONE} ∧ ¬ready_gated ∧ ¬walk_fault_gated`.

**Walk-fault gate (`walk_fault_gated`).** An entry with a set `walk_fault` bit is gated unless it owns `state_walk_fault_detail[tid]` (§2). Only the owner re-issues as a born-fault pass. That selection consumes the record, clears the owner's bit, and clears every surviving younger fault-bit entry's bit under the detail-loss rule (§2). Those entries then re-issue as normal replays and re-translate. Vector sibling faults therefore serialize through the one record. Each sibling delivers its own fault fate in turn. No sibling waits on a detail that was never stored.

**Commit gate (`head_gated`).** Derived each cycle from `entries[i].committed` (§2) and `entries[i].memory_type`:
- **IO/device class (`side_effect = bit2 ∨ bit1`):** covers the three side-effecting Block §5.1 encodings (`memoryPbmtIo` `b010`, `devicePbmtNc` `b101`, `deviceIo` `b111`). Plain NC (`memoryPbmtNc` `b001`) has `side_effect = 0` and is never diverted or gated. A side-effecting entry is gated while `¬committed ∨ is_before(drain, uop.sq_snap)`. Both first selection (after s1 diversion) and re-issues require `committed` and `drain` past `uop.sq_snap`.
- **NC LR class (`uop.is_lr ∧ ¬isCacheable(entries[i].memory_type)`):** gated by `¬committed` alone, with no `drain` term (LoadUnit §3.9). Diversion into this gate is the `write_resolved_addr` arm of §1.1. It clears `scheduled` at s1. Selection then waits on `committed` alone.
- **Progress:** a gated uop reports retire-ready under LoadUnit §3.2 #5, deferred for a vector uop until generation is done and every cflow has diverted or completed with none faulted. The commit walk retires it and sets `committed` without waiting on this gate (Parent §3.3).

**Ready gate (`ready_gated`).** A `C_DM` entry is `ready_gated` while `dcache_load_pa_rdy[bank]` (§1.2) is low, and selectable only while high. This gate is evaluated combinationally every cycle with `blocking = False`.

**Banked selection.** Selection runs per bank (`bank = lrq_idx mod LoadPorts`), scanning indices `b, b + LoadPorts, …`. Each bank emits at most one `reissue_out` per cycle directly to LoadUnit instance `b` s0. Storage and allocation stay global, so cross-bank age is not compared.
- **Stage 1 (per-thread oldest):** in bank `b`, partition candidates by `uop.tid`. In each thread's partition, select the candidate with the smallest `uop.lq_idx` at `LQIdW` against that thread's `ld_wb_ptr` (Block §0, age only, no cause-class priority).
- **Stage 2 (cross-thread round-robin):** arbitrate per-thread winners in bank `b` by work-conserving round-robin starting after `rr_last_served[bank]` (Block §2.4a). Skip threads with no winner, and update `rr_last_served[bank]` only on an actual fire.
- **Output effects:** emit the winner on bank `b`'s `reissue_out` and set `pass_in_flight = True`. Selection never writes `scheduled`.

### 3.4 Return path

Each re-issued cflow ends at LoadUnit s3 in one of three outcomes. Complete frees the LRQ slot (§3.1 #1), fail-new-cause reuses it (§3.1 #2), and squashed frees it via §3.5. Its `resolved_addr` and `mb_link` stay unchanged across round trips because the MergeBuffer slot frees only at whole-uop completion (MergeBuffer §1).

### 3.5 Squash and kill

**Squash (`squash_cancel`, Parent §1.2b W13 order 5).** Mark every allocated live entry matching `uop.tid == tid ∧ is_not_before(uop.lq_idx, lq_snap)` (at `LQIdW`) with `cause = C_KILLED` and clear `scheduled`. A `C_DONE` entry is not re-marked (§3.1 #1). An already `C_KILLED` entry is not re-marked. Neither fires a second `kill_cflow` or a second free bit. This test runs in both `include_inst` arms because Commit §3.7 already selected the range start `lq_snap`. Notify LoadUnit via `kill_cflow` (§1.4, §3.7) for every killed entry. This call never frees RAR registrations (RAR §3.2 #2 runs at W13 order 4). A nuke (`raw_nuke`, `rar_flush_after`) is a special case of this squash: entries free here and loads refetch fresh without carrying stored addresses (§3.2a).

**Free ownership and exactly-once guard.** `squash_cancel` is the sole free owner for every flushed entry (with or without a pass in flight). Killed passes drive no `enqueue`, and any late s3 return in the flushed range drops without rewrite or free (§3.1). Every occupancy contributes exactly one free bit to LQSupport `free(mask)` (draining at most `free_width` slots per cycle, per drained slot, LQSupport §1.1, §3.5). A duplicate free bit is a hard assert. An entry whose free bit stands in the pending-free mask is pending-free. It stays `allocated` with its terminal cause. It is never a selection candidate. It is never a `generation_alloc` target. `free_count` excludes it until its drain step pops it. Its `lq_free_edge` delivery fires at that drain step, not at mask entry.

**Echo hold and free rule.** A marked or complete-held entry enters the FreeList mask only when `(marked ∨ cause = C_DONE) ∧ ¬echo_pending ∧ ¬tlb_echo_pending ∧ ¬scheduled ∧ ¬pass_in_flight`. While either echo bit is set, the slot stays allocated and out of `free_list`. Late walk answers and `LoadDCacheResp` echoes then match and drop against the held `lrq_idx` without aliasing. An L1 hit or fault needs no hold: the pass fate gates the free, and the answer is lane-matched. When both echo bits clear at §4 step (0), step (1) of that same pass frees the slot. Test: hold a forward-hit response in a depth-16 return FIFO. Assert the slot stays held. Assert the late response drops with no aliasing. Assert the fill still installs. Assert the slot then frees.

**`replay_kill(tid, lq_idx)` (Parent §1.2b W34).** Frees the AMO load-half entry matching `uop.tid == tid ∧ uop.lq_idx == lq_idx` at store replay-free, if still allocated and live. A `C_DONE` or `C_KILLED` match is a no-op. The existing hold owns its free. No second `kill_cflow` fires. A live match uses the identical echo hold, exactly-once guard, `kill_cflow` notification (if a pass is in flight), and `lq_free_edge` delivery as `squash_cancel`.

**`lq_free_edge(lq_idx)` delivery and vacuous squash edge.** The delivery is a per-thread condition keyed by `(tid, lq_idx)`. The spelling names `lq_idx` inside that thread's scan. The last LRQ entry of `(tid, lq_idx)` to physically free delivers `lq_free_edge(lq_idx)` to release the VLQ hold (VLQ §3.3). This covers normal completion, fault completion, squash, and `replay_kill`. This condition uses a same-pass scan (no counter): it fires when, after applying this pass's frees, no remaining allocated entry matches `(tid, lq_idx)`. In addition, `squash_cancel` delivers `lq_free_edge(lq_idx)` vacuously for every `lq_idx` in the flushed range that has no allocated LRQ entry of `tid` (producing no FreeList bit).

**Walk-fault detail clear.** When `squash_cancel` or `replay_kill` marks the owner of `state_walk_fault_detail[tid]`, the record clears in the same step. A squash range that marks the owner marks every younger fault-bit entry of the thread with it. A `replay_kill` of the owner alone leaves younger fault-bit survivors. Their bits clear under the detail-loss rule (§2) and they re-translate on re-issue. A TLBI epoch squash takes this same path (Block §6.7). No separate epoch clear stands.

**`breaker_pending` clear.** When `squash_cancel` runs and `breaker_pending` is valid, clear `breaker_pending` in the same step if `tid == breaker_pending.tid ∧ is_not_before(breaker_pending.lq_idx, lq_snap)` (at `LQIdW`). Any covering squash clears the latch.

**Kill-window state summary:**

| Element | At the squash mark | While held (kill window) | At the physical free |
|---|---|---|---|
| `cause` | Set to `C_KILLED` | Unchanged, excluded from the §3.3 selection predicate (`cause ∉ {C_KILLED, C_DONE}`) | Occupancy ends |
| `allocated` | Stays `True` | Stays `True` (slot cannot recycle) | Cleared (one free per occupancy) |
| Identity (`lrq_idx`, `tlb_hint_id`) and echo bits (`echo_pending`, `tlb_echo_pending`) | Retained | Late walk answers match-and-drop and clear their echo bits. An L1 answer in the window drops lane-local and sets no bit. | Both echo bits clear is the free precondition |
| Pass state (`scheduled`, `pass_in_flight`) | In-flight pass killed at LoadUnit and drives no `enqueue` | Any late `enqueue` return drops with no rewrite and no free | — |
| Stored address / cflow payload | Retained | Never re-issued or read for a new pass | Discarded with slot |

### 3.7 `fu_early_complete` compensation (LoadUnit-owned)

LoadUnit owns all early-complete tracking (`early_fired` for scalar, `uop_early_fired` for vector, LoadUnit §2, §3.8). This structure holds no early-fired state and fires no compensation itself. On `squash_cancel` (or `replay_kill` with a pass in flight), this structure calls LoadUnit `kill_cflow` (§1.4) for every killed entry. Pass-in-flight and never-issued entries use the same path. LoadUnit settles each owed `fu_real_complete` at most once (vector fires one uop-level kill real only when the uop dies with `uop_early_fired` set). Replays never re-early, and NC cflows never early-complete.

**PSQ replay-free separation.** PSQ replay-free frees no ordinary LRQ entry and triggers no `kill_cflow`, except for an AMO load half freed by `replay_kill(tid, lq_idx)` (§3.5). During a store's replay limbo, cleared `sta_done` holds `visibility`, keeping `C_SMF` and `C_RAW` waits sound.

### 3.8 Capacity and liveness

`LRQSize ≥ MaxFlowNum` (Block §2.6) guarantees one uop's cflows fit concurrently. Under partial accept (§3.1), `generation_alloc` accepts `m = min(k, free_count)` cflows in ascending `(lq_idx, tid)` order and refuses the tail. The reachable union is `k ≤ LoadPorts` (§3.1). The declared width is `MaxFlowNum`. A refused cflow holds no LRQ entry and blocks no wake producer. Because one shared coalesce stage is the sole `generation_alloc` caller, no multi-generator race can over-allocate. Refusal fills the queue exactly to `free_count == 0`, so any persistent stall reaches §3.9's trigger occupancy.

**Liveness.** Every blocking cause wakes from external progress outside this structure. `C_FF` and `C_MA` wake from store STA/STD (`data_ready` with settled escape, `st_addr_ready`). `C_ST` and `C_SMF` wake from post-commit drain or PSQ replay re-fire (PSQ §3.6). `C_TM` wakes from DTLB completion, and `C_SO` and the commit gate wake from ROB-head advance. `C_RAR` wakes from `ld_wb_ptr` or become-oldest, `C_AQ` wakes from `ld_wb_ptr` past the aq reference, `C_RAW` wakes from `visibility`, and `C_DM` wakes from D-Cache `rdy()`. Per-bank age selection (§3.3) prevents starvation among ready candidates. Full-queue head stalls are discharged by §3.9.

### 3.9 LRQ-full squash-breaker

**Pending gate.** Detection runs only while `breaker_pending` (§2) is invalid. One firing sets `breaker_pending` to `{tid, rob_idx, lq_idx}` and suppresses further detection across all threads and both classes until a covering squash clears it at §3.5. Because the presentation is sticky until acked (Parent §1.2b W8) and Commit squashes unconditionally (Commit §3.7), the latch always clears.

**Detection and candidate thread rotation.** A thread is stalled when its generation is held by `free_count == 0`. The producer of that fact is the refusal verdict itself. Thread `t` is generation-held in a cycle when a `generation_alloc` element of `t` was refused in that cycle while `free_count == 0`. Sources re-present refused elements every cycle (§3.8). The held level therefore persists while the jam persists. A full queue with no refused presentation fires no breaker. Consider all stalled threads in cyclic `tid` order starting after `breaker_last_victim` (Block §2.4a). For each candidate thread `t` in rotation order, test two victim classes in priority order. Never choose another thread's load, and always skip entries at `uop.rob_idx == rob_head`:
1. **Class 1 (commit-gated):** `free_count == 0`, and thread `t` owns a resident uncommitted commit-gated entry outside `rob_head`. The class covers IO/device entries (`side_effect = bit2 ∨ bit1` from `entries[i].memory_type`) and NC LR entries (`uop.is_lr ∧ ¬isCacheable(entries[i].memory_type)`). The condition is existence of a non-head entry. A head entry plus a younger entry still yields a victim. Select `t`'s uncommitted commit-gated non-head entry with the smallest `uop.lq_idx` (at `LQIdW`). A committed entry is never a victim. It stands inside no squash range (§3.3).
2. **Class 2 (extended blocking waiter, no Class-1 victim):** `free_count == 0`, and thread `t` owns a `blocking == True` entry outside `rob_head`. The condition is existence of a non-head waiter. A head waiter plus a younger waiter still yields a victim. This covers all nine blocking causes (`C_SO`, `C_ST`, `C_AQ`, `C_FF`, `C_SMF`, `C_MA`, `C_RAR`, `C_RAW`, `C_TM`), excluding `C_DM` (`blocking == False`). Select `t`'s oldest non-head `blocking` entry by smallest `uop.lq_idx`.

If thread `t` owns neither victim class, fall through to the next stalled thread in rotation order. If no stalled thread owns a victim of either class, fire no squash. Every resident entry is then in flight or `C_DM` ready-waiting and makes independent progress.

**Invocation and effect.** On a firing, present `violation_signal(kind=breaker, rob_idx, sre_id)` on Parent §1.2b W8 (sticky+ack) with `include_inst = True` (the victim load dies and refetches fresh). The `sre_id` reads from the victim entry's `uop.sre_id` (§2). Update `breaker_last_victim = t` and latch `breaker_pending = {t, rob_idx, lq_idx}`. StoreSetCL does not train on `kind = breaker`, and the parent arbiter treats `breaker` as exempt from violation class-pending (Parent §3.5).

## 4. Timing

| Operation | Latency |
|---|---|
| `generation_alloc` → entry live / selectable | Edge commit next cycle. Not selectable while `scheduled` is set (until s3 fate or s1 diversion). |
| Scalar s0 accept / vector coalesce cflow → entry live | Same edge as generation (§3.1). |
| s3 `enqueue` (replay reuse) → selectable | Next cycle (edge commit). |
| Status wake (frontier change) → selectable | Next cycle (polled in next `@update_once`). |
| s1 `write_resolved_addr` → PA/`memory_type` written, NC/IO diverted | Step (0) of landing pass, before step-(1) free. Diversion selection visibility is the next pass. |
| `C_TM` wake pulse (`translate_result` hint match) → `blocking` clear | Received at step (0). `blocking` clear commits at `@update_ff` (step (6)), and entry is first selectable in next pass. |
| `mdp_wakeup` hit → `C_MA` wait clear | Applied at step (0), first selectable in next pass. `st_addr_ready` poll remains backstop. |
| Selection visibility (general rule) | Any event flipping an entry toward candidacy makes it first selectable in the next pass. Removals keep same-pass effect. |
| Selection → `reissue_out` | Same cycle per bank. LoadUnit instance s0 accepts at N+1 (stays pending if it loses s0 arbitration, never dropped). |
| Replay round trip (s0 → s3) | LoadUnit pipeline latency (LoadUnit §4), departing from stored `resolved_addr`. |
| `visibility` clear → RAW nuke repair | Redirect next cycle (squash and refetch as fresh dynamic instance, Parent §4.2, RAW §3.3). |
| Refused cflow → re-presented and born | Re-presented next cycle and born once drain pops slots (≤ `free_width`/cycle, per drained slot, LQSupport §3.5). |

**Intra-pass order (`@update_once`, `det = 1`):**
- **(0) Head-of-pass events:** apply D-Cache and TLB echo sets/clears, `write_resolved_addr`, `C_TM` hint pulses (edge-committed clear at step (6)), and bundled `mdp_wakeup`. `write_resolved_addr` writes `resolved_addr` and `memory_type` and applies IO/device and NC LR diversion. Within step (0), an echo landed clear for an entry wins over a same-cycle echo issued set for that entry. The two name different requests. The clear settles the older one first.
- **(1) Kills and frees:** apply `pending_squash_cancel` (marks `C_KILLED`, frees unheld entries, clears covering `breaker_pending`, delivers vacuous `lq_free_edge`), `replay_kill`, post-echo frees of `C_DONE` entries, and `kill_cflow` notification to LoadUnit.
- **(2) s3 `enqueue` fates:** apply complete frees, complete-held marks, and replay reuses, clearing `scheduled` and `pass_in_flight`. Combine step-(1) and step-(2) free bits into one LQSupport `free(mask)` call. A step-(1) kill wins over a step-(2) fate for the same entry. The late fate drops (§3.1). A step-(0) diversion and a step-(1) squash on one entry compose as squash. The cause is `C_KILLED`. The diversion's `scheduled` clear is idempotent.
- **(3) Blocking evaluation:** poll committed §1.2 frontiers for frontier causes (`C_TM` is pulse-cleared, not polled here).
- **(4) Banked selection → `reissue_out`:** evaluate head-of-pass candidacy, excluding entries newly flipped toward candidacy this pass while honoring same-pass removals. Set `pass_in_flight` on each bank's winner, and never write `scheduled`.
- **(5) `generation_alloc`:** accept prefix `m = min(k, free_count)` after selection and set `scheduled` on born entries.
- **(6) `@update_ff`:** commit state and edge-committed `C_TM` `blocking` clears.

**Selection visibility rule.** No event landing in a pass makes an entry newly selectable at that pass's step (4). This covers s1 landings, `C_TM` pulses, `mdp_wakeup` hits, s3 fates, and NC/IO diversions: first candidacy is always the next pass. Removals (frees, kills, and squash) take effect in the same pass. Step-(0) landings stay visible to step-(1) frees.

**Replay-free ordering.** PSQ-side replay-free runs after reader steps in the PSQ pass, so no LRQ step reads a freed store mid-pass. A re-issue entering LoadUnit s0 is checked by IQ lazy squash. LRQ selection does not re-check squash.

**Layer mapping:** intake is Layer 1, evaluation and selection are Layers 2–4, and state commit is Layer 5.

## 5. Simplifications and Explicitly Out of Scope

- **No load-side NSQ or ORB.** Generation-side refusal replaces both (§3.8).
- **No cooldown or throttle.** Banked per-thread oldest-wins selection replaces hardware port-monopoly throttling (§3.3).
- **No 2048-cycle `specialMode`.** Replaced by §3.8's liveness discipline and §3.9's squash-breaker.
- **No wakeup-cancel scoreboard.** Polling registered frontiers prevents false wakes from canceled stores, and spurious wakes are benign (§1.2).
- **Banked selection, global allocation.** Selection is banked by `lrq_idx mod LoadPorts` (§3.3), while the entry array and free list stay global (§2, §3.1).
- **Reduced cause set.** No `C_UNCACHE`, `C_DR`, `C_BC`, `C_NK`, `C_WF`, or `C_MF` exists. `C_DM` exists as the 9th replay cause for NC D-Cache non-accept (§0, §3.2).
- **No fast-replay loop.** All retries flow through the LRQ deterministically.
- **Out of scope:** multi-cause arbitration (LoadUnit s3), MergeBuffer internals, StoreSetCL wakeup production, LoadUnit §3.1a coalesce stage, and early-complete tracking and compensation (LoadUnit §3.8). `scheduled` and `pass_in_flight` are in scope and fully specified (§2, §3.1, §3.3).
