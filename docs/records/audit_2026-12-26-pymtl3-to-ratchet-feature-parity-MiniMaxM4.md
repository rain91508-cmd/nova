---
kind: audit
date: 2026-12-26
topic: pymtl3-to-ratchet-feature-parity
queue-id: none
blocks: []
supersedes: []
author: MiniMax-M4
---

# PyMTL3 → Ratchet CL Feature Parity Audit

Author: MiniMax-M4 (independent pass).

Status: **Findings only — no decision taken.** 27 findings (11 High, 11 Medium, 5 Low) against the target at nova `d0e56f4`. Five High items change an architectural result or a ready/accept contract and need a ruling before any parity claim.

Scope: does `nova/src/cl/` carry every feature of the PyMTL3 CL model it was converted from? Reference (source): `nova-docs/pyo3/pymtl3/o3/` (all live CL blocks), `nova-docs/pyo3/pymtl3/o3/interfaces/`, and the CL dependencies `pyo3_mmu_cl.py`, `pl2_cache.py`, `pyo3_cpu_cl.py` in `nova-docs/pyo3/pymtl3/`, at the gem5 `origin/pycpu` snapshot `539475dd`. Target: `nova/src/cl/` at nova commit `d0e56f4`, verified first-hand (`git -C nova rev-parse --short HEAD` → `d0e56f4`, working tree clean).

Method: static inventory diff per block — callee/caller port sets, config and parameter branches, state shape, and parent wiring — plus targeted first-hand reads of the source and target code behind every finding. Structural extraction over declarations built the inventories; every finding was then confirmed by reading the cited lines.

Limits, stated up front:

- Source files were **not** all read end to end, so this record is not a per-unit ledger.
- No build, no elaboration, no simulation. Nothing here is runtime evidence.
- Where a block shows port parity, behavioral equivalence inside the block is **UNVERIFIED** (section 3).
- Every MISSING was searched for across the whole of `nova/src/` under the mechanism name and at least two alternative spellings (unprefixed method name, state-variable name, docstring term), including `types.rs`, `params.rs`, `o3_core.rs`, `o3_cpu.rs` and the parent block.

---

## 1. Summary

Finding-level counts, not per-unit ledger dispositions.

| Disposition | High | Medium | Low | Total |
|---|---|---|---|---|
| MISSING | 9 | 7 | 4 | 20 |
| PARTIAL | 2 | 4 | 0 | 6 |
| ENV-NOT-CARRIED | 0 | 0 | 1 | 1 |
| **Total** | **11** | **11** | **5** | **27** |

## 2. Findings that need a decision

Each entry: severity, disposition, one sentence, source location, target location or "none". Source paths are relative to `nova-docs/pyo3/pymtl3/`; target paths are relative to `nova/`.

### High

1. **High / MISSING — the branch-resolve training path is severed end to end.**
   The source trains the predictor at resolve (ADR-0048 §3.8, "the ONLY predictor-training site in v2") and carries the training record through Commit into BAC and the BPU; the target produces resolve events in WriteBack and then discards them at the IEW boundary, and no resolve type, lane, backlog or BPU/BAC port exists.
   Source: `o3/bpred_unit_v2_cl.py:4616-4631` (`resolve_req`), `:4662-4690` (`train_filter_query`), `:4709-4780` (`resolve_rdy_tid`, `released_rows_tid`, `resolve_entry_not_younger`, `drain_complete_req`), `:4967+` (`_do_resolve`); `o3/bac_v2_cl.py:419-455` (`resolve_req`, `bpu_train_filter_query`, `bpu_resolve_rdy`, `bpu_resolve_entry_not_younger`, `bpu_released_rows`); `o3/commit_cl.py:244-273`, `:736-751`, `:1844-1910`, `:2288-2320` (`resolve_backlog`, `train_companion_hold`); `o3/interfaces/backward_ctrl_ifc.py:126-208` (`BranchResolve`), `:210-294` (`TrainPresentationSlot`), `:317`, `:332`; `o3/interfaces/bac_ctrl_ifc.py:50`, `:62`; `o3/interfaces/iew_commit_ifc.py:63-91` (`companion`), `:170-260` (`resolve_lanes`, `ic_resolve`).
   Target: producer only — `src/cl/write_back.rs:220`, `:529-562`, `:758`; consumer discards — `src/cl/iew.rs:109`, `:172-173`, `:313`; `src/cl/types.rs:3970-3973` (`IEWToCommitReq` carries branch/LSQ squash only). No `BranchResolve` / `TrainPresentation` anywhere in `nova/src/`.
   Consequence: only corrective squash trains counters and BTB (`src/cl/bpred_unit_v2.rs:441-518`); non-mispredicted resolved branches never train, and the ADR-0050 D6 filter plus the ADR-0057 §6 pinned train buffer and companion ride-along are absent.

