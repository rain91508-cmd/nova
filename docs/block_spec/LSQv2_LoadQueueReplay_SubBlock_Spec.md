# LSQv2_LoadQueueReplay (LRQ) — the load's per-cflow physical structure + retry scheduler — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Decisions in Force, 1. Interfaces (1.1 CalleeIfcCL, 1.2 Status reads, 1.3 Output, 1.4 CallerIfcCL Outputs), 2. Internal State, 3. Functionalities (3.1 Birth at generation and enqueue at s3, 3.2a The visibility frontier, 3.2 Blocking initial values and wake conditions, 3.3 Selection and re-issue, 3.4 Return path, 3.5 Squash, 3.6 TLBI stale-on-entry, 3.7 Early-complete compensation, 3.8 Capacity and liveness, 3.9 LRQ-full squash-breaker), 4. Timing, 5. Simplifications and Explicitly Out of Scope.

> **Parent spec:** Block §2 (sizes), Block §3 (call discipline), Block §3.6 (publication table)
> **Wiring parent:** Parent §1.2b rows W6a, W6b, W13, W14
> **Support library:** LQSupport §1.1 (FreeList)
> **Implementation:** `pymtl3/o3/lsq_v2/load_queue_replay_cl.py`

The LRQ serves two roles in one shared structure:
1. **Per-cflow load physical structure.** Every load cflow (scalar or vector) allocates one LRQ entry at generation and frees it out of order at completion. A replayed cflow reuses the same entry with a cause code. The TLBI stale mark lives on the entry. Scalar loads follow the same rule: one aligned scalar load is one cflow (one entry), and one line-crossing scalar load is two cflows (two entries).
2. **Retry scheduler.** A blocked cflow records its blocking cause and wait target on its entry. When the wait clears, banked selection re-issues the oldest ready cflow per bank by `lq_idx` (§3.3).

LRQ-full stalls cflow generation at the source (§3.8). No load-side NSQ and no load-side ORB exist.

## 0. Decisions in Force

The LSQv2 variant is declared at Block §0. This file follows that declaration.

