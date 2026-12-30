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
| B3 | B | open | none | Caches | H21 before/with MM5 wiring, l1d F5/F6/F8/F10–F16. Legacy-structure L1D/PL2 functional fixes verified 2026-12-29 in `landing_2026-12-29-l1d-pl2-functional-fixes.md` (relevant tests 18/18, gates pass; full suite 545 pass with 2 failures outside this diff); UVM findings F1/F2/F3/F5/F7/F8/F9 fixed 2026-12-29 in `landing_2026-12-29-l1d-pl2-uvm-fixes.md` (probes green, cache tests 18/18), F4/F6 then remained for paired/CHI slices; DCache verification V1+V2+V3 done 2026-12-29 in `landing_2026-12-29-dcache-v1-v3-verification.md` (legacy coverage closed: L1D op 37/37, crosses 14/14+8/8, transitions 9/9+9/9; PL2 op 42/42, NCross 12/12, transitions 13/13; full suite 583 pass/7 fail/1 ignored), with new red config findings: L1D assoc=1, sets=1 and response depth < R x 4 accepted (legacy default depth 4 violates at R=3), PL2 zero-capacity (MAX_W/RESP_SLOTS/N_RD=0) accepted and legacy default 512 KiB vs spec 1 MiB; config findings 1-4 fixed and finding 5 human-ruled to spec (`landing_2026-12-29-pl2-default-1mib.md`: PL2 default 2048 sets = 1 MiB, full suite 587/3/1 unchanged); I1 F4+F6 done 2026-12-29 in `landing_2026-12-29-dcache-i1-ordered-fields-exok.md` (ordered beat/bank_map/use_bank_map/excl fields + exok relay, monitor verdict from external endpoint, cacheable exok=0; full suite 589/2/1, remaining decode + read_operand; residue barrier/tid not carried, multi-hart monitor identity in CHI slice), H21 and the F-items above remain open, B3 stays open, no item closes; neighbour wiring composed done 2026-12-29 in landing_2026-12-29-neighbour-wiring-composed.md (ICache/MMU service + A/D CAS routed to PL2, residual sink prefetch/order only, LSQ+PL2 async faults to platform recorder; freshness L1D-overlay and PMA class gaps named), B3 stays open; V5 timing probes F1-F7 fixed 2026-12-30 in landing_2026-12-30-dcache-v5-timing-fixes.md (per-channel response budgets and independence, shared R PL2 demand budget, drain and independent MaxDeferrals promotion, bank reservation, PL2 token return age; dcache_v5_timing 18/18 no ignored, full suite 658/2/1 with pre-existing decode and read_operand failures), B3 stays open; CHI wire + DVM/shared + LSQ hint done 2026-12-30 in landing_2026-12-30-dcache-chi-dvm-shared-hint.md (RXSNP/TXRSP/TXDAT + link credits composed, shared-state permission seam with held writes, DVM participants real via origin-tracking adapter, PL2 return hint consumed by LSQ Parent; full suite 876/2/1 pre-existing failures); TXREQ transaction intake and CleanUnique grant semantics merged 2026-12-30 in landing_2026-12-30-dcache-txreq-intake.md + landing_2026-12-30-dcache-cleanunique-grant.md (TXREQ/RXRSP/RXDAT 16-slot transaction engine with Comp/DBID/RetryAck-PCrd/CompData assembly and credits; identity-tagged PermUpgradeReq/Grant, at most 4 live PL2 slots, coalesced store+CAS, fresh-identity re-request, snoop-before-held-write, DoNotGoToSD suppression, PreferUnique both actions; composed CPU issues one CleanUnique per request on TXREQ through SnoopPortCL, not the auto-grant sink, and returns exactly one grant echoing upgrade_id with granted_state folded from Resp+PassDirty, RetryAck/PCrd internal, error as Invalid grant; dcache_txreq_uvm 7/7, dcache_cleanunique_uvm 13/13, full suite 897/2/1 pre-existing failures; residue DVM flit routing refused pending profile ruling, demand miss/writeback/NC still on legacy PL2MemReq, prefer_unique_grant wire decision, link deactivation), B3 stays open |
| B4 | B | open | none | MMU | H24, H25 to spec intent, mmu F6/F7/F10–F13; audit M1/M2/M9/M19/M20 semi-auto-ruled 2026-12-29 (spec stands), see adjudication_2026-12-29-mmu-tlb-rulings.md |
| B5 | B | open | none | Commit | MM2 residue, MM14, MM15 residue, icache F4/F5/F8/F9 |
| B6 | B | open | none | Misc | MM21 dead constant, MM25 registry, stale core signature defaults, README status staleness |
| B7 | B | open | none | Diagnostic-assert rows (held: ledger recovery or row re-derivation first) | bpred F31/F33–F36/F40, l1d F14/F15, lq F24, lsq F19/F21 |
| B8 | B | open | none | BPU L2/TAGE transport | F15–F25 transport legs, F26 dual install + refusal counters. Nova portion landed and gate-verified in `landing_2026-12-28-frontend-l2-seams.md`, `landing_2026-12-28-frontend-bpu-l2-composition.md`, and `landing_2026-12-28-frontend-bpu-tage-bimodal.md`; PyMTL3 parity remains open. |
| B9 | B | open | none | Predictor selection / parameter branches | F27 cpred type, F28 L2 type + TAGE checks, F29 knobs/validation, MM17 checkpoint-image ports, MM24 parameter branches; parameter batch adds: one default source for `l2_enable`/`predict_latency`/`cpred_l2_type`/`cpred_type` across Core/Frontend/BAC/BPred (align `BPredUnitV2Cfg` bank defaults 1/2 to 16/32 first), `train_buf_depth>=1` and `MaxThreads` power-of-two construction checks. Nova portion landed and gate-verified in `landing_2026-12-28-frontend-bpu-l2-composition.md`, `landing_2026-12-28-frontend-bpu-tage-bimodal.md`, and `landing_2026-12-28-frontend-bpu-geometry-defaults.md`; PyMTL3 parity remains open. |
| B10 | B | open | none | Geometry defaults (BPU) | MM10 composed BPU geometry below source defaults; parameter batch targets: history/BBRow/checkpoint depth 64, BTB `btbWindows` 64 and `BTBEntries` 4096, indirect entries 256, `L2Ways` 4 (not stale unread `params.py` 8). Nova portion landed and gate-verified in `landing_2026-12-28-frontend-l1-cpred-banking.md` and `landing_2026-12-28-frontend-bpu-geometry-defaults.md`; PyMTL3 parity remains open. |
| B11 | B | open | none | Testbench geometry | unified parameter issue (ICache/L1D/PL2/ROB testbench geometry, store drain width) |
| B12 | B | open | none | Knob legs | lq F21, icache F7, MM20 RV64E, F42 knob leg |
| B13 | B | open | none | ICache flush fence code gap (M10-1) | Implement `flush_req_fence_form`/`flush_req_fence_scope` on Fetch→ICache flush and `mmu_fence` forward to MMU, drain-then-sweep, ack after fence completion. Spec normative per M10-1 ruling (b); code carries neither field |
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
| B62 | B | landed (residue: fence producer scope) | landing_2026-12-29-mmu-s1-b62-correctness.md | MMU correctness (audit M8/M12, human-ruled; M1/M2/M6/M7/M9/M10/M19/M20/M22/M33 semi-auto) | Walk leaf checks R/W/X vs command before D/success (golden defect noted, fix both); fence gates hits and epoch-kills queued stale; no silent drop, correct ASID/VMID fill tags, CAS retry, claimable PL2/AD responses, miss coalescing and fill dedup, fence scope preserved with multi-cycle sweep, canonical VA producer contract asserted |
| B63 | B | landed (residue: paired contract in L1D-1, PMA region classification, store first translation, virtualized standalone identity) | landing_2026-12-29-mmu-s5-b63-dtlbprobe-retire.md | Standalone ITLB and DTLBProbe retirement (audit M15-M18/M26-M28; DTLBProbe retirement human-ruled, rest semi-auto) | Both probe blocks deleted; LSQ connects directly to the DTLB through the parent lane queue and tracker, no dropped calls or panic backpressure; standalone ITLB bare/privilege/U before hit, superpage fill dedup, memory handshake; kept blocks meet FO4 tier. Paired fixed-slot contract stopped: not in MMU spec, stays L1D-1. See adjudication_2026-12-29-mmu-tlb-rulings.md. |
| B64 | B | landed (residue: paired contract in L1D-1, store first translation, PMA classification, fetch restart PC, virtualized standalone identity, dual instruction port merge) | landing_2026-12-30-mmu-s6-b64-parameters.md | MMU parameter, dead state, tests (audit M29/M31/M32/M34, semi-auto) | Parameter names match spec section 2 in code, composed geometry is the spec default, each refusal class has a test, dead walk-cache state and false headers deleted, root modes other than bare and Sv39 assert on each port, MMU-level end-to-end SFENCE and walk-cache victim eviction tests. PBMT classification and the next-state staging copy are live, not dead; the record states the evidence. |

