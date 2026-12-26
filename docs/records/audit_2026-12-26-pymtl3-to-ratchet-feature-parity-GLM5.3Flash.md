---
kind: audit
date: 2026-12-26
topic: pymtl3-to-ratchet-feature-parity
queue-id: none
blocks: []
supersedes: []
author: GLM5.3Flash
---

# PyMTL3 → ratchet CL feature-parity audit — consolidated record (GLM5.3Flash)

Status: **findings only — no decision taken.**

## Provenance and independence

This record consolidates the seven per-group ledgers of one audit pass into
the audited repo, per the hw-dev `spec-flow` placement rule (an audit of one
repo's code against a reference model kept elsewhere lands in the audited
repo's `docs/records/`).

- Evidence of record: the per-group ledgers under
  `nova-docs/reviews/pymtl3_to_ratchet_feature_audit_2026-12-26/`
  (`_LEDGER_FORMAT.md` + `ledger_bpred_unit_v2.md`, `ledger_sq_store.md`,
  `ledger_mmu_tlb.md`, `ledger_lsq_parent_store_set.md`, `ledger_lq_core.md`,
  `ledger_l1dcache_pl2.md`, `ledger_icache_decode_isa.md`).
- **Independent pass.** This consolidation was built only from those ledgers
  and from first-hand checks made while consolidating (git baseline check,
  mechanical re-tally of the ledger tables, mechanism spot-checks in
  `nova/src/`). No other agent's audit record on this topic was read or used.
- The consolidated result the ledger format doc names (`SUMMARY.md` inside
  the ledger directory) was not written; per `spec-flow`, the consolidation
  lands here instead.

## Baseline

- Reference (source): `nova-docs/pyo3/pymtl3/o3/` plus the CL dependencies
  `pyo3_mmu_cl.py`, `pl2_cache.py`, `pyo3_cpu_cl.py` — the gem5
  `origin/pycpu` snapshot `539475dd`. Only reference.
- Target (under review): `nova/src/cl/` at nova commit `d0e56f4`.
  Verified while consolidating: `d0e56f4` is an ancestor of current HEAD
  (`a7d8b47`).
- **Drift warning.** HEAD carries two post-audit commits that touch `src/`:
  `9f45377` (Sail ISA pass 2C-2g, vector LSQ tags) and `13a528b` (vector LSU
  compile fixes and CSR/decode/rename cosim issues) — 18 files, +674/−34
  lines, 14 of them under `src/cl/` (including `sq_store.rs` +116). All
  target citations in the ledgers and in this record resolve at `d0e56f4`
  (`git show d0e56f4:<path>`), not at HEAD. A spot-check at HEAD confirmed
  the sampled MISSING mechanisms are still absent
  (`clear_reservation`, `trap_release`, `deferred_violation`,
  `set_dependent`, `pending_producers`, `BranchResolve`, `fault_addr2`,
  `snoop_inv`: zero hits in `nova/src/`), and that callee definitions that
  existed at `d0e56f4` (e.g. `sq_store.rs:492 clear_reservation`) are gone
  at HEAD. **Re-baseline every finding against HEAD before any landing.**

Question answered: does the target carry every feature of each source
block? Method: per-unit ledger dispositions (unit = one callee, caller,
state variable/group, update block, squash/flush path, parameter or config
branch, perf counter, assertion, or named corner case), first-hand full
reads of source and target, whole-`nova/src/` search before every MISSING,
severity per `_LEDGER_FORMAT.md` (High = architectural result / squash or
replay decision / allocation or selection order / ready-accept contract;
Medium = a cycle or more of timing, stall or backpressure, recovery corner,
parameter branch; Low = counter, debug hook, diagnostic assert, dead
branch). Out of scope per the format doc: tests, target coding standards,
ISA instruction semantics (Sail replacement is intended), gem5 bridge /
pybind / checker environment.

## 1. Coverage roll-up

Re-tallied mechanically from each ledger's Ledger tables (disposition
column), because five of the seven Summary tables do not reconcile with
their own tables (see the reconciliation note below).

| Group | Units | CARRIED | PARTIAL | MISSING | ADAPTED | LEGACY | ISA-EXP | ENV | UNVER |
|---|---|---|---|---|---|---|---|---|---|
| bpred_unit_v2 | 92 | 12 | 23 | 42 | 14 | – | – | – | 1 |
| icache_decode_isa | 145 | 110 | 6 | 4 | 11 | 11 | 3 | – | 0 |
| l1dcache_pl2 | 103 | 51 | 14 | 9 | 27 | – | – | 2 | 0 |
| lq_core | 91 | 28 | 17 | 28 | 18 | – | – | – | 0 |
| lsq_parent_store_set | 121 | 30 | 10 | 38 | 38 | – | – | – | 5 |
| mmu_tlb | 194 | 114 | 19 | 31 | 22 | – | – | 6 | 2 |
| sq_store | 96 | 27 | 18 | 35 | 13 | – | 1 | – | 2 |
| **Total** | **842** | **372** | **107** | **187** | **143** | **11** | **4** | **8** | **10** |