2. **High / MISSING — no external interrupt support and no trap output port.**
   Source: `o3/commit_cl.py:691` (`interrupt_in`), `:3820+` (`_compute_eligible_interrupt`), `o3/o3_core_cl.py:358` (core-level `interrupt_in`), `o3/o3_core_cl.py:350` (`cpu_trap`), plus `can_handle_interrupts` and `bc_interrupt_pending` / `bc_clear_interrupt` on the backward bus.
   Target: none. No `interrupt` symbol exists anywhere in `nova/src/cl/` (only ISA-side `Minterrupts` / `mip` CSR types in `src/isa/`).

3. **High / MISSING — trap-carrier LSQ release and the non-speculative ready handshake are absent.**
   Source: `o3/o3_core_cl.py:255` (`nonSpecInstReady`), `:258` (`trap_release`); `o3/commit_cl.py:820`, `:829`, `:2747-2750`, `:2970-2973`; `o3/lsq_parent_cl.py:1427` (`nonSpecInstReady`), `:1453` (`trap_release`); `o3/iew_cl.py:1125-1167` (`non_spec_lsq` + per-cluster `non_spec_{int,branch,float,vector,mem}`), `:1167` (`nonSpecInstReady`).
   Target: partial only — `src/cl/commit.rs:686-689` calls `lsq_non_spec_release` directly, `src/cl/lsq_parent.rs:312-314` and `src/cl/sq_store.rs:506-508` forward it, `src/cl/int_iq.rs:403-405` has `schedule_non_spec`, and `src/cl/mem_iq.rs:471` is an empty stub (`pub fn schedule_non_spec(&mut self, _rob_idx: usize) {}`). No `trap_release`, no `nonSpecInstReady`, no float/branch/vector non-spec callers.

4. **High / MISSING — TLBI and snoop invalidation never reach the LSQ.**
   Source: `o3/o3_core_cl.py:342-343` (`tlbi_inv`, `snoop_inv` exposed at the core boundary); `o3/lsq_parent_cl.py:621-631` (`lq_tlbi_inv`, `sq_tlbi_inv`), `:885` (`tlbi_sync_comp`), `:1409` (`tlbi_inv` callee), `:1613-1614` (`snoop_inv`); `o3/lq_core_cl.py:1182` (`snoop_inv`), `:1323` (`tlbi_inv`); `o3/sq_store_cl.py:1456` (`tlbi_inv`).
   Target: `src/cl/lq_core.rs:405-407` defines a `snoop_inv` callee with no binder anywhere in `nova/src/`; no `tlbi` symbol outside `src/cl/tlbi_controller.rs`, which is never instantiated (no `sim.add`, no `*_ref()` bind).

5. **High / MISSING — the VIPT speculative L1D VA-probe path is unwired and DTLBProbe is not instantiated.**
   Source: `o3/lsq_parent_cl.py:478` (`dtlb_probe` child), `:612-614`, `:637`, `:643`, `:763-774` (probe req/pa/cancel), `:1531`, `:1537-1544` (`dtlb_resp`, `dcache_va_probe_resp`); `o3/o3_core_cl.py:310-313`.
   Target: `src/cl/l1dcache.rs:545-556` exposes the three probe callees and `:427`, `:1317-1320` the response caller, but `src/cl/o3_cpu.rs:462-465` binds only the response into the bridge and `src/cl/o3_cpu.rs:350` discards it (`for _ in self.q_va_probe.drain() {}`); nothing drives probe requests. `src/cl/dtlb_probe.rs:164` exists but is never instantiated.

