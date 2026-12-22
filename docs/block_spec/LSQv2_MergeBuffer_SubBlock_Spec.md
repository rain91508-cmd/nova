# LSQv2_MergeBuffer — the vector cflow-return stage — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Decisions in Force, 1. Interfaces (1.0 Contract, 1.1 CalleeIfcCL, 1.2 CallerIfcCL outputs), 2. Slot State, 3. Functionalities (3.1 Cflow return beat arrival, 3.2 Completion, 3.3 Squash, 3.4 First-fault, 3.5 vstart-resume re-issue), 4. Timing, 5. Simplifications / Out of Scope.

> **Parent spec:** Block §0 (merge-buffer slot), Block §2 (`MergeBufferSize`, `MaxFlowNum`, `BytePresentW`, `BankAddrW`), Block §3.5(b) (`vldout` channel), Block §3.6 (`vec_exec_context`, `mb_free_count`), Block §6.4 (vector walk #2–#4)
> **Wiring parent:** Parent §1.2b rows W2a (`vec_exec_context`), W5, W13, W22 (`dst_initialised_set`), W46 (`fault_state_free`)
> **Consumes:** VectorLSQ (`alloc_slot`), Parent §1.2b W2a (`vec_exec_context`), LoadUnit s3 (`cflow_return_beat` and `cflow_return_fault`, each carrying `entry_id`), squash fan-out (Parent §1.2b W13), Commit / ROB (`fault_state_free`, Parent §1.2b W46)
> **Produces:** `create_vec_load` (one per load uop), `vrf_partial_write`, VLQ uop completion mark (Parent §1.2b W5), `dst_initialised_set` (Parent §1.2b W22), truncation squash request, LoadUnit drop naming
> **Implementation:** `pymtl3/o3/lsq_v2/merge_buffer_cl.py`

MergeBuffer is the cflow-return stage of the vector load path. It holds one slot per in-flight vector load uop. Each slot stores a per-element validity bitmap (`elem_valid`), a per-byte arrival record (`byte_arrived`), and the exec context (`mask[VLEN]` and `old_vd[VLEN]` behind `has_exec_context`). No gathered data array exists on the slot.

Cflow return beats arrive out of order as `VLENB`-wide beats carrying per-byte reverse-bank-map keys and the slot's `entry_id` (stale-arrival key, §3.1 #1). Each beat writes its own elements directly into `dest_vec_reg` via `vrf_partial_write`, while the first arrival initializes all remaining destination elements from policy values (§3.1 #2). When every participating element is valid (or a fault finishes the uop, §3.4), MergeBuffer emits one `create_vec_load` and one VLQ `mark_committed` (§3.2). Clean completions release their slots at the final writeback and drain from `state_completion_q`. Faulted completions retain their slots until their fault completion fires (§3.4 #5).

## 0. Decisions in Force

The LSQv2 variant is declared at Block §0. This file follows that declaration.

- **One shared merge structure.** MergeBuffer serves vector loads only (stores never allocate here). `MergeBufferSize` is 16 at parity and 8 at minimal (Block §2), with `MergeBufferSize ≥ 8 = uopNum_max` (Block §2.6).
- **Initialization-time policy.** Element mask (`vma`), tail policy (`vta`), and `vstart` apply during first-arrival initialization (§3.1 #2). No completion-time assembly exists (§3.2 #2).
- **Full first-fault.** Fault-only-first (`fof`) loads support partial success (§3.4). Elements below the minimum faulting element commit, `vl` truncates via `vl_new`, and faults at `e_first` trap.
- **Per-uop `create_vec_load` signal.** MergeBuffer is the sole vector fire site for `create_vec_load`, `fu_real_complete`, and vector destination `sb_setReg` (§1.2, §3.2 #3). The call is signal-only (`data` is do-not-care, Block §3.5(b)), while element values land via `vrf_partial_write`. Only the truncating uop carries a non-`None` `vl_new` (§3.4 #6a). `squashed = True` applies exclusively to below-`vstart` resume re-issues (§3.5). Redirect-squash uses `WriteBack.isSquashed`.
- **Single exec context and caller mask contract.** `mask[VLEN]` and `old_vd[VLEN]` arrive together via Parent §1.2b W2a `vec_exec_context` behind `has_exec_context` (no `has_mask` flag, §1.1). For unmasked instructions (`vm = 1`), the caller presents `vma_mask = all-ones` so the participation formula stays total (§2).
- **Slot identity and lifetime.** Each slot writes one `dest_vec_reg` (no `reg_offset`). Slot identity is `(mb_index, entry_id)` where `entry_id = lq_idx` at `LQIdW` width (§2). Slots allocate at dispatch (`mb_free_count` gates admission, Block §0 I1). They free only at clean completion's final writeback, faulted completion fire, or squash (§3.2 #3, §3.3, §3.4 #5), never at execute accept. `rob_idx` is the instruction-granular squash key only.
- **Natural alignment closure.** Vector unaligned accesses raise at the LoadUnit/StoreUnit s0 alignment check, so every gathered element (≤ 8 B) lies inside one 64 B line. Each beat covers whole elements or closed byte-sets, keeping `elem_valid[e]` and §3.4 #1's min-faulted-element rule well-defined.
- **Idempotent rewrite rule.** Re-issued cflows rewrite their lanes idempotently (§3.1 #3). Live checking is structural only, cacheable value-equality is testbench-checked, and non-cacheable rewrites are last-write-wins.
- **Rate and determinism.** At most one call per interface per cycle, with `det = 1`.

## 1. Interfaces

All CalleeIfcCL inputs buffer into `pending_*` (Layer 1) and apply in `@update_once`. Slot state commits at `@update_ff`.

### 1.0 Contract

| Port | Kind | Timing | Why |
|------|------|--------|-----|
| `alloc_slot` | CalleeIfcCL, combinational return | Dispatch (`accept_vec_uop`) | Returns `(ok, mb_index, fs_idx)` in the same cycle for load admission (`mb_free_count`, Block §0 I1) and latches `seqnum` (§1.1). |
| `vec_exec_context` | CalleeIfcCL | With `execute_vec_load` (Parent §1.2b W2a) | Delivers issue-time `vma_mask` and `old_vd` before any cflow completes (§1.1). |
| `cflow_return_beat` / `cflow_return_fault` | CalleeIfcCL | LoadUnit s3 (out of order) | Delivers each cflow's bytes or fault with `entry_id` for stale-arrival filtering (§3.1 #1). |
| `create_vec_load` | CallerIfcCL | Completion pass | One per uop, signal-only (`data` do-not-care, `squashed = True` only for §3.5 below-`vstart` re-issue, `dest_alias_old = True` only for the §3.2 #3 wholly-truncated sibling, Block §3.5(b)). |
| `vrf_partial_write` | CallerIfcCL | Arrival / vacuous / fault edges | Data half of vector completion: writes beat bytes and policy fills into `dest_vec_reg` (§3.1 #2). |
| VLQ completion mark | CallerIfcCL (Parent §1.2b W5) | Same completion pass | Fires `mark_committed` for the uop's VLQ entry (VLQ §3). |
| `dst_initialised_set` | CallerIfcCL (Parent §1.2b W22) | First-arrival, vacuous, or fault initialization | Notifies VLQ that `dest_vec_reg` is initialized (§3.1 #2, §3.2 #1, §3.4 #1). |

### 1.1 CalleeIfcCL

| Port | Caller | Payload | Bound | Semantics |
|------|--------|---------|-------|-----------|
| `alloc_slot` | VectorLSQ (VectorLSQ §1.2) | `(tid, rob_idx, uop_idx, field_idx, chunk_idx, seqnum, dest_vec_reg, nsLsElem, sew, eew, vma, vta, vl, vstart, fof, sext, entry_id, fs_idx)` | ≤ `VLoadPorts` (Block §2.3) | Reserves a slot and returns `(ok, mb_index, fs_idx)` combinationally (NACKs whole dispatch on `¬ok`). Latches `entry_id = lq_idx` (`LQIdW`), `dest_vec_reg`, `sew`, `field_idx`, `chunk_idx`, `uop_idx` (slot state only), and pass-through `seqnum` (re-emitted verbatim on `create_vec_load`). Carries neither `vecMode` nor `nf`. At `uop_idx == 0`, allocates an `instr_fault_state` record and returns its `fs_idx` (returning `¬ok` if full). At `uop_idx > 0`, latches incoming `fs_idx`. |
| `fault_state_free` | Commit / ROB (Parent §1.2b W46) | `(tid, fs_idx)` | ≤ 1 per retiring or squashed instruction | Frees `instr_fault_state[fs_idx]` (§2). Fired once per vector load instruction by Commit retire, ROB squash walk, Commit fault-retire, or interrupt take (four disjoint edges). MergeBuffer squash never frees a fault record (§3.3). |
| `vec_exec_context` | Parent §1.2b W2a (on `execute_vec_load` edge) | `(tid, mb_index, vma_mask[VLEN], old_vd[VLEN])` | 1 call | Sole exec-context writer. Latches `old_vd` and this uop's chunk-sliced `vma_mask` (bit `i` = global element `chunk_idx·(VLEN/SEW) + i`, all-ones when `vm = 1`) behind `has_exec_context`. Also sets `ctx_arrived[chunk_idx]` and offers this chunk's `e_first` candidate to `instr_fault_state[fs_idx]` (§2). |
| `cflow_return_beat` (`flow_data`) | LoadUnit s3 (LoadUnit §1.2, §3.1a #4) | `(mb_index, rob_idx, uop_idx, entry_id, byte-key set from reverse bank map, data[VLENB])` | ≤ `LoadPorts` vector cflows | Delivers one cflow's pre-scattered `VLENB` bytes (≤ `VLENB` active bytes) and reverse-bank-map keys (`line + bankaddr → element byte`). The payload is `VLENB` bytes plus the per-byte bank-address key set, on the extended `StoreToDCacheReq`/`LoadToDCacheReq` shape (Block §2.1 `ElemDataW`, §3.4). Filters by `entry_id` (§3.1 #1), merges same-cycle same-slot beats into one `vrf_partial_write` edge, updates `byte_arrived` and `elem_valid`, and checks structural idempotence (§3.1 #2, #3). `rob_idx` and `uop_idx` are pass-through identity. |
| `cflow_return_fault` (`flow_fault`) | LoadUnit s3 (LoadUnit §1.2, §3.1a) | `(mb_index, rob_idx, uop_idx, entry_id, faulting byte-key / element set, fault_info)` | ≤ `LoadPorts` vector cflows | Delivers one cflow fault (§3.4). Filters by `entry_id` (§3.1 #1). `flow_fault` and `flow_data` are LoadUnit's spellings for these two channels. |
| `squash` | Squash fan-out (Parent §1.2b W13, order 6) | `(tid, boundary_rob_idx, include_inst)` | 1 call | Instruction-granular squash mark (§3.3). Marks matching slots logically dead in one cycle (no `uop_idx` on this port) and drops matching queue records and queued VRF writes. Physical slot free runs asynchronously. |

### 1.2 CallerIfcCL outputs

| Signal | Consumer | Payload | When |
|--------|----------|---------|------|
| `create_vec_load` | `lsq_execute_resp` | `(seqnum, tid, dest_vec_reg, data, squashed=False, fault_info=None, vl_new=None, dest_alias_old=False)` + `fu_real_complete` + vector `sb_setReg` | Completion pass (§3.2 #3, #6, §3.4 #5). Sole vector fire site for all three edges (one per uop). Signal-only (`data` do-not-care, no WriteBack VRF write). `squashed = True` only for §3.5 below-`vstart` re-issue. `vl_new` non-`None` only on truncating uop (§3.4 #6a). |
| `vrf_partial_write` | PhysRegFile (`writeReg_<w>`, PhysRegFile §4.2) | `(dest_vec_reg, byte-key set, data[VLENB])` | Data form (merged beat arrival, §3.1 #2) and initializing form (first-arrival fill, vacuous fill §3.2 #1, fault re-initialization §3.4 #1, or truncation restore §3.2 #3). Coincident fills merge into the slot's arrival write. All offers enter `state_vrf_write_q` under one bound: ≤ `LoadPorts` offers and grants per cycle, granted in the offering pass. Vacuous standalone fills defer until a slack cycle (§3.2 #1). Completions are grant-gated. The destination scoreboard ready bit rides the completion. The ready bit never precedes the grant. A dependent consumer issues no earlier than the cycle after the grant. Offers never exceed grants in any cycle. MergeBuffer derives `WritePorts[Vec]` to carry this stream (PhysRegFile §4.2, §7). |
| VLQ uop completion mark | VLQ (Parent §1.2b W5) | `(tid, marks: [(tid, lq_idx, rob_idx)])` (`lq_idx = entry_id`) | Same completion pass as `create_vec_load`, including vacuous and below-`vstart` completions (VLQ §1.1, §3.2). |
| `dst_initialised_set` | VLQ (Parent §1.2b W22) | `(tid, lq_idx)` (`lq_idx = entry_id`) | First-arrival write (§3.1 #2), vacuous / below-`vstart` fill (§3.2 #1, §3.5), or fault-time initialization (§3.4 #1). Sets VLQ `dst_initialised[lq_idx]` (VLQ §1.1). At most `LoadPorts` firings per cycle, one per first-arriving slot. Same-slot beats merge into one firing. |
| Truncation squash request | ROB squash fan-out (Parent §1.2b W13) | `(tid, boundary_rob_idx, include_inst=False)` | First-fault truncation with undisturbed tail (`vta = 0`, §3.4 #3). Squashes strictly younger instructions with no trap. |
| Drop naming | LoadUnit (LoadUnit §1.1) | `(tid, rob_idx, uop_idx, entry_id)` | In §3.3 squash pass for every dropped clean queue record or faulted `complete_pending` slot, letting LoadUnit settle `uop_early_fired`. |
| `mb_free_count` | Parent status publication (Block §3.6 → W1) | Count of physically invalid slots | Combinational read gating dispatch admission (Block §0 I1). Excludes marked-not-yet-freed slots and ignores `state_completion_q` occupancy (§3.2 #3). |

## 2. Slot State

| Field | Reset | Set / cleared by | Function |
|-------|-------|------------------|----------|
| `valid`, `tid`, `rob_idx`, `uop_idx` | invalid | `alloc_slot` sets. Clean release, fault fire, or async squash free clears. | Slot identity and squash key. `rob_idx` uses ROB extended form (Block §0) for §3.3 range checks and §3.2 #6 arbitration. `uop_idx` is slot state only. |
| `dest_vec_reg` | — | `alloc_slot` (only) | Renamed destination register for `vrf_partial_write` and `create_vec_load`. One VLEN register per uop (no `reg_offset`). The field is `PhysVecRegW` wide (Block §2). |
| `seqnum` | — | `alloc_slot` (only) | Pass-through value copied to `create_vec_load` (§1.1). Functionally inert. |
| `nsLsElem, eew, sew, vma, vta, vl, vstart, fof, sext, entry_id, field_idx, chunk_idx` | — | `alloc_slot` (only) | Uop shape and policy fields. The four shape fields `vl`, `vstart`, `eew`, and `nsLsElem` are latched working copies of the Block §3.5(a) shape tuple. `entry_id` is VLQ `lq_idx` at `LQIdW` width (`IdxW(VLQSize / NumEnabledThreads) + 2`, Block §2) and serves as stale-arrival key (§3.1 #1) and W5 mark target. `sew` governs participation and completion, while `eew`, `vstart`, and `fof` govern §3.5 classification. `vecMode` and `nf` are not stored. |
| `vl_eff` | `vl` | `alloc_slot` initializes to `vl`. §3.4 #3 truncates to `fault_elem`. | Effective vector length for this slot's `[vstart, min(vl, vl_eff))` window. Born untruncated at `alloc_slot`. |
| `fs_idx` | invalid | `alloc_slot` | Direct index into `instr_fault_state` (allocated at `uop_idx == 0`, echoed by VectorLSQ §2 dispatch latch for `uop_idx > 0`). |
| `instr_fault_state` (fault-record table) | invalid | `alloc_slot` (`uop_idx == 0`) allocates. `vec_exec_context` updates `ctx_arrived` and `e_first`. §3.4 #1 updates `vl_new`. Parent §1.2b W46 `fault_state_free` frees. | Pooled instruction-level table of depth `VLQSize` (25 bits/entry, shared across threads, direct-indexed by `fs_idx`). Each entry stores `valid`, `(tid, rob_idx)`, `ctx_arrived`, `e_first`, and `vl_new`. `ctx_arrived` holds ≤ `uopNum_max = 8` chunk bits (exact for segment kinds since fields share chunk masks). `e_first` is the minimum active element ≥ `vstart` (final for chunk `k` once all chunks below `k` set `ctx_arrived`, §3.4 #2). `vl_new` is the minimum sibling `fault_elem` (`None` until truncation). Full table NACKs sibling-0 `alloc_slot`. |
| `old_vd[VLEN]` | — | `vec_exec_context` writes. Cleared stale at `alloc_slot`. | Consumed once at policy initialization (§3.1 #2, §3.2 #1, §3.4 #1), never at completion assembly. |
| `mask[VLEN]` | `0` | `vec_exec_context` writes. Cleared to `0` at `alloc_slot`. | Chunk-local mask slice: stored bit `i` corresponds to global element `chunk_idx·(VLEN/SEW) + i` (all-ones when `vm = 1`, §1.1). Sole mask carrier (no per-beat mask, no `has_mask`). |
| `has_exec_context` | `False` | `vec_exec_context` sets. Cleared at `alloc_slot`. | Indicates `mask` and `old_vd` arrived together (§3.1 #2, §3.2 #4). |
| `complete_pending` | `False` | Set on ready faulted completion or finality wait (§3.4 #2, #5). Cleared at fault fire or squash. Cleared at `alloc_slot`. | Holds a slot-resident faulted completion awaiting `e_first` finality or port arbitration (clean completions never set it). |
| `done` | `False` | Set when faulted `create_vec_load` fires (§3.4 #5). Cleared at `alloc_slot`. | Exactly-once guard for faulted completions (clean completions use `state_completion_q`). |
| `elem_valid[MaxFlowNum]` | `0` | Arrival edge sets when all byte-keys of SEW element `e` stand in `byte_arrived`. Cleared at `alloc_slot`. | Completion bitmap indexed locally by `e − chunk_idx·(VLEN/SEW)` (`0 .. VLEN/SEW − 1 ≤ MaxFlowNum` at `SEW ≥ 8`), while `e` stays global. Does not detect first arrival (`dst_initialised` does). |
| `byte_arrived[VLENB]` | `0` | Arrival edge sets per byte-key. Cleared at `alloc_slot`. | Per-destination-byte arrival bitmap supporting widening (`EEW < SEW`) and narrowing (`EEW > SEW`). |
| `dst_initialised` | `False` | Set by first-arrival write (§3.1 #2), fault-time initialization (§3.4 #1), or vacuous fill (§3.2 #1). Cleared at `alloc_slot`. | Slot-local readable copy of destination initialization (mirrored to VLQ via `dst_initialised_set`, §1.2). |
| `fault_info`, `fault_elem`, `has_fault` | `none`/`0`/`False` | `cflow_return_fault` updates (minimum `fault_elem` wins, §3.4 #1). Cleared at `alloc_slot`. | Per-uop first-fault latch. `fault_elem` is `VlmaxW` wide (Block §2). |
| `state_completion_q` | empty | Enqueued on clean completion's final write grant (§3.2 #3). Dequeued on fire (§3.2 #6) or squash drop (§3.3). | Pending clean-completion queue (depth ≤ `VLQSize`, drained at ≤ `VLoadPorts`/cycle). Each record copies `{tid, rob_idx, uop_idx, entry_id, dest_vec_reg, seqnum, squashed, fault_info=None, vl_new=None, dest_alias_old}` at slot release so firing never reads the freed slot. |
| `state_vrf_write_q` | empty | Enqueued by §1.2 `vrf_partial_write` edges. Dequeued on grant (≤ `LoadPorts`/cycle) or §3.3 squash drop. | Within-pass FIFO staging buffer of depth `LoadPorts` (3). Preserves per-slot write order across data and initializing forms with zero cross-cycle backlog (§1.2). |

**Participation (normative, citing LoadUnit §3.1a #1).** Global SEW-unit element `e` participates if and only if: (1) `vstart ≤ e < min(vl, vl_eff)`, (2) `mask[e − chunk_idx·(VLEN/SEW)] == 1`, and (3) `e ∈ [chunk_idx·(VLEN/SEW), (chunk_idx+1)·(VLEN/SEW))` using slot `sew`. The slot latches `vl` and `vstart` converted into SEW units at `alloc_slot`. The conversion scales by `EEW/SEW` when `EEW > SEW`. The span rounds up and the start rounds down. All comparisons in this section read the converted values. Non-segment loads have `field_idx = 0` and `chunk_idx = uop_idx`. Whole-register uops arrive with decode overrides `vl = VLMAX`, `vstart = 0`, `mask = all-ones` (VectorLSQ §2). Masked-off and out-of-window elements generate no cflows (VectorLSQ §4 #1) and receive policy initialization values (§3.1 #2).

**Widening and narrowing (`elem_valid` indexing).** `element_of(key)` returns global SEW-unit index `e` using slot `sew`. Local bit `elem_valid[e − chunk_idx·(VLEN/SEW)]` sets only when every byte-key of SEW element `e` stands in `byte_arrived`. Under widening (`EEW < SEW`), partial beats set `byte_arrived` only. Under narrowing (`EEW > SEW`, legal in RVV with no `alloc_slot` raise), one beat marks bytes across multiple SEW elements.

**Storage totals (`VLEN = 128`, general formulas in §2).** Slot data fields total `2·VLEN + MaxFlowNum + VLENB` = 288 bits. Sized identity, shape, and flag fields add 50 bits parity (46 minimal). These are `entry_id`, `fs_idx`, `dest_vec_reg` (7), `uop_idx`/`field_idx`/`chunk_idx` (3 each), `fault_elem` (7), `nsLsElem` (5), and 6 flags. Each slot totals 338 bits parity / 334 bits minimal. Fault record = 25 bits (`valid` 1, `ctx_arrived` 8, `e_first` 8, `vl_new` 8). Completion record = 21 / 19 bits (`uop_idx` 3, `entry_id` 9/7, `dest_vec_reg` 7, `squashed` 1, `dest_alias_old` 1). Write staging = 151 bits (`VLEN` 128 + `VLENB` 16 + `dest_vec_reg` 7).

| Structure | Bits per entry (parity / minimal) | Depth | Parity total (bits) | Minimal total (bits) |
|---|---|---|---|---|
| Slot array | 338 / 334 | `MergeBufferSize` = 16 / 8 | 5,408 | 2,672 |
| Fault-record table (`instr_fault_state`) | 25 / 25 | `VLQSize` = 120 / 24 | 3,000 | 600 |
| Completion queue (`state_completion_q`) | 20 / 18 | ≤ `VLQSize` = 120 / 24 | 2,400 | 432 |
| Write staging (`state_vrf_write_q`) | 151 / 151 | `LoadPorts` = 3 / 3 | 453 | 453 |
| **Total (sized bits)** | | | **11,261** | **4,157** |

The fault-record row's 25 bits exclude its `(tid, rob_idx)` key. Add `TidW + ROBIdxW` per fault-record entry.

Symbolic fields (`seqnum`, `fault_info`, extended `rob_idx`, `tid`, `vl`, `vstart`, `vl_eff`, `eew`, `sew`) and queue pointers stay outside these totals (Block §2).

## 3. Functionalities

### 3.1 Cflow return beat arrival

1. **Stale-arrival filter (`entry_id` key).** Drop any beat or fault unless `slots[mb_index].valid ∧ entry_id == slots[mb_index].entry_id` (compared at full `LQIdW` width, never `LQIdxW` and never bare `rob_idx`). Soundness rests on VLQ's lifetime invariant: VLQ holds `lq_idx` until every D-Cache response lands and drops (VLQ §3.2). No `entry_id` recycles while a beat is in flight. This filter catches late beats after non-`fof` fault discard (§3.4 #5) or slot reallocation, while `rob_idx` and `uop_idx` ride as pass-through identity.
2. **Byte-key partial write and first-arrival initialization.** MergeBuffer is the sole VRF partial-beat writer (LoadUnit §3.1a #4 routes beats only).
   - **Context gate:** an arrival edge with `has_exec_context == False` is a hard assert/raise (Parent §1.2b W2a delivers context at `execute_vec_load`, cycles before s3).
   - **Same-cycle merge:** same-cycle beats for one slot merge into one arrival edge (disjoint key-set union, one `vrf_partial_write` call, while overlapping same-cycle keys raise structurally). If faults land in the same cycle, compute their minimum `fault_elem` first and fold fault-time initialization (§3.4 #1) into the merged edge. One slot's same-cycle arrivals number at most `min(LoadPorts, its in-flight cflows)`.
   - **Fault and truncation guards:** if `has_fault` is set, drop keys with `e ≥ fault_elem` (writing only the committed prefix `e < fault_elem`). If `instr_fault_state[fs_idx].vl_new` is set, write tail-policy values (`vta` ones or `old_vd`) instead of live data for keys with `e ≥ vl_new`, while still setting `elem_valid`.
   - **Partial write and bitmap update:** route each surviving byte-key via `mb_link` and reverse bank map into `dest_vec_reg` on `vrf_partial_write` (applying `sext` EEW→SEW extension). Set `byte_arrived` per byte-key, and set local `elem_valid[e − chunk_idx·(VLEN/SEW)]` once all byte-keys of SEW element `e` stand in `byte_arrived` (never deriving `e` from `elem_idx_inside_vd / (EEW/8)`). No per-beat mask rides the beat.
   - **First-arrival initialization:** if `dst_initialised` is clear on the arrival edge, merge a whole-register policy fill into the same `vrf_partial_write` for uncovered elements. Policy value is `old_vd` for below-`vstart`, `vma = 0` masked, and `vta = 0` tail/participating, and ones for `vma = 1` masked and `vta = 1` tail/participating. Set `dst_initialised = True` and fire `dst_initialised_set(tid, entry_id)` (Parent §1.2b W22). Later arrivals find `dst_initialised` set and merge their own keys only.
3. **Idempotent rewrite (three-tier rule).** Re-issued cflows depart from LRQ `resolved_addr` and rewrite their lanes idempotently with no `memory_type` discriminator on beat or slot:
   - **(i) Live structural check:** unsetting any `elem_valid` bit or presenting keys outside `[chunk_idx·(VLEN/SEW), (chunk_idx+1)·(VLEN/SEW))` raises a hard structural error.
   - **(ii) Testbench value-equality:** cacheable rewrites must match expected memory bytes at the testbench layer.
   - **(iii) Non-cacheable last-write-wins:** `¬isCacheable` rewrites keep the latest bytes with no raise.
   No whole-slot re-assembly or `C_FF` slot replay exists.
4. **Completion check.** Re-evaluate §3.2 after every arrival.

### 3.2 Completion — one `create_vec_load` for each uop (the completion signal)

1. **Completion condition and vacuous case.** With `has_fault` set, §3.4 governs. Otherwise, a uop completes when `elem_valid[e − chunk_idx·(VLEN/SEW)] == 1` for every participating element `e` (§2, LoadUnit §3.1a #1). Coverage is monotone and order-independent.
   - **Vacuous completion (empty participation set):** zero cflows exist when `vstart == vl`, `vl = 0`, all slice elements are masked, or the uop range lies outside `[vstart, min(vl, vl_eff))`. (`vstart > vl` raises at admission, VectorLSQ §3.1 #1.) Re-evaluation at `vec_exec_context` finds the condition vacuously true. It presents one standalone initializing `vrf_partial_write` (whole-register fill from `old_vd`/`vma`/`vta`) and `dst_initialised_set` (Parent §1.2b W22).
   - **Bounded presentation deferral:** a vacuous fill is offered only in a cycle where arrival offers leave slack under `LoadPorts`. If arrivals fill `LoadPorts`, the slot holds the pending fill without occupying `state_vrf_write_q`. It presents in context-edge order at the first slack cycle, bounded by the finite `LRQSize` cflow pool. At its write grant, it follows #3 (slot release and `state_completion_q` enqueue, arbitrating normally under #6). All-below `vstart`-resume uops take this same path (§3.5).
2. **No completion-time assembly.** All destination values land via §3.1 #2 partial writes and policy fills. Completion emits signals only (`vl_eff` bounds slot policy, and `vl_new` carries CSR truncation).
3. **Clean completion (release at last writeback, fire from queue).** When #1 holds with `has_fault == False`:
   - **Truncation restore:** check `instr_fault_state[fs_idx].vl_new`. If set, merge a tail-policy restore (`vta` ones or `old_vd`) for slot elements with `e ≥ vl_new` into the final `vrf_partial_write`. This single merged write and grant overwrites lanes written live before truncation.
   - **Wholly-truncated sibling:** if the slot range lies wholly at or after `vl_new` and the tail policy is undisturbed, the restore write is skipped. The record carries `dest_alias_old = True` (Block §3.5(b)). Commit frees the allocated register and keeps the previous register.
   - **Slot release and enqueue:** at the final write's grant (same offering pass under §1.2), release the slot. The slot is re-allocatable next cycle (`mb_free_count` increments). Enqueue one record `{tid, rob_idx, uop_idx, entry_id, dest_vec_reg, seqnum, squashed, fault_info=None, vl_new=None, dest_alias_old}` into `state_completion_q` (`squashed = True` only for §3.5).
   - **Segment hold:** a segment sibling does not release until the instruction fault state is final. A cover owed to its register is granted before the release.
   - **Fire:** when the record wins #6 arbitration, fire `create_vec_load`, `fu_real_complete`, vector `sb_setReg`, and VLQ `mark_committed` (Parent §1.2b W5) together, and dequeue the record once. The one fire matches the one `wbOutstanding` increment at issue, so drain detection cannot over-count or under-count for any cflow interleaving. Faulted slots never enter `state_completion_q` (§3.4 #5).
4. **Exec-context precondition.** Condition evaluation may run at `alloc_slot` / `vec_exec_context`, but no clean enqueue/release and no faulted fire runs until `has_exec_context` is set.
5. **Per-uop timing.** Each non-segment uop completes and fires independently when its bitmap fills, enabling per-uop commit and `vd+k` consumer wakeup while sibling uops still gather.
6. **Completion arbitration (`≤ VLoadPorts` fires/cycle).**
   - **Faulted-first priority:** ready faulted completions (from live slots, §3.4 #5) preempt `state_completion_q` records. Within either class, per-thread candidates order oldest-first by wrap-aware `(rob_idx, entry_id)` (Block §0, matching ascending `uop_idx` for siblings). Cross-thread selection uses work-conserving round-robin (skip-empty).
   - **Bounded wait:** losing records stay queued without holding MergeBuffer slots. Because faulted preemption draws on the finite dispatched in-flight window and `VLoadPorts` fires each cycle, no queued record can starve.

### 3.3 Squash (Parent §1.2b W13)

Mark every slot matching `slots[i].tid == tid` and `is_not_before(slots[i].rob_idx, boundary_rob_idx)` (`include_inst = True`) or `is_after(slots[i].rob_idx, boundary_rob_idx)` (`include_inst = False`, Block §0). Membership is instruction-granular (no `uop_idx` on this port).

- **Logical death and async free:** marked slots die logically in the mark cycle to §3.1 #1's filter, §3.2 #6 arbitration, and liveness. Marking clears `complete_pending` and drops queued `state_vrf_write_q` writes. A vacuous uop squashed before its grant enqueues no completion record (§3.2 #3). Physical free drains asynchronously, and `mb_free_count` excludes marked-not-yet-freed slots.
- **Queue drops and LoadUnit drop naming:** clean `state_completion_q` records matching the same `(tid, rob_idx)` predicate dequeue without firing `create_vec_load` or `mark_committed`. For every dropped queue record or faulted `complete_pending` slot, send drop naming `(tid, rob_idx, uop_idx, entry_id)` to LoadUnit (§1.2). LoadUnit then settles `uop_early_fired` into the squash cycle's `fu_real_complete` mask (LoadUnit §1.1, §3.8).
- **Early-pair settlement:** MergeBuffer's normal per-uop fire settles `uop_early_fired` on completion. If the uop dies first, LoadUnit's `kill_cflow` and drop-naming path fires one uop-level kill `fu_real_complete` (LRQ §3.7). Normal and kill never both fire. The LRQ single-in-flight invariant (`pass_in_flight`, LRQ §3.3) makes the coincidence impossible. The LRQ frees the killed uop's entry with `cause = C_KILLED`.
- **Truncation squash source:** on §3.4 #3 first-fault truncation with `vta = 0`, MergeBuffer emits `(tid, boundary_rob_idx, include_inst=False)` onto Parent §1.2b W13 (squashing strictly younger instructions with no trap).
- **Fault record excluded:** squash here never frees `instr_fault_state` entries (Parent §1.2b W46 frees them at retire, ROB squash walk, fault-retire, or interrupt take, §1.1).

### 3.4 First-fault (the cflow return fault channel)

1. **Latch fault and fault-time re-initialization.** Map each faulting byte-key to `e = element_of(key)` (§3.1 #2) and take the minimum across beat keys and across beats. Update `fault_elem = min(fault_elem, e)` with its `FaultInfo` and `instr_fault_state[fs_idx].vl_new = min(vl_new, fault_elem)`.
   - **Fault-time re-initialization:** write policy values via `vrf_partial_write`, merged into any same-cycle arrival write or standalone. The cover writes by destination register, into each sibling uop's destination. Cover (a) elements with `e ≥ fault_elem` (`vta` ones or `old_vd`, restoring earlier writes), (b) masked-off elements below `fault_elem` (`vma`), and (c) elements below `vstart` (`old_vd`). A sibling that already completed is covered the same way. Its slot is still resident under the §3.2 segment hold. Set `dst_initialised = True` and fire `dst_initialised_set` (Parent §1.2b W22). Each later fault lowering `fault_elem` re-initializes from the new minimum. Cover writes are ordinary offers under the §1.2 bound. The cover produces one fill per sibling destination over successive cycles. The carrying fire waits until every cover write is granted. A granted cover write is the last write to its range.
2. **Trap on `fof` with `fault_elem == e_first` (finality-gated).** `e_first` is the instruction's minimum active element ≥ `vstart` in `instr_fault_state[fs_idx]` (distinct from the uop's own first active element `e0`).
   - **Finality gate:** read `e_first` only once every `ctx_arrived` bit below this uop's `chunk_idx` is set (and `has_exec_context` is set, §3.2 #4). Until final, hold in `complete_pending` (#5).
   - **Trap:** if `fault_elem == e_first`, fire `create_vec_load(fault_info, vl_new=None)` with `squashed = False` (`fault_info` suppresses writeback, WriteBack §3.4). This uop's partial destination writes die with the trap. Below-fault siblings' destinations commit at trap entry (Block §3.5(b)). Their elements survive as the committed pre-trap partial result. Resume-time `old_vd` carries that result back.
3. **Partial success on `fof` with `fault_elem > e_first`.** Set `vl_eff = fault_elem`. Completion requires every participating element in `[vstart, fault_elem)` valid in local `elem_valid`. Late arrivals with `e ≥ fault_elem` drop at §3.1 #2's fault guard, and #1 restored their tail-policy lanes. At fire, carry `vl_new = fault_elem` only if it still equals `instr_fault_state[fs_idx].vl_new` (#6a). The carrying fire is finality-gated (#6a). Younger siblings consult `instr_fault_state.vl_new` for arrival suppression (§3.1 #2) and completion restore (§3.2 #3).
   - **Undisturbed tail (`vta = 0`):** emit the truncation squash (`include_inst = False`, §3.3) with no trap. Commit skips renaming tail uops' destinations and frees their physical registers (Commit §3.4). It commits the truncating uop, updates `vl = fault_elem`, and refetches younger instructions without repeating the load. For agnostic tail (`vta = 1`), no squash or non-commit occurs.
4. **Non-`fof` fault.** Any fault produces a whole-uop trap completion (#2) once the minimum fault arrives. Item #1's fault-time re-initialization and §3.1 #2's fault guard apply uniformly across all faults.
5. **Post-fault slot retention and recycle budget.** A faulted slot stays allocated while holding `complete_pending` through any finality wait and its #1 re-initialization write grant. It frees and sets `done` when its fault completion fires under §3.2 #6 faulted-first arbitration. Late arrivals after free fail §3.1 #1's `entry_id` filter. From readiness (`complete_pending` set and all finality gates met), at most `(k + 1)·T − 1` fires precede it. The count `k` numbers the older same-tid faulted slots (`k ≤ MergeBufferSize − 1`), and `T` is the thread count (`T := NumEnabledThreads`, Block §2.4a). Wait is therefore bounded to `MergeBufferSize·T` cycles (16 parity, 8 minimal, at `T` = 1). No permanent stall is possible. No cap and no reserved portion applies to the hold.
6. **Live data silence.** A faulting cflow sets no `elem_valid` bit and writes no live data (only #1's policy initialization writes).
6a. **Single `vl_new` carrier (fire-time guard, finality-gated).** Exactly one completion of an instruction carries non-`None` `vl_new`. It must take #3's partial-success path and match `fault_elem == instr_fault_state[fs_idx].vl_new` at fire time. The fired `vl_new` value is the record point converted back to architectural element units. The conversion divides by `EEW/SEW` when `EEW > SEW`. A carrying fire waits until every sibling has resolved: completed, fault-latched, or squashed. The witnesses are the record’s `ctx_arrived` bits and the slot census. Until then the carrier holds in `complete_pending` (#5). The hold extends until every cover write for the instruction is granted (§3.4 #1). A superseded holder fires bare. Every other sibling (clean, trapping, or overridden by a lower sibling fault) emits `vl_new = None`. If two siblings fault in one cycle, #1's merged latch sets the minimum in that cycle so only the minimum-holder carries `vl_new`.
7. **Park versus fault.** Only never-completing parked uops hold VLQ entries open (LoadUnit row-5 park). Faulting uops complete, mark VLQ, and free their slots. Parent/Commit owns trap-time `vstart` (Block §6.4a). The trap classifies siblings by chunk (VSQ §3.2 #3). A sibling below the faulting chunk keeps its first-pass value. A sibling in or above the faulting chunk loads again at re-execution.
8. **Structural live check only.** No live value-equality hard error, re-assembly, or `C_FF` slot replay exists (§3.1 #3).

### 3.5 vstart-resume re-issue

After a first-fault trap, the instruction resumes at trap-time `vstart`. Uops fully below resume `vstart` generate zero cflows and make no memory access (LoadUnit §3.1a #1). They still allocate MergeBuffer slots (§1.1) and complete via §3.2 #1's vacuous path so rename, scheduler, and scoreboard state settle.

1. **No-access completion and `squashed = True`.** Fires `create_vec_load` with `squashed = True` (the sole setting site of `squashed`, suppressing WriteBack `data` writeback only), `fu_real_complete`, vector `sb_setReg`, and VLQ `mark_committed`. Preserved element values land via §3.1 #2 / §3.2 #1's `old_vd` policy initialization (where resume-time `old_vd` holds the committed pre-trap partial result).
2. **Scoreboard re-arm.** Because trap redirect cleared destination readiness (Scoreboard §3.3), this completion edge re-arms dependent consumers.
3. **Record and zero-participation equivalence.** (i) Enqueues an ordinary clean `state_completion_q` record (`fault_info = None`, `vl_new = None`, `squashed = True`) and releases the slot at grant. (ii) Shares §3.2 #1's vacuous path with zero-participation uops, differing only in `old_vd` content. (iii) Emits zero cflows and leaves WriteBack arbitration unchanged.
4. **Cross-references.** Scoreboard consumption is Scoreboard §3.3, and trap `vstart` and `vl` CSR writes belong to Parent/Commit (Block §3.5(b)). Zero-cflow emission is LoadUnit §3.1a #1, and the sole vector fire site is Block §3.5(a).

## 4. Timing

| Event | Latency |
|---|---|
| `alloc_slot` → `(ok, mb_index, fs_idx)` | Combinational return. State commits at next edge (§1.1). |
| `vec_exec_context` → context visible | Applied in same pass and edge-committed (Parent §1.2b W2a, §2). |
| `cflow_return_beat` → bitmap and partial write | Applied in same pass. Completion re-evaluated and `vrf_partial_write` offered in same pass (§3.1 #2). |
| `vrf_partial_write` offered → granted | Granted in the offering pass (≤ `LoadPorts`/cycle, §1.2). Vacuous standalone fills defer pre-offer until a slack cycle (§3.2 #1). |
| Clean completion → slot free + record enqueued | Same pass as the final write grant (§3.2 #3). Slot is re-allocatable next cycle. |
| Completion record → `create_vec_load` + VLQ mark | Queue-arbitration pass that selects the record (§3.2 #6). Signal-only (`data` do-not-care). |
| `squash` → mark (slot logically dead) | 1 pass for mark and queue/write drops. Physical slot free is asynchronous (§3.3). |
| Slot freed → re-allocatable | Next cycle (no same-cycle free-to-alloc, admission reads FF state). |

## 5. Simplifications / Out of Scope

- **`vl_new` sideband:** rides `create_vec_load` per Block §3.5(b).
- **`sext` and narrowing:** `sext` rides `VecLSQUop` (VectorLSQ §3.3). Narrowing loads (`EEW > SEW`) are handled by §2's byte-key spanning rule with no `alloc_slot` raise.
- **Whole-chunk granularity:** `VLENB/8` slice cflows each write their 8 B range (§3.1 #2). Whole-chunk uops are never `fof` and trap whole-uop via §3.4 #1's min-faulted-element rule and §3.4 #4.
- **No register-side MGU micro-architecture:** exec context arrives on Parent §1.2b W2a, byte merge runs on arrival (§3.1 #2), and PhysRegFile writes stay with WriteBack.
- **No `VlMergeBufferSize` / `VsMergeBufferSize` split:** one shared load-only structure.
- **Out of scope:** more than `VLoadPorts` simultaneous fires (losers stay queued in `state_completion_q`), `vcompress` uops, segment-field assembly beyond VectorLSQ §3.4, and counters beyond `mb_full` stalls. Cflow formation, forward bank map, and byte-key / `entry_id` generation belong to LoadUnit (LoadUnit §1.2, §3.1a #4).