Two non-unit rows excluded: one icache row is a target-only extra
(per-thread vector LMUL uop-split FSM, disposition `—`), one sq_store row
is a perf-counter census placeholder. The mmu ledger embeds severity in its
disposition cells; re-tallied mmu severities over the 81 non-carried rows:
MISSING H13/M12/L5 (+1 untagged), PARTIAL M6/L9 (+4 untagged),
ADAPTED L7 (+15 untagged). bpred's own severity line over its 80
non-carried rows: H2 / M23 / L51 / none 4.

Findings that need a decision, as enumerated in the findings sections:
**142 findings — 36 High, 71 Medium, 35 Low.**

### Reconciliation note (defect in the evidence set, flagged not silently fixed)

The mechanical re-tally disagrees with the Summary tables published inside
five ledgers. Tables are the produced lists; per `spec-review` the totals
must reconcile against them, so the table-derived counts above are the ones
quoted here. Deltas (summary → table): bpred 90 → 92 (CARRIED 10 → 12,
MISSING 41 → 42, PARTIAL 24 → 23); icache_decode_isa 126 → 145 (ISA-EXPECTED
7 → 3, CARRIED 84 → 110; its 3 UNVERIFIED are prose notes, not rows);
lq_core 90 → 91; lsq_parent_store_set 80 → 121; mmu_tlb 124 → 194;
sq_store 75 → 96. l1dcache_pl2 reconciles exactly (103 = 103). The ledger
Summary tables need re-tallying before their unit counts are quoted
anywhere; the findings-section counts (142 / 36 / 71 / 35) were verified by
enumeration and stand.

## 2. Findings that need a decision — High (29 unified issues from 36 High findings)

Deduplicated across groups by mechanism; ledger refs in brackets. Source
paths relative to `nova-docs/pyo3/pymtl3/`, target paths to `nova/`.

### Front end / branch prediction

- **H1. [bpred F1, MISSING] Step 4b demote is absent — BAC steers to PC 0.**
  A taken terminal whose `pred_target` is the `NO_PRED_TARGET=0` sentinel is
  not demoted to not-taken; the target emits `terminal_idx >= 0` with
  `pred_target = rec.target`, which is 0 for the BTB's metadata-only records
  (returns, indirects), and the target BAC then steers `bac_pc` to 0.
  src `o3/bpred_unit_v2_cl.py:3043-3065`; tgt `cl/bpred_unit_v2.rs:677-716`
  (no demotion), consumer `cl/bac_v2.rs:424-455`.
- **H2. [bpred F2, PARTIAL] Commit release frees the squash anchor early.**
  The commit release frees rows from the head up to and including the
  committed row; the source keeps that row live until a later commit names a
  younger row, because an instruction of the same BB may still be in flight
  and mispredict against it. After the early free, a corrective for that BB
  finds no valid anchor and neither truncates nor re-arms ANB.
  src `o3/bpred_unit_v2_cl.py:5599-5657`, `:5211-5212`;
  tgt `cl/bpred_unit_v2.rs:350-403`.

### LSQ ordering, capacity and completion

- **H3. [sq F1 + lq F18, PARTIAL] AMO forwarding self-match.** An AMO whose
  paired SQ entry is inside the scan window forwards that entry's own `rs2`
  as the old value, or stalls on it as an in-flight atomic;
  `forward_query` carries no `load_is_atomic` / `load_sq_idx`.
  src `o3/sq_store_cl.py` L252-L259 (skip), `o3/lq_core_cl.py:2856-2864`;
  tgt `cl/sq_store.rs:354-459`, `cl/types.rs:3591-3597` (no fields).
- **H4. [sq F2, PARTIAL] SC success check has no LR program-order test.** A
  younger speculative LR can grant an older re-executed SC.
  src `o3/sq_store_cl.py` L1285-L1289, L3117-L3142; tgt
  `cl/sq_store.rs:795-796` (granule only), `:486-489`, `:900-905` (no pc).
- **H5. [sq F3, MISSING] Reservation clears from outside this hart's SC
  never reach the SQ.** (a) An issued AMO writeback clears a matching
  reservation; (b) the snoop/external-write clear is wired to
  `sq_store.clear_reservation` in the source. The callee exists in the
  target but nothing binds or calls it; the issue path has no AMO clear.
  src `o3/sq_store_cl.py` L3322-L3328; `o3/lsq_parent_cl.py:596`; tgt
  `cl/sq_store.rs:491-494`, `:538-544` (unbound), bind list
  `cl/iew.rs:790-823`.