6. **High / MISSING — vector LSQ execution is stubbed out.**
   Source: `o3/lsq_parent_cl.py:1214` (`execute_vec_load`), `:1244` (`execute_vec_store`), `:725-726` (`parent_sq_set_vec_payload`); `o3/sq_store_cl.py:1240` (`set_vec_payload`), `:957` (`vec_translate_req`).
   Target: `src/cl/iew.rs:418`, `:421`, `:424` are empty sinks (`vec_load_sink`, `vec_store_sink`, `store_complete_notify_sink`), bound at `src/cl/iew.rs:746-747`, `:821`. No vector execute port on `src/cl/lsq_parent.rs`, no `set_vec_payload` / `vec_translate_req` / vector cursor or paddr state on `src/cl/sq_store.rs`. The front half exists (`src/cl/read_operand.rs:365` `pack_vec_lsu`, FUPool vector completion callers); the LSQ half does not.

7. **High / MISSING — the fence gate has no store-buffer term on the backward bus.**
   Source: `o3/iew_cl.py:1666-1749` (`_iq_bc_method`, `_lsq_bc_method`, `_dispatch_bc_method`, `up_aggregate_bc`, `bc_iew_has_stores_to_wb`), `o3/o3_core_cl.py:334-335` (`stores_pending_ext`), `o3/l1dcache_cl.py:1410`, `:1963-1979` (`sbuf_empty` OutPort), `o3/sq_store_cl.py:1008`, `:3527-3546` (`status_to_parent`).
   Target: `src/cl/types.rs:4057-4060` — `IEWBackwardContrib` carries only `dispatch` + `iq`; no LSQ contribution, no `has_stores_to_wb`. No `stores_pending` symbol in `nova/src/cl/`. `src/cl/l1dcache.rs:523` (`sbuf_empty`) is a query callee with no binder.

8. **High / PARTIAL — LSQ occupancy is not fed back to rename.**
   Source: `o3/interfaces/backward_ctrl_ifc.py:296-340` (`bc_free_lq_entries`, `bc_free_sq_entries`, `bc_used_lsq`, `bc_dispatched_to_lq`, `bc_dispatched_to_sq`, `bc_iq_count`, `bc_ldstq_count`).
   Target: the query callees exist at `src/cl/lsq_parent.rs:229-238` but have no binder; `src/cl/o3_control.rs:59-60` hardcodes `free_lq_entries: [32; NT]` and `free_sq_entries: [32; NT]`, which `src/cl/rename.rs:705-706` consumes. Rename therefore always sees a full LQ/SQ.

9. **High / MISSING — the forward-progress detector is absent.**
   Source: `o3/o3_core_cl.py:392-395` (`rob_inflight_query`, `bac_squash_query`); `o3/bpred_unit_v2_cl.py:1559-1560`, `:1587` (`sq_flush_query`); `o3/bac_v2_cl.py:252` (BAC wires `sq_flush_query` to `ftq.get_sq_flush`), `:518` (`get_pending_squash`).
   Target: none of the three queries exist in `src/cl/bpred_unit_v2.rs` (callees at `:277-324`), BAC has no `get_pending_squash` (`src/cl/bac_v2.rs:219-244`), and `src/cl/rob.rs:601` (`get_inflight_count`) has no binder anywhere in `nova/src/`.

10. **High / PARTIAL — the composed branch predictor is configured far below the source defaults.**
    Source: `o3/bac_v2_cl.py:195-238` (`hist_depth=32`, `ghr_width=20`, `num_counters=4096`, `ras_depth=32`, `ipred_num_entries=64`, `btb_num_sets=16`, `btb_ways=4`, `btb_tag_bits=16`), `o3/bac_v2_cl.py:152-163` and `o3/params.py:292-313` (`CPredNumBanks=16`, `CPredPortClass="2R1W"`, `CPredTrainBufDepth=2`), `o3/params.py:316`, `:337`, `:340`, `o3/params.py:29` (`FetchPdbEntries`).
    Target: `src/cl/o3_core.rs:37` builds `FrontendV2<NT, MAX_WIDTH, 8, 16, 4, 16, 16, 16, 10, 256>`, i.e. `src/cl/frontend.rs:201-219` gives hist depth 16, GHR width 10, gshare counters 256, `GshareV2CL<..., 2, 1, ...>` (2 banks, train-buf depth 1), RAS depth 16, iPred 16 sets, PDB 4. BTB geometry matches.
    Note: the source sized the bank count so a 16-slot window read never refuses (`o3/params.py:279-297`); 2 banks does not obviously preserve that accept condition.