The [Nova BACv2 and Fetch implementation record](records/landing_2026-12-28-nova-bac-fetch-l1.md)
tracks the verified L1 Ratchet changes for the BACv2 and Fetch items
above. B57 still includes the L2 finalize, retry and cross-level clear
work. Rows that also cover PyMTL3 retain their source scope.

## L1DCache integration

The legacy-structure functional slice is recorded in
`records/landing_2026-12-29-l1d-pl2-functional-fixes.md`. The paired
slice (L1D-1) and hierarchy/timing slice (L1D-2) below remain open;
A5 and A6 remain blockers for the earlier parity questions.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| L1D-1 | B | open | none | Paired load interface | Follow [ADR-0010](adr/ADR-0010-lsq-pa-continuation.md) for LSQ ownership and B63 for the direct translation path. Apply the remaining neighbour changes in [ADR-0005](adr/ADR-0005-l1d-paired-load.md) to the LSQv2, MMU direct-lane and injection specs. The paired per-lane fixed-slot answer contract is not in the MMU spec; S5/B63 stopped that item here. Reconcile the echo and wakeup tables before the B2/B3 cutover. Verify the C1 squash against a simultaneous translation hit before enabling the direct MMU binding. Track the composed path under B63. See [the ownership review](records/landing_2026-12-30-lsq-pa-continuation.md).
| L1D-2 | B | open | none | Cache hierarchy | Conform the MMU, bridge, CacheCtrl and PL2 interfaces to L1DCache §§1, 3.9 and 3.10. Reconcile A5 and A6 before implementation. Check 1RW arbitration, physical snoop order, and response timing. |

