# Todo queue

Open decisions and judgment work. One live grill at a time: Category A
items route to grill in order, one decision at a time, each pose's
premises verified first-hand before posing. Category B items land as
batches on approval, premise-checked item by item. An item closes only
when its closing record exists; the record is named here.

Seeded 2026-12-27 from
`docs/records/consolidation_2026-12-26-pymtl3-to-ratchet-feature-parity.md`
section 6 (Queue-out), validated against code at `439f6cc`. Issue IDs
below are that record's IDs, transcribed without reclassification.
Totals at seeding: 125 open issues — 36 Category A gated by 7 grouped
decisions, 89 Category B in mechanism batches. A1 ruled 2026-12-27
("(b) Parity to source defaults/testbench geometry",
`docs/adr/ADR-0003-configuration-parity.md`): its 22 issues moved to
Category B batches B8–B12, still open. Totals now: 160 open —
14 Category A (A2–A7), 146 Category B (111 at seeding, plus B13
added 2026-12-27 by M10-1 ruling, plus B14 added 2026-12-27 by
High-1 ruling, plus B15 added 2026-12-27 by High-2 ruling, plus
B16 added 2026-12-27 by High-3 ruling, plus B17 added
2026-12-27 by High-4 ruling, plus B18 added 2026-12-27 by
High-5 ruling, plus B19 added 2026-12-27 by High-6 ruling, plus
B20–B23 added 2026-12-27 by timing-verdict application, plus
B24 added 2026-12-27 by F17 ruling, plus B25–B33 added
2026-12-27 by interface batch, plus B34 added
2026-12-27 by parameter batch, plus B35 added
2026-12-27 by contradiction M1 ruling, plus B36–B45 added
2026-12-27 by contradiction batch, plus B46 added
2026-12-27 by contradiction C6 ruling, plus B47–B55 added
2026-12-27 by code/spec-ahead batch, plus B56 added
2026-12-27 by BAC M7 ruling, plus B57 added
2026-12-28 by branch-ownership ruling, plus B58 for the successor pointer). MMU/TLB audit rulings recorded 2026-12-29 (`adjudication_2026-12-29-mmu-tlb-rulings.md`): A3/A4 human-ruled, implementation queued B59–B64, semi-auto bulk by class rules; no item closes on the ruling record, totals unchanged until landings close items. MMU/TLB block spec written 2026-12-29 (`docs/spec/block/MMU_Block_Spec.md`, `landing_2026-12-29-mmu-tlb-spec.md`); B59-B64 remain open as implementation items, no item closes on the spec.

## Category A — decisions (grill, in order)

| id | class | state | closing record | decision | gated issues |
|---|---|---|---|---|---|
| A1 | A | ruled | landing_2026-12-27-a1-configuration-parity.md + ADR-0003 | Configuration contract: ruled (b) parity to source defaults/testbench geometry — reduced composed configuration is a parity gap, not scope. 22 issues moved to B8–B12. | 22 issues: bpred F15–F29, MM10, MM17, MM20, MM24, unified parameter issue, lq F21, icache F7, F42 knob leg |
| A2 | A | open | none | Vector scope: ADR-0002 defers E4 core wiring; the legacy element walk now in the bridge has no per-element translation/fault. Revisit the deferral or rule the legacy path's contract. | H9/MM6, icache F5 leg |
| A3 | A | ruled | adjudication_2026-12-29-mmu-tlb-rulings.md | TLBI integration: human-ruled 2026-12-29 external TLBI in scope now; controller instantiated and driven, squash trigger and sync aggregation, LSQ stub false sync removed. Implementation queued B60. | H14/MM4, audit M13/M14 |
| A4 | A | ruled | adjudication_2026-12-29-mmu-tlb-rulings.md | MMU scope: human-ruled 2026-12-29 two-stage walk in scope now, Q30(a) taxonomy produced; walk cache human-ruled implemented per level, capacity parameter default 32/level, lookup bandwidth parameter default 1/cycle; L2-TLB dead state semi-auto-ruled by usage. Implementation queued B59. | H26, H27, H28, mmu F8, F9, audit M3/M4/M5/M21 |
| A5 | A | ruled | landing_2026-12-29-dcache-i3-i6-pl2.md | PL2 freshness: semi-auto-ruled 2026-12-29 fresh-at-send/fresh-at-response, spec/correctness stands; H22/H23 fixed in I5/I6 slice. | H22, H23 |
| A6 | A | ruled | landing_2026-12-29-dcache-i3-i6-pl2.md | Cache adaptations: semi-auto-ruled 2026-12-29 spec phasing stands; PL2 CLEAN conformed probe-pinned, L1D paired schedule per spec in I2. | l1d F7, F9 |
| A7 | A | open | none | Decode/SMT adaptations: accept registered Fetch→Decode and round-robin send; is SMT in the composed-core contract at all? | icache F2, F3, MM26 |

## Category B — judgment batches