11. **High / MISSING — store-to-load dependent and store-complete notification paths are absent.**
    Source: `o3/lq_core_cl.py:1213` (`store_complete_notify`), `:1275` (`dependents_update`), `:1307` (`set_pending_producers`); `o3/sq_store_cl.py:1438` (`set_dependent`), `:964` (`dependents_broadcast`), `:2872`; `o3/lsq_parent_cl.py:755-756` (`parent_lq_push_l1_spec`).
    Target: none of these callees/callers exist in `src/cl/lq_core.rs`, `src/cl/sq_store.rs` or `src/cl/lsq_parent.rs`; `store_complete_notify` is routed to the empty sink at `src/cl/iew.rs:424`, `:821`. `push_l1_spec` / `push_l2_spec` exist as callees on `src/cl/lq_core.rs` but no parent drives them.

### Medium

12. **Medium / MISSING — the BPU L2 / TAGE transport and the accept/finalize/retry/void protocol are not in the composed core.**
    Source: `o3/bpred_unit_v2_cl.py:736` (`l2` BTB), `:849`, `:877`, `:902` (`cpred_l2` = Gshare / Tage / Bimodal), `:997` (`hist_buf`), `:1746-1759` (`l2_flush_caller`), `:3222` (`_predict_ft_accept`), `:3716` (`_do_retry`), `:3843` (`_do_finalize`), `:4339` (`_void_inflight`), `:4364` (`_notify_ftq_full`), `:4524` (`btb_window_req`), `:4558` (`finalized_record`), `:4568` (`void_inflight`), `:4579` (`notify_ftq_full`), `:4599` (`retry_pending`), `:4771` (`drain_complete_req`).
    Target: `src/cl/frontend.rs:249-273` instantiates bridge, bac, bpu, btb, gshare, ras, ipred, ftq, fetch, decode only. `src/cl/tage_v2.rs`, `src/cl/bimodal_v2.rs` and `src/cl/storage_manager.rs` are never instantiated in the composed core (no `sim.add`), so TAGE, bimodal, the L2 BTB, cPred-L2 and the history buffer are unreachable, and the accept/finalize/retry/void ports do not exist on `src/cl/bpred_unit_v2.rs:277-324`.
    Note: the source default is `L2Enable = False` (`o3/params.py:260`), so default-path behavior is one-cycle; what is absent is the configuration space and the transport ports.

13. **Medium / MISSING — Commit never clears `can_commit`.**
    Source: `o3/commit_cl.py:709`, `:3534-3537` (`rob_clear_can_commit`).
    Target: `src/cl/rob.rs:909` defines the callee; no caller exists anywhere in `nova/src/`. The cycle-visible effect is UNVERIFIED.

14. **Medium / PARTIAL — `mmu_fence` is fired immediately instead of through the source's pending state.**
    Source: `o3/commit_cl.py:433-434`, `:1566-1590` (`mmu_fence_pending` set, then fired on a later cycle).
    Target: `src/cl/commit.rs:541-545` calls `mmu_fence` in the same pass; no pending state in `src/cl/commit.rs:289-342`.

15. **Medium / MISSING — Commit state-machine branches are reduced.**
    Source: `o3/commit_cl.py:321-322` (`check_empty_rob`, `has_stores_to_wb_prev`), `:324` (`squash_after_pc`), `:330` (`no_squash_from_tc`), `:337` (`avoid_quiesce_live_lock`), `:339` (`tc_squash`), `:346` (`cmt_simple_bb_idx`), `:358-359` (`drain_pending`), `:1033-1097`, `:1521-1522`, `:1654`, `:3759`.
    Target: `src/cl/commit.rs:289-342` — none of these exist.

