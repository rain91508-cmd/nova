# LSQv2_LoadUnit — the s0–s3 load pipeline + Vector-LDU cflow coalescing — SubBlock_Spec

All statements in this file are requirements. Words in the prose of this file have the meanings in the project dictionary. Notation — tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Decisions in Force. 1. Interfaces (1.0 Stage contract. 1.1 CalleeIfcCL. 1.2 CallerIfcCL outputs. 1.3 Combinational reads). 2. Internal State. 3. Functionalities (3.1a Vector-LDU coalesce stage. 3.1 s0. 3.2 s1. 3.3 s2. 3.4 s3. 3.5 Park at s3. 3.6 Scalar misaligned path. 3.7 Vector cflow pass. 3.8 Signal discipline. 3.9 LR / AMO). 4. Timing. 5. Simplifications and Explicitly Out of Scope.

> **Parent spec:** Block §2 (ports and sizes). Block §3.3. Block §3.4 (E2/E3 memoryType). Block §5 (memoryType authority). Block §3.5 (vector uop). Block §3.6 (publication table, internal interfaces).
> **Wiring parent:** Parent §1.2b rows W2, W3, W5, W6a, W6b, W7, W8, W9, W11, W13, W14, W18b, W35, W39, W40, W41, W42, W43, W44, W48
> **Consumes:** VLQ (`mark_committed`), RAR (`alloc_and_query`, `revoke`), RAW (`register`, `revoke`), LRQ (`enqueue`, `reissue_out`), PSQ (`forward_query`, VSQ-id frontiers), StoreSetCL (dispatch dependency mark), MergeBuffer (cflow return beat)
> **Implementation:** `pymtl3/o3/lsq_v2/load_unit_cl.py`

LoadUnit is the load execution pipeline. It comprises `LoadPorts` shared scalar pipeline instances (Block §2.3) and the Vector-LDU coalesce stage (§3.1a). `LoadPorts` is a global total across all threads, and every pass carries its own `tid` on its stage latches (§2).

A scalar pass runs four stages. It arbitrates and translates at s0, receives the result at s1, gates and queries at s2, and decides at s3. A vector cflow runs five stages: coalesce at s0a, then s0b (identical to s0), s1, s2, and s3. Every pass is stateless: all pass data rides its stage latches, and each decision lands once in a writeback, LRQ entry, or violation signal. One translation and one D-Cache beat serve each cflow.

## 0. Decisions in Force

The LSQv2 variant is declared at Block §0. This file follows that declaration.