## PL2 integration

These items extend L1D-1 and L1D-2. A5 and A6 remain open for the earlier implementation and parity questions. The legacy-structure PL2 functional fixes in `records/landing_2026-12-29-l1d-pl2-functional-fixes.md` do not close any item below: the paired slice (PL2-1), CHI slices (PL2-2 to PL2-5), and timing slice (PL2-6) remain open.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| PL2-1 | B | open | none | PA and result timing | Apply [ADR-0006](adr/ADR-0006-pl2-load-resolution.md) to L1DCache, MMU direct lane, LSQ Parent, LoadUnit, LRQ, MergeBuffer, IQ, bridge and injection. Check no C3 on C0 refusal, fixed C3 after PL2 refusal, one demand per keep, late kills and variable returns. |
| PL2-2 | B | open | none | Inclusive peers | Apply [ADR-0007](adr/ADR-0007-pl2-inclusive-rnf.md) to ICache §§1, 3.3, 4, 6, L1DCache, CacheCtrl, RAR and StoreUnit. Validate stale-fill suppression and snoop progress under blocked drains. |
| PL2-3 | B | open | none | Walks and prefetch | Apply ADR-0007 to both MMU channels and I/D prefetchers. Fix refused A/D issue, check D-bit authority and test promotion and destination handling. |
| PL2-4 | B | open | none | Uncached ordering | Apply [ADR-0008](adr/ADR-0008-pl2-uncached-order.md) to the LSQ, PSQ, L1DCache, MMU and system bridge. Check spans, aliases, exclusives, fence cuts, reordered faults and overlapping IO. |
| PL2-5 | B | open | none | RN-F integration | Bind the platform map and CHI profile, validate the state and credit matrix, prove receive capacity and snoop progress, and cover lost reservations with full buffers. Preserve ADR-0003 parity fixtures. |
| PL2-6 | B | open | none | Timing and implementation | Map the 1RW RAMs, check tag fanout, local CAM timing and return routes at 8–10 FO4, measure prediction and buffer pressure, and check the CL model against PL2 §§2–7. |

## Two-taken frontend