16. **Medium / MISSING — BAC's train buffer, companion hold and transport books are absent, along with its BPU-facing control ports.**
    Source: `o3/bac_v2_cl.py:306-340` (per-thread train buffer, companion hold, census counters), `:257-279` (`lookaheadPC`, `windows_in_flight`, `consumed_record`), `:431-441` (`bpu_drain_complete`, `bpu_void_inflight`, `bpu_notify_ftq_full`, `bpu_retry_pending`), `:425` (`ftq_reset_state`), `:1967-2055` (query/debug API).
    Target: `src/cl/bac_v2.rs:144-208` — state is bac_pc, status, in-flight window, pending squash, registered predict response, three perf counters; no train buffer, no companion hold, no transport books, and the callers at `:188-207` are btb/bpu/ftq only.

17. **Medium / MISSING — BPU checkpoint-image sharing and the cPred/RAS/iPred checkpoint and fill ports are absent.**
    Source: `o3/bpred_unit_v2_cl.py:838-844` (`shared_chkpt_ghr`, `shared_chkpt_payload`, `shared_curr_ghr`), `:1811-1823` (`cpred_advance_front_req`, `cpred_retry_restore_req`, `cpred_fill_l1_req`), `:1833-1849` (`cpred_chkpt_write`, `cpred_chkpt_payload`, `cpred_counter_at`, `cpred_checkpoint_empty_req`, `cpred_checkpoint_head_req`), `:1859-1875` (RAS/iPred checkpoint queries).
    Target: `src/cl/bpred_unit_v2.rs:210-253` — callers are cpred batch/update/train/set_ghr/squash_to/alloc/release/curr_ghr/chkpt_ghr, ras, ipred and btb only.

18. **Medium / MISSING — remaining LQ/SQ recovery and forwarding ports.**
    Source: `o3/lq_core_cl.py:1121` (`deferred_violation`), `:1403` (`force_ack_squashed_speculation`), `:1424` (`force_complete`), `:1444` (`has_stale`), `:724` (`dcache_resp_stall`), `:898` (`ll_sc_clear_reservation`), `:903` (`translate_req`); `o3/sq_store_cl.py:1181` (`force_complete`), `:1471` (`has_stale`), `:1582` (`pair_kill`).
    Target: absent from the `src/cl/lq_core.rs` and `src/cl/sq_store.rs` callee/caller sets.

19. **Medium / PARTIAL — `L1_HIT_LAT` differs from the source default.**
    Source: `o3/params.py:127`, `:137` (`L1_HIT_LAT = DCACHE_HIT_CYCLES = 1`), `o3/lq_core_cl.py:386-398` ("Depth = L1_HIT_LAT - ISS_LAT … 0 … Set L1_HIT_LAT >= 2 to enable speculation").
    Target: `src/cl/params.rs:239` (`L1_HIT_LAT = 3`), consumed at `src/cl/lq_core.rs:244-245` → speculative-wakeup depth 2 where the source default is 0.

20. **Medium / PARTIAL — RV64E is not reachable in the composed core.**
    Source: `o3/params.py:55-64`, `o3/o3_core_cl.py:96-109`, `:133`, `:173` (`num_arch_int_regs` threaded into Frontend, Control and IEW).
    Target: `src/cl/decode.rs:1069-1076` and `src/cl/csr_file.rs:828-842` accept the count, but `src/cl/frontend.rs:272` uses `DecodeT::construct_default()` (32), `src/cl/fu_pool.rs:1451` seeds `misa` from the const, and `O3Core::build` (`src/cl/o3_core.rs:45`) takes no arch-register configuration.

21. **Medium / PARTIAL — the LR/SC reservation-set exponent is a constant.**
    Source: `o3/params.py:66-75`, `:96-109` (`LRSCReservationSetSizeExp`, `lrsc_reservation_granule` bound check; ACT configs use 3).
    Target: `src/cl/params.rs:244` (`LRSC_RESERVATION_SET_SIZE_EXP = 6`), `src/cl/sq_store.rs:154-155` (`reservation_mask`). Not configurable.