- **Stage map.** RAR `alloc_and_query`, RAW `register`, and PSQ `forward_query` fire at s2 (Parent §1.2b W3). Their registered responses arrive at s3 (PSQ §1.2, §4, RAR §1.2, §4). Forwarding is PA-based and single-stage after s1 translation.
- **Cflow pipeline and vector operands.** `execute_vec_load` carries ReadOperand Phase A operands plus the dispatch-latched uop shape `(vecMode, sew, eew, nf, vl, vstart, nsLsElem, field_idx, chunk_idx, ordered, idx_eew)` (Block §3.5(a)). `vl` and `vstart` are instruction-level CSR snapshots. Each uop's slice derives from `field_idx` and `chunk_idx`. LoadUnit never reads a register file or dispatch-time register values. Live-entry LRQ replays depart from the entry's stored `resolved_addr` without re-reading operands, whereas RAW or RAR nukes squash and refetch fresh dynamic instances (Parent §4.2).
- **Scalar line-granularity split only.** In-line misalignment (including 16 B crossing within one 64 B line) is one bank-mapped cflow natively. Cacheable line-crossing scalar loads split into two cflows (low and high). Each half writes its own bytes to the register file at arrival, with one completion when both arrive (§3.6). Vector unaligned accesses raise at s0a (§3.1 #5) with no fragment machinery.
- **Direct translation result.** The queue connects directly to the data TLB (MMU §1, §6). LoadUnit consumes `l1_hit` as the data TLB answer source (MMU §3.2) for §3.8 speculation only. The paired VA-indexed probe direct form has no composed producer; the composed paired path is the cache prologue plus the direct data TLB lane (MMU §3.8), and NC cflows never early-complete (§3.2 #2).
- **Strictly-ordered re-execution.** LSQ owns `C_SO` (waiting on `rob_head`) and `C_ST` (waiting on `drain_frontier`) at the per-uop ordering gate (§3.3). Both marks are dispatch-set uop flags, never derived from `memory_type`.
- **No Uncache queue.** NC, MMIO, and device loads use the normal pipeline and LRQ. Side-effecting IO/device cflows and NC LRs divert at s1 to the LRQ commit gate (§3.2 #5), while plain NC does not divert. NC and device line-crossings within one page stay one cflow (§3.1 #1(c), §3.2 #6). A page-crossing NC load splits under the §3.2 #6 gate. NC/MMIO AMOs fault (§3.9), and NC LR/SC use the system monitor path (§3.9).
- **Request tag.** `[is_sq:1][is_frag1:1][idx:N]` routes D-Cache responses (Parent §1.2b W11). Translate responses carry no era stamp (Block §3.3). Freshness is structural. A squashed pass response drops under the echo hold (LRQ §3.5). Only a scalar line-crossing load's high-side cflow sets `is_frag1 = 1` (`is_sq = 0`, §3.1 #2).
- **Signals and compensation.** LoadUnit owns load early/real completion, NACK, and dedupe records (§3.8).
- **LQ+SQ pair and AMO-DRAIN.** Dispatch marks an AMO's load half `aq_class` so `C_ST` holds its PA read until `drain_frontier ≥ sq_snap` (pre-own-reserve VSQ id). `amo_old_value(tid, sq_phys_idx, data, size)` fires once at final completion, reading `sq_phys_idx` from the `lq_idx`-keyed pending table (§3.9, Block §3.6).
- **memoryType delivery.** `memory_type` arrives on `translate_result` (Block §5) and rides `LoadToDCacheReq`.
- **LRQ birth at generation.** Every load cflow allocates its LRQ slot at generation under partial accept (§3.1a #3). Stage s3 `enqueue` only frees or reuses it. No load-side NSQ or ORB exists. Faults are completions that mark VLQ (or MergeBuffer) and free the LRQ entry.
- **Intra-uop match guard.** Applies at match sites only: PSQ forward CAM (PSQ §3.3) and RAW query P1 (RAW §3.3), not RAW registration eligibility.
- **Per-uop `create_vec_load`.** LoadUnit routes completing vector cflow beats to MergeBuffer (§3.1a #4). MergeBuffer writes partial lanes into the renamed destination and fires `create_vec_load` when the bitmap fills (MergeBuffer §3).
- **Rates and determinism.** At most one call per interface per cycle per instance, with `det = 1`.

## 1. Interfaces

Widths follow Block §2 (`LQIdxW`, `SQIdxW`, `ReqTagW`, `BankAddrW`, `BytePresentW`, address widths). All CalleeIfcCL inputs buffer into `pending_*` (Layer 1) and apply in `@update_once`.

### 1.0 Stage contract (normative)

| Stage | Function (one pipeline instance, one pass) |
|---|---|
| **s0** (scalar + re-issue) | Runs source arbitration (below). Scalar accepts (row 4) birth an LRQ entry via `generation_alloc`. Re-issues (row 2) latch `lrq_idx` from `lrq_reissue` into `lrq_entry_id` (§1.1). Computes `vaddr` and byte set and classifies alignment in four ways (§3.1 #1, #5, #6). Issues `translate_req` (no stamp) and `tlb_echo_issued`, and marks high-side-pending on cacheable line-crossing heads. |
| **s0a** (vector only) | Coalesces active vector flows into cflows (§3.1a). Deterministic modes register the plan at accept, while streaming modes form one cflow per cycle. Enforces LRQ refusal holds and the per-uop ordering gate (§3.1a #3). Performs no translation, probe, or LRQ birth. |
| **s0b** (vector only) | Identical to scalar s0 translate functions. Coalesce emit (row 3) calls `generation_alloc`, latches returned `lrq_idx` as `lrq_entry_id` (§2, LRQ §1.1), and issues `translate_req` on its dedicated parent direct lane and `tlb_echo_issued`. The lane holds in s0 until the parent acknowledges lane acceptance. |
| **s1** | Holds during a data TLB walk; no miss notification exists (MMU §3.2). Consumes the two-way `translate_result` (hit or fault), firing `tlb_echo_landed` on every `translate_result` (§3.2 #1). On hit, calls `write_resolved_addr` and diverts IO/device and NC LR entries (§3.2 #5). Injects frag1 for cacheable line-crossing heads, and runs §3.2 #6 for page-crossing NC/device loads. Faults skip s2. |
| **s2** | Evaluates the per-uop ordering gate (`C_SO`, `C_ST`, `C_MA`, and NC LR `excl_in_flight`, §3.3 #1). Gate-passed passes issue the query bundle (RAR `alloc_and_query`, RAW `register`, PSQ `forward_query`), `dcache_load_pa_req`, and `dcache_echo_issued` (§3.3 #2, #3). Park loops re-enter here (§3.5). |
| **s3** | Consumes `forward_resp`, RAR `resp`, and `LoadDCacheResp` (attributed by `cflow_hint == pass.lrq_entry_id`, firing `dcache_echo_landed`). Evaluates §3.4's decision table for one fate: drop, fault, replay (`enqueue`), park, partial RF write, or complete. Fires §3.8 signals and scalar writeback or vector beat routing. |

**s0 and s0b source arbitration (high to low).** Vector emits (row 3) enter s0b, sharing the same instance slot as scalar and re-issue sources (s0):

| Priority | Source | Interface |
|---|---|---|
| 1 | Misaligned high side (frag1) of this instance's in-flight head | Internal (deadlock avoidance). |
| 2 | LRQ re-issue | LRQ `reissue_out` (LRQ §1.3, departing from stored `resolved_addr`). |
| 3 | Vector cflow issue | Vector-LDU coalesce stage (§3.1a), under LRQ partial accept (§3.1a #3). Refused cflows stay at source and re-present next cycle. |
| 4 | New scalar load | `execute_load` (Parent §1.2b W2). Aligned, NC, and device loads are one cflow. Cacheable line-crossing loads birth low cflow here and high cflow at row-1 injection (§3.6 #2), both under LRQ partial accept. |

Losing sources stay pending and are never dropped. Priority 1 never demotes.

**Re-issue preemption bound.** Per instance, `s0_loss_streak` (§2) increments whenever row 2 wins while a fresh source (row 3 or 4) waits in arbitration. Row-1 wins neither increment nor reset `s0_loss_streak`, and generation-held sources accrue no loss. When `s0_loss_streak` reaches `ReissuePreemptBound` (Block §2.3), fresh sources (row 3 before row 4) promote above row 2 until a fresh source accepts. The counter resets on fresh accept or when no fresh source is pending.

### 1.1 CalleeIfcCL

| Port | Caller (parent row) | Payload | Bound | Semantics |
|---|---|---|---|---|
| `execute_load` | Issue router (Parent §1.2b W2) | `(tid, rob_idx, sre_id, pc, lq_idx, sq_snap, vaddr_operands, size, is_signed, dest_phys_reg, is_lr, is_amo_half, strictly_ordered, aq_class, aq_ref{valid, lq_idx}, ss_dep{valid, sq_idx, strict}, cluster_id, iq_local_id)` | 1 call / instance | Enters one new scalar load at s0 (row 4). `lq_idx` is the VLQ entry, and `sq_snap` and `ss_dep.sq_idx` are VSQ ids. Carries scalar ordering marks (`aq_class` decoded at dispatch from `is_atomic`/`is_acquire`), SRE anchors, `is_signed`, and `dest_phys_reg` (used by §3.6 #4 split partial writes). Drops `squashed` and `predicated` (kill filter reads the redirect register). |
| `execute_vec_load` | Issue router (Parent §1.2b W2, Block §3.5(a)). The lane is ready while the pending latch and the skid are empty (Block §2.3 lane contract). A held uop starts when the active plan drains or is killed. | `(tid, rob_idx, uop_idx, base_vaddr, stride, idx_operand[≤VLEN], vma_mask[VLEN], old_vd[VLEN], mb_index, lq_idx, vecMode, sew, eew, nf, vl, vstart, nsLsElem, field_idx, chunk_idx, ordered, idx_eew, cluster_id, iq_local_id)` | ≤ `VLoadPorts` / cycle | Enters one vector load uop into s0a (§3.1a) with ReadOperand Phase A operands and dispatch-latched shape. `(rob_idx, uop_idx)` and `lq_idx` form `uop_id = (entry_id, uop_idx)`. `mb_index` populates LRQ `mb_link`. Parent §1.2b W2a fires `vec_exec_context(tid, mb_index, vma_mask, old_vd)` on this same edge. Beat and fault payloads carry `entry_id = lq_idx` as MergeBuffer's stale-arrival key (MergeBuffer §3.1 #1). |
| `lrq_reissue` | LRQ `reissue_out` (LRQ §1.3) | `(tid, lrq_idx, cflow payload with resolved_addr and force_virt, cause echo)` | 1 call / instance | Enters a re-executing cflow at s0 (row 2). Latches `lrq_idx` into `lrq_entry_id` (§2) and departs from `resolved_addr` without re-reading operands. It reuses the resolved address directly. |
| `amo_pending` | Dispatch-latched pending table (Block §3.6) | `(lq_idx → sq_phys_idx, amo_std_done)` | Combinational read | Supplies the paired SQ half's VSQ id (`sq_phys_idx`, §3.9) and the `amo_std_done` mark set by Parent §3.7 on SQ STD accept (§3.3 #1). |
| `kill_cflow` | LRQ `squash_cancel` (LRQ §1.1, §1.4, §3.5) | `(tid, kills: [(tid, lrq_idx, lq_idx, uop_idx, isvec, cluster_id, iq_local_id)] ≤ LRQSize)` | 1 call | LoadUnit-owned kill compensation entry (CA-1). Unconditionally emits compensating `fu_real_complete(cluster_id, iq_local_id)` for every squashed in-flight scalar `Lda`/`Amo` uop (and for dying vector uops whose `uop_early_fired` was set) regardless of `state_early_fired`, clearing any dedupe record (§3.8). Dedupes against same-cycle row-1 kills and MergeBuffer §3.3 squash-drop namings. |
| (redirect kill filter) | Global redirect (Parent §1.2b W13, order 3b) | Committed `state_redirect_rob_idx[tid]` + `ic_include_squash_inst` (Parent §2, §1.2a) | — | Read every pass (§3.4 row 1). Drops any pass whose `rob_idx` lies in the marked range (`≥` if `ic_include_squash_inst`, `>` otherwise, Parent §3.2 order 3b). No `uop_idx` rides this filter. |

**TB producers:** TestbenchInjection §4 #6 produces `LoadDCacheResp` on `dcache_load_pa_req`, and TestbenchInjection §4 #3 produces `translate_result` carrying PMA-derived `memory_type`.

### 1.2 CallerIfcCL outputs

| Port | Consumer (row) | Payload | Fired |
|---|---|---|---|
| `translate_req` | Parent dedicated direct data TLB lane (one per load lane) | `(tag, vaddr, tid, cmd, tlb_hint, force_virt)`. Tag sets `is_sq = 0`, `is_frag1` per side, `idx = lq_idx`. `tlb_hint = lrq_entry_id`. `cmd = atom_w` for `is_amo_half`, `ld_x` for a load-execute uop, else `ld`. No era stamp. | s0/s0b for first issue, paired tail (§3.2 #6), and replay re-issue. |
| LRQ `generation_alloc` / `generation_hold` / `write_resolved_addr` | LRQ (Parent §1.2b W6a, W35, LRQ §1.1) | `generation_alloc`: LRQ §1.1 payload with `{cluster_id, iq_local_id}` (≤ `MaxFlowNum`), returning combinational verdicts. `generation_hold`: refusal read. `write_resolved_addr`: `(tid, [(tid, lrq_idx, resolved_addr, memory_type)] ≤ LoadPorts)`. | `generation_alloc`: 1 combined call per cycle over ordered union of s0b emits, scalar s0 accepts, and frag1 injections (§3.1a #3). `write_resolved_addr`: 1 call per cycle at s1 on translate HITs (§1.1, LRQ §1.1, §3.2 #1). |
| `dcache_load_pa_req` | PL2 (TestbenchInjection) | `LoadToDCacheReq(paddr, size, data, bank_map, idx, is_frag1, memory_type, cflow_hint, excl)`. `cflow_hint = lrq_entry_id`. `excl = 1` for NC LR only. `bank_map` names per-bank offsets (`data` unpopulated on request, `VLENB`-wide on response). | s2 issue and park-loop retries (§3.3 #3, §3.5). Responses match by `cflow_hint == pass.lrq_entry_id`. Killed-entry and complete-held hits drop with `dcache_echo_landed`. Unmatched hits drop silently. No cancel port exists. Each accepted read returns exactly one response. |
| RAR `alloc_and_query` / `revoke` | RAR (Parent §1.2b W3) | RAR §1.1 vec payload (`tid` first per element, asserted `element.tid == entry.tid`). | s2 and s3, 1 block-level vec call per cycle across `LoadPorts` instances (`slot` = instance index, response on `resp[slot]`). |
| RAW `register` / `revoke` | RAW (Parent §1.2b W3) | RAW §1.1 vec payload (`tid` first per element, no `data_valid`). | s2 and s3, 1 block-level vec call per cycle across `LoadPorts` instances. |
| PSQ `forward_query` | PSQ (Parent §1.2b W3) | PSQ §1.1 uniform line+bitmap vec payload (bank map expands combinationally, Block §0). | s2 and park loops, 1 block-level vec call per cycle across `LoadPorts` instances. |
| LRQ `enqueue` | LRQ (Parent §1.2b W6b) | `(tid, reqs: [(tid, lrq_idx, cflow, cause, block_ref, tlb_hint_id?)] ≤ LoadPorts)` | s3, once per pass taking a complete or replay fate (§3.4). Never allocates. Killed passes (row 1) never call this port. |
| LRQ `dcache_echo_issued` | LRQ (Parent §1.2b W39) | `(tid, issued: [(tid, lrq_idx)] ≤ LoadPorts)` | s2, 1 vec call per cycle for accepted PA reads (sets `echo_pending`, LRQ §1.1). |
| LRQ `dcache_echo_landed` | LRQ (Parent §1.2b W40) | `(tid, landed: [(tid, lrq_idx)] ≤ LoadPorts)` | s3, 1 vec call per cycle for every matched `LoadDCacheResp`, consumed or dropped (clears `echo_pending`). |
| LRQ `tlb_echo_issued` | LRQ (Parent §1.2b W43) | `(tid, issued: [(tid, lrq_idx)] ≤ LoadPorts)` | s0/s0b, 1 vec call per cycle for accepted `translate_req`s (sets `tlb_echo_pending`). |
| LRQ `tlb_echo_landed` | LRQ (Parent §1.2b W44) | `(tid, landed: [(tid, lrq_idx)] ≤ DTLBPorts)` | s1, 1 vec call per cycle for every `translate_result` landing, consumed or dropped (clears `tlb_echo_pending`, while the miss arm does not fire). |
| VLQ `mark_committed` | VLQ (Parent §1.2b W5) | `(tid, marks: [(tid, lq_idx, rob_idx)] ≤ LoadPorts + VLoadPorts)` (list form per VLQ §1.1) | s3 of completing scalar loads (once per `lq_idx`, and split pairs mark once, §3.6 #4). MergeBuffer marks vector uops. |
| `violation_req` | Parent (Parent §1.2b W8) | `(kind='rar_flush_after', payload=rob_idx+sre_id, target=own pc)` | s3 on RAR violation (row 4), sticky until parent ack or kill (Parent §1.2b W9). |
| `lsq_execute_resp` | WriteBack | Scalar `ldout` bundle (with `FaultInfo` on fault, and signal-only `create_load` for split loads, §3.6 #4). | s3 of completing scalar loads. |
| Vector return-beat scatter | MergeBuffer (MergeBuffer §1.1) | `(mb_index, rob_idx, uop_idx, entry_id, byte-key set from reverse bank map, data)` (`entry_id = lq_idx`) | s3 of completing vector cflows (§3.1a #4). MergeBuffer applies the partial write and first-arrival initialisation. |
| `rf_partial_write` | PhysRegFile (`writeReg_<w>`, PhysRegFile §4.2) | `(dest_phys_reg, byte-key set, data)` (reads `state_split_dest[(tid, lq_idx)]`) | s3 of each arriving split-load half (rows 5c, 5d, 6, ≤ `LoadPorts` calls/cycle). High half writes data plus `[size, 8)` extension bytes (§3.6 #4). |
| Vector `flow_fault` | MergeBuffer (MergeBuffer §1.1) | `(mb_index, rob_idx, uop_idx, entry_id, faulting element/byte-key set, fault_info)` (`entry_id = lq_idx`) | s3 of faulting vector cflows (row 2). |
| `fu_early_complete` / `fu_real_complete` / `fu_nack` / `sb_setReg` | IQ / scoreboard | Completion, wakeup, and NACK signals. | §3.8. Early fires blind at shift-register pop, deduped by `state_early_fired` (scalar) or `uop_early_fired` (vector). |
| `set_reservation` | StoreUnit (StoreUnit §1.1) | `(tid, paddr, size, rob_idx)` (4-arg form) | s3 of cacheable LR row-6 completion (§3.9). Never called for NC LR. |
| `amo_old_value` | StoreUnit (Block §3.6) | `(tid, sq_phys_idx, data, size)` | s3 final completion of `is_amo_half` cflow, once per completion (§3.9). |
| (no LRQ early-fired edge) | — | — | No call exists: LoadUnit owns all early-fired dedupe records (§2, §3.8), and LRQ holds no early-fired bit. |

### 1.3 Combinational reads (committed child state via parent)

LoadUnit reads only committed child state (Layer-1-legal):
- **`rob_head`** (Block §3.6) for `C_SO` (not for IO/device commit gating, which LRQ §3.3 owns).
- **`drain` and `st_addr_ready` VSQ-id frontiers** (per pass's own `tid`, Block §3.6) for `C_ST`, `C_MA`, and AMO-DRAIN. No `st_data_ready_vec` exists.
- **`visibility` VSQ-id frontier:** RAW §3.1 #1, §3.2 #1 registration and release key only, never a load-completion gate. Pre-STA stores hold it via `sta_done`.
- **`forward_resp.block_ref`** (VSQ id for `C_FF` and `C_SMF`), **committed redirect register** (kill filter), and **LRQ `free_count`** (§0).
- **`excl_in_flight[tid]`** (Parent §2, Parent §1.2b W41) for the one-outstanding-per-hart NC LR gate (§3.3 #1).
- LoadUnit derives no head authorization, reads no era level, and does not read `sq_empty` (LRQ §1.2 consumes `sq_empty`).

## 2. Internal State

Pipeline instances are shared across threads: `state_pipe[inst] = { s0_l, s1_l, s2_l, s3_l, hold, s0_loss_streak }`. Every pass latch carries its pass `tid`. A stage accepts only when its latch is free. A park pass wins its slot. A younger pass holds in s2 while the park slot is taken. Coalesce records pool per uop as `state_coalesce[(tid, entry_id, uop_idx)]` (`entry_id = lq_idx`).

| Field | Reset | Set / cleared by | Meaning |
|---|---|---|---|
| `s0_l` | invalid | s0 accept / s0b emit | Holds cflow, `vaddr`, byte set, misalign-head and high-side-pending flags, and `lrq_entry_id` (from `generation_alloc` return or `lrq_reissue`, carried through s1–s3 and `hold.park`). |
| `s0_loss_streak` | `0` | +1 when row 2 beats a pending fresh source (row 3 or 4), holds on row-1 win. Resets on fresh accept or idle fresh side. Saturates at `ReissuePreemptBound`. | Per-instance counter enforcing §1.0's re-issue preemption bound (Block §2.3). Generation-held sources accrue no loss. |
| `s1_l` | invalid | Edge s0 → s1 | Translate outcome `{kind: hit/fault/miss, paddr, memory_type, l1_hit, fault_info, tlb_hint_id}`. Supplies `memory_type` to `write_resolved_addr`. |
| `s2_l` | invalid | Edge s1 → s2 | Ordering-gate verdicts `{c_so, c_st, c_ma}` plus `{rar_alloc_id, raw_alloc_id, lrq_entry_id}` (`rar_alloc_id` / `raw_alloc_id` from s2 responses, `None` on Nack or skip). |
| `s3_l` | invalid | Edge s2 → s3 | Inputs for §3.4 decision table. Never holds sibling-wait data (waiting halves sit in LRQ). |
| `hold.park` | invalid | s3 deciding park (§3.5) | Parked pass context holding `{rar_alloc_id, raw_alloc_id, lrq_entry_id}` for cacheable D-Cache request-accept retries only. Never modifies `lrq_entry_id`. |
| `state_early_fired` | clear | Set on scalar shift-register pop (§3.8). Cleared on settlement (final completion or kill via row 1 / `kill_cflow`). | Persistent scalar early-fired dedupe record. Keyed by global `lrq_idx` for non-split loads, and re-based to `(tid, lq_idx)` (`{popped, fired}`) for split pairs. First pop sets `popped`, and second fires early and sets `fired`. Survives replays and parks. |
| `state_split_dest[(tid, lq_idx)]` | invalid | Set at split head s0 accept (`dest_phys_reg`, `is_signed`). Cleared at pair settlement (`state_split_done == 11`, a half's fault completion, or kill). | Persistent destination and signedness for split-load partial RF writes (§3.6 #4). Single s3 source for both halves across re-issues. |
| `state_split_done[(tid, lq_idx)]` | `00` | Each half sets `head_done` or `high_done` at its s3 partial RF write. Cleared at pair settlement, a half's fault completion, or kill. | Per-uop split completion bits (not per-instance, since halves can finish on different instances). Pair completes when `11`. |
| `state_split_head_type[(tid, lq_idx)]` | invalid | Set by the head pass at the tail injection. Cleared at pair settlement. | The head memory type for the tail type gate (§3.2 #6). Every page-crossing pair populates the field. A device head faults before any latch. |
| `state_coalesce[(tid, entry_id, uop_idx)]` | idle | Allocated at `execute_vec_load` accept, advances in s0a. Freed on squash or early-pair settlement (MergeBuffer fire or `kill_cflow`). | Active vector uop's operands, coalesce cursor, computed cflow set, `{cluster_id, iq_local_id}`, and 1-bit `uop_early_fired`. Keyed per uop with `tid` so sibling uops and threads never collide. Distinct from VectorLSQ's IQ instruction record (which frees at last sibling accept): this record outlives holds and parks until early-pair settlement (§3.8). Bounded by per-thread VLQ partition depth with no accept stall. |

**Mutation discipline:** each stage writes only its own latch at the edge, and only s3 writes `hold.park`. Passes are stateless. Durable cflow state lives in LRQ, and early-fired state lives in LoadUnit's persistent records above.

## 3. Functionalities

### 3.1a Vector-LDU coalesce stage (operands to cflows)

1. **Compute active flows.** Consume `execute_vec_load` operands (`base_vaddr`, `stride`, `idx_operand`, `vma_mask`) and uop shape (`vecMode, sew, eew, nf, vl, vstart, ordered, idx_eew, field_idx, chunk_idx`, §1.1). For `INDEXED`, slice `idx_operand` by `idx_eew` per VectorLSQ §3.4. Whole-register uops carry decode overrides `vl = VLMAX`, `vstart = 0`, `mask = all-ones` (VectorLSQ §2).
   - **Participation formula:** `[vstart, min(vl, vl_eff)) ∩ mask ∩ [chunk_idx·(VLEN/SEW), (chunk_idx+1)·(VLEN/SEW))` (SEW-unit indices, `vl_eff` from MergeBuffer §2). The port values are architectural counts. The formula reads them converted into SEW units (MergeBuffer §2). Masked-off, below-`vstart`, and out-of-range flows generate no cflow and no LRQ entry.
   - **`vstart` tri-state (Block §0, VectorLSQ §3.5 #3):** redirect/RAW nuke sets `vstart = 0`. Trap sets `vstart = chunk_idx·(VLEN/SEW)` (re-executing the faulting chunk from element 0). Mid-drain interrupt uses drain-then-interrupt.
   - **Empty participation set:** `vstart = vl` is the presented boundary. `vstart > vl` reaches no pass (Block §0). A presented uop with `vstart = vl`, a disjoint range, or all elements masked emits zero cflows. MergeBuffer completes the uop vacuously (MergeBuffer §3.2 #1, #3, VLQ §3.2).
   - **Vector-unaligned check:** test each active flow address against EEW. Misaligned flows still form a cflow and LRQ entry, latching `addr_misaligned` for s3 row 2 (§3.1 #5).
2. **Coalesce by line.** Applies StoreUnit §3.1a's shared line-membership and bank-conflict coalescing kernel. One translation and one D-Cache beat serve each cflow (a 64 B line never crosses a 4 K page).
3. **Generation gating and union assembly.** Two source-side gates apply. (i) LRQ partial-accept refusal holds refused cflows at source for next-cycle re-presentation without an LRQ slot. (ii) Section 3.3's per-uop ordering gate holds the uop's whole cflow generation until clear. The gate verdict registers into a generation ready bit; cflow generation emits only while the registered bit is set, so no combinational frontier-to-generation path exists (FO4 high tier). (Store-side drain wait until translation settlement lives at StoreUnit §3.2 and PSQ §3.5, §3.9.)
   - **Per-cycle union:** LoadUnit assembles one combined `generation_alloc` call per cycle over s0b emits, scalar accepts, and frag1 injections (LRQ §1.1). Elements order by ascending `(lq_idx, tid)` and carry `{cluster_id, iq_local_id}`. Verdicts return by position in the call. A verdict never matches by `lq_idx` alone. Under `FlowIssueRate = 1` (Block §2.3), `k ≤ MaxFlowNum` (LQSupport §1.1), and `k > MaxFlowNum` raises. Accepted cflows latch returned `lrq_idx` as `lrq_entry_id`. Refused cflows stay at their sources (including a split pair's unborn half) without stalling other pipelines.
4. **Return-beat routing and record lifetimes.** LoadUnit routes completing vector cflow beats to MergeBuffer (performing no VRF write itself). MergeBuffer writes partial lanes into `dest_vec_reg` via `mb_link` and reverse bank map (MergeBuffer §3.1 #2). First arrival initializes all remaining destination elements across the whole register from the policy value (VLQ §2 tracks initialization). Policy value is `old_vd` for every non-participating element, agnostic included (undisturbed), preserving below-`vstart` siblings. Beats carry `entry_id = lq_idx` for MergeBuffer §3.1 #1's stale-arrival filter. Re-issued cflows re-write value-identically (MergeBuffer §3.1 #3).
   - **IQ entry vs. `state_coalesce`:** the per-instruction IQ record frees at the instruction's last `execute_vec_load` accept (VectorLSQ §3.2 #4), while `state_coalesce` persists until early-pair settlement (§2).

**Vector staging (s0a + s0b).** Deterministic modes (unit-stride, whole-register, fault-only-first) compute their bank-inclusive cflow plan at accept. Strided, segment (`SEGMENT`, `SEGMENT_STRIDED`, `SEGMENT_INDEXED`), and indexed modes stream one cflow per cycle in s0a. Stage s0b inherits s0's arbitration and bounds. Live re-write checks are structural only (value-equality is test-layer, and NC re-writes are last-write-wins).

### 3.1 s0

1. **Arbitrate and classify alignment.** Arbitrate per §1.0, compute `vaddr` and the full speculative byte set, and classify into four alignment classes. The s1 result trims the byte set for a cacheable access. An NC access keeps one cflow. No consumer reads the byte set before s1:
   - (a) **Aligned:** one cflow, no splice.
   - (b) **In-line misaligned (scalar):** any bank pattern inside one 64 B line (including 16 B crossing) is one bank-mapped cflow natively (#6).
   - (c) **Line-crossing head (scalar):** cacheable crossings split into two cflows, low and high (§3.6). NC/device crossings inside one 4 K page stay one full-size cflow (`is_frag1 = 0`, one L2 transaction, no MSHR). Page-crossing NC/device loads take §3.2 #6.
   - (d) **Vector-unaligned, misaligned LR, and misaligned AMO/SC:** raises `addr_misaligned` for vector-unaligned (#5) and RISC-V Access Fault (`cause = 5` Load Access Fault for misaligned `LR`, `cause = 7` Store/AMO Access Fault for misaligned `AMO`/`SC`, CA-3) (#7, §3.9) with no fragment split.
2. **Issue `translate_req` and `tlb_echo_issued`.** Issue `translate_req(tag, vaddr, tid, cmd, tlb_hint, force_virt)` with `is_sq = 0`, `is_frag1` per side, `idx = lq_idx`, and `tlb_hint = lrq_entry_id`. Set `cmd = atom_w` for `is_amo_half`, `ld_x` for a load-execute uop, else `ld`, and read `force_virt` from the pending table (first issue) or LRQ `uop.force_virt` (re-issue). The load-execute mark rides the uop record beside `force_virt` on each of those paths. Carry no era stamp. Freshness is structural under the echo hold (LRQ §3.5). `lrq_idx` stays held until the answering response drops (LRQ §3.5). On every accepted `translate_req` (first, paired tail, or replay), fire `tlb_echo_issued` (Parent §1.2b W43) to set `tlb_echo_pending`.
3. **High-side injection.** A cacheable misaligned head sets high-side-pending and injects frag1 (next-line `vaddr`, remaining bytes) at s0 priority 1 in the cycle after head s1. NC/device heads never inject frag1 (page-crossings use §3.2 #6).
4. **Vector cflow.** Flows from s0a into s0b using #2's `translate_req` form and the cflow's byte set.
5. **Vector-unaligned raise.** Computed at s0a per flow against EEW. The cflow and LRQ entry still form, while the fault latches into `s1_l` and skips all s2 work (§3.2 #3). Stage s3 row 2 delivers `flow_fault` with the SEW-unit element index (MergeBuffer §3.4 #1). No fragment split exists on the vector path.
6. **Scalar in-line native.** Class #1(b) needs no second translate and no splice. Only cacheable line-crossings split (§3.6).
7. **Atomic misaligned raise (CA-3).** A scalar pass with `is_lr` or `is_amo_half` and an address not naturally aligned to `size` raises Access Fault at s0 (`cause = 5` Load Access Fault for `is_lr`, `cause = 7` Store/AMO Access Fault for `is_amo_half`, with `tval = vaddr`). The pass forms its LRQ entry and latches the fault. The pass skips all s2 work (§3.2 #3). Stage s3 row 2 delivers the fault. No reservation is set and no RMW hook fires.

### 3.2 s1 (on `translate_result` landing)

1. **Two-way result, `write_resolved_addr`, and `tlb_echo_landed`.** `translate_result` lands as hit (`paddr, memory_type, l1_hit`) or fault (`FaultInfo`). A miss answers after its walk; the lane holds in s1 and no miss arm exists. No era rides the result. Freshness is structural. A squashed pass response drops under the echo hold (LRQ §3.5). On every hit (first translation or re-translation), call `write_resolved_addr` (§1.2, LRQ §4 step (0)) to write `{vaddr, line_paddr = paddr, bank_map, memory_type}`. On every `translate_result` landing (consumed or dropped, hit or fault), fire `tlb_echo_landed` (Parent §1.2b W44) to clear `tlb_echo_pending`. LoadUnit presents the data TLB result as a 2-way hit/fault view (MMU §3.2). StoreUnit presents its view by `tlb_hint` (StoreUnit §3.2). The two views coincide.
2. **Answer source.** `l1_hit` names the data TLB as the answering source (MMU §3.2); it is not a VA probe hit. The paired VA probe contract is queue L1D-1. `l1_hit` feeds §3.8 miss-cancel and NACK for cacheable passes. NC cflows never early-complete.
3. **Fault latch.** A translate fault or s0a vector-unaligned raise skips all s2 work (no query bundle, no PA read) and completes at s3 row 2. A head fault suppresses frag1 injection (§3.6).
4. **Walk hold (`C_TM`).** The pass holds in s1 during the walk; no miss notification arrives. The LRQ `C_TM` wake keys on the per-request `tlb_hint` match of the answering `translate_result` (LRQ §3.2), never on a level or stamp. A fault outcome wakes the entry with `walk_fault` latched (LRQ §2). The re-issued pass is born fault-latched and takes the s3 fault fate. On a hit the LRQ itself writes the resolved address at its §4 step (0).
5. **IO/device and NC LR diversion.** A fault-free IO/device (`bit2 ∨ bit1`) or NC LR (`is_lr ∧ ¬isCacheable`) pass diverts at s1 via `write_resolved_addr`. Diversion clears `scheduled`, makes no s2 PA read, and does not stall. Plain NC does not divert. Selection visibility is the next pass (LRQ §4). Diversion itself is the level retire-ready report to Parent §3.3's commit walk, transferring post-commit read, skip-and-release writeback, and async fault duties to the LRQ entry. Commit-fired re-issues do not re-divert. Faulted passes (including page-crossing device faults under #6) never divert.
6. **Page-crossing loads.** Applies at s1 head hit when a scalar access crosses a 4 K page boundary. The device and NC arms govern a `¬isCacheable` one-cflow access (§3.1 #1(c)). The cacheable arm governs a cacheable head. Naturally aligned ≤ 8 B NC LRs and AMOs never cross:
   - **Head device (`side_effect`):** latches access-fault `FaultInfo` at s1 (#3, s3 row 2), issues no tail request, and never diverts.
   - **Head NC:** the access takes the split pair (§3.6). The head pass latches its `memory_type` into `state_split_head_type`. The tail bytes inject as the high side with an own entry and an own translation. No paired request, no s1 hold, and no second PA in the head entry exist.
     - Tail fault → the tail cflow takes the row 2 fate. The pair settles under §3.6 #5.
     - Tail miss → `C_TM` latches on the tail entry alone. The tail replays alone.
     - Tail hit with device or cacheable type → the access faults at the tail s1. The tail compares its type against `state_split_head_type`. The pair settles under §3.6 #5.
     - Tail hit with NC type → the tail proceeds as an ordinary frag1 cflow. The pair completes once (§3.6 #4).
   - **Head cacheable:** the access takes the split pair (§3.6). The head pass also latches its `memory_type` into `state_split_head_type`. A tail hit with the cacheable type proceeds as an ordinary frag1 cflow. A tail hit with the NC type or the device type faults the access at the tail s1. The pair settles under §3.6 #5. A tail fault or a tail miss takes its ordinary fate on the tail entry alone. The head is not re-translated.

### 3.3 s2 — per-uop ordering gate and query bundle

1. **Per-uop ordering gate.** Evaluated once per uop (uop marks only, never `memory_type`), using the pass's own thread frontiers. Vector marks (`strictly_ordered`, `aq_class`, `ss_dep`, `sq_snap`, `pc`) read from Parent's `lq_idx`-keyed pending table (not `VecLSQUop`). Scalar marks ride `execute_load` (§1.1).
   - `strictly_ordered ∧ rob_idx ≠ rob_head` → `C_SO`.
   - Else `aq_class ∧ (¬is_not_before(drain_frontier, sq_snap) ∨ (is_amo_half ∧ ¬amo_std_done))` → `C_ST`. Both AMO-DRAIN (`drain_frontier ≥ sq_snap`) and the STD gate (`amo_std_done` from `amo_pending`, §1.1) must clear. On deallocated AMO re-promotion, the held `lq_idx` keeps its `sq_snap` and waits only for re-STD `amo_std_done` (§3.9).
   - Else `aq_ref.valid ∧ is_before(ld_wb_ptr, aq_ref.lq_idx + 1)` → `C_AQ`. The load parks in the LRQ. No pipeline stall applies. `aq_ref` names the youngest older aq atomic or aq load half. Dispatch latches `aq_ref` on the execute payload and in the pending table. The wake is `ld_wb_ptr` past `aq_ref.lq_idx` (LRQ §3.2). No address compare applies.
   - Else `ss_dep.valid ∧ ¬is_not_before(st_addr_ready, block_ref)` → `C_MA`, with `block_ref = ss_dep.sq_idx` (non-strict) or `sq_snap` (strict). No `st_data_ready_vec` disjunct exists. **Liveness gate:** for non-strict `block_ref`, read target VSQ `allocated` and `marked` before comparing. A stale target clears the wait immediately with no age compare (LRQ §3.2, StoreSetCL §3.1 #3, StoreSetCL §3, RAR §3.3, VSQ §3.3b). Strict `sq_snap` is a frontier bound and exempt.
   - **One-outstanding-per-hart NC LR hold (independent of else-chain):** holds a post-commit NC LR pass in `s2_l` while `excl_in_flight[tid]` is set. This stalls s1→s2 with no query bundle, PA read, LRQ `enqueue`, or Nack, re-evaluating each cycle. **Orphan release:** the gate clears `excl_in_flight[tid]` (Parent §1.2b W41) when the prior response landed (§3.4 row 6) and `is_not_before(drain, uop.sq_snap)` holds. The held pass proceeds in the same evaluation.
   - **Gate-hit behavior:** skips query bundle and PA read (no registrations, no revoke). Deliberately omits LRQ §3.2's `sq_empty` and `mdp_wakeup` wake disjuncts (different populations). If early-fired while generation-held, levels `fu_nack` until release (§3.8).
2. **Query bundle (gate-passed, fault-free passes).** Issues one block-level vec call per query port per cycle across `LoadPorts` instances. Each instance uses `slot` = instance index, receives `resp[slot]`, and LoadUnit owns the slot space. The bundle calls RAR `alloc_and_query` (`data_valid = False` always), RAW `register` (RAW §3.1 #1), and PSQ `forward_query` (uniform line+bitmap key, intra-uop guard at PSQ/RAW match sites). Nacks latch `C_RAR` or `C_RAW`.
3. **PA read (`dcache_load_pa_req`).** Separate channel from s0 VA probe. The probe targets the data L1. The read targets PL2. Carries `cflow_hint = lrq_entry_id`, `bank_map`, and `excl = is_lr ∧ ¬isCacheable(memory_type)` (`1` only on post-commit NC LR). Fires `dcache_echo_issued` (Parent §1.2b W39) on accepted attempts. For NC LR, sets `excl_in_flight[tid]` (Parent §1.2b W41), cleared by SC Comp, `exok = 0`, or orphan release.
   - **Plain NC:** one shot per attempt. Non-accept latches `C_DM` for LRQ ready-gated retry (never parks).
   - **Page-crossing NC (§3.2 #6):** the access is the split pair (§3.6). Each half forms its read from its own entry PA. No combined read and no beat sequence exist. A non-accept latches `C_DM` on the half alone.
   - **IO/device and NC LR:** first pass diverts at s1 (§3.2 #5). The PA read issues only on the post-commit re-issue. Faulted passes issue no PA read.
4. **Park loop:** re-executes s2 `forward_query`, RAR `requery`, and cacheable PA read without re-registering (§3.5).

### 3.4 s3 — decision table (one disposition fate per pass)

Evaluated in priority order over latched state and this cycle's responses (`forward_resp`, RAR `resp`, and `LoadDCacheResp` attributed by `cflow_hint == pass.lrq_entry_id`). Every matched `LoadDCacheResp` fires `dcache_echo_landed` (Parent §1.2b W40), consumed or dropped. Row 4's RAR violation fire is an orthogonal effect alongside rows 5, 5c, 5d, or 6. A settled split sibling drops per §3.6 #5 and takes no row of this table.

| # | Condition | Fate |
|---|---|---|
| 1 | Pass `rob_idx` lies in committed `state_redirect_rob_idx[tid]` marked range (`≥` or `>` per `ic_include_squash_inst`) | **Drop silently:** no marks, no signals, no `enqueue` (LRQ `squash_cancel` marks `C_KILLED` and holds slot for echoes, LRQ §3.5). For scalar passes with `state_early_fired` set, fire compensating `fu_real_complete` and clear record (deduped against `kill_cflow`, §3.8). Vector uops fire no per-cflow kill real here (uop-level real rides `kill_cflow`). |
| 2 | Latched fault (s1 translate fault, §3.6 fault OR, §3.1 #5 vector-unaligned raise, or NC/MMIO AMO fault) | **Complete with exception:** scalar emits `lsq_execute_resp(fault_info)`, `fu_real_complete`, `sb_setReg`, VLQ `mark_committed`, and frees LRQ entry (drops any RAR `resp`). Vector delivers `flow_fault` to MergeBuffer and frees LRQ entry (no `lsq_execute_resp`, `mark_committed`, `fu_real_complete`, or `sb_setReg`). A faulting split half settles the pair (§3.6 #5). |
| 3 | Latched replay cause (`C_TM`, `C_SO`, `C_ST`, `C_AQ`, `C_MA`, `C_RAR`, `C_RAW`, `C_DM`, or `forward_resp` `C_FF`/`C_SMF`), excluding row 3b | **Replay:** enqueue once to LRQ (priority below, reusing entry with new cause and `block_ref`) and revoke RAR/RAW registrations. Fire `fu_nack` if early-fired, drop RAR `resp`, and emit no marks. The RAR gate applies only to passes that actually queried. A `C_TM` replay skips the gate. It issued no RAR query, so no `resp[slot]` exists to wait for. `C_DM` passes through the gate. The NC pass issued the s2 query bundle, so a `resp[slot]` exists. |
| 3b | Latched replay cause on split head (frag0) with `state_split_done[(tid, lq_idx)].high_done` set | **Replay head alone:** enqueue once for head's LRQ entry, revoke head's RAR/RAW registrations only, fire `fu_nack` if early-fired, emit no marks. High side stays done (bytes already written to RF, §3.6 #4, #8). |
| 4 | RAR `resp.violation` (pass cleared rows 1–3) | **Fire and continue:** assert sticky `violation_req(rar_flush_after, rob_idx+sre_id, pc)` (Parent §1.2b W8, W9) without revoking RAR entry. Then independently complete via row 6, hold via row 5c for an unfinished split head, or park via row 5 if data is not ready. Younger sibling uops flush and refetch by `rob_idx` position. |
| 5 | Cacheable forward miss and PA read not yet accepted by D-Cache | **Park (§3.5):** hold in `hold.park` at s3, fire `fu_nack` if early-fired. Not an LRQ cause. |
| 5c | Data available for split head (frag0) while `high_done == 0` (cleared rows 1–5) | **Partial RF write (§3.6 #3):** write head bytes via `rf_partial_write` and set `state_split_done.head_done`. Emit no completion or `mark_committed` yet. The half enqueues its own LRQ entry complete. The last-entry `lq_free_edge` holds the VLQ entry. Also reached through row 4. |
| 5d | Data available for split high side (frag1) while `head_done == 0` (cleared rows 1–5) | **Partial RF write (§3.6 #3):** write high bytes plus `[size, 8)` extension bytes via `rf_partial_write` and set `state_split_done.high_done`. Emit no completion or `mark_committed` yet. The half enqueues its own LRQ entry complete. The last-entry `lq_free_edge` holds the VLQ entry. |
| 5e | — | Page-crossing NC halves take rows 5c and 5d. |
| 6 | Data available (matched `LoadDCacheResp` or forward hit, no visibility gate) | **Complete:** select data `forward hit > cbo_zero > D-Cache resp`. **Scalar:** emit `lsq_execute_resp`, `mark_committed`, `fu_real_complete`, `sb_setReg`, and free or complete-hold the LRQ entry. For split pairs (second half arriving, `state_split_done == 11`), perform final `rf_partial_write` and fire single signal-only `create_load` completion (no WriteBack Int `rf_write`). **Vector:** route the beat to MergeBuffer. The beat gives a partial VRF write and first-arrival initialisation (§3.1a #4). Free or complete-hold the LRQ entry. MergeBuffer owns `mark_committed`, `create_vec_load`, `fu_real_complete`, and `sb_setReg`. **Cacheable LR:** call `set_reservation` (§3.9). **NC LR:** on `exok = 1`, perform the post-commit write and mark the read-response landed (Parent §1.2b W41). On `exok = 0`, perform post-commit plain-load write with no registration, emit async fault `nc_lr_unsupported` (Block §3.8), and clear `excl_in_flight[tid]`. **Commit-gated faulted response (IO/device or NC LR):** complete with data 0 and emit async fault `device_load` (Block §3.8). **Commit-gated `release_owed`:** fire Parent §1.2b W48 dest release as entry frees (Parent §3.4). **`is_amo_half`:** call `amo_old_value` (§3.9). Invisible older stores are repaired by RAW nuke (squash and refetch, Parent §4.2, §3.5, RAW §3.3, §5). On a forward hit or `cbo_zero` win with the read outstanding, no cancel is sent. The entry is marked `C_DONE` and held on `echo_pending` (LRQ §3.1). The response still arrives. It drops against the held entry. The drop does not suppress the fill install. The echo then clears and the slot frees. LR and AMO passes never take this edge. They do not complete on forwarded data (§3.9). |
| 6b | Load at s3 while an older store is not yet visible | **No park on visibility:** loads never park at s3 on `visibility`. Park serves cacheable D-Cache wait only (row 5, §3.5). |

**Cause arbitration (row 3):** `C_TM > C_SO > C_ST > C_AQ > C_MA > C_RAW > C_RAR > C_FF > C_SMF > C_DM`. Exactly one `enqueue` per replaying pass is a hard assert.

**NC one-shot interrupt reconciliation.** When an external interrupt arrives during an in-flight head commit-gated access, the redirect boundary sits after the head load. The load commits, and the interrupt is taken at the handler's first commit. The access lands once and never enters row 1's marked range.

**Asynchronous RAW nukes.** Store-driven RAW nukes arrive via Parent §1.2b W7 and reach in-pipeline passes through the redirect register (row 1). Parent §1.2b W9 arbitrates same-cycle RAW versus RAR.

### 3.5 Park at s3 (cacheable D-Cache wait only)

A row-5 pass holds its instance's s3 stage in `hold.park` and re-executes s2 each cycle. It runs a fresh `forward_query`, query-only RAR `requery` (RAR §3.4, dedicated CAM port), and cacheable PA-read attempt until accepted. The park waits on request acceptance only. A pass with an accepted request holds in s3 until its `LoadDCacheResp` lands and matches by `cflow_hint`. No §3.4 fate fires before that cycle. The hold is not a park. No `hold.park` context is taken and no LRQ cause is latched. The LRQ entry stays resident and unrecyclable across the wait. Registrations (RAR, RAW) and the LRQ entry persist across the park without re-registering.

**Exit paths:** fresh forward `hit` takes row 6. `data_invalid`, `incomplete`, or `cbo_blocked` exits to row 3 (`C_FF`/`C_SMF`, revoking registrations). Redirect or RAW nuke kills via row 1. Parked passes stall only their own instance while other instances proceed.

**Scope boundaries:**
- **Cacheable-only:** plain NC non-accept takes `C_DM` + LRQ ready-gated retry (§3.3 #3). IO/device and NC LR wait at LRQ's commit gate (LRQ §3.3).
- **No sibling-wait, visibility, or RAR-staging park:** waiting split halves sit in LRQ, and RAR `resp[slot]` is deterministic at N+1. Visibility uses store-side retire hold (VSQ §3.2 #1b) plus RAW nuke (squash and refetch).
- **Liveness premise:** the modeled D-Cache accepts every cacheable PA read in finite time (PSQ §3.6), bounding park duration without converting cacheable parks to replay.

### 3.6 Scalar misaligned path (line granularity)

1. **In-line misalignment (§3.1 #1(b)):** one bank-mapped cflow natively, with no splice or second translate.
2. **Line-crossing split:** head (frag0) runs s0–s3, and high side (frag1) injects at s0 priority 1 one cycle after head s1 (two stages apart). Frag1 allocates its own LRQ entry in the cycle's `generation_alloc` union (§3.1a #3). It translates independently (crossing a 4 K page if needed) and takes its own RAR and RAW entries. Each half waits or replays independently through its own LRQ entry with no pipeline hold for sibling-wait. NC and device line-crossings within one page stay one cflow (§3.1 #1(c)). A page-crossing NC load takes this split under the §3.2 #6 gate. A page-crossing device load faults at s1 (§3.2 #6). A split load's high side sets `is_frag1 = 1` (stores never set it). The high-side `vaddr` derives modulo 2^64 from the next-line base; a 1-bit carry-out latch beside the derivation forces the high side to fault (Load Access Fault, `cause = 5`) when the derivation carries out of the address space, even if the wrapped page is mapped. The wrapped address never translates.
3. **Per-half arrival (rows 5c, 5d):** whichever half arrives first writes its bytes via `rf_partial_write` and sets `state_split_done.head_done` or `high_done` without holding `s3_l` or firing completion.
4. **Disjoint RF writes and single completion:** head writes `[0, k)`, and high side writes `[k, size)` plus `[size, 8)` extension bytes. Extension bytes sign-extend from the high half's top byte if `is_signed`, else zero (`size = max_byte_idx + 1`, 1 B never splits, 8 B has no extension). When `state_split_done == 11`, the second arriving half fires one `mark_committed`, one signal-only `create_load` (`lsq_execute_resp`, no WriteBack Int `rf_write`), and one per-uop `fu_real_complete` (§3.8). Each half frees its own LRQ entry on completion.
5. **Fault merge:** head fault or s1 `C_TM` suppresses frag1 injection. Head or high-side fault completes with that side's `FaultInfo` (any already-written head bytes sit in a dead register freed at trap squash). **Fault settlement:** a half's fault completion settles the pair. Both split records clear at that completion edge. A sibling that presents afterward takes the drop fate. The sibling writes no bytes and fires no completion. A second fault is absorbed. The first fault stands. The sibling's LRQ entry frees at that fate. A sibling that already wrote keeps that write in the dead register. No separate condemnation mark exists. The sibling's presentation tests record absence instead. No live `state_split_dest` or `state_split_done` record under `(tid, lq_idx)` means settlement. A split half has no other fate without a live record. The test covers a data arrival, a replay re-issue, and an exception presentation.
6. **Per-side replay:** a failing half enqueues and replays on its own LRQ entry. A completed sibling stays done via `state_split_done` (no whole-pair replay unless both fail).
7. **Dual RAR and RAW registrations:** the pair registers two RAR entries (one per line, RAR §3.5) and two RAW entries (RAW §3.1 #1).
8. **Head replay after high-side injection:** head replays alone on its own cause. The high side runs independently and, if already done, stays done via row 3b.

### 3.7 Vector cflow pass

Each vector cflow runs §3.1–§3.5 using its coalesce byte set and generation-allocated LRQ entry. Completing cflows route beats to MergeBuffer for partial VRF write (§3.1a #4). They never call `lsq_execute_resp`, `mark_committed`, `fu_real_complete`, `sb_setReg`, or `create_vec_load` (MergeBuffer §3). Faulting cflows deliver `flow_fault` only. LoadUnit supplies only the per-uop `fu_early_complete` / `fu_nack` pair (§3.8). No per-flow `vec_flow` transport or vector fragment split exists. Unaligned vector flows raise at s0a (§3.1 #5). Generation uses `FlowIssueRate = 1` and `alloc_width = MaxFlowNum` (§3.1a #3).

### 3.8 Signal discipline (LoadUnit-deduped compensation)

**`fu_early_complete(cluster_id, iq_local_id, seqnum=0)` — blind shift-register pop:**
- **Timing constants:** `ISS_LAT = 2`, `WAKE_LEAD = ISS_LAT + 1 = 3` (`+1` NACK-guard cycle so consumer ReadOperand lands at `early + ISS_LAT + 1`), `L1_HIT_LAT > ISS_LAT`, `L2_HIT_LAT > L1_HIT_LAT`. `DTLB hit latency` defaults to 1 cycle, and `DTLB miss latency` is variable (`T_tlb` is event-driven).
- **Scalar direct form:** L1 shift register pushes at `T_issue` and pops at `T_issue + L1_HIT_LAT − ISS_LAT`, blind to `l1_hit`, setting `state_early_fired[lrq_idx]`. A probe miss before pop cancels the L1 register (no early, no NACK). The L2 stage (pushed at `T_tlb`, popping at `T_tlb + L2_HIT_LAT − ISS_LAT`) can then fire because `state_early_fired` is clear. A miss after pop fires `fu_nack`, and the already-set record suppresses the L2 pop (one early per cflow).
- **Scalar split-load form:** re-bases dedupe to per-uop `state_early_fired[(tid, lq_idx)]` (`popped`, `fired`). One `fu_early_complete` fires at the second (later) pop, while the first pop sets `popped` silently. Either half's L1 miss cancels the sibling's pending L1 pop (including in the pop cycle). The pair then waits for the missing half's L2 pop.
- **Vector per-uop countdown (form (b)):** one shift register per uop, setting `state_coalesce.uop_early_fired` once per uop, timed to the last cflow's writeback. Each cflow computes `expected_data = s2_cycle + LAT_class` (initially speculating cacheable L1 hit: `s2_cycle + L1_HIT_LAT`). Deterministic modes push at LRQ admission (re-anchored if held). Streaming modes push at generation-complete (last s0b) using `predicted_fill = max(expected_data)` and depth `(predicted_fill + 1) − WAKE_LEAD − now`. Pre-pop corrections discard and re-push for probe miss (`L2_HIT_LAT`) or park re-issue (new `s2_cycle`). They discard for `C_TM` miss, NC, or fault (no re-push for NC or fault). Pop-cycle corrections cancel the pop, and post-pop slips fire `fu_nack`. Squash cancels the register. NC passes never early-complete.

**Multi-piece correctness invariant.** Speculatively woken consumers read operands unconditionally without a read-side readiness gate (IQ §5.4, ReadOperand §3.1). Only a read-cycle NACK suppresses the read (IQ §5.4, §6). Therefore, single-per-uop early timing (second pop for split scalar, last cflow for vector) plus pop-cycle cancellation guarantees a complete destination register at every consumer read.

**`fu_nack`:** fires at s3 whenever the early-fired record is set and the pass parks or replays (including §3.3 #1 generation-gate holds). It fires at cycle `E + ISS_LAT` (for early at `E`), buffered 1 cycle to reach IQ and ReadOperand at read cycle `E + ISS_LAT + 1` (IQ §5.4, §6). Never fires for NC passes or for a per-half kill with a split uop still alive. Keeps the early-fired record set until settlement.

**`fu_real_complete` and `sb_setReg`:**
- **Scalar (CA-1):** fire at s3 of every final completion (row 6 data, split `11` completion, row 2 fault), never on replay or park. Every squashed in-flight scalar `Lda`/`Amo` uop receives one unconditional compensating `fu_real_complete` on kill (row 1, `kill_cflow`, or same-cycle `FUPool -> LSQ` handoff + `ic_squash` race, clearing `state_early_fired` if set, with no `sb_setReg` on kill) so `MemIQ` never leaks an `in_flight` slot. Split pairs settle per uop.
- **Vector:** s3 fires neither `fu_real_complete` nor `sb_setReg` (MergeBuffer §3.2 #3, §3.5 owns both plus `create_vec_load`). One `fu_real_complete` settles each vector uop either at MergeBuffer's normal per-uop fire or via one uop-level kill real on `kill_cflow` gated by `uop_early_fired`. Whichever edge clears `uop_early_fired` discharges `state_coalesce[(tid, entry_id, uop_idx)]`. A per-cflow kill with the uop alive settles nothing.

### 3.9 LR / AMO (AMO-DRAIN — LQ+SQ pair)

- **Cacheable LR:** on row-6 completion, calls StoreUnit `set_reservation(tid, paddr, size, rob_idx)` (4-arg form, where StoreUnit applies its younger-or-equal age guard, StoreUnit §3.4 #1). Replay, fault, park, and NC LR make no call.
- **NC LR:** diverted at s1 (§3.2 #5) to LRQ's commit gate (LRQ §3.3). Issues `excl = 1` read only post-commit (subject to §3.3 #1's `excl_in_flight[tid]` hold), completing on `exok` at row 6.
- **AMO load half (`is_amo_half`):** marked `aq_class` at dispatch (`cmd = atom_w` on `translate_req`). `C_ST` holds the PA read until both `drain_frontier ≥ sq_snap` and `amo_std_done` (`rs2` resident in PSQ, §3.3 #1). Because `sq_snap` is pre-own-reserve, the AMO's own SQ half sits at `vsq_id ≥ sq_snap`, leaving the forward window empty with no cycle. On deallocated AMO re-promotion, the held `lq_idx` keeps its `sq_snap` and waits for re-STD `amo_std_done`. At final row-6 completion only (never on replay), fires `amo_old_value(tid, sq_phys_idx, data, size)` once using `amo_pending` (§1.1). A word AMO (`size = 4`) sign-extends the old value into `rd` independent of the decode `is_signed` mark. StoreUnit §3.3 #3 then computes the RMW and writes resolution `write_data`.
- **NC/MMIO AMOs and misaligned atomics (CA-3):** `¬isCacheable ∧ is_amo_half` faults with Store/AMO Access Fault (`cause = 7`) at row 2 (never drain-gated). Any misaligned LR raises Load Access Fault (`cause = 5`) and any misaligned AMO or SC raises Store/AMO Access Fault (`cause = 7`) at s0 with no split.

## 4. Timing

| Operation | Latency |
|---|---|
| s0 accept → s1 (stage edge) | 1 cycle. |
| `translate_req` (s0) → `translate_result` (s1) | 1 cycle registered hit (configurable `DTLB hit latency`). `DTLB miss latency` is variable (page-walk dependent, §3.8). |
| s1 → s2 → s3 | 1 cycle each. |
| Scalar shift register (L1) | Pushed at issue, pops at `T_issue + L1_HIT_LAT − ISS_LAT` (§3.8). Pre-pop miss cancels, and post-pop miss fires `fu_nack`. Split loads fire once at the second pop. |
| Scalar shift register (L2) | Entered after L1 NACK, pushed at `T_tlb`, pops at `T_tlb + L2_HIT_LAT − ISS_LAT` if `state_early_fired` is clear (§3.8). Split half L1 miss cancels sibling's pending L1 pop. |
| Vector shift register (form (b)) | Pushed at admission (deterministic) or last s0b (streaming). Fires one early per uop timed to last cflow writeback (§3.8). |
| RAR / RAW / PSQ s2 calls → registered responses | Consumed at s3. |
| `dcache_load_pa_req` accept (s2 or park) → `LoadDCacheResp` | TB-bounded, consumed at s3 by `cflow_hint == pass.lrq_entry_id` match (tag routes only). |
| s3 completing pass → `mark_committed` / writeback bundle | Edge of s3 cycle / same cycle. |
| s3 replaying pass → LRQ entry reuse live | Edge of s3 cycle (Parent §1.2b W6b). |
| LRQ `reissue_out` → s0 re-entry | Next cycle (row 2, stored-address live replay, while nukes refetch via redirect). Stays pending if preempted by §1.0's bound. |
| `violation_req` assert → parent ack | ≥ 1 cycle, sticky (Parent §1.2b W8, W9). |
| Coalesce stage: `execute_vec_load` → first cflow at s0b | Runs at s0a, feeding s0b on the next cycle (held on LRQ refusal or ordering-gate hit). |

**Minimum first-pass latency:** 4 cycles (s0–s3) when D-Cache answers in the first s3. **Intra-instance order (`det = 1`):** s3 evaluates rows 1–6 in order over latched state and this cycle's responses. External calls fire in order: revokes (RAR/RAW) → LRQ `enqueue` → `violation_req` → `mark_committed` / writeback / signals → `set_reservation` / `amo_old_value` / vector beat routing. Stage edges commit at `@update_ff`.

## 5. Simplifications and Explicitly Out of Scope

- **No fast-replay loop:** every retry routes through LRQ (only frag1 re-enters s0 directly).
- **No `MisalignBuffer`:** line-crossing scalar halves write RF bytes on arrival and wait in independent LRQ entries with no s3 sibling hold. In-line misalignment uses `bank_map` natively.
- **Misaligned replay-cause merge:** first-failing side's cause (performance-only).
- **Reduced data-source list:** `forward hit > cbo_zero > D-Cache resp` (§3.4 row 6).
- **No MMIO ordering via `C_SO`/`C_ST`:** §3.3 reads uop marks only. NC/MMIO AMOs fault, and NC LR/SC use the monitor path (§3.9).
- **Cacheable park plus NC `C_DM`:** cacheable D-Cache request waits park at s3 with per-cycle RAR `requery` (RAR §3.4). NC non-accepts use `C_DM` + LRQ retry. No visibility park exists (row 6b).
- **No bank, MSHR, WPU, or prefetch modeling:** coalesce geometry models `VLENB` bank mapping only (Block §0).
- **Out of scope:** paired VA probe mechanics (queue L1D-1; only the direct result `l1_hit` is consumed here), MergeBuffer internals and `create_vec_load` timing (MergeBuffer §3), and RAW nuke production (RAW §3.3). StoreSetCL prediction/training, LRQ selection, and StoreUnit SC/AMO execution (StoreUnit §3.3, §3.4) are also out of scope.