- **Generation-side stall.** LRQ-full refuses the tail of `generation_alloc` at the source (§3.1, §3.8). `LRQSize` is an independent throughput parameter (Block §2.2, §2.6). Where all residents wait on an ungenerated ROB head (`C_SO`, `C_ST`, or IO/device), §3.9's squash-breaker discharges the cycle.
- **No `C_UNCACHE` and commit-gated IO/device.** No uncache queue exists. NC and device loads use the normal PA path (Block §5) and never early-complete, though their VA-indexed L1 probe still fires. Side-effecting IO/device cflows (`side_effect = bit2 ∨ bit1`) wait in the LRQ for `committed` and `drain`, while NC LR cflows wait for `committed` alone (§3.3). Plain NC (`memoryPbmtNc`) does not wait.
- **Sizes.** `LRQSize = 120` at parity and `24` at minimal (Block §2.2, §2.4), subject to `LRQSize ≥ MaxFlowNum` (Block §2.6). This file states no local constants.
- **Cause set (10 values, 4 bits).** `C_FF = 0`, `C_TM = 1`, `C_MA = 2`, `C_ST = 3`, `C_SMF = 4`, `C_SO = 5`, `C_RAR = 6`, `C_RAW = 7`, `C_KILLED = 8`, `C_DM = 9`. LoadUnit s3 arbitrates multi-cause replays into one cause per entry. `C_KILLED` is the squash mark (§3.5) and never enters s3 arbitration. `C_DM` is the NC D-Cache non-accept retry cause. No `C_DR`, `C_BC`, `C_NK`, `C_WF`, or `C_MF` exists.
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
| `enqueue` | LoadUnit s3 (Parent §1.2b W6b) | `(tid, reqs: [(tid, lrq_idx, cflow, cause, block_ref, tlb_hint_id?)] ≤ LoadPorts)` | 1 call | The s3 fate edge (never allocates). Every element carries its own `tid` asserted against `entries[lrq_idx].uop.tid`. Complete frees the LRQ slot only (never RAR). Replay reuses `lrq_idx`, rewrites `cause`, `block_ref`, and `tlb_hint_id` (`:= lrq_idx` on `C_TM`), re-evaluates `blocking`, and clears `scheduled` and `pass_in_flight` (§3.1). Flushed returns drop without rewrite or free (§3.5). |
| `generation_alloc` | LoadUnit / Vector-LDU coalesce and scalar s0 accept (Parent §1.2b W6a) | `(tid, cflows: [(tid, cflow, uop, cause, block_ref, resolved_addr, mb_link?, cluster_id, iq_local_id)] ≤ MaxFlowNum)` | 1 call, combined partial accept | Birth edge (§3.1, §3.8). One combined call per cycle carries the union of all sources' generation events ordered by ascending `(lq_idx, tid)`. Accepts the longest prefix `m = min(k, free_count)` and refuses the tail (sources hold and re-present next cycle). Returns per-cflow verdicts `[(lq_idx, lrq_idx or refused)]` combinationally. Writes birth fields and sets `scheduled`. `tlb_hint_id` starts `None`. `k > MaxFlowNum` is a hard raise. |
| `generation_hold` | LoadUnit / Vector-LDU coalesce | combinational read (`free_count`) | — | Read-only view of global `free_count` (§1.2). Not a call and not a pre-poll gate: sources always present on `generation_alloc` and follow its per-cflow refusal verdicts (§3.8). |
| `write_resolved_addr` | LoadUnit s1 (Parent §1.2b W35) | `(tid, resolved_addr_writes: [(tid, lrq_idx, resolved_addr, memory_type)] ≤ LoadPorts)` | 1 call | Writes the line PA plus 3-bit `memory_type` on every s1 translate HIT, clearing `stale` on uncondemned fresh results (§3.6). When `memory_type` is side-effecting IO/device, diverts the entry to commit-gated pending state and clears `scheduled` (§3.3). Applied at §4 step (0). Diversion selection visibility is the next pass. |
| `squash_cancel` | Squash fan-out (Parent §1.2b W13, order 5) | `(tid, lq_snap, include_inst)` | 1 call | Marks entries with `uop.tid == tid ∧ is_not_before(uop.lq_idx, lq_snap)` (at `LQIdW`, in both `include_inst` arms) with `cause = C_KILLED` and notifies LoadUnit via `kill_cflow` (§1.4, §3.5). Holds the slot out of `free_list` while `echo_pending` or `tlb_echo_pending` is set (§3.5). Delivers vacuous `lq_free_edge(lq_idx)` for empty flushed positions and clears covering `breaker_pending` (§3.5). |
| `replay_kill` | Parent §3.7 handler (Parent §1.2b W34 second listener) | `(tid, lq_idx)` | 1 call | Frees the AMO load-half entry matching `uop.tid == tid ∧ uop.lq_idx == lq_idx` at store replay-free (§3.5). Uses the same echo hold, `kill_cflow` notification (if pass in flight), and `lq_free_edge` delivery as `squash_cancel`. |
| `tlbi_inv` | TLBI router (Parent §1.2b W16) | `(tid)` | 1 call | Marks `stale` on every translated entry (line PA written) with `uop.tid == tid` at §4 step (3a) (§3.6). If `tlb_echo_pending` is set on a marked entry, sets `req_condemned` (§2, §3.6). Serves as the stale re-arm wake edge. First re-translation admission is the next pass (§4). |
| `mdp_wakeup` | StoreSetCL (Parent §1.2b W14) | `(tid, vsq_ids)` per group, at most `MaxThreads` groups, total `vsq_ids` ≤ `DependentBroadcastWidth` | 1 call | Bundled event wake for `C_MA` waiters (§3.2). A waiter hits when the group for its `tid` contains its `block_ref`. Applied at §4 step (0), and cleared waiters become selectable in the next pass (§4). Spurious-benign, with `st_addr_ready` poll as the backstop. |
| `dcache_echo_issued` | LoadUnit s2 (Parent §1.2b W39) | `(tid, issued: [(tid, lrq_idx)] ≤ LoadPorts)` | 1 call | Sets `entries[lrq_idx].echo_pending` on each accepted `dcache_load_pa_req` at §4 step (0), before step-(1) free evaluation. Asserts `element.tid == entry.uop.tid`. |
| `dcache_echo_landed` | LoadUnit s3 (Parent §1.2b W40) | `(tid, landed: [(tid, lrq_idx)] ≤ LoadPorts)` | 1 call | Clears `entries[lrq_idx].echo_pending` on every s3 `LoadDCacheResp` `cflow_hint` match (consumed or dropped) at §4 step (0), releasing the D-Cache echo hold in the same pass. |
| `tlb_echo_issued` | LoadUnit s0 (Parent §1.2b W43) | `(tid, issued: [(tid, lrq_idx)] ≤ LoadPorts)` | 1 call | Sets `entries[lrq_idx].tlb_echo_pending` on each accepted `translate_req` at §4 step (0), before step-(1) free evaluation. Asserts `element.tid == entry.uop.tid`. |
| `tlb_echo_landed` | LoadUnit s1 (Parent §1.2b W44) | `(tid, landed: [(tid, lrq_idx)] ≤ DTLBPorts)` | 1 call | Clears `entries[lrq_idx].tlb_echo_pending` on every `translate_result` landing (consumed or dropped, while the miss arm does not clear) at §4 step (0). Duplicate entries in one cycle are idempotent. |

### 1.2 Status reads (polled every cycle, blocking evaluation inputs)

| Read | Source | Consumed by cause |
|---|---|---|
| `st_addr_ready` frontier | Parent publication table (Block §3.6) | `C_MA` (per-uop gate for strict and non-strict entries). |
| `drain` frontier | Parent publication table (Block §3.6) | `C_SMF` (drain half), `C_ST` (including AMO-DRAIN), and §3.3 IO/device commit gate's drain term. |
| `visibility` frontier | Parent publication table (Block §3.6) | `C_SMF` (visibility half), `C_RAW` (second disjunct), and RAW registration/release (§3.2a). Not a load-completion gate. |
| `data_ready` frontier | Parent publication table (Block §0, §3.6, PSQ §3.8) | `C_FF` only (`is_not_before(data_ready_frontier, block_ref) ∨ sq_empty`, §3.2). Wake datum only, never a hold. |
| `rob_head` | Parent publication table (Block §3.6) | `C_SO` (`uop.rob_idx == rob_head`) and §3.9 breaker head-sparing check. Not read by §3.3's commit gate (which reads `committed`). |
| `rar_full`, `ld_wb_ptr` | RAR / VLQ | `C_RAR` only. |
| `raw_full`, `visibility` frontier | RAW / publication table | `C_RAW` only. |
| `translate_result` hint match (`tlb_hint`) | Parent §3.4 carrier (i) | `C_TM` per-request wake pulse (`entry.tlb_hint_id == translate_result.tlb_hint`, §3.2). `tlb_walk_done[tid]` keeps only its outstanding-set-empty meaning and is not a `C_TM` or stale wake. |
| `sq_empty` | Parent publication table | `C_FF`, `C_MA`, and `C_ST` wake disjuncts (§3.2). |
| `dcache_load_pa_rdy[bank]` | LoadUnit instance `bank` | The level is LoadUnit instance `bank`’s `dcache_load_pa_req` port `rdy()`: the D-Cache intake ready. Its low at an attempt cycle is the `C_DM` non-accept. `C_DM` selection ready gate (§3.2, §3.3). |
| `free_count` | Internal (`free_list.free_slot_cnt`, LQSupport §1.1) | Single global exact non-prealloc count judging `generation_alloc` prefix acceptance (§3.1, §3.8). |