157 judgment carries: 89 batched by mechanism as grouped in the
source record, plus 22 from the A1 ruling in B8–B12, plus 1
M10-1 code gap in B13, plus 1 High-1 code fix in B14, plus 1
High-2 code fix in B15, plus 1 High-3 code fix in B16, plus 1
High-4 code fix in B17, plus 1
High-5 code fix in B18, plus 1 High-6 code fix in B19, plus 4
timing code fixes in B20–B23, plus 1
F17 code fix in B24, plus 9 interface code fixes in
B25–B33, plus 1 parameter code fix in B34, plus 1
contradiction code fix in B35, plus 10
contradiction code fixes in B36–B45, plus 1
contradiction code fix in B46, plus 9
code/spec-ahead code fixes in B47–B55, plus 1
code/spec-ahead code fix in B56, plus 1
branch-ownership code fix in B57, plus 1 successor pointer fix in B58 (plan:
`docs/plans/2026-12-27-configuration-parity-plan.md`). Batch order within Category B is not ruled; the one stated
ordering constraint is H21 before/with MM5 wiring, and the
diagnostic-assert rows (B7, a held subset of the batches above, not
additional issues) land only after ledger recovery or row
re-derivation.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| B1 | B | open | none | Frontend default-path | H1, H2+F4+F5 release walk, F3/F11/MM16 resolve training, F6–F14, F30–F42 residue |
| B2 | B | open | none | LSQ bridge | H4, H6–H8+H10 fault/completion/retry cluster, H11 StoreSet wiring, H12 backward bus, H13, H15/H17/H18/H20, MM3/MM5/MM18 residue, medium/low residue |
| B3 | B | open | audit_2026-12-31-dcache-neighbour-reconciliation.md | Caches | Strict census 8 covered / 72 partial / 2 not integrated of 82 subsections (recount owed); paired VIPT, geometry, legacy removal, CHI issue/platform, identity/order, structural fidelity, block random, maintenance serialization and stored phases landed; no composed concurrent random; neighbour rows L1D-1/L1D-2/PL2-1 to PL2-6 reconciled 2026-12-31, all open with exact residue; F14/F15 in B7 |
| B4 | B | open | none | MMU | H24, H25 to spec intent, mmu F6/F7/F10–F13; audit M1/M2/M9/M19/M20 semi-auto-ruled 2026-12-29 (spec stands), see adjudication_2026-12-29-mmu-tlb-rulings.md |
| B5 | B | open | none | Commit | MM2 residue, MM14, MM15 residue, icache F4/F5/F8/F9 |
| B6 | B | open | none | Misc | MM21 dead constant, MM25 registry, stale core signature defaults, README status staleness |
| B7 | B | open | none | Diagnostic-assert rows (held: ledger recovery or row re-derivation first) | bpred F31/F33–F36/F40, l1d F14/F15, lq F24, lsq F19/F21 |
| B8 | B | open | none | BPU L2/TAGE transport | F15–F25 transport legs, F26 dual install + refusal counters. Nova portion landed and gate-verified in `landing_2026-12-28-frontend-l2-seams.md`, `landing_2026-12-28-frontend-bpu-l2-composition.md`, and `landing_2026-12-28-frontend-bpu-tage-bimodal.md`; PyMTL3 parity remains open. |
| B9 | B | open | none | Predictor selection / parameter branches | F27 cpred type, F28 L2 type + TAGE checks, F29 knobs/validation, MM17 checkpoint-image ports, MM24 parameter branches; parameter batch adds: one default source for `l2_enable`/`predict_latency`/`cpred_l2_type`/`cpred_type` across Core/Frontend/BAC/BPred (align `BPredUnitV2Cfg` bank defaults 1/2 to 16/32 first), `train_buf_depth>=1` and `MaxThreads` power-of-two construction checks. Nova portion landed and gate-verified in `landing_2026-12-28-frontend-bpu-l2-composition.md`, `landing_2026-12-28-frontend-bpu-tage-bimodal.md`, and `landing_2026-12-28-frontend-bpu-geometry-defaults.md`; PyMTL3 parity remains open. |
| B10 | B | open | none | Geometry defaults (BPU) | MM10 composed BPU geometry below source defaults; parameter batch targets: history/BBRow/checkpoint depth 64, BTB `btbWindows` 64 and `BTBEntries` 4096, indirect entries 256, `L2Ways` 4 (not stale unread `params.py` 8). Nova portion landed and gate-verified in `landing_2026-12-28-frontend-l1-cpred-banking.md` and `landing_2026-12-28-frontend-bpu-geometry-defaults.md`; PyMTL3 parity remains open. |
| B11 | B | open | none | Testbench geometry | unified parameter issue (ICache/L1D/PL2/ROB testbench geometry, store drain width) |
| B12 | B | open | none | Knob legs | lq F21, icache F7, MM20 RV64E, F42 knob leg |
| B13 | B | landed | audit_2026-12-30-icache-spec-wiring.md | ICache flush fence code gap (M10-1) | Flattened `fence_form`/`fence_scope_addr`/`fence_scope_asid`/`fence_scope_vmid` on the Fetch→ICache flush port, `mmu_fence` forward to the MMU, drain-then-sweep, ack after fence completion. A fence on a by-VA or range flush asserts at intake. Ack contract stated in ICache spec 3.5. Uncommitted on `icache-audit-fixes` with findings 1-7 |
| B14 | B | open | none | Fetch queue backpressure code fix (audit High-1, Fetch C1) | Queue capacity backpressures assembly; no entry drops on shared-queue-full. Spec normative per High-1 ruling (a); code drops entries. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C1 |
| B15 | B | open | none | Fetch squash-drain code fix (audit High-2, Fetch C2) | Squash cleanup orders before drain; squashed entries never drain to Decode in the squash cycle. Spec normative per High-2 ruling (a); code drains same-cycle. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C2 |
| B16 | B | open | none | Fetch straddle-fault seal code fix (audit High-3, Fetch C3) | Straddle fault seals once and enters `TrapPending`; fault never repeats. Spec normative per High-3 ruling (a); code has no seal. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C3 |
| B17 | B | open | none | Fetch txn_id uniqueness code fix (audit High-4, Fetch P2) | `txn_id` globally unique across threads; ICache responses match owning thread, no broadcast aliasing at MaxThreads>1. Spec normative per High-4 ruling (a); code txn_id per-thread, responses broadcast. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` P2 |
| B18 | B | open | none | Fetch window shift/mask code fix (audit High-5, Fetch P5) | Window bytes shifted/masked from full-line storage; upper-half window reads its own half. Spec normative per High-5 ruling (a); verify every provider supplies low-aligned window data. Both PyMTL3 caches already extract sized reads. Do not shift twice. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` P5 |
| B19 | B | open | none | Target-valid code fix (audit High-6, BACv2 H1) | Add `pred_target_valid` on BPredUnitv2→BACv2 response and `ftq_pred_target_valid` on FTQ insert/entry; BACv2 demotes taken terminal with valid 0; Fetch keys on valid, no zero sentinel. Also carry target valid on BPU finalized record or demote at finalize, else multi-cycle TAKEN derivation has no valid input (interface BAC M3). Spec normative per High-6 ruling (c); code has no valid bit and no demote. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` H1 |
| B20 | B | open | none | BACv2 per-tid readiness code fix (audit BAC M9, timing) | Readiness per thread; one thread does not release another at MaxThreads>1. Spec normative per timing verdict spec-better; code readiness any-tid, latent SMT. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` M9 |
| B21 | B | open | none | Fetch SMT walk/fill arbitration code fix (audit Fetch T3, timing) | One arbitrated walk/fill serves threads; no sequential multi-walk/fill chain. Spec normative per timing verdict spec-better; code sequential, latent SMT. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` T3 |
| B22 | B | open | none | Fetch interrupt/trap timing symmetry code fix (audit Fetch T4, timing) | Interrupt and trap resume timing symmetric. Spec normative per timing verdict spec-better; code asymmetric, interrupt resume +1. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` T4 |
| B23 | B | open | none | Fetch conditional delay code fix (audit Fetch T5, timing) | Conditional backward and decode delays implemented; delay registers break squash control path. Spec normative per timing verdict spec-better; code delays absent. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` T5 |
| B25 | B | open | none | BACv2 dead is_call and drain deletion code fix (audit BAC M4/L4, interface) | Delete dead `is_call` chain (`BPUSquashReq.bpu_squash_is_call`, both BAC producer arms, `dec_bpu_is_call` and its decode/frontend producers) and callerless BAC `drain_complete()` wrapper; call identity from `branch_type`, `bpu_drain_complete(tid)` stands as caller port, `bpu_squash_is_uncond` not in scope. Spec normative per interface BAC landing; code carries dead field and wrapper. See `landing_2026-12-27-interface-bac.md` M4/L4 |
| B26 | B | open | none | BACv2 absent-anchor encoding code fix (audit BAC M8, interface) | `bc_bb_idx` and `dec_bpu_bb_idx` Optional, default None, serializer preserves None unmasked, same form on backward bus, decode no-squash arms set None not 0; row 0 never states absence, BAC assert fails absent anchor. Spec normative per interface BAC landing; code defaults 0 and absent -1 serializes to 255. See `landing_2026-12-27-interface-bac.md` M8 |
| B31 | B | open | none | Fetch operation-class code fix (interface Q-IF1) | Remove Fetch operation-class assignment or align its map with Decode map, and widen class mask to `0x7F` in `fetch_decode_ifc.py`, `decode_rename_ifc.py`, and `rename_types.py`; one Decode encoding, values 0 to 70, width 7. Spec normative per interface Fetch landing; code Fetch map has no reader and mask truncates classes 32 to 70. See `landing_2026-12-27-interface-fetch.md` I1/Q-IF1 |
| B32 | B | open | none | Fetch occupancy and fd_tid deletion code fix (interface Q-IF2+Q-IF3) | Delete `fd_tid_count`, `fd_tid_not_full`, and `fd_tid` from `FetchToDecodeReq` and drain build, with one test fixture; split selection fields out of beat type so one dataclass carries one direction. Occupancy query and beat `fd_tid_not_empty` stand. Spec normative per interface Fetch landing; code fields have no consumer. See `landing_2026-12-27-interface-fetch.md` I3/I4/Q-IF2/Q-IF3 |
| B33 | B | open | none | Fetch internal-interface dead-field deletion code fix (interface Q-IF4) | Delete dead and prohibited fields from `PerThreadFetchTickResp` and `PerThreadFetchTickReq` with producers: state mirrors, position and translation fields, `pt_new_predicted_branch`, `pt_dyninsts`, `pt_status_change`, tick-request `pt_interrupt_pending`; serialized shape changes. Spec section 3.6 live fields only per interface Fetch landing; code fields have producer and no consumer. See `landing_2026-12-27-interface-fetch.md` I5/Q-IF4 |

| B34 | B | open | none | Fetch dead parameter deletion code fix (audit Fetch P3/P4, parameter) | Delete `FetchCfg.ft_size` (request size is `FT_SIZE`), Fetch-leg `cache_blk_size` chain, dead `fetch_buffer_size` chain, and Fetch-leg `initial_pc`; `inst_size` fixed 4 at consumers. Spec homes BACv2 `FT_SIZE` and ICache `CacheLineWidth` per parameter Fetch landing; code knobs have no live consumer or desync geometry. See `landing_2026-12-27-parameter-fetch.md` P3/P4 |
| B35 | B | open | none | BACv2 clear_states companion-hold code fix (audit BAC M1, contradiction) | `clear_states(tid, committed_pc)` clears companion hold with its entry; census holds after clear. Spec normative per contradiction M1 ruling (a); code leaves hold, census breaks. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` M1 |
| B36 | B | open | none | BACv2 malformed training presentation code fix (audit BAC L6, contradiction) | Occupied `train_presentation` slot for the thread asserts a present resolve with `bc_resolve_valid` set before census intake; malformed occupied slot fails the run, never skips outside the training census. Spec normative per contradiction-batch L6 verdict; code `continue`s silently at `bac_v2_cl.py:1280-1281`. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` L6 |
| B37 | B | open | none | BACv2 invalid predict response and windows_in_flight underflow code fix (audit BAC L11, contradiction) | Predict response asserts present and (`valid` or `hist_full`); reject/retry only on `hist_full` encoding, any other invalid response fails the run, provisional leg included. Finalized consume asserts `windows_in_flight > 0` before decrement; underflow fails the run, never saturates. Spec normative per contradiction-batch L11 verdict; code folds invalid into reject at `bac_v2_cl.py:1890-1895` and saturates count at `bac_v2_cl.py:1179-1180`. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` L11 |
| B42 | B | open | none | Fetch clear_states re-arm and leftover code fix (audit Fetch C4, contradiction) | `clear_states(tid)` raises the standing cursor re-arm and clears fault seal, and held-fault stage state; status and assembly pointer stay untouched. Spec normative per contradiction-batch C4 verdict; code destroys the ledger with no re-arm and leaves seal/held state. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C4 |
| B43 | B | open | none | Fetch head-response status guard code fix (audit Fetch C5, contradiction) | Fault-free head response sets `IcacheAccessComplete` from `Running` only; `TrapPending`, `Idle`, and `Squashing` stand. Spec normative per contradiction-batch C5 verdict; code overwrites any status and resumes to `Running`. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C5 |
| B44 | B | open | none | Fetch ready-drop hold code fix (audit Fetch C7, contradiction) | Pop, advance, reset, and decode beat hold until `rdy()` accepts; no beat drains from the queue before acceptance. Spec normative per contradiction-batch C7 verdict; code clears pending flags each cycle and drops all four on not-ready. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C7 |
| B45 | B | open | none | Fetch duplicate-response guard code fix (audit Fetch C8, contradiction) | Response records in an `Allocated` entry only; duplicate response for a `DataValid` entry does nothing and wakes nothing. Spec normative per contradiction-batch C8 verdict; code overwrites data/fault and re-wakes. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C8 |
| B46 | B | open | none | Fetch dead parked-fault arm deletion code fix (audit Fetch C6, contradiction) | Delete the unreachable parked-fault delivery arm and its fault-pending state; the live stage-hold form is the contract: fault waits in its stage stamp, walk surfaces it when the queue has room, full stage stamp, `TrapPending` and seal at surfacing. Spec conformed per C6 ruling (a); code fault-pending valid is never set, arm cannot execute. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C6 |
| B47 | B | open | none | BACv2 dead global-status and num_taken deletion code fix (audit BAC L8, spec-ahead) | Delete callerless update_bac_status and dead num_taken local; spec removes global Active/Inactive state and _num_taken, per-thread bacStatus stands. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` L8 |
| B50 | B | open | none | Fetch macroop/delayedCommit/quiesce/issuePipelined deletion code fix (audit Fetch S1, spec-ahead) | Delete hard-False macroop chain, delayed_commit state, QuiescePending/wake (encoding 6 hole), test pokes. Spec conformed; re-add only on macroop/quiesce ruling. See audit S1 |
| B51 | B | open | none | Fetch full-decode deletion code fix (audit Fetch A1/S2, code-ahead) | Delete Fetch op_class/num_srcs/num_dests/is_nop/can_issue decode; Decode overwrites before read and owns them. Branch leg conformed 2026-12-28: keep narrow direct-control pre-decode for the control-miss resteer (Fetch §4.7); Decode owns branch facts for target, type, discontinuity, and indirect correction. See audit A1/S2 |
| B52 | B | open | none | Fetch stalls.decode deletion code fix (audit Fetch S3, spec-ahead) | Delete StallFlags state, priority-1 arm, reader gates; queue capacity only backpressure. No writer set flag. See audit S3 |
| B53 | B | open | none | Fetch fault-seal counter code fix (audit Fetch S4, spec-ahead) | Add fetch_fault_seal_cycles to Nova Fetch, narrow valid-stamped-AB0 definition. PyMTL3 already counts this form. See audit S4 |
| B54 | B | open | none | Fetch bundle dead-field deletion code fix (audit Fetch A3, code-ahead) | Delete fd_inst_slot/is_member/squashed and Decode squashed-skip arm; re-witness attach tests. Live fields stated in Fetch spec. See audit A3 |
| B55 | B | open | none | Fetch dead/debug state deletion code fix (audit Fetch A4, code-ahead) | Delete _buffer_hit, globalStatus state, wroteToTimeBuffer, _state_num_inst copy, is_drained query with tests. Perf counters testbench-only. See audit A4 |
| B56 | B | open | none | BACv2 deactivate deletion code fix (audit BAC M7, code-ahead) | Delete deactivate_thread_ifc port, deactivate leg, and its test; no production caller exists and the leg resurrects the thread at PC 0. Spec removes deactivate per M7 ruling (a); SMT thread lifecycle re-adds only under A7 ruling. See audit M7 |
| B57 | B | open | none | Fetch pre-decode control-miss resteer code fix (audit Fetch S2/A1, branch ownership) | Implement narrow direct-control pre-decode detect and registered resteer bundle to BACv2: direct control with no member record resteers to the direct target next cycle; taken exit with no control instruction resteers to fall-through. No target check in pre-decode. Decode owns target mismatch, branch type, discontinuity, and indirect correction. Spec normative per 2026-12-28 branch-ownership ruling; code pre-decodes branch facts and acts on none. See audit S2/A1. Include boundary replay, L1/L2 suppression through retry and the optional targeted clear. Verify winner arbitration, retained queue prefix, cleanup and resolve-only installs. Nova portion landed and gate-verified in `landing_2026-12-28-nova-bac-fetch-l1.md` and `landing_2026-12-28-frontend-l2-seams.md`; PyMTL3 parity remains open. |
| B58 | B | open | none | Fetch successor pointer | Apply Fetch §4.1 on shift. A taken branch at the window edge must seat the successor at its own start slot. Translate only after actual tail consumption. Test aligned and interior targets, delayed and staged. |
| B59 | B | landed | landing_2026-12-29-mmu-s3-b59-two-stage.md | MMU two-stage walk and taxonomy (audit A4/M3/M4/M21, human-ruled; M5 semi-auto) | Nested G walk with permission fold, guest requests do not walk HS tables, Q30(a) fault taxonomy produced; walk cache implemented per page-table level: capacity parameter default 32 entries per level, lookup bandwidth parameter default 1 lookup/cycle shared by walkers (human-ruled); no write-only L2 TLB state. See adjudication_2026-12-29-mmu-tlb-rulings.md; walkers parameter 1-8 default 4 (human-ruled). |
| B60 | B | landed (residue: fetch restart PC, completion sink) | landing_2026-12-29-mmu-s4-b60-tlbi.md | External TLBI (audit A3/M13/M14, human-ruled; M30 semi-auto) | Controller driven, squash trigger and sync aggregation, LSQ false sync removed, fence producer scoped; residue: fetch restart PC unsourced, completion consumer is a sink |
| B61 | B | landed | landing_2026-12-29-mmu-s2-b61-hit-path.md | TLB hit timing and bandwidth (audit M11/M24, human-ruled; M23/M25 semi-auto) | M11 techniques 1-4: parallel compare, permission pre-decode at fill, set-associative banked TLB with conflict rule, last-page fast path; hit bandwidth matches 7 DTLB lanes, miss path to L2 TLB/walker narrower with coalescing; L2 TLB requests/cycle parameter 1-7 default 2, multi-bank with bank-number parameter, bank conflict queue/retry (human-ruled); PLRU/precomputed victim, walker completions serialize one per cycle; walkers parameter 1-8 default 4 (human-ruled). |
| B62 | B | landed (`hfence.vvma` VMID widening human-ruled 2026-12-31, MMU sections 3.5 and 4.13) | landing_2026-12-29-mmu-s1-b62-correctness.md | MMU correctness (audit M8/M12, human-ruled; M1/M2/M6/M7/M9/M10/M19/M20/M22/M33 semi-auto) | Walk leaf checks R/W/X vs command before D/success (golden defect noted, fix both); fence gates hits and epoch-kills queued stale; no silent drop, correct ASID/VMID fill tags, CAS retry, claimable PL2/AD responses, miss coalescing and fill dedup, fence scope preserved with multi-cycle sweep, canonical VA faults at intake (class (ii) item 3, 2026-12-31; items 4, 6, 8, 9, 10, 11 landed with it, item 5 HLVX/SPVP/MPV carriage human-ruled (a) and landed uncommitted, landing_2026-12-31-mmu-hlvx-spvp-mpv.md) |
| B63 | B | landed (residue: store first translation; paired contract closed 2026-12-31, MMU §3.8; virtualized standalone identity closed 2026-12-31, census partials) | landing_2026-12-29-mmu-s5-b63-dtlbprobe-retire.md | Standalone ITLB and DTLBProbe retirement (audit M15-M18/M26-M28; DTLBProbe retirement human-ruled, rest semi-auto) | Both probe blocks deleted; LSQ connects directly to the DTLB through the parent lane queue and tracker, no dropped calls or panic backpressure; standalone ITLB bare/privilege/U before hit, superpage fill dedup, memory handshake; kept blocks meet FO4 tier. Paired fixed-slot contract stopped at the time: not in MMU spec, stayed L1D-1; closed 2026-12-31 by the composed direct lane and MMU §3.8. See adjudication_2026-12-29-mmu-tlb-rulings.md. |
| B64 | B | landed (residue: store first translation, fetch restart PC, dual instruction port merge; paired contract closed 2026-12-31, MMU §3.8; virtualized standalone identity closed 2026-12-31, census partials) | landing_2026-12-30-mmu-s6-b64-parameters.md | MMU parameter, dead state, tests (audit M29/M31/M32/M34, semi-auto) | Parameter names match spec section 2 in code, composed geometry is the spec default, each refusal class has a test, dead walk-cache state and false headers deleted, root modes other than bare and Sv39 assert on each port, MMU-level end-to-end SFENCE and walk-cache victim eviction tests. PBMT classification and the next-state staging copy are live, not dead; the record states the evidence. PMA classification landed 2026-12-30 (`landing_2026-12-30-mmu-pma-classification.md`). Svpbmt enabled 2026-12-30 by ruling (enable in the MMU spec, against amending LSQ Block section 5.2): leaf PBMT 1/2 stand and reach classify, reserved 3 and nonzero pointer PBMT fault, two-stage fold selects the virtual-supervisor value. Record: `landing_2026-12-30-mmu-pma-classification.md` addendum. PBMTE gating landed 2026-12-31 (`landing_2026-12-31-mmu-pbmte-gating.md`): menvcfg.PBMTE gates the first and guest stages, both enable bits gate the virtual-supervisor stage, and a gate-refused hit re-walks and faults in the refusing stage taxonomy. Census partials slice 2026-12-31 (`landing_2026-12-31-mmu-census-partials.md`): section 0 multi-hit assert at each array lookup with fill-invariant enumeration, section 4.15 standalone single-stage refusal of virtualized presentation; census 27 covered, 2 partial (3.6 and 4.14 fetch restart PC, frontend-owned). PMA platform injection landed 2026-12-31 (`landing_2026-12-31-mmu-pma-platform-injection.md`): composed core injects the Sail platform table, `pma_check_en` specified, audit gap 4 closed. Audit gap 6 spec amendments landed 2026-12-31 (`landing_2026-12-31-mmu-audit-gap6.md`): fan-out requeue, geometry bounds, fixed widths, phase order, standalone carve-outs in spec; PLRU state sized by set in code; `hfence.vvma` VMID widening human-ruled 2026-12-31: spec states the widening, audit gap 6 closed. |
| B65 | B | open | none | MMU fence epoch-kill composed verification | Epoch kill implemented and unit/UVM-verified in MMU (fence bumps epoch, stale queued answers killed, requester re-issues); composed proof owed: in-flight load/fetch fenced mid-flight in full core re-issues and completes under Sail cosim. Long run, explicit go-ahead. Logged 2026-12-31. |

The [Nova BACv2 and Fetch implementation record](records/landing_2026-12-28-nova-bac-fetch-l1.md)
tracks the verified L1 Ratchet changes for the BACv2 and Fetch items
above. B57 still includes the L2 finalize, retry and cross-level clear
work. Rows that also cover PyMTL3 retain their source scope.

## L1DCache integration

The legacy-structure functional slice is recorded in
`records/landing_2026-12-29-l1d-pl2-functional-fixes.md`. The paired
slice (L1D-1) and hierarchy/timing slice (L1D-2) below remain open;
A5 and A6 are ruled.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| L1D-1 | B | open | landing_2026-12-31-paired-vipt-composed-enable.md | Paired load interface | Composed direct DTLB lane and MMU paired contract (MMU section 3.8) closed; residue: LSQ Block/Parent/LoadUnit paired payload, accounting and wakeup tables (blind pop, C3 status correction, PL2 hint pop, composed registration and wakeup-hold timing), paired echo set/clear table, cflow_hint namespace collision (first-pass/split/vector vs paired LRQ slot; LRQ allocation or spec amendment ruling), injection counter scope |
| L1D-2 | B | open | audit_2026-12-31-dcache-neighbour-reconciliation.md | Cache hierarchy | Legacy forms, PL2 aging mechanism closed; residue: CacheCtrl block spec (release FIFO, command fan-out/ack aggregation, destructive-op mapping, space payloads); bridge registration/wakeup-hold conformance text and dead paired sink removal; tag-replica fill-publication write vs same-cycle read 1RW arbitration (data-bank and PL2 1RW zero under directed and block-random contention); analytic aging/fill-deferral bound; analytic FO4 re-estimate for structural, maintenance-queue, CHI-issue and identity/order logic (synthesis in PL2-6) |

## PL2 integration

These items extend L1D-1 and L1D-2. A5 and A6 are ruled. Rows below carry exact residue from the L1 strict census.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| PL2-1 | B | open | audit_2026-12-31-dcache-neighbour-reconciliation.md | PA and result timing | Block C1 offer/C3 resolve evidence landed; core-composed offer/resolve tap, absolute C9/C10-C11 edges, neighbour hint/keep-cancel tables and vector lead (deviation series-2) remain |
| PL2-2 | B | open | audit_2026-12-31-dcache-neighbour-reconciliation.md | Inclusive peers | ICache memory/prefetch-push naming reconciled 2026-12-31; CacheCtrl spec absent, LSQ release producer text stale (deviation series-2), composed concurrent random for snoop progress remain; block random landed |
| PL2-3 | B | open | audit_2026-12-31-dcache-neighbour-reconciliation.md | Walks and prefetch | MMU refused A/D and D-bit contract text present; MMU-PL2 seam acceptance and I/D prefetcher engine (platform-sourced today) remain; pl2_service_uvm prefetch promotion timeout fixed (landing_2026-12-31-dcache-prefetch-promotion-fix.md) |
| PL2-4 | B | open | audit_2026-12-31-dcache-neighbour-reconciliation.md | Uncached ordering | Order positions tid>=4, paired demand and PMA classification closed; LSQ neighbour order-allocator text; async-fault IRQ handler clear and hart attribution (platform) |
| PL2-5 | B | open | audit_2026-12-31-dcache-neighbour-reconciliation.md | RN-F integration | Platform CHI binding, bound profile widths and 128-slot wire table closed; demand-stash head-of-line bypass or accepted-bound ruling; L1D config caps above spec defaults widen or state in spec; parity-fixture acceptance criteria and evidence |
| PL2-6 | B | open | audit_2026-12-31-dcache-neighbour-reconciliation.md | Timing and implementation | Spec-geometry scheduler arrays and hint-behind-hint re-arbitration closed; synthesis FO4 evidence; fanout, CAM, return-route and buffer-pressure measurement |

## Two-taken frontend

The [approved architecture](records/landing_2026-12-29-fe-1-fe-5-frontend.md)
is in the consolidated specs. On `main` (`d2f8d5a`), Cutovers 1–6 and closure
slices `C7`–`C8` wired FE-1 through FE-5 live into `O3Core` under `sail-0.16`
cosim; remaining trace-pipeline, ROB-capture, and cleanup slices (`C13`–`C14`)
are tracked in the [implementation plan](plans/2026-12-30-paired-frontend-trace-implementation.md).

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| FE-1 | B | landed (live in `O3Core`) | landing_2026-12-30-paired-frontend-trace-cutovers.md | Fetch, FTQ, ICache and MMU | Implemented and wired live in `O3Core`/`O3Cpu` under explicit dual geometry: named `nova_run` dual/paired/trace modes and the Sail cosim dispatch pin 2-lane `FetchCL`, 4-bank `ICacheV2CL` (8-entry TWB, 40-entry resp ring), and 2-lane ITLB/`MMUCL`. The composed generic default is paired dual (`MAX_FETCH_REQ_PER_CYCLE=2`, `PAIR_ENABLE_DEFAULT=true`: 2 lanes, 4 banks, TWB 8, ring 40, pair on, trace off); scalar parity remains available through explicit generics. Verified via `fe1_slice1..3`, `icache_uvm`, `frontend_defaults` at both constant values, and Sail cosim (`bare_metal` & `cachehier`). |
| FE-2 | B | landed (live in `O3Core`) | landing_2026-12-30-paired-frontend-trace-cutovers.md | BAC, BPU, FTQ and Fetch | Implemented and wired live in multi-cycle `BACV2`, `FTQ` (`early_insert_pair`, `confirm_ft`, `override_ft`, `retry_ft`, `get_removed_tokens`), `FetchCL` (provisional PDB tracking, `peek_confirmed_head`, `removed_tokens` discard), and `FrontendV2`. Verified via `bac_l2`, `ftq_early_paired`, `frontend_l2`, `fetch`, and Sail cosim. |
| FE-3 | B | landed (live in `O3Core`) | landing_2026-12-30-paired-frontend-trace-c7-ras.md | BAC, BPU and RAS | Implemented and wired live in `RAS`, `BPredUnitV2CL`, and `FrontendV2` (plan slice `C7`): token-ordered pending RAS effects, one direct call in either lane A or B, youngest-return forwarding, same-cycle finalize, and void/retry cancel. Verified via `ras_early_mode`, `bpred_unit_v2*`, `phase3a_two_taken_producer`, `frontend*`, `check.sh`, and 8/8 Sail cosim (`bare_metal` & `cachehier`). |
| FE-4 | B | landed (live in `O3Core`) | landing_2026-12-30-paired-frontend-trace-c8-lookahead-btb.md | BAC, BPU and BTB | Implemented and wired live in `LookaheadPairedBtbCL`, `PairPredictCL`, `BPredUnitV2CL`, and `FrontendV2` (plan slice `C8`): registered leader descriptor, full-prefix match, bit-5 bank check, pair confidence score 3 + post-A B conditional counter 0/3, finalize-time learning/training, and void/retry invalidation replacing the live S1 `BTBBankV2` double-probe. Verified via `btb_paired_lookahead`, `pair_predict`, `bpred_unit_v2*`, `phase2_frontend_blocks`, `phase3a_two_taken_producer`, `frontend*`, `check.sh`, and 8/8 Sail cosim (`bare_metal` & `cachehier`). |
| FE-5 | B | landed (live in `O3Core`) | landing_2026-12-30-paired-frontend-trace-cutovers.md | BAC, BPU, TAGE-SC and FTQ | Implemented and wired live in `TageV2CL<..., SC_ENABLE=true>` and `BPredUnitV2CL` (5-stage TAGE-SC with S4 weak-only threshold-12 flip, SC training, full A and sparse B validation). Verified via `cpred_v2`, `bpred_unit_v2_l2`, and Sail cosim. |

## Decoded trace delivery

The [spec landing](records/landing_2026-12-30-decoded-trace-delivery.md) settles the design. On `main` (`d2f8d5a`), Cutovers 1–6, closure slices `C7`–`C11`, and live FE-7 `check_only`/`line_ref` wiring (`fef7937`) are active in `O3Core` with `T8` (`l2-tage-sc-trace`) as default `BpuMode`. All paired-frontend and decoded-trace-delivery items (`FE-1`–`FE-10`, Cutovers 1–6 and closure slices `C7`–`C14` of the [implementation plan](plans/2026-12-30-paired-frontend-trace-implementation.md)) are now landed live in `O3Core` with `T8` (`l2-tage-sc-trace`) as default `BpuMode`. A default `nova_run` trace run uses the cachehier testbench (live ICache); explicit bare-metal trace warns loudly, because the stub has no ICache authority and cannot validate trace.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| FE-6 | B | landed (live in `O3Core`) | landing_2026-12-31-paired-frontend-trace-c12-tct-checkonly.md | BAC, BPU and FTQ | Implemented and wired live (`C10` + `C12`): `TraceConfidenceCL<512, NT, 2, 16, 4>` wired to `BACV2::tct_read`, `FTQEarlyInsertReq::hints`, and `FetchCL` ordered reward/penalty feedback and retry counts; legacy `LiveTraceCacheCL.tct_cnt` removed; `FTQ::override_ft` preserves original `token`/`index` while clearing `valid`/`prefer_trace`. Verified via 104/104 frontend/ICache tests and 0 Ratchet errors. |
| FE-7 | B | landed (live in `O3Core`) | landing_2026-12-31-paired-frontend-trace-c12-tct-checkonly.md | Fetch, ICache and PL2 | Implemented and wired live (`C10` + `fef7937` + `C12`): `ICacheV2CL` `check_only` (`CheckHit`/`CheckMiss`, `state_line_gen`, `state_trace_mask`, `set_trace_mask`, `trace_revoke_out`), `FetchCL` cold-entry `state_in_trace_mode` gating, `check_only` issue, `CheckHit` promotion, and `CheckMiss`/`line_ref` revoke + `PDB_REISSUE_DATA` reissue. Verified via 104/104 frontend/ICache tests and 0 Ratchet errors. |
| FE-8 | B | landed (live in `O3Core`) | landing_2026-12-31-paired-frontend-trace-c13-decoded-pipeline.md | TraceCache and Decode | Implemented and wired live (`C13a`–`C13c`): `TraceDirectoryCL<128, 4, 4, 2>`, `TraceBufferCL<128, 4, NT>`, `TraceCacheCL<NT>`, `TraceBuilderCL<32, NT>`, `DecodeTemplateSplitCL`, `DecodeArbCL<8>`, and `DeliveryQueueCL<24, W, 2, NT, 8>` live in `FrontendV2`/`O3Control`/`O3Core`, with `FetchCL` directory lookup + buffer window read, `ICacheV2CL` line-ref revocation, `from_trace` `ORD_DECODE_W` bypass, and legacy `LiveTraceCacheCL`/`DecodedTraceCacheCL` retired. Verified via 61/61 tests across 14 targets and 0 Ratchet errors. |
| FE-9 | B | landed (live in `O3Core`) | landing_2026-12-31-paired-frontend-trace-c13-decoded-pipeline.md | Rename, ROB and Commit | Implemented and wired live (`C9` + `C13a`–`C13c`): [ADR-0012](adr/ADR-0012-rename-checkpoint-sharing.md) prefix-snapshot checkpoint sharing in `RenameCL`/`RenameMapCL`/`O3Control` plus [ADR-0011](adr/ADR-0011-per-uop-rob.md) batched `RenameCL::trace_capture_accept` and `CommitCL::trace_capture_retire` hooks driving live `TraceBuilderCL` publication into `TraceDirectoryCL`/`TraceBufferCL`. Verified via `rename`, `rob`, `trace_builder`, `phase4_core_integration_matrix`, and 0 Ratchet errors. |
| FE-10 | B | landed (live in `O3Core`) | landing_2026-12-31-paired-frontend-trace-c14-dispatch-closure.md | Dispatch and integration | Implemented and wired live (`C9` + `C11` + `C14`): `FTQ_N=16`, `DispatchCL` per-cluster insert caps (6/4/3/4/6) enforced against allocated slots, minimum 2-free-slot `CLUSTER_MEM` batch start, atomic 2-slot store reservation, intra-batch RAW readiness refresh, registered partial Dispatch FIFO credits (`free_disp_entries`), `W4`/`T4` CLI modes, and Phase 5B/5C `cachehier` sweeps. Standalone Phase 1–5 reference harnesses retained as regression fixtures. Verified via 12/12 tests and 0 Ratchet errors. |

## Compact physical ROB

The earlier FE-9 live checkpoint and trace hook work is landed. The revised physical-layout experiment is a separate open item.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| ROB-1 | B | open | none | Compact physical ROB experiment | Follow [ADR-0014](adr/ADR-0014-compact-banked-rob.md) after the landed FE-9 checkpoint/trace integration. Qualify the revised 49-bit-plus-selector design against the unbanked reference at power-of-two depths. Include PC-base and LSQ row sidecar, qualified ownership, lossless admission/WB/Commit/reclaim, precise shared effects, dual-role RAS and independent observation. Reconcile executable widths/parameters and stale comments; add cross-block width assertions. LSQ-10 and LSQ-11 gate full vector qualification. Select physical layout only after measurement and owner approval. |

## Spec migration — BAC v2, fetch, and ICache

Migration items are separate from the parity counts above,
except code gaps a migration ruling queues into Category B
(B13, B14, B15, B16, B17, B18, B19, B20, B21, B22, B23, B24,
B25, B26, B31, B32, B33, B34, B35, B36,
B37–B58). The parity
total is 160 open. M0 (dictionary, registry, Frontend
parent) is in `landing_2026-12-27-spec-migration-m0-frontend.md`.
M5 closure audit landed as partial. Residue split into
M6 (fact-once conform batch) and M7 (owner decisions).
The closure re-audit closes M1 to M5 with residue in M8.
A1 count note: the 22 moved issues enumerate 23 legs. The F42 knob
leg already stood in Category B batch B1. The leg is not a new move.
Totals hold at 160 open, 14 Category A, 146 Category B.

| id | class | state | closing record | slice | scope |
|---|---|---|---|---|---|
| M1 | B | landed | landing_2026-12-27-spec-migration-m1-m2.md + audit_2026-12-27-spec-migration-frontend-closure-reaudit.md | BACv2 spec | BAC child spec from the live v2 source |
| M2 | B | landed | landing_2026-12-27-spec-migration-m1-m2.md + audit_2026-12-27-spec-migration-frontend-closure-reaudit.md | FTQ spec | FTQ base with the v2 delta folded in |
| M3 | B | landed | landing_2026-12-27-spec-migration-m3-m4.md + audit_2026-12-27-spec-migration-frontend-closure-reaudit.md | BPredUnitv2 and sub-blocks | BPU core, BTBv2, CPredv2, TAGEv2, RAS, IndirectPred |
| M4 | B | landed | landing_2026-12-27-spec-migration-m3-m4.md + audit_2026-12-27-spec-migration-frontend-closure-reaudit.md | Fetch spec | Fetch base with the v2 delta folded in |
| M5 | B | landed | audit_2026-12-27-spec-migration-frontend-closure-reaudit.md | Closure audit | Reference, dictionary, fact-once, contradiction, and queue cross-checks. Verdict close with residue. Residue in M8 |
| M6 | B | landed | landing_2026-12-27-spec-migration-m6-residue.md | Fact-once conform batch | Boilerplate, parameters, naming, dictionary, interface collapses, concept dedup, window senses, identifier references landed. G4 FTQ level names ruled keep ftq_full forms with pairing sentences and landed. G1 cap under misa.C=0 ruled structural 16 and landed. G2 instShiftAmt ruled shared constant 2 un-derived and landed. G3 ready naming ruled keep spec short name and landed |
| M7 | A | landed | landing_2026-12-27-m7-10-shared-ghr-width.md | Spec decisions from closure audit | All items ruled and landed (M7-1 to M7-10). Closure re-audit closes M1 to M4 with residue in M8 |
| M8 | B | landed | landing_2026-12-27-spec-migration-m8-residue.md | Closure re-audit residue | BACv2 §9 repeated paragraph; window width naming (`FT_SIZE` derivation in three files, `fetchTargetWidth` second name, `MaxWidth` without a parameter row); latency naming (`BPULatency` range against `bpuLatency` and `predict_latency` 4 for TAGE, no pairing); BTBv2 `L1Entries` and `L1Ways` without parameter rows |
| M9 | B | landed | landing_2026-12-27-spec-migration-m9-icache.md | ICache spec | Neighbour instruction-cache spec, translation contract, flush port |
| M10 | A | landed | landing_2026-12-27-m10-6-width-encodings.md | ICache source divergences | All items ruled and landed (M10-1 to M10-6). M10-1 ruled (b) spec keeps fence fields, code gap queued B13. M10-2 ruled (a) ack waits miss-entry drain. M10-3 ruled (a) spec conforms to code accept gating. M10-4 ruled (a) fault tails added to spec. M10-5 ruled (a) duplicate-tag invariant by coalescing, no detection. M10-6 ruled (a) FaultWidth 16, size byte count derived width |

## LSQv2 scalar cutover (Phase 4)

Seeded 2026-12-29 from `docs/records/audit_2026-12-29-lsqv2-scalar-s0-seam-audit.md`
and `docs/plans/2026-12-29-lsqv2-scalar-cutover-plan.md` on branch
`feat/lsqv2-scalar-cutover` (base `94431e0`). Category A rulings CA-1, CA-2(a),
and CA-3 approved 2026-12-29. Deferred bypasses already owned elsewhere stay on
their existing queue rows: VIPT VA-probe / speculative early-complete (`B-6`) →
`L1D-1` / `B63`; `tlbi_sync_comp` walk check (`B-8`) → `B60`.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| LSQ-1 | B | landed | landing_2026-12-29-lsqv2-scalar-cutover-s1-s4.md | S1 STA translate + scalar STA/STD/split/STLF | G0-STA-TLB (StoreUnit STA s0→s1 `alloc_tlb_txn` + `DtlbProbeV2CL::translate_req` for scalar+vector), G1-STD (scalar `WD_FORM_SCALAR`), B-7 (`WD_FORM_PARK` STD-before-STA), G2-STA-VSQ (scalar `VSQ::set_executed` + `ext_scalar_resp`), B-3 (cross-line/cross-page scalar split load), W3 `PSQ::forward_query`, B-2 (`LRQ::generation_alloc`) |
| LSQ-2 | B | landed | landing_2026-12-29-lsqv2-scalar-cutover-s1-s4.md | S2 Non-spec release, LR/SC, AMO, barriers, LoadUnit gates | G3-NONSPEC (`pending_non_spec` → `barrier_processed` + `sc_verdict_pending` + `StoreUnitCL::poll_sc` + `nc_sc_verdict`), G3-AMO (`c_su_amo` → `amo_res_*` → `PSQ::write_data`), B-4 (`LoadUnit` s2 `C_SO`/`C_ST`/`C_MA`/`excl_in_flight` ordering gates + s1 IO/device/NC-LR commit-gate diversion). Blocked by LSQ-1 |
| LSQ-3 | B | landed | landing_2026-12-29-lsqv2-scalar-cutover-s1-s4.md | S3 Atomic misalignment & Zicbom/Zicboz (CA-3) | G4-ALIGN (`LoadUnitCL`/`StoreUnitCL` misaligned LR/AMO/SC Access Fault `5`/`7` matching `sail.json`), G5-CBO (4-valued `CMD_CBO_M = 3` in `StoreUnitCL`/`PSQ`/`DtlbProbeV2CL`, `CBO_INVAL` → `CBO_FLUSH` drain promotion, `CBO_ZERO` STLF) |
| LSQ-4 | B | landed | landing_2026-12-29-lsqv2-scalar-cutover-s1-s4.md | S4 Squash, RAW/RAR/LRQ/StoreSet replay, MemIQ kill-rc (CA-1/CA-2a) | B-1 (`c_lu_redir` LoadRedirectFilter), B-2 (`c_lrq_enq` + `lrq_reissue` replay loop), G0-W3/W4 (`RAR::alloc_and_query`, `RAW::register`, W4 site-1 `RAW::store_addr_writeback`, `StoreSet::mark_store_addr_ready`), B-5 (`c_ss_check`), B-7 (PSQ-full `replay_search` + NSQ re-promotion), `ext_violation` (`include_anchor`) + `ext_async_fault`, G6-KILL-RC (unconditional `MemIQ` kill compensation via bridge `state_kill_rc`). Blocked by LSQ-1, LSQ-2 |
| LSQ-5 | B | landed | landing_2026-12-30-lsqv2-scalar-cutover-s5-s8.md | S5 CoreBridge scalar cutover & shadow removal | G7-BRIDGE: route scalar insert/execute/commit/non-spec/violation-ack/squash in `LsqV2CoreBridgeCL` into `LsqV2ParentCL`, bind `ext_scalar_resp`/`ext_violation`/`ext_async_fault` (retiring `LsqV2InternalSinkCL` scalar sinks), lift `v2_mb_free` gate from scalar `insert_load` (retire DEV-05), delete legacy scalar `self.lq`/`self.sq` paths. Blocked by LSQ-1, LSQ-2, LSQ-3, LSQ-4 |
| LSQ-6 | B | landed | landing_2026-12-30-lsqv2-scalar-cutover-s5-s8.md | S6 Retire DEV-03 drain gate (unified scalar↔vector STLF/replay) | G8: remove conservative DEV-03 store-to-load drain hold between scalar and vector domains once live `PSQ::forward_query`, `RAW` replay, `LRQ` replay, and `StoreSet` prediction pass mixed scalar↔vector streams; mark DEV-03 and DEV-05 retired in `deviations_2026-12-27-lsqv2-vector-lsu-cutover.md`. Blocked by LSQ-5 |
| LSQ-7 | B | landed | landing_2026-12-30-lsqv2-scalar-cutover-s5-s8.md | S7 Verification, impl-review & landing | Full local gate + CI (`bare_metal` & `cachehier`, `--cosim`: 2,986/2,986 ACT4, `riscv-tests`, benchmarks, random), two-axis `impl-review` (Standards vs. Spec+ADR), final landing record + `docs/records/INDEX.md` update. Blocked by LSQ-5, LSQ-6 |
| LSQ-8 | B | landed | landing_2026-12-30-lsqv2-scalar-cutover-s5-s8.md | Spec conformance for CA-1 & CA-3 rulings | Update `LSQv2_LoadUnit_SubBlock_Spec.md` (§1.1/§3.8 unconditional kill compensation, §3.1/§3.9 Access Fault `5`/`7`), `LSQv2_StoreUnit_SubBlock_Spec.md` (§3.4/§3.9 SC kill compensation, §3.1 Access Fault `7`, `CMD_CBO_M`), `DTLBProbeCL_SubBlock_Spec.md` (4-valued `cmd`), and `LSQv2_PhysicalStoreQueue_SubBlock_Spec.md` (`CBO_INVAL`→`CBO_FLUSH`) |
| LSQ-9 | B | open | none | Deferred `fu_real_complete` `mask[IQSize]` (CA-2a follow-up) | Widen `IQCL`/`MemIQCL::fu_real_complete` from `PendingBatch<(usize, usize), ISSUE_WIDTH>` to `mask[IQSize]` (`LSQv2_Block_Spec.md` §2.3/§3.1) and retire bridge `state_kill_rc`. Blocked by LSQ-5 |
| LSQ-10 | A | open | none | Indexed vector expansion contract | Deferred by the owner in the compact ROB [audit ruling record](records/landing_2026-12-31-compact-banked-rob-audit-rulings.md). Reconcile LSQv2 §2.1/§3.5(a) maximum eight data-register uops with Decode's up-to-64 indexed chunks, legal ISA combinations and operand transport. Decide the expansion/streaming and sibling lifetime contract; derive widths and capacities from the ruling. Do not reject legal combinations solely for an implementation limit. |
| LSQ-11 | B | open | none | Precise vector fault and FOF conformance | Preserve existing field-major and chunk-based trap grant/cancel. Resolve existing irrevocable-effect consistency and prove drain/retirement. Correct FOF first-active wording to architectural element zero (zeroth segment for segment FOF), carry precise VL/VSTART/disposition through the existing tagged instruction fault record and verify with upstream Sail. Coordinate with LSQ-10 and ROB-1; no new decomposition ruling or dense ROB fault fields. |