The [approved architecture](records/landing_2026-12-29-fe-1-fe-5-frontend.md)
is in the consolidated specs. FE-1 through FE-5 remain open for
implementation and verification. FE-1 tracks dual Fetch and ICache
separately. FE-2 must also work with scalar Fetch.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| FE-1 | B | open | none | Fetch, FTQ, ICache and MMU | Implement the ruled dual-FT architecture in [adjudication_2026-12-29-fe-1-dual-ft-architecture.md](records/adjudication_2026-12-29-fe-1-dual-ft-architecture.md) with [banked Fetch C](records/adjudication_2026-12-29-fe-1-banked-fetch.md) and the [two-taken decision](records/adjudication_2026-12-29-fe-1-two-taken.md): `maxFetchReqPerCycle` in {1, 2} drives the version, FTQ pair entries with internal two-FT presentation, Fetch dual scheduler, dual fill and cross-boundary walk, banked ICache with `NumBanks` default 4, single miss allocation, TWB 8, ledger 8 per thread, both lanes on the granted thread, dual ITLB lookup in the dual version only. Allow one or two requests independently of BAC pairing. On a bank conflict or refusal, retain the unaccepted request without duplicating the first or replaying prediction. Keep [bandwidth controls](plans/bac-fetch-correction.md#fetch-bandwidth-study). Spec text landed 2026-12-29; slices 1-3 and ICache UVM landed. Remaining: composed dual enable. Verify partial acceptance, reversed replies, ordered assembly, faults and squash with outstanding requests, bank-conflict phase recovery, AB1-edge straddle, dual-fill pop counts, same-line coalescing and dual-miss parking. |
| FE-2 | B | open | none | BAC, BPU, FTQ and Fetch | Apply the [early FTQ decision](records/adjudication_2026-12-29-fe-2-early-ftq.md). Allow provisional requests and buffered replies. Require [confirmation at pop](records/adjudication_2026-12-29-fe-2-pop-confirmation.md) and a valid history row for each assembly fill. Apply [S5 allocation and forwarding](records/adjudication_2026-12-29-fe-2-s5-allocation.md). Test same-cycle pop, stalled Fetch, row reuse and checkpoint exhaustion. Check that early data or faults wait and use the final stamp. Match late results to live entries, preserve older work, cancel invalid requests and drain stale replies. Check both lanes, repeated overrides, FTQ full, redirects, stale stamps, faults and slot reuse. Support a single request port independently of FE-1. |
| FE-3 | B | open | none | BAC, BPU and RAS | Allow [one direct call in either lane](records/adjudication_2026-12-29-fe-3-paired-direct-call.md). Serialize two calls, returns and indirect transfers. Apply one push and RAS checkpoint per surviving call at S5. Apply [pending direct-call forwarding](records/adjudication_2026-12-29-fe-3-ras-forwarding.md) to scalar and paired calls. Wait behind an unresolved top without blocking older S5 work. Test nested calls, successive returns and recovery of the youngest surviving effect. Test both lane orders, partial finalization, cancellation, checkpoint exhaustion and retry. |
| FE-4 | B | open | none | BAC, BPU and BTB | Use a [lookahead paired BTB](records/adjudication_2026-12-29-fe-4-lookahead-paired-btb.md). Register a candidate from an earlier block for parallel lane prediction. Apply [D2](records/adjudication_2026-12-29-fe-4-d2-direction.md) with independent direction predictions, strong confidence and complete B fall-through support. Check suffix evidence and feedback on suppressed attempts. Check actual L1 capacity against BTBv2 §2. Validate leader, prefix, targets and context. Test scalar fallback, stalls, correction, eviction, refill, delayed feedback, stale candidates and consecutive pairs. Measure useful coverage, wrong hints and S1 timing. |
| FE-5 | B | open | none | BAC, BPU, TAGE-SC and FTQ | Implement [full A and sparse B validation](records/adjudication_2026-12-29-fe-5-sparse-validation.md). Keep both L2 BTB windows. Carry B's slot and result validity. Test S3 and S4 uncovering an unpredicted key, stale tokens, partial S5 transfer, scalar replay from B and training progress. Never fill missing counters with a default prediction. Verify composed TAGE geometry before measuring bandwidth. |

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

## LSQv2 deviation slices (DEV-S1 to DEV-S6)

Seeded 2026-12-30 from
`docs/records/adjudication_2026-12-30-lsqv2-deviation-grill.md`
and `docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`.
Rulings recorded, nothing implemented. Same-file slices
serialize in order.

| id | class | state | closing record | batch | issues |
|---|---|---|---|---|---|
| DEV-S1 | B | open | none | Cross-line low-first + STD completeness | Semi-auto (spec stands, V8; J3 vector arm). StoreUnit presentation swap, PSQ completeness query, STD park on partial chain scalar+vector. Hang regression test owed |
| DEV-S2 | B | open | none | `fs_idx` range identity, delete pc shadow | Semi-auto (ADR-0011). `rob_idx == base + uop_idx` inherit, delete pc latch/equality both sites |
| DEV-S3 | B | open | none | Delete `include_anchor` RAR arm | Semi-auto (remove unused; J1 rename surviving bit `boundary_prev`). No Commit interface change |
| DEV-S4 | B | open | none | DEV-07 coupled free mechanisms + spec guarantee fold | Human-ruled H1 collapse; semi-auto F1/F3/F4; J2 payload `(tid, fs_idx)`. Owner bit, last-surviving commit-release, squash-no-survivor free, bulk free deleted same slice, lossless delivery, alloc NACK, external callee deletion. Blocked by DEV-S2 |
| DEV-S5 | B | open | none | Pipeline matching (DEV-08) + spec lane/`alloc_slot` folds | Human-ruled H2/H3/H4. Sub-slices: MemIQ per-lane select, operand-read scalar/vector separation, lane backpressure/skid, `vec_busy`/cooldown deletion. Blocked by DEV-S4 (parent.rs serialize) |
| DEV-S6 | B | open | none | Sampled shadows C-M1 | Semi-auto (spec stands). Combinational `free_credits`, response equals admission. Blocked by DEV-S5 |