**Spurious-wake principle:** every wake may be spurious. A spurious wake costs one live-entry re-issue round trip from `resolved_addr` and never affects correctness. This principle applies only to live-entry replays, never to nukes (§3.2a).

### 1.3 Output (free internal interface, Block §3.6)

| Output | Payload | Per-cycle bound | Semantics |
|---|---|---|---|
| `reissue_out` | `(tid, lrq_idx, cflow payload with resolved_addr and uop.force_virt, retranslate: 1 bit)` | 1/cycle per bank (`bank = lrq_idx mod LoadPorts`, up to `LoadPorts` set-wide) | Bank `b`'s selected winner goes directly to LoadUnit instance `b` s0 (`lrq_reissue`, LoadUnit §1.1), never to the issue router or W2. `tid` leads (from `uop.tid`). Departs from stored `resolved_addr` without re-reading operands. LoadUnit latches `lrq_idx` as `lrq_entry_id`. `retranslate = 1` selects stale re-translation from `resolved_addr.vaddr` (LoadUnit §3.10). `retranslate = 0` selects normal replay or commit-gated first IO/device issue. No era stamp rides this port. |
| `stale_count[tid]` / `has_stale[tid]` | Combinational read of committed `stale` marks | Any | Owner-filtered count of entries with `stale ∧ uop.tid == tid` (`has_stale[tid] = stale_count[tid] != 0`). Consumed by parent `tlbi_sync_comp` (Block §6.7) and LoadUnit `has_stale` (LoadUnit §1.2). Durable level, not a pulse. |

### 1.4 CallerIfcCL Outputs

On `squash_cancel` (or `replay_kill` with a pass in flight), this structure calls LoadUnit `kill_cflow` (LoadUnit §1.1). Payload: `(tid, kills: [(tid, lrq_idx, lq_idx, uop_idx, isvec, cluster_id, iq_local_id)] ≤ LRQSize)`, 1 call per cycle. Each element carries its own `tid` asserted against `entry.uop.tid`. LoadUnit settles all owed `fu_real_complete` compensations from its own records (§3.7). This structure fires no compensation itself and fires no data writeback.

## 2. Internal State

One global shared structure `state_lrq = { entries, free_list }` of aggregate depth `LRQSize` with no per-thread admission floor. Storage and allocation are global, while selection is banked by `bank = lrq_idx mod LoadPorts` (§3.3). `entries[i].uop.tid` is the owner field for every owner-filtered scan.