- **H6. [sq F4a, PARTIAL] A store translation fault leaves an SQ entry that
  is never completed.** The source marks it completed and frees it at batch
  pop, releasing the trap carrier through `trap_release`; the target sets
  only `FAULTED` — the pop requires `completed` and the write engine breaks
  on it; no path completes a `SQ_FSM_FAULTED` entry.
  src `o3/sq_store_cl.py` L2055-L2064, L1599-L1610, L4111-L4147; tgt
  `cl/sq_store.rs:660-668`, `:762`, `:781-783`, `:792`.
- **H7. [sq F5 + lsq F3 + lq F3, MISSING] Split / unaligned two-fragment
  accesses are absent end to end.** No cache-line-crossing detection, no
  `SplitRecord`, no fragment translation, no second request with the
  `is_frag1` tag, no fragment merge; `is_frag1` is never read and the
  parent always sends `SPLIT_RECORD_EMPTY`. The header comment at
  `cl/lq_core.rs:20` claims the merge the code does not do.
  src `o3/lsq_parent_cl.py:2150-2249`, `:2405-2525`;
  `o3/lq_core_cl.py:179-223`, `:2805-2834`, `:1504-1580`;
  `o3/sq_store_cl.py` L1866-L2048, L1352-L1364, L3252-L3295; tgt
  `cl/lsq_parent.rs:521`, `:530-541`, `:557`; `cl/sq_store.rs:829`;
  `cl/types.rs:3709`.
- **H8. [sq F6, PARTIAL] Store-completion / SC-result one-shots are dropped
  when the consumer is not ready.** The source retries every cycle until
  delivered; the target calls only `if rdy()` and discards, so a dropped
  fault or store-executed response leaves the ROB entry uncompleted.
  src `o3/sq_store_cl.py` L2710-L2793, L3158-L3174; tgt
  `cl/sq_store.rs:648-651`, `:665-668`, `:683-687`, `:807-816`.
- **H9. [lsq F1 + sq F11, MISSING] The vector LSU channel is absent front
  to back.** No `execute_vec_load` / `execute_vec_store`, no vec pending
  slots, no sequential load walkers, no `sq_store` vector payload /
  translate path; in the target the FUPool vec completions are bound to
  no-op sinks, so a vector load or store never reaches the LQ/SQ.
  src `o3/lsq_parent_cl.py:1187-1250`, `:2900-3109`, `:1690-1750`,
  `:832-854`, `:1558-1580`; `o3/sq_store_cl.py` L1216-L1242, L957,
  L2638-L2683, L3010-L3053, L1338-L1351; tgt `cl/iew.rs:418-421` (sinks,
  bound `:746-747`), none in `cl/lsq_parent.rs` / `cl/sq_store.rs`.
- **H10. [lsq F2, MISSING] Squashed / predicated execute bypass is dropped.**
  The source answers a `squashed=True` execute with a squashed
  `lsq_execute_resp`, `fu_real_complete`, `force_complete`, AMO `pair_kill`,
  completes a `predicated` load with 0, and frees the mem-IQ slot; the
  target drops these requests silently — no response reaches WriteBack and
  the mem-IQ slot is never released. The `predicated` flag does not exist in
  `LSQExecLoadReq`. (Connected Medium consequences: lq F13, F14.)
  src `o3/lsq_parent_cl.py:2024-2095`, `:2123-2129`, `:2329-2361`,
  `:2388-2398`; tgt `cl/lsq_parent.rs:510-511`, `:546-547`.
- **H11. [lsq F4 + F5 + lq F12, MISSING] StoreSet never functions.** (a)
  The two-phase dependent load setup (`pending_dependents_setups`,
  `sq_store.set_dependent`, `lq_core.set_pending_producers`) is absent, so a
  StoreSet prediction never holds a load. (b) `StoreSet::violation` exists
  but no caller is bound, so the SSIT is never written. (c) Predicted-
  producer parking / `dependents_update` un-stall is absent.
  src `o3/lsq_parent_cl.py:686-693`, `:1018`, `:1785-1819`, `:1895-1905`,
  `:1933-1938`, `:619`, `:628`, `:3112-3122`;
  `o3/lq_core_cl.py:1293-1309`, `:2772-2783`, `:2591-2633`, `:3719-3727`;
  tgt `cl/store_set.rs:162-165` (unbound; `cl/iew.rs:801-803` binds only
  `check_inst` / `populate_lfst` / `squash`), none elsewhere.
- **H12. [lsq F6 + l1d F2 + sq F10, MISSING] The backward-bus LSQ /
  store-buffer contribution is absent.** The target LSQ never publishes
  `bc_free_lq_entries` / `bc_free_sq_entries` / `bc_iew_has_stores_to_wb`;
  rename consumes constants `[32; NT]` (always sees a full LQ/SQ);
  `free_lq_entries` / `free_sq_entries` have no caller; `has_stores_to_wb`,
  `sq_status_in` and the `stores_pending_ext` fence-gate term have no
  counterpart; the L1D `sbuf_empty` provider callee is unbound;
  `status_to_parent` publish of `any_stores_to_wb` is absent.
  src `o3/lsq_parent_cl.py:3680-3729`, `:3733-3841`, `:545-563`;
  `o3/l1dcache_cl.py:1404-1410`, `:1961-1981`; `o3/sq_store_cl.py` L1008,
  L3522-L3548; tgt `cl/o3_control.rs:59-60`, `cl/lsq_parent.rs:228-244`,
  `cl/l1dcache.rs:521-532`, `cl/types.rs:3264-3265`.