22. **Medium / MISSING — LSQParent status and epoch ports are absent.**
    Source: `o3/lsq_parent_cl.py:643` (`dtlb_epoch_bump`), `:885` (`tlbi_sync_comp`), `o3/sq_store_cl.py:1008` (`status_to_parent`), `o3/lq_core_cl.py:1444` / `o3/sq_store_cl.py:1471` (`has_stale`).
    Target: the `src/cl/lsq_parent.rs` callee/caller sets contain none of these.

### Low

23. **Low / MISSING — two query ports have no counterpart.**
    Source: `o3/ftq_cl.py` (`get_by_bb_idx_ifc`), `o3/storage_manager_cl.py` (`depth`).
    Target: `src/cl/ftq.rs` (18 callees) and `src/cl/storage_manager.rs` (21 callees, including `alloc` / `insert_after` / `push_back` at `:516`, `:536`, `:562`).

24. **Low / MISSING — parameter branches with no target counterpart.**
    Source: `o3/params.py:204` (`LSQDepCheckShift`), `o3/o3_core_cl.py:77-78` (`l1_shift_depth_override`, `l2_shift_depth_override`), `o3/params.py:237-249` (BPU behavior flags), `:257-313` (L2 / cPred-L2 knobs), `:323-332` (TAGE knobs), `:348-357` (`CommitPolicy`, `robPolicy`, `smtROBThreshold`, `syscallRetryLatency`, `iewToCommitDelay`), `:896` (`BACTrainBufDepth`).
    Target: `src/cl/params.rs` has no counterpart for any of these; the defaults that matter for the default path agree.

25. **Low / MISSING — no perf-counter registry.**
    Source: `o3/perf_counters.py` (registry consumed by the testbenches).
    Target: scattered `state_perf_*` fields only (e.g. `src/cl/bac_v2.rs:161-167`, `src/cl/bpred_unit_v2.rs:187-193`, `src/cl/commit.rs:335-342`).

26. **Low / MISSING — SMT commit arbitration state is absent.**
    Source: `o3/commit_cl.py:356-357`, `:1083-1084`, `:2413-2433` (`selected_thread`, `rr_ptr`).
    Target: `src/cl/commit.rs:289-342`. Inert at `MaxThreads = 1` (`src/cl/params.rs:26`).

27. **Low / ENV-NOT-CARRIED — trace packet, gem5 bridge, pybind wrapper and checker have no counterpart.**
    Source: `trace_packet.py`, `gem5_bridge.py`, `pyo3_cpu_pybind.cc`, `cl_checker/`, and `pyo3_cpu_cl.py:66-68` (`trace_request`).
    Target: no `trace_request` / `TracePacket` in `nova/src`; the target integrates through `src/tb/` harnesses instead. Environment, not a CL feature.

## 3. Carried at interface level (behavior UNVERIFIED)

Port-for-port parity on the following blocks. Accept conditions, return values, side-effect cycle and competing-request order inside each block were not verified.

- ROB — 13 callees, identical names (`src/cl/rob.rs`; source `o3/rob_cl.py`).
- IQ — all five clusters (`src/cl/iq.rs`); the source's float/branch/vector clusters are 10-line subclasses of `IntIQCL`.
- ReadOperand — all five clusters plus vector packing (`src/cl/read_operand.rs:33-36`, `:271`, `:308`, `:365`).
- FUPool — cluster FU tables and latencies match (`src/cl/fu_pool.rs:1381-1449` vs `o3/params.py:714-823`).
- CSRFile — 94-slot Form-B storage with presence masks, triggers, PMP and fflags ports (`src/cl/csr_file.rs:101-157`, `:245-246`).
- Scoreboard, PhysRegFile, FreeList (8 classes), RenameMap, Rename, Dispatch (per-cluster free counts and batched dispatch).
- Fetch, Decode (preload and decode-rename buffers, RV64E check), Frontend wiring (all 20 source `//=` connections have target binds).
- ICacheV2 (MSHR/TWB, all three flush types), ITLB, MMU, L1DCache, PL2, CacheCtrl, DTLBProbe (as a module), StoreSet.
- `is_sc` is carried through decode → rename → ROB → LSQ → SQ.
- Backward-bus status fields exist in the target's split buses (`src/cl/types.rs:2176-2179`, `:3184-3228`, `:3229-3300`, `:3856-3869`, `:3985-4004`).