| Field | Reset | Set / cleared by | Meaning |
|---|---|---|---|
| `entries[i].allocated` | `False` | Set by `generation_alloc`. Cleared by s3 `enqueue` complete, post-hold squash free (§3.5), and `replay_kill` (§3.5). | Entry occupies one slot for one live load cflow. Never set at s3. |
| `entries[i].scheduled` | `True` | Set by `generation_alloc`. Cleared by any s3 fate (`enqueue`), s1 NC/IO diversion (`write_resolved_addr`), or squash mark (§3.5). | Tracks the first pass in flight. Selection never writes this bit. |
| `entries[i].pass_in_flight` | `False` | Set by §3.3 selection on `reissue_out`. Cleared by any s3 fate (`enqueue`), TLBI annulment (§3.6), or entry free. | Tracks every re-issue pass in flight. Together `¬scheduled ∧ ¬pass_in_flight` means no pass is in flight. |
| `entries[i].committed` | `False` | Set by parent commit walk at `uop.rob_idx` retire (diversion-enabled retire for gated entries, Parent §3.3). Cleared at free. | Commit-gate release mark (§3.3) for IO/device and NC LR entries. Unread for other classes. |
| `entries[i].commit_priv` | — | Latched by parent commit walk with `committed` from committed CSR state (Commit §3.6). | Access privilege for a post-commit faulted response's async fault record (Block §3.8). |
| `entries[i].release_owed` | `False` | Set by parent when Commit's free trigger skips dest release on a younger overwriter (Parent §3.4). Cleared at free. | Read at writeback completion (LoadUnit §3.4 row 6) to fire the W48 dest-release custody edge. |
| `entries[i].uop` | — | Written at `generation_alloc`, and replay-varying fields rewritten at s3 replay `enqueue`. | Re-issue identity: `rob_idx`, `uop_idx`, `lq_idx`, `sq_snap` (VSQ id), `pc`, `size`, `dest_phys_reg`, `tid`, `isvec`, `force_virt`. `uop_idx` is not a squash key (§3.5). |
| `entries[i].cflow` | — | Written at `generation_alloc`. | Cflow descriptor housed by this entry. |
| `entries[i].cluster_id` / `iq_local_id` | — | Written at `generation_alloc`. | IQ identity pair carried on `kill_cflow` (§1.4) so LoadUnit can fire `fu_real_complete` (§3.7). |
| `entries[i].resolved_addr` | — | Birth writes VA and `bank_map`. `write_resolved_addr` (§1.1) writes the line PA at s1 HIT. | Stored address `{vaddr, line_paddr, bank_map}` for live-entry replay and stale re-translation (§3.6). |
| `entries[i].memory_type` | — | Written by `write_resolved_addr` (§1.1) at s1 HIT from LoadUnit `s1_l`. | Whole 3-bit Block §5 `memory_type` (`b000` cacheable, `b001` `memoryPbmtNc`, `b010` `memoryPbmtIo`, `b101` `devicePbmtNc`, `b111` `deviceIo`). Consumers extract `side_effect = bit2 ∨ bit1`. |
| `entries[i].mb_link` | — | Written at `generation_alloc` (vector only). | Stored minimum `{mb_index, bank_map}`. Element-to-byte mapping is re-derived combinationally on return (LoadUnit §3.1a #4). No element-key set is stored. |
| `entries[i].cause` | — | Written at `generation_alloc`. Rewritten at s3 replay `enqueue` or `squash_cancel` (`C_KILLED`). | One of 10 values (4 bits, §0). Asserted one-hot at free. |
| `entries[i].blocking` | Per-cause (§3.2) | Set at `generation_alloc` and s3 replay `enqueue`. Cleared by wake poll or `C_TM` hint pulse (edge-committed at `@update_ff`). | Blocked entries are not selectable. Set-only at enqueue, clear-only on wake. For `C_TM`, initialized to `tlb_echo_pending` at s3 `enqueue`. |
| `entries[i].block_ref` | — | Written at `generation_alloc`, rewritten at s3 replay `enqueue`. | Wait target: VSQ id for `C_MA`/`C_FF`/`C_SMF`/`C_ST`/`C_RAW`, `lq_idx` for `C_RAR`, unused for `C_SO`/`C_TM`/`C_DM`. |
| `entries[i].tlb_hint_id` | `None` | Written at s3 `enqueue` (`C_TM` replay only) as global `lrq_idx`. Never written at birth. | Per-request walk id polled by `C_TM` (`entry.tlb_hint_id == translate_result.tlb_hint`, §3.2). Globally unique across threads, held until response drops (§3.5). |
| `entries[i].walk_fault` | `none` | Written at the §4 step (0) wake on a fault outcome. Consumed at re-issue. | The walk fault for a born-fault re-issue. The pass carries it from s0 and takes the s3 fault fate. |
| `entries[i].stale` | `False` | Set by `tlbi_inv` (§3.6) on translated entries of `tid`. Cleared by uncondemned fresh `write_resolved_addr` (§3.6). | Entry-durable TLBI stale mark. Exported via `stale_count` (§1.3). |
| `entries[i].echo_pending` | `False` | Set by `dcache_echo_issued` (W39). Cleared by `dcache_echo_landed` (W40) and at free. | PL2 response outstanding for this `lrq_idx`. At most one response can be in flight per entry. A forward-hit completion frees the entry with this bit set. The read stands cancelled. The slot rebirth waits two cycles after the free. |
| `entries[i].tlb_echo_pending` | `False` | Set by `tlb_echo_issued` (W43). Cleared by `tlb_echo_landed` (W44) and at free. | TLB walk outstanding for this `lrq_idx`. At most one TLB request can be in flight per entry. |
| `entries[i].req_condemned` | `False` | Set by `tlbi_inv` at step (3a) when `tlb_echo_pending` is set. Cleared when condemned result drops or at free. | Marks an in-flight `translate_req` condemned by a TLBI mark so its answer drops without clearing `stale` (§3.6). |
| `free_list` | `full` | LQSupport §1.1 (non-prealloc exact count) | Single global slot allocator of depth `LRQSize`. |
| `breaker_last_victim` | `0` | Written on §3.9 breaker firing with victim's `tid`. | Cyclic rotation state for multi-stalled breaker tie-break (Block §2.4a). |
| `breaker_pending` | invalid | Set by §3.9 breaker firing to `{tid, rob_idx, lq_idx}`. Cleared by covering §3.5 squash. | Gates §3.9 detection so one jam produces exactly one breaker firing. |
| `stale_last[bank]` | `0` | Set on bank `b` stale-class fire, cleared on normal-class fire, and holds on no fire. | Per-bank bounded-stale-drain bit (§3.3). |
| `rr_last_served[bank]` | none | Written on bank `b` `reissue_out` fire with served winner's `tid` (skips do not write). | Per-bank cross-thread round-robin state (§3.3, Block §2.4a). |

No `rar_reg` field and no `early_fired` field exist on LRQ entries (§0, §3.7). `scheduled` and `pass_in_flight` remain two separate bits over disjoint pass windows.

## 3. Functionalities

### 3.1 Birth at generation and enqueue at s3 (the two edges)

**Birth (`generation_alloc`).** Every load cflow allocates its LRQ slot when generated. Vector cflows allocate at LoadUnit §3.1a #3 coalesce, and scalar loads allocate at s0 accept (1 cflow aligned, 2 line-crossing). One combined call per cycle carries the union of all generation events ordered by ascending `(lq_idx, tid)`. Under `FlowIssueRate = 1`, `k ≤ MaxFlowNum` (at most `LoadPorts + 1` events, or 7 cflows with cross-line splits).

The LRQ partially accepts the longest prefix `m = min(k, free_count)` in one serialized decision and refuses the tail (§3.8). If the prefix splits a cross-line scalar pair, the accepted half proceeds and the refused half stays with its source for re-presentation next cycle. Each accepted cflow is born into the ordinary fate set of §3.4. It completes, replays under a latched cause, is flushed on a same-cycle redirect, or is killed. No accepted cflow has a fate outside §3.4’s rows. Each born entry writes `uop`, `cflow`, `mb_link`, `cluster_id`, `iq_local_id`, initial `blocking`, and `resolved_addr` (VA and `bank_map`), and sets `scheduled = True`. Line PA arrives at s1 via `write_resolved_addr`. Masked-off flows allocate nothing. `k > MaxFlowNum` is unreachable by construction. A wider presentation is a caller-contract violation and raises a hard error. The refusal path never raises.

**Fate edge (`enqueue` at s3).** Never allocates. Both fate kinds clear `scheduled` and `pass_in_flight`:
1. **Complete (`¬is_replay` or `is_replay ∧ ¬need_rep`):** frees the LRQ slot `lrq_idx` and nothing else (RAR owns its own registration lifetime, RAR §3.3).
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
| `C_TM` | This request's DTLB walk response | `entries[i].tlb_echo_pending` at s3 `enqueue` (born clear if answer landed first) | Per-request `translate_result` pulse matching `entry.tlb_hint_id == translate_result.tlb_hint` (`tlb_hint_id := lrq_idx`). Pulse clears `blocking` directly, edge-committed at `@update_ff` (§4). Unmatched pulses drop. A fault outcome latches `walk_fault` on the entry. The re-issue is a born-fault pass. |
| `C_MA` | Predicted store's address (strict: `sq_snap`) | `True` unless wake already holds | `is_not_before(st_addr_ready, block_ref) ∨ mdp_wakeup-hit ∨ sq_empty` (strict and non-strict alike). `mdp_wakeup-hit` checks the bundled call's group for `uop.tid` containing `block_ref` at §4 step (0). |
| `C_ST` | All older stores drained (including AMO-DRAIN, with `block_ref = uop.sq_snap` pre-own-reserve) | `True` | `is_not_before(drain, uop.sq_snap) ∨ sq_empty`. |
| `C_SMF` | Blocking store visible (re-STA/STA) or drained | `True` | `is_not_before(drain, block_ref) ∨ is_not_before(visibility_frontier, block_ref)`. A blocker already visibility-passed at registration wakes on the drain term alone. The visibility term stands only for a blocker not yet visibility-passed. |
| `C_SO` | Strictly-ordered load at ROB head | `True` | `uop.rob_idx == rob_head`. |
| `C_RAR` | RAR space or become oldest | `True` | `¬rar_full ∨ ¬is_after(uop.lq_idx, ld_wb_ptr)` (compared at `LQIdW`, RAR §2, §3.5). |
| `C_RAW` | RAW space or older stores visible | `True` | `¬raw_full ∨ is_not_before(visibility, uop.sq_snap)` (RAW §3.1 #4). |
| `C_DM` | Bank's D-Cache intake ready (`dcache_load_pa_rdy[bank]`) | `False` | No wake edge. Gated by §3.3's `ready_gated` selection check while `dcache_load_pa_rdy[bank]` is low. `block_ref` is unused. |

**Liveness gate on `block_ref`.** For `C_FF`, `C_MA` (non-strict), and `C_SMF`, read the target VSQ entry's `allocated` and `marked` bits (VSQ §1.3) before evaluating `is_not_before(frontier, block_ref)`. If the target is stale (`¬allocated ∨ marked`), clear the wait immediately without comparing age (same rule at StoreSetCL §3, LoadUnit §3.3, RAR §3.3, and VSQ §3.3b). Frontier-bound operands (`uop.sq_snap` in `C_ST`, `C_RAW`, and strict `C_MA`) are exempt from this gate because no target entry exists at the frontier value. Frontier comparisons rely on VSQ §3.3b's ring-distance assert.

### 3.3 Selection and re-issue (banked age selection)

**Normal candidate predicate:** `allocated ∧ ¬scheduled ∧ ¬blocking ∧ ¬pass_in_flight ∧ ¬head_gated ∧ ¬stale ∧ cause ≠ C_KILLED ∧ ¬ready_gated`.


**Stale-class candidate predicate:** `stale ∧ allocated ∧ ¬scheduled ∧ ¬pass_in_flight ∧ ¬tlb_echo_pending ∧ cause ≠ C_KILLED`. Neither `blocking`, `head_gated`, nor `ready_gated` gates the stale class. The `cause ≠ C_KILLED` term excludes first-pass entries killed while an echo is still outstanding.

**Commit gate (`head_gated`).** Derived each cycle from `entries[i].committed` (§2) and `entries[i].memory_type`:
- **IO/device class (`side_effect = bit2 ∨ bit1`):** covers the three side-effecting Block §5.1 encodings (`memoryPbmtIo` `b010`, `devicePbmtNc` `b101`, `deviceIo` `b111`). Plain NC (`memoryPbmtNc` `b001`) has `side_effect = 0` and is never diverted or gated. A side-effecting entry is gated while `¬committed ∨ is_before(drain, uop.sq_snap)`. Both first selection (after s1 diversion) and re-issues require `committed` and `drain` past `uop.sq_snap`.
- **NC LR class (`is_lr ∧ ¬isCacheable(uop.memory_type)`):** gated by `¬committed` alone, with no `drain` term (LoadUnit §3.9).
- **Progress:** a gated uop reports retire-ready at its s1 diversion (LoadUnit §3.2 #6). The commit walk retires it and sets `committed` without waiting on this gate (Parent §3.3).

**Ready gate (`ready_gated`).** A `C_DM` entry is `ready_gated` while `dcache_load_pa_rdy[bank]` (§1.2) is low, and selectable only while high. This gate is evaluated combinationally every cycle with `blocking = False` and does not apply to the stale class.

**Banked selection and bounded stale drain.** Selection runs per bank (`bank = lrq_idx mod LoadPorts`), scanning indices `b, b + LoadPorts, …`. Each bank emits at most one `reissue_out` per cycle directly to LoadUnit instance `b` s0. Storage and allocation stay global, so cross-bank age is not compared.
- **Per-bank class arbitration:** the stale class preempts the normal class in bank `b`, unless `stale_last[bank] == 1` and a normal candidate exists in bank `b`. In that case, the normal class wins. A stale fire sets `stale_last[bank] = 1`, a normal fire clears it, and no fire leaves it unchanged.
- **Stage 1 (per-thread oldest):** within the winning class in bank `b`, partition candidates by `uop.tid`. In each thread's partition, select the candidate with the smallest `uop.lq_idx` at `LQIdW` against that thread's `ld_wb_ptr` (Block §0, age only, no cause-class priority).
- **Stage 2 (cross-thread round-robin):** arbitrate per-thread winners in bank `b` by work-conserving round-robin starting after `rr_last_served[bank]` (Block §2.4a). Skip threads with no winner, and update `rr_last_served[bank]` only on an actual fire.
- **Output effects:** emit the winner on bank `b`'s `reissue_out` (`retranslate = 1` for stale class, `0` for normal or diverted IO/device first issue) and set `pass_in_flight = True`. Selection never writes `scheduled`.

### 3.4 Return path

Each re-issued cflow ends at LoadUnit s3 in one of three outcomes. Complete frees the LRQ slot (§3.1 #1), fail-new-cause reuses it (§3.1 #2), and squashed frees it via §3.5. Its `resolved_addr` and `mb_link` stay unchanged across round trips because the MergeBuffer slot frees only at whole-uop completion (MergeBuffer §1).

### 3.5 Squash and kill

**Squash (`squash_cancel`, Parent §1.2b W13 order 5).** Mark every allocated entry matching `uop.tid == tid ∧ is_not_before(uop.lq_idx, lq_snap)` (at `LQIdW`) with `cause = C_KILLED` and clear `scheduled`. This test runs in both `include_inst` arms because Commit §3.7 already selected the range start `lq_snap`. Notify LoadUnit via `kill_cflow` (§1.4, §3.7) for every killed entry. This call never frees RAR registrations (RAR §3.2 #2 runs at W13 order 4). A nuke (`raw_nuke`, `rar_flush_after`) is a special case of this squash: entries free here and loads refetch fresh without carrying stored addresses (§3.2a).

**Free ownership and exactly-once guard.** `squash_cancel` is the sole free owner for every flushed entry (with or without a pass in flight). Killed passes drive no `enqueue`, and any late s3 return in the flushed range drops without rewrite or free (§3.1). Every occupancy contributes exactly one free bit to LQSupport `free(mask)` (draining at most `free_width` slots per cycle, per drained slot, LQSupport §1.1, §3.5). A duplicate free bit is a hard assert.

**Echo hold and free rule.** A marked entry enters the FreeList mask only when `marked ∧ ¬echo_pending ∧ ¬tlb_echo_pending`. While either echo bit is set, the slot stays allocated and out of `free_list`. Late `translate_result` and `LoadDCacheResp` echoes then match and drop against the held `lrq_idx` without aliasing. When both echo bits clear at §4 step (0), step (1) of that same pass frees the slot.

**`replay_kill(tid, lq_idx)` (Parent §1.2b W34).** Frees the AMO load-half entry matching `uop.tid == tid ∧ uop.lq_idx == lq_idx` at store replay-free, if still allocated. Uses the identical echo hold, exactly-once guard, `kill_cflow` notification (if a pass is in flight), and `lq_free_edge` delivery as `squash_cancel`.

**`lq_free_edge(lq_idx)` delivery and vacuous squash edge.** The last LRQ entry of `(tid, lq_idx)` to physically free delivers `lq_free_edge(lq_idx)` to release the VLQ hold (VLQ §3.3). This covers normal completion, fault completion, squash, and `replay_kill`. This condition uses a same-pass scan (no counter): it fires when, after applying this pass's frees, no remaining allocated entry matches `(tid, lq_idx)`. In addition, `squash_cancel` delivers `lq_free_edge(lq_idx)` vacuously for every `lq_idx` in the flushed range that has no allocated LRQ entry of `tid` (producing no FreeList bit).

**`breaker_pending` clear.** When `squash_cancel` runs and `breaker_pending` is valid, clear `breaker_pending` in the same step if `tid == breaker_pending.tid ∧ is_not_before(breaker_pending.lq_idx, lq_snap)` (at `LQIdW`). Any covering squash clears the latch.

**Kill-window state summary:**

| Element | At the squash mark | While held (kill window) | At the physical free |
|---|---|---|---|
| `cause` | Set to `C_KILLED` | Unchanged, excluded from both §3.3 selection predicates (`cause ≠ C_KILLED`) | Occupancy ends |
| `allocated` | Stays `True` | Stays `True` (slot cannot recycle) | Cleared (one free per occupancy) |
| Identity (`lrq_idx`, `tlb_hint_id`) and echo bits (`echo_pending`, `tlb_echo_pending`) | Retained | Late responses match-and-drop and clear their echo bits | Both echo bits clear is the free precondition |
| Pass state (`scheduled`, `pass_in_flight`) | In-flight pass killed at LoadUnit and drives no `enqueue` | Any late `enqueue` return drops with no rewrite and no free | — |
| Stored address / cflow payload | Retained | Never re-issued or read for a new pass | Discarded with slot |

### 3.6 TLBI: stale-on-entry

`tlbi_inv(tid)` (§1.1, Parent §1.2b W16) marks `stale = True` on every translated entry with `uop.tid == tid`. An entry qualifies only after `write_resolved_addr` writes its line PA (birth VA alone does not qualify).

- **Mark-driven re-arm and serialization:** the `stale` mark itself is the wake edge (no epoch counter or level exists). Admission to §3.3's stale selection class starts in the next pass (§4). Serialization allows at most one `translate_req` outstanding per entry (`¬tlb_echo_pending` gates re-issue).
- **Condemnation (`req_condemned`):** if any `tlbi_inv` mark (first, second, or later) finds `tlb_echo_pending` set on a marked entry at step (3a), it sets `req_condemned = True`. When a condemned response lands, it drops without calling `write_resolved_addr` or clearing `stale`. Its landing clears `tlb_echo_pending` and `req_condemned`, leaving the entry in the stale class for a fresh re-translation.
- **LoadUnit annulment:** if an entry is marked while its pass is in flight, LoadUnit §3.10 annuls the pass. Annulment clears `scheduled` and `pass_in_flight` without an s3 fate, revokes s2 registrations, and exposes the entry to the stale class.
- **Fresh clear and export:** an uncondemned fresh translate HIT calls `write_resolved_addr` (§1.1), refreshes `resolved_addr` and `memory_type`, and clears `stale`. `stale_count[tid]` and `has_stale[tid]` (§1.3) export committed marks to `tlbi_sync_comp` (Block §6.7) and LoadUnit §1.2.

### 3.7 `fu_early_complete` compensation (LoadUnit-owned)

LoadUnit owns all early-complete tracking (`early_fired` for scalar, `uop_early_fired` for vector, LoadUnit §2, §3.8). This structure holds no early-fired state and fires no compensation itself. On `squash_cancel` (or `replay_kill` with a pass in flight), this structure calls LoadUnit `kill_cflow` (§1.4) for every killed entry. Pass-in-flight and never-issued entries use the same path. LoadUnit settles each owed `fu_real_complete` at most once (vector fires one uop-level kill real only when the uop dies with `uop_early_fired` set). Replays never re-early, and NC cflows never early-complete.

**PSQ replay-free separation.** PSQ replay-free frees no ordinary LRQ entry and triggers no `kill_cflow`, except for an AMO load half freed by `replay_kill(tid, lq_idx)` (§3.5). During a store's replay limbo, cleared `sta_done` holds `visibility`, keeping `C_SMF` and `C_RAW` waits sound.

### 3.8 Capacity and liveness

`LRQSize ≥ MaxFlowNum` (Block §2.6) guarantees one uop's cflows fit concurrently. Under partial accept (§3.1), `generation_alloc` accepts `m = min(k, free_count)` cflows in ascending `(lq_idx, tid)` order and refuses the tail (`k ≤ MaxFlowNum`). A refused cflow holds no LRQ entry and blocks no wake producer. Because one shared coalesce stage is the sole `generation_alloc` caller, no multi-generator race can over-allocate. Refusal fills the queue exactly to `free_count == 0`, so any persistent stall reaches §3.9's trigger occupancy.

**Liveness.** Every blocking cause wakes from external progress outside this structure. `C_FF` and `C_MA` wake from store STA/STD (`data_ready` with settled escape, `st_addr_ready`). `C_ST` and `C_SMF` wake from post-commit drain or PSQ replay re-fire (PSQ §3.6). `C_TM` wakes from DTLB completion, and `C_SO` and the commit gate wake from ROB-head advance. `C_RAR` wakes from `ld_wb_ptr` or become-oldest, `C_RAW` wakes from `visibility`, and `C_DM` wakes from D-Cache `rdy()`. Per-bank age selection and per-bank bounded stale drain (§3.3) prevent starvation among ready candidates. Full-queue head stalls are discharged by §3.9.

### 3.9 LRQ-full squash-breaker

**Pending gate.** Detection runs only while `breaker_pending` (§2) is invalid. One firing sets `breaker_pending` to `{tid, rob_idx, lq_idx}` and suppresses further detection across all threads and both classes until a covering squash clears it at §3.5. Because the presentation is sticky until acked (Parent §1.2b W8) and Commit squashes unconditionally (Commit §3.7), the latch always clears.

**Detection and candidate thread rotation.** A thread is stalled when its generation is held by `free_count == 0`. Consider all stalled threads in cyclic `tid` order starting after `breaker_last_victim` (Block §2.4a). For each candidate thread `t` in rotation order, test two victim classes in priority order. Never choose another thread's load, and always skip entries at `uop.rob_idx == rob_head`:
1. **Class 1 (IO/device):** `free_count == 0`, thread `t` owns a resident uncommitted IO/device entry (`side_effect = bit2 ∨ bit1` from `entries[i].memory_type`), and `t`'s oldest such entry is not at `rob_head`. Select `t`'s uncommitted IO/device entry with the smallest `uop.lq_idx` (at `LQIdW`). A committed IO/device entry is never a victim. It stands inside no squash range (§3.3).
2. **Class 2 (extended blocking waiter, no Class-1 victim):** `free_count == 0`, thread `t` owns a `blocking == True` entry, and its oldest waiter is not at `rob_head`. This covers all eight blocking causes (`C_SO`, `C_ST`, `C_FF`, `C_SMF`, `C_MA`, `C_RAR`, `C_RAW`, `C_TM`), excluding `C_DM` (`blocking == False`). Select `t`'s oldest non-head `blocking` entry by smallest `uop.lq_idx`.

If thread `t` owns neither victim class, fall through to the next stalled thread in rotation order. If no stalled thread owns a victim of either class, fire no squash. Every resident entry is then in flight or `C_DM` ready-waiting and makes independent progress.

**Invocation and effect.** On a firing, present `violation_signal(kind=breaker, rob_idx, sre_id)` on Parent §1.2b W8 (sticky+ack) with `include_inst = True` (the victim load dies and refetches fresh). Update `breaker_last_victim = t` and latch `breaker_pending = {t, rob_idx, lq_idx}`. StoreSetCL does not train on `kind = breaker`, and the parent arbiter treats `breaker` as exempt from violation class-pending (Parent §3.5).

## 4. Timing

| Operation | Latency |
|---|---|
| `generation_alloc` → entry live / selectable | Edge commit next cycle. Not selectable while `scheduled` is set (until s3 fate or s1 diversion). |
| Scalar s0 accept / vector coalesce cflow → entry live | Same edge as generation (§3.1). |
| s3 `enqueue` (replay reuse) → selectable | Next cycle (edge commit). |
| Status wake (frontier change) → selectable | Next cycle (polled in next `@update_once`). |
| s1 `write_resolved_addr` → PA/`memory_type` written, `stale` cleared, NC/IO diverted | Step (0) of landing pass, before step-(1) free and step-(3a) stale mark. Diversion selection visibility is the next pass. |
| `C_TM` wake pulse (`translate_result` hint match) → `blocking` clear | Received at step (0). `blocking` clear commits at `@update_ff` (step (6)), and entry is first selectable in next pass. |
| `mdp_wakeup` hit → `C_MA` wait clear | Applied at step (0), first selectable in next pass. `st_addr_ready` poll remains backstop. |
| Selection visibility (general rule) | Any event flipping an entry toward candidacy makes it first selectable in the next pass. Removals keep same-pass effect. |
| Selection → `reissue_out` | Same cycle per bank. LoadUnit instance s0 accepts at N+1 (stays pending if it loses s0 arbitration, never dropped). |
| Replay round trip (s0 → s3) | LoadUnit pipeline latency (LoadUnit §4), departing from stored `resolved_addr`. |
| `visibility` clear → RAW nuke repair | Redirect next cycle (squash and refetch as fresh dynamic instance, Parent §4.2, RAW §3.3). |
| `tlbi_inv` → stale marks visible | Marks apply at step (3a). First admission to stale selection class is next pass, and `stale_count` reflects marks at edge commit. |
| Refused cflow → re-presented and born | Re-presented next cycle and born once drain pops slots (≤ `free_width`/cycle, per drained slot, LQSupport §3.5). |

**Intra-pass order (`@update_once`, `det = 1`):**
- **(0) Head-of-pass events:** apply D-Cache and TLB echo sets/clears, `write_resolved_addr`, `C_TM` hint pulses (edge-committed clear at step (6)), and bundled `mdp_wakeup`. `write_resolved_addr` writes `resolved_addr` and `memory_type`, clears `stale` on uncondemned results, and applies NC/IO diversion.
- **(1) Kills and frees:** apply `pending_squash_cancel` (marks `C_KILLED`, frees unheld entries, clears covering `breaker_pending`, delivers vacuous `lq_free_edge`), `replay_kill`, and `kill_cflow` notification to LoadUnit.
- **(2) s3 `enqueue` fates:** apply complete frees and replay reuses, clearing `scheduled` and `pass_in_flight`. Combine step-(1) and step-(2) free bits into one LQSupport `free(mask)` call.
- **(3) Blocking evaluation:** poll committed §1.2 frontiers for frontier causes (`C_TM` is pulse-cleared, not polled here).
- **(3a) `tlbi_inv` stale marking:** mark live translated entries of `tid` stale and set `req_condemned` when `tlb_echo_pending` is set. Because step (0) runs first, a same-pass mark wins over a fresh-result clear.
- **(4) Banked selection → `reissue_out`:** evaluate head-of-pass candidacy, excluding entries newly flipped toward candidacy this pass while honoring same-pass removals and step-(3a) normal-class exclusions. Set `pass_in_flight` on each bank's winner, and never write `scheduled`.
- **(5) `generation_alloc`:** accept prefix `m = min(k, free_count)` after selection and set `scheduled` on born entries.
- **(6) `@update_ff`:** commit state and edge-committed `C_TM` `blocking` clears.

**Selection visibility rule.** No event landing in a pass makes an entry newly selectable at that pass's step (4). This covers s1 landings, `C_TM` pulses, `mdp_wakeup` hits, `tlbi_inv` marks, s3 fates, and NC/IO diversions: first candidacy is always the next pass. Removals (frees, kills, squash, and step-(3a) normal-class exclusion) take effect in the same pass. Step-(0) landings stay visible to step-(1) frees and step-(3a) marks.

**Replay-free ordering.** PSQ-side replay-free runs after reader steps in the PSQ pass, so no LRQ step reads a freed store mid-pass. A re-issue entering LoadUnit s0 is checked by IQ lazy squash. LRQ selection does not re-check squash.

**Layer mapping:** intake is Layer 1, evaluation and selection are Layers 2–4, and state commit is Layer 5.

## 5. Simplifications and Explicitly Out of Scope

- **No load-side NSQ or ORB.** Generation-side refusal replaces both (§3.8).
- **No cooldown or throttle.** Banked per-thread oldest-wins selection with per-bank bounded stale drain replaces hardware port-monopoly throttling (§3.3).
- **No 2048-cycle `specialMode`.** Replaced by §3.8's liveness discipline and §3.9's squash-breaker.
- **No wakeup-cancel scoreboard.** Polling committed frontiers prevents false wakes from canceled stores, and spurious wakes are benign (§1.2).
- **Banked selection, global allocation.** Selection is banked by `lrq_idx mod LoadPorts` (§3.3), while the entry array and free list stay global (§2, §3.1).
- **Reduced cause set.** No `C_UNCACHE`, `C_DR`, `C_BC`, `C_NK`, `C_WF`, or `C_MF` exists. `C_DM` exists as the 9th replay cause for NC D-Cache non-accept (§0, §3.2).
- **No fast-replay loop.** All retries flow through the LRQ deterministically.
- **Out of scope:** multi-cause arbitration (LoadUnit s3), MergeBuffer internals, StoreSetCL wakeup production, LoadUnit §3.1a coalesce stage, and early-complete tracking and compensation (LoadUnit §3.8). `scheduled` and `pass_in_flight` are in scope and fully specified (§2, §3.1, §3.3).