- **H13. [lsq F7, MISSING] No LSQ capacity guard on insert.** The source's
  `insert_load` / `insert_store` rdy requires a free slot and per-thread
  room and raises on overfill; the target callees are `vis = bypass` with a
  derived always-ready rdy and no room test, so an overfull dispatch
  overwrites a live entry in place.
  src `o3/lsq_parent_cl.py:261-284`, `:1266-1283`, `:361-384`, `:1293-1310`;
  tgt `cl/lsq_parent.rs:247-267`, `:270-280`.
- **H14. [lsq F8 + lq F1 + sq F9, MISSING] TLBI / snoop invalidation never
  reaches the LSQ blocks.** `tlbi_inv` forwarding to both sub-blocks,
  pending-sync, stale mark, stale re-translation scan, `has_stale`,
  `tlbi_sync_comp`, and the SQ stale-translation handling are all absent;
  `TlbiControllerCL` exists as a module but is never instantiated and its
  `lsq_tlbi_inv` caller is bound to nothing.
  src `o3/lsq_parent_cl.py:621-622`, `:630-631`, `:885-887`, `:1397-1409`,
  `:3131-3165`; `o3/lq_core_cl.py:1317-1323`, `:2661-2682`, `:2692-2731`,
  `:1435-1444`, `:903`; `o3/sq_store_cl.py` L1450-L1456, L1463-L1471,
  L3427-L3450, L3916-L3921, L3460-L3484, L1350, L2112-L2114, L3893-L3901;
  tgt `cl/tlbi_controller.rs:17`, `:39`; no `tlbi` symbol in
  `cl/lq_core.rs` / `cl/lsq_parent.rs`.
- **H15. [lsq F9 + lq F4, MISSING] Deferred-violation repair is absent.**
  After a load's own translation completes, the source re-checks it against
  older translated stores that its scan outlived
  (`lq_core.deferred_violation`); no such re-check or callee exists.
  src `o3/lsq_parent_cl.py:671-676`, `:2777-2893`;
  `o3/lq_core_cl.py:1109-1124`, `:2090-2115`; tgt none.
- **H16. [lsq F10 + sq F4b, MISSING] Trap-carrier LSQ release is absent.**
  `trap_release` / `up_trap_release` (CAM by `rob_idx`, `fu_real_complete`,
  LQ squash-entry, `sq_store.trap_release`) have no counterpart; the
  carrier's LQ/SQ entries are never released (the completion leg of the
  store-fault case is H6).
  src `o3/lsq_parent_cl.py:738-741`, `:1432-1456`, `:3298-3374`; tgt none.
- **H17. [lq F5, MISSING] Load-on-load violation scan after a younger load
  completes (ADR 0016) is absent.**
  src `o3/lq_core_cl.py:1728-1807`; tgt `cl/lq_core.rs:711-784` (no scan).
- **H18. [lq F6, PARTIAL] The store-to-load violation CAM drops candidates
  that are translated but not yet issued or completed.** The source flags
  ANY younger translated load (and skips strictly-ordered loads, which the
  target also does not do).
  src `o3/lq_core_cl.py:2339-2360`, `:2434-2463`, `:2465-2480`; tgt
  `cl/lq_core.rs:797-803`.
- **H19. [lq F7 + lsq F17, PARTIAL] L1/L2 speculation slots leak.** Slots
  are not cancelled when a load completes by store forwarding or stalls on a
  store dependency, so a stale `fu_early_complete` still pops; and the
  parent never issues `push_l1_spec` / `push_l2_spec` (callees exist
  unbound).
  src `o3/lq_core_cl.py:477-528`, `:2780-2782`, `:2886-2893`, `:2904-2912`;
  `o3/lsq_parent_cl.py:2293-2301`, `:2758-2775`; tgt `cl/lq_core.rs:587-620`,
  `:662-693` (clear exists only at `:457-476`, `:740-759`; the comment at
  `:17-18` claims the cancel), `cl/iew.rs:807-817` (no bind).
- **H20. [lq F8, PARTIAL] Strictly-ordered loads are not held at the LQ
  commit head before issue** (field stored, never read).
  src `o3/lq_core_cl.py:2791-2796`; tgt `cl/lq_core.rs:548-709` (`:514`).

### Caches