## 4. Not findings

- **FU allocation is deferred on both sides.** The source hardcodes `fu_idx=0,  # FU allocation deferred` (`o3/int_iq_cl.py:1107`), so the target's unbound `get_unit` and no-op `free_fu` (`src/cl/fu_pool.rs:1460`, `:1546`) mirror the source rather than lose a feature.
- **The target realizes source stubs.** `o3/branch_iq_cl.py`, `o3/float_iq_cl.py`, `o3/vector_iq_cl.py` (10 lines each) and `o3/read_operand_{branch,float,int}_cl.py` (6 lines each) are placeholders in the source; the target implements all five clusters.
- **The target adds query callees** (`src/cl/free_list.rs`, `src/cl/scoreboard.rs:255`, `src/cl/store_set.rs`, `src/cl/rename_map.rs`, `src/cl/icache_v2.rs:467`, `src/cl/l1dcache.rs:523`) that the source expresses as methods or OutPorts.

## 5. Legacy and out of scope

- **LEGACY-NOT-CARRIED** — `o3/tlbi_controller_cl.py`: no live importer in `o3/` or the pymtl3 root (only `o3-block-tests/TlbiController`).
- **LEGACY-NOT-CARRIED** — `o3/interfaces/iq_memdep_ifc.py`: `mdu_*` fields are referenced only inside that file; no live block imports it. The MemDepUnit parameter block in `o3/params.py:219-230` is inert with it.
- **LEGACY-NOT-CARRIED** — `o3/ftq_broken_cl.py`, `o3/icache_cl.py` (v1), `o3/branch_iq_cl.py`, `o3/float_iq_cl.py`, `o3/vector_iq_cl.py`, `o3/read_operand_{branch,float,int}_cl.py`: no live importer, or a placeholder subclass.
- **ISA-EXPECTED** — pyisa-generated decode/compute content and instruction semantics, replaced by the Sail-generated layer in `nova/src/isa/`.
- **ENV-NOT-CARRIED** — see finding 27.

## 6. Record notes

- **Kind.** `audit`, because the record verifies existing target code against an external reference model rather than reviewing a spec set or a diff against one; it also matches the six existing records in `docs/records/`.
- **`blocks: []`, `queue-id: none`.** The audit touches no spec set under `docs/spec/` and no queue exists (`docs/queue.md` is absent), matching the existing records.
- **Gate not run.** `tools/record_index.py` and `tools/run_gates.sh` do not exist in nova, and `docs/records/INDEX.md` does not exist, so the record gate could not be run and no index was regenerated. Frontmatter follows `spec-land` exactly.
- **Provenance.** `author: MiniMax-M4` in the frontmatter, with the same marker in the filename slug so a concurrent author cannot collide on this filename.
- **Relationship to the nova-docs ledger.** A per-unit ledger format exists at `nova-docs/reviews/pymtl3_to_ratchet_feature_audit_2026-12-26/_LEDGER_FORMAT.md`. This record is a consolidated audit, not that ledger; no per-group ledger rows were produced.
- **Queue.** Under `spec-land`, findings return to the queue as items (Category A to grill, Category B to batch). No queue file exists, so no items were created.

## 7. What a compliant per-group ledger still needs

1. First-hand, end-to-end reads of each source file in the group, with one row per unit (callee, caller, state variable, update block, squash path, parameter branch, perf counter, assertion, named corner).
2. Per-row source and target line ranges, and a whole-`nova/src/` search before any MISSING.
3. Cycle-level equivalence checks for the blocks in section 3 — accept condition, return value, side-effect cycle and competing-request order.
4. A decision on the High items that change an architectural result (findings 1, 2, 4, 8, 10) before any parity claim.