- **H21. [l1d F1, PARTIAL] L1D drops an accepted VA-probe PA leg or cancel
  leg when the response FIFO has no room in that tick** (unconditional
  `drain()`, no held state); the probe track entry is then never freed and
  the LSQ never gets a response. A PA leg with no matching track entry is
  dropped silently where the source raises. The PA rdy only checks
  registered occupancy, so the case is reachable (`RESP_DEPTH=4`, `N_RD=3`).
  src `o3/l1dcache_cl.py:1684-1719`, `:1721-1747`, `:1217-1251`; tgt
  `cl/l1dcache.rs:996-1055`, `:1058-1079`, `:387-399`.
- **H22. [l1d F3, PARTIAL] PL2 refill-push content is fixed at upsert
  time.** The source recomputes the line at send time (`_fresh_line`), so a
  drain write merged after the upsert but before the send is included; the
  target sends the stored line, so L1D can be refilled with a stale line
  after the Sbuffer entry has drained.
  src `o3/pl2_cache_cl.py:2254-2261`, `:1129-1140`, `:2863-2944`; tgt
  `cl/pl2_cache.rs:1578-1585`.
- **H23. [l1d F4, PARTIAL] PL2 MSHR waiter responses read `fill_data`
  latched at install**, never updated by a later drain-write merge on the
  line; the source answers with the fresh line at response time. Divergence
  needs a drain write to the same line between install and the waiter
  response (TSO permits either value; the reference contract is the fresh
  view). src `o3/pl2_cache_cl.py:2397-2420`; tgt `cl/pl2_cache.rs:1686-1699`,
  `:1318`.

### MMU / TLB

- **H24. [mmu F1, MISSING] An accepted `translate_req` / `itlb_req` is
  silently lost when the response ring or the miss queue is full**;
  the source holds the request in the pending slot and retries.
  src `o3/mmu_cl.py:1636-1638`, `:1677-1680`, `:1742-1749`, `:1768-1770`,
  `:1836-1843`; tgt `cl/mmu.rs:792` (unconditional `try_consume`),
  `:810-814`, `:865-869`, `:874-883`, `:905-909`, `:966-975`.
- **H25. [mmu F2, MISSING] A completed walk's response is dropped (and the
  walker cleared) when the response ring is full**; the source parks the
  result in `done` / `result` until there is room.
  src `o3/mmu_cl.py:1874-1882`, `:2287-2289`; tgt `cl/mmu.rs:1004-1013`,
  `:1108-1116`, `:1136-1144`, `:1259-1272`, `:1278-1289`.
- **H26. [mmu F3, MISSING] The shared L2 TLB is write-only in the target.**
  No L2 probe on an L1 miss, no L1 refill from an L2 row, no L2-hit answer
  with `l1_hit = False`; `state_l2_*` are written and never read.
  src `o3/mmu_cl.py:1119-1155`, `:1260-1276`, `:1687-1732`, `:1799-1832`;
  tgt `cl/mmu.rs:1240-1253`.
- **H27. [mmu F4, MISSING] The two-stage (VS + G) walk is absent.** A
  `two_stage` request is walked single-stage from the `satp` root and the
  entry is merely flagged `combined`.
  src `o3/mmu_cl.py:253-294`, `:1912-2014`, `:2542-2706`, `:2831-2951`; tgt
  `cl/mmu.rs:1347`, `:1368`, `:1348-1352` (flag only), `:1128-1129`.
- **H28. [mmu F5, MISSING] The Q30(a) fault taxonomy is never produced.**
  `fault_addr2` (0x3000 implicit VS-PTE fetch, 0x3020 A/D write-back,
  faulting-PTE GPA >> 2) and `fault_inst` are always 0.
  src `o3/mmu_cl.py:116-117`, `:679-727`, `:1993-1997`, `:2682-2687`; tgt
  `cl/mmu.rs:851`, `:1137`, `:1185`.

### ISA surface (commit group owns the fix)

- **H29. [isa F1, MISSING] Commit-side interrupt injection has no target
  counterpart.** `RiscvISA.FAULT_TYPE_INTERRUPT` is absent; target Commit
  always calls `compute_trap_entry(..., is_interrupt = false, ...)` and
  truncates `fault_code` to `u8`, so bit 63 can never be represented.
  Recorded here because the enum is an ISA-surface item; owned by the
  commit group (outside this audit's ledgers).
  src `o3/commit_cl.py:3866-3871`, `:3935-3936`; tgt `cl/commit.rs:199-206`;
  searched `nova/src/cl` for `interrupt` / `1 << 63` / `INTERRUPT` (only
  Fetch's `interrupt_pending` flag exists).

## 3. Medium issues (61 unified issues from 71 Medium findings)

One line each; merges noted. [group F#] refs.

From bpred (27): resolve event and resolve-only training absent — every
resolved branch trains counters (D6-filtered) and installs BTB; target
trains only on taken corrective squash [F3]. Commit release is event-driven
unbounded drain vs the source's cycle-driven re-entrant catch-up walk with
release budget and reachability assert [F4]. Row/checkpoint release is not
atomic — sub-predictor port not `rdy` strands the checkpoint [F5]. Squash
with absent anchor must re-arm ANB without truncating; target makes no
state change and `bb_idx: usize` cannot express absence [F6]. Corrective
GHR repair shifts by `k_cnt` and appends taken only for conditional class —
mispredicted unconditional terminal lands one bit short [F7]. GHR repair
fallback uses 0 instead of live `curr_ghr` and counts no I1 violation [F8].
RAS/iPred `squash_to` issued unconditionally — a `None` anchor clears the
whole thread checkpoint list [F9]. iPred `correct` requires `taken` and an
allocated `ind_ck`; not-taken indirects never corrected [F10]. Counter
write moved into corrective squash with no D6 filter (ADR-0048) [F11].
Predict response lands one cycle later (registered BAC slot) [F12].
`hist_full` refusal checks only the row arena; checkpoint alloc not ready
still allocates a bare row [F13]. Branch-less FT overwrites `ft_wbase` and
clears `ft_bitmap` [F14]. Armed (L2 transport) accept leg and its guards
absent [F15]. In-flight ring absent [F16]. `_do_finalize` absent [F17].
`_vet_l2_members` / §3.9 triple compare absent [F18]. `_do_retry` and
`retry_pending` pulse absent [F19]. `_l2_probe` absent [F20].
`_fill_l1_from_l2` absent [F21]. `finalized_record` skid port absent [F22].
`void_inflight` kill set absent [F23]. `notify_ftq_full` level absent [F24].
TAGE transport legs absent — `tage_v2.rs` exists but nothing binds it [F25].
Atomic dual BTB install with refusal counters absent [F26]. Config branch
`cfg_cpred_type` fixed to gshare [F27]. `cfg_cpred_l2_type` and TAGE
construction checks absent [F28]. `cfg_l2_enable` knobs and validation
absent [F29].

From sq_store (3): squash of a `can_wb` entry ignored, no `storesToWB`
credit or sticky marker [F7]. `non_spec` does not park execution — store-
executed fires before ROB-head release [F8]. Same-cycle vs next-edge
application of callee inputs shifts commit/squash one cycle earlier and
`forward_query` visibility one cycle later (LQ re-queries, so only an
un-stall delay) [F13].

From lq_core (7): `violator` squash re-fired every cycle until ack vs once
at detection; IEW idempotency unverified [F9]. D-Cache port arbitration
order differs (snoop ReExec first vs newly-translated first) [F10].
`force_ack_squashed_speculation` absent — dependents' source counts do not
decrement on squash (merged with lsq F13) [F13]. `force_complete` absent,
observable effect not established from this block alone [F14].
`push_l1/l2_spec` land in the call cycle vs one cycle later [F15].
`dcache_resp` processed in the call cycle vs FIFO-staged next cycle [F16].
Commit hold reads same-cycle `sq_oldest_unscanned` — load can release one
cycle sooner [F17].

From lsq_parent_store_set (5): acquire-load barrier disable callee unbound
[F11]. `violation_ack` pass-through has no caller — sticky violation state
may never clear [F12]. Translation-response gates keep epoch match but drop
the identity tie, `capture_stale` fault gate, and two-attempt fault
re-validation [F14]. StoreSet squash offsets off by one — youngest squashed
slot left in the storeList, one older surviving slot removed [F15]. Store
insert forwarding: `non_spec` set for SC only (source: SC or fence store)
and `populate_lfst` whenever `ssid != 0` [F16].

From l1dcache_pl2 (6): `_evict_room` lacks the "+1 if a notify pops this
cycle" credit — intake stalls one cycle longer [F5]. Ack staging depth 2 vs
1 — `cache_ctrl_cmd` rdy true with an undelivered ack queued [F6]. Same-
cycle refill suppression on a CLEAN cbo trigger not carried [F7]. PL2
`_attach_miss` falls through to a second same-class MSHR where the source
retries [F8]. PL2 issues same-tick structures one cycle earlier than the
source's committed-state reads (response floors unchanged) [F9, ADAPTED].
PL2 store-channel `cbo.zero` block normalization not carried — raw address
and payload reach memory [F10].

From mmu_tlb (8): duplicate-miss coalescing absent — each miss takes a
walker [F6]. Fill-time overlap eviction at L1 arrays absent — overlapping
4K/2M/1G entries can coexist [F7]. Walk cache (MMUTC) never consulted at
issue [F8]. L2 fill policy absent: no overlap kill, no free-way/PLRU victim
(always way 0), no 1G-leaf cap, no fill after A/D CAS [F9]. Fence sweep
covers DTLB/ITLB only — shared L2 TLB and MMUTC not swept [F10]. Svadu A/D
CAS sets `wait_ad` before the `rdy()` guard — walker waits forever if the
write port is not ready [F11]. Walk timing one cycle shorter per level,
grant one cycle earlier [F12]. Response-ring enqueue order reversed [F13].

From icache_decode_isa (4): Fetch-to-Decode is a registered stage — bundle
reaches preload one cycle later [F2, ADAPTED]. Phase 5 sends from DR head
of any non-stalled thread round-robin vs the source's per-thread batch,
so thread order can differ [F3, ADAPTED]. A commit squash during the
one-cycle `Squashing` transient keeps the thread squashing one extra cycle
[F4]. `_extract_mem_flags` sets `is_load`/`is_store` for every load/store
form where the source sets them only for AMO/LR/SC — downstream
`is_load || is_store` predicates differ; impact unverified [F5].

Unified parameter/configuration divergence (merged: lq F11 + sq F12 +
lsq F18 + icache F6): instantiated parameters differ from source defaults —
D-Cache read ports 2 vs 3, L1 shift depth 2 vs 0, L2 shift depth 4 vs 9
[lq F11]; `SQStoreCL<16, NT, 2, 4>` vs `SQSize=32`/`DcacheWritePorts=1`/
`SQCompletePopWidth=2`, and with W>1 the at-SQ-head rule and global issue
cap matter and are absent [sq F12]; StoreSet clear period 10000 vs 250000
despite `params.rs` defining 250_000 [lsq F18]; composed ICache 4 sets /
2-way (512 B) vs the source instantiation 16 KiB / 4-way [icache F6].

## 4. Low findings (35) by class

- **Perf counters missing**: bpred F39 (most counters; target keeps three),
  lq F23 (`state_ignored_responses`).
- **Diagnostic assertions / shadow checkers missing**: bpred F31, F33, F34,
  F35, F36, F40; lq F24; l1d F14, F15; lsq F19, F21.
- **Debug / trace hooks missing**: bpred F32 (forward-progress detector —
  behavioral in the source, diagnostic in effect), lq F25, icache F9.
- **TB observation APIs missing**: l1d F16 (`peek_line` / `peek_fresh`).
- **Behavioral Low partials**: bpred F30 (UNVERIFIED ordering witness),
  F41 (terminal target mux details, bogus checkpoint index 0, silent GHR
  bit drop, window-key shape), F42 (squash response no longer synchronous
  and discarded by BAC, bulk-squash `valid`, perf_squashes scope,
  `cpred_advance_front_req` not called, child knobs hard-coded);
  lq F19 (commit stops at invalid head instead of skipping the hole),
  F20 (squash rewinds per-thread tail), F21 (`cache_block_size` hard-coded
  64, no `LSQDepCheckShift` override), F22 (LR/AMO data suppressed on
  faulting response); l1d F11 (load-hit overlaid with same-tick drain merge
  — target fresher), F12 (token allocation first-free vs rotating cursor),
  F13 (construct-time validation gaps); lsq F20 (`update_next_cycle` pulse
  and snapshot), F22 (epoch reset 0 vs 1 — an unstamped result is accepted
  by the source, compared literally in the target); icache F7 (line width
  and address/txn/ASID/fault widths capped at constants), F8 (flush APPLY
  re-scans after the fill step — a same-cycle fill is invalidated), F10
  (vector compute bodies panic; vector-crypto extensions config-off —
  recorded because CL blocks call these functions).

## 5. UNVERIFIED rows and cross-block deferrals

Never guessed; each names what is missing.

- bpred U5: same-cycle drain order of class-less `#[pending]` slots written
  from another component's `#[once]` — no `order_before` witness exists.
- lsq (5): whether the VA-probe/cancel legs live in `mmu.rs` /
  `l1dcache.rs` (MMU group); whether the fault-completion and `sb_setReg`
  arms fire in the same cycle as the source (LQCore group); the aliased
  output ownership row; the translate-result fault-complete leg; the
  constraint-set ordering witness (`vis = bypass` covers callee-before-once
  only).
- mmu (2): `PendingBatch::push` overflow semantics on a full batch; ratchet
  `Caller::call` behavior on an unwired caller (`itlb.rs:479`).
- sq_store (2): whether the faulted-entry leak wedges the SQ head depends
  on the trap squash boundary (not traced to origin); whether vector stores
  are in the target ISA at all — MISSING vs intended scope cut needs the
  Sail ISA feature list.
- icache section notes (3): vector compute class coverage not counted; LSU
  effective-address computation not compared per class; downstream effect
  of the `is_load`/`is_store` predicate change not traced.
- lq_core defers two points beyond its block: IEW treatment of a repeated
  `violator` squash (F9), and whether the SQ avoids the AMO self-match
  another way (F18 — resolved by this consolidation as NOT avoided, H3).

## 6. Source blocks with no ledger yet (parity NOT established)

Audited groups cover: `bpred_unit_v2_cl.py`; `sq_store_cl.py`;
`lq_core_cl.py`; `lsq_parent_cl.py` + `store_set_cl.py`; `mmu_cl.py` +
`itlb_cl.py` + `dtlb_probe_cl.py` + `tlbi_controller_cl.py` +
`cache_ctrl_cl.py` + `pyo3_mmu_cl.py`; `l1dcache_cl.py` + `pl2_cache_cl.py`
+ `pl2_cache.py`; `icache_v2_cl.py` + `icache_cl.py` + `decode_cl.py` +
`interfaces/static_isa.py` + `interfaces/static_isa_dialect.py` +
`pyisa_exec_context.py`. The bpred group consulted `gshare_v2.rs` /
`ras.rs` / `btb_bank_v2.rs` where a unit depends on them, but no per-unit
ledger exists for the sub-predictor sources.

Not yet audited (39 source files): `bac_v2_cl.py`, `fetch_cl.py`,
`per_thread_fetch_cl.py`, `frontend_cl.py`, `ftq_cl.py`, `ftq_broken_cl.py`,
`rob_cl.py`, `commit_cl.py`, `dispatch_cl.py`, `rename_cl.py`,
`rename_map_cl.py`, `phys_reg_file_cl.py`, `free_list_cl.py`,
`scoreboard_cl.py`, `iq_cl.py`, `int_iq_cl.py`, `branch_iq_cl.py`,
`float_iq_cl.py`, `vector_iq_cl.py`, `mem_iq_cl.py`,
`read_operand_{base,branch,float,int,vector}_cl.py`, `iew_cl.py`,
`write_back_cl.py`, `fu_pool_cl.py`, `o3_core_cl.py`, `o3_control_cl.py`,
`csr_file_cl.py`, `storage_manager_cl.py`, `perf_counters.py`,
`gshare_v2_cl.py`, `bimodal_v2_cl.py`, `tage_v2_cl.py`, `btb_v2_cl.py`,
`btb_bank_v2_cl.py`, `ras_cl.py`, `indirect_pred_cl.py`, `params.py`
(cross-checked only), plus the root-level executor / pipeline / test files.
No overall parity claim can be made until these carry ledgers.

## 7. Queue-out (spec-land)

No queue file exists (`docs/queue.md` absent) — per `spec-land` none was
created silently. Proposed first items, for the owner's word:

- **Category A (ruling needed before carrying):**
  1. Configuration contract — is the target's reduced composed-core
     configuration (one-cycle BPU without L2/TAGE transport, gshare-only,
     512 B ICache, reduced queue geometries) the intended scope, or must
     parity reach the source defaults? Gates bpred F15-F29, the unified
     parameter issue, icache F6/F7.
  2. Vector scope — is the vector LSU channel (H9) a planned wave or
     descoped? Includes the sq UNVERIFIED ISA-scope question.
  3. TLBI/snoop integration architecture (H14) — instantiate
     `TlbiControllerCL` or re-plan?
  4. MMU scope — two-stage walk, shared-L2-TLB read path, Q30a fault
     taxonomy (H26-H28).
  5. Interrupt injection (H29) — commit group.
- **Category B (judgment carries under the parity ruling):** the remaining
  High issues H1-H13, H15-H25 (missing completions and credits, capacity
  guards, CAM coverage, GHR repair arithmetic, PL2 freshness, fence-gate
  wiring, reservation clears, split-access machinery), then Medium, then
  Low. H3/H6/H8/H16 interact (fault → completion → trap release); land as
  one cluster.

## 8. Record notes

- **Kind.** `audit` — first-hand verification of target code against an
  external reference model; matches `spec-land`'s kind table
  ("code verified against an external reference is an `audit`, not a
  `review`").
- **`blocks: []`** — the record verifies code against the pymtl3 reference,
  not against a spec set under `docs/spec/`. **`queue-id: none`** — no
  queue file exists. **`supersedes: []`** — first record by this author on
  this topic.
- **Gate and index not run.** `tools/record_index.py` and
  `tools/run_gates.sh` do not exist in nova; no index was generated and the
  record gate could not run. Frontmatter follows `spec-land` exactly.
- **Re-verification scope of this consolidation.** First-hand here: the
  git baseline check, the mechanical table re-tally, the HEAD mechanism
  spot-checks named under Baseline, and the enumeration/reconciliation of
  every findings section. Not re-read line by line here: the per-row
  citations — those live in the ledgers, which are the evidence of record
  under `_LEDGER_FORMAT.md` (every row cites source and target lines;
  findings without citation are withdrawn by its rules).
- **Limitations.** Static reading only — no build, no elaboration, no
  simulation; nothing here is runtime evidence. Findings-level severities
  are as written in the findings sections; row-level severity lines exist
  only where a ledger states them.
- **Landed, not committed.** This file is written into the working tree
  only; no commit or push was made (per `spec-land`, commit needs the
  owner's explicit word with the file list proposed first).
