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
Category B batches B8–B12, still open. Totals now: 171 open —
14 Category A (A2–A7), 157 Category B (111 at seeding, plus B13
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
2026-12-28 by branch-ownership ruling, plus B58 for the successor pointer).

## Category A — decisions (grill, in order)

| id | class | state | closing record | decision | gated issues |
|---|---|---|---|---|---|
| A1 | A | ruled | landing_2026-12-27-a1-configuration-parity.md + ADR-0003 | Configuration contract: ruled (b) parity to source defaults/testbench geometry — reduced composed configuration is a parity gap, not scope. 22 issues moved to B8–B12. | 22 issues: bpred F15–F29, MM10, MM17, MM20, MM24, unified parameter issue, lq F21, icache F7, F42 knob leg |
| A2 | A | open | none | Vector scope: ADR-0002 defers E4 core wiring; the legacy element walk now in the bridge has no per-element translation/fault. Revisit the deferral or rule the legacy path's contract. | H9/MM6, icache F5 leg |
| A3 | A | open | none | TLBI integration: who drives `tlbi_inv`, what is the sync condition, instantiate the controller or re-plan under spec §6.7 squash-uncommitted form? | H14/MM4 |
| A4 | A | open | none | MMU scope: implement L2-TLB read path, walk cache, two-stage walk, Q30(a) taxonomy — or delete the dead state and amend spec/header/Sail config to match? Evidence currently conflicts (consolidation record section 5). | H26, H27, H28, mmu F8, F9 |
| A5 | A | open | none | PL2 freshness contract: carry fresh-at-send / fresh-at-response, or rule stale acceptable where TSO permits? H22's drained-store case is not TSO-permitted either way. | H22, H23 |
| A6 | A | open | none | Cache adaptations: accept same-tick issue and CLEAN-suppression divergence as adaptations, or carry source phasing? | l1d F7, F9 |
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
| B3 | B | open | none | Caches | H21 before/with MM5 wiring, l1d F5/F6/F8/F10–F16 |
| B4 | B | open | none | MMU | H24, H25 to spec intent, mmu F6/F7/F10–F13 |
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
| B24 | B | open | none | ICache parked-priority and victim-at-allocation code fix (audit ICache F17, timing) | Parked translation-miss requests resolve before new responses, depth-1 resolution skid bounds wait; cache-miss victim way determined at allocation and stored in miss entry, fill uses stored way with coalesce/epoch guard. Spec normative per F17 ruling (a); code one resolution per cycle, head-of-line starvation, victim chosen at fill. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` F17 |
| B25 | B | open | none | BACv2 dead is_call and drain deletion code fix (audit BAC M4/L4, interface) | Delete dead `is_call` chain (`BPUSquashReq.bpu_squash_is_call`, both BAC producer arms, `dec_bpu_is_call` and its decode/frontend producers) and callerless BAC `drain_complete()` wrapper; call identity from `branch_type`, `bpu_drain_complete(tid)` stands as caller port, `bpu_squash_is_uncond` not in scope. Spec normative per interface BAC landing; code carries dead field and wrapper. See `landing_2026-12-27-interface-bac.md` M4/L4 |
| B26 | B | open | none | BACv2 absent-anchor encoding code fix (audit BAC M8, interface) | `bc_bb_idx` and `dec_bpu_bb_idx` Optional, default None, serializer preserves None unmasked, same form on backward bus, decode no-squash arms set None not 0; row 0 never states absence, BAC assert fails absent anchor. Spec normative per interface BAC landing; code defaults 0 and absent -1 serializes to 255. See `landing_2026-12-27-interface-bac.md` M8 |
| B27 | B | open | none | ICache request-size default code fix (audit ICache F3, interface) | Request-size default and `from_dict` default become `P.FtSize`; block-test whole-line legs re-base to window sizes, two-width coalesce leg uses two window widths; `_extract_window` range aligns to field. Spec normative per interface ICache landing, byte count at most `FT_SIZE`; code default whole line exceeds field width. See `landing_2026-12-27-interface-icache.md` F3 |
| B28 | B | open | none | ICache width-enforcement code fix (audit ICache F5, interface) | Masks or declared widths at serialization boundary for every field in ICache spec section 3, and `cfg_fault_width` default 16; no behavior change for in-range values. Spec widths normative per interface ICache landing; code plain ints serialize unmasked and fault width defaults 8. See `landing_2026-12-27-interface-icache.md` F5 |
| B29 | B | open | none | ICache memory-data and dead-ready code fix (audit ICache F7, interface) | `mem_resp_data` carries full line (`_uLine` mask and declared line width, response form); dead ready data fields leave fetch and translation dataclasses and call sites, ready stands as `rdy()` mechanism only. Spec normative per interface ICache landing; code truncates line data on round-trip and carries unread ready fields. See `landing_2026-12-27-interface-icache.md` F7 |
| B30 | B | open | none | ICache stale VIVT interface deletion code fix (audit ICache F8, interface) | Delete `icache_itlb_ifc.py` with v1 `ICacheCL` retirement, block-test imports included; `txn_id`-keyed translation port stands, no miss-entry identity on translation ports. Spec normative per interface ICache landing; stale file has no v2 consumer. See `landing_2026-12-27-interface-icache.md` F8 |
| B31 | B | open | none | Fetch operation-class code fix (interface Q-IF1) | Remove Fetch operation-class assignment or align its map with Decode map, and widen class mask to `0x7F` in `fetch_decode_ifc.py`, `decode_rename_ifc.py`, and `rename_types.py`; one Decode encoding, values 0 to 70, width 7. Spec normative per interface Fetch landing; code Fetch map has no reader and mask truncates classes 32 to 70. See `landing_2026-12-27-interface-fetch.md` I1/Q-IF1 |
| B32 | B | open | none | Fetch occupancy and fd_tid deletion code fix (interface Q-IF2+Q-IF3) | Delete `fd_tid_count`, `fd_tid_not_full`, and `fd_tid` from `FetchToDecodeReq` and drain build, with one test fixture; split selection fields out of beat type so one dataclass carries one direction. Occupancy query and beat `fd_tid_not_empty` stand. Spec normative per interface Fetch landing; code fields have no consumer. See `landing_2026-12-27-interface-fetch.md` I3/I4/Q-IF2/Q-IF3 |
| B33 | B | open | none | Fetch internal-interface dead-field deletion code fix (interface Q-IF4) | Delete dead and prohibited fields from `PerThreadFetchTickResp` and `PerThreadFetchTickReq` with producers: state mirrors, position and translation fields, `pt_new_predicted_branch`, `pt_dyninsts`, `pt_status_change`, tick-request `pt_interrupt_pending`; serialized shape changes. Spec section 3.6 live fields only per interface Fetch landing; code fields have producer and no consumer. See `landing_2026-12-27-interface-fetch.md` I5/Q-IF4 |

| B34 | B | open | none | Fetch dead parameter deletion code fix (audit Fetch P3/P4, parameter) | Delete `FetchCfg.ft_size` (request size is `FT_SIZE`), Fetch-leg `cache_blk_size` chain, dead `fetch_buffer_size` chain, and Fetch-leg `initial_pc`; `inst_size` fixed 4 at consumers. Spec homes BACv2 `FT_SIZE` and ICache `CacheLineWidth` per parameter Fetch landing; code knobs have no live consumer or desync geometry. See `landing_2026-12-27-parameter-fetch.md` P3/P4 |
| B35 | B | open | none | BACv2 clear_states companion-hold code fix (audit BAC M1, contradiction) | `clear_states(tid, committed_pc)` clears companion hold with its entry; census holds after clear. Spec normative per contradiction M1 ruling (a); code leaves hold, census breaks. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` M1 |
| B36 | B | open | none | BACv2 malformed training presentation code fix (audit BAC L6, contradiction) | Occupied `train_presentation` slot for the thread asserts a present resolve with `bc_resolve_valid` set before census intake; malformed occupied slot fails the run, never skips outside the training census. Spec normative per contradiction-batch L6 verdict; code `continue`s silently at `bac_v2_cl.py:1280-1281`. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` L6 |
| B37 | B | open | none | BACv2 invalid predict response and windows_in_flight underflow code fix (audit BAC L11, contradiction) | Predict response asserts present and (`valid` or `hist_full`); reject/retry only on `hist_full` encoding, any other invalid response fails the run, provisional leg included. Finalized consume asserts `windows_in_flight > 0` before decrement; underflow fails the run, never saturates. Spec normative per contradiction-batch L11 verdict; code folds invalid into reject at `bac_v2_cl.py:1890-1895` and saturates count at `bac_v2_cl.py:1179-1180`. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` L11 |
| B38 | B | open | none | ICache reserved txn_id rejection code fix (audit ICache F13, contradiction) | A fetch presentation carrying the reserved all-ones `txn_id` is rejected without acceptance, translation, or response, and the pending slot clears so the next legal request proceeds; no port wedge. Remove the unreachable assert and correct the ready comment. Spec normative per contradiction-batch F13 verdict; code buffers the reserved request and never clears it, wedging the port. Test: reserved presentation, then a legal request completes. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` F13 |
| B39 | B | open | none | ICache range-flush exact invalidation code fix (audit ICache F14, contradiction) | Form 2 invalidates exactly the lines intersecting [`flush_req_vaddr`, `flush_req_vaddr_end`) at any legal geometry (`IndexWidth + BlockOffsetWidth <= PageOffsetWidth`), not only the page-base tag across sets; empty range is a no-op. Spec normative per contradiction-batch F14 verdict; code matches one page-base physical tag, so at parity geometry only the first 256 B of each page invalidates and partial pages over-invalidate. Tests: lines at page offsets 0x100 and 0xF00, partial-page range, page-aligned exclusive end, empty range. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` F14 |
| B40 | B | open | none | ICache parked-entry flush epoch code fix (audit ICache F15, contradiction) | A parked entry accepted before a flush carries its acceptance epoch; once the epoch increments it does not hit, coalesce, allocate, or install on its pre-flush translation, and it retranslates (fresh permission and physical address) after the flush returns to idle before resolving. Ack still waits miss-entry drain only. Spec normative per contradiction-batch F15 verdict; code stamps allocation with the current epoch, so pre-flush parked entries install as new-epoch on a stale translation. B13 fence fields are separate. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` F15 |
| B41 | B | open | none | ICache memory-fetch issued-on-send code fix (audit ICache F19, contradiction) | A miss entry is marked issued only when the memory fetch is actually sent; while `mem_req_ready` is low the fetch stays pending and retries, never dropped. Use or delete the dead `_next_mem_req_sent` wire. Spec normative per contradiction-batch F19 verdict; code commits the issued flag from the issue stage, so ready falling before the forward stage loses the fetch and its waiters. Test: ready falls between issue and forward, fetch still sends exactly once. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` F19 |
| B42 | B | open | none | Fetch clear_states re-arm and leftover code fix (audit Fetch C4, contradiction) | `clear_states(tid)` raises the standing cursor re-arm and clears fault seal, and held-fault stage state; status and assembly pointer stay untouched. Spec normative per contradiction-batch C4 verdict; code destroys the ledger with no re-arm and leaves seal/held state. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C4 |
| B43 | B | open | none | Fetch head-response status guard code fix (audit Fetch C5, contradiction) | Fault-free head response sets `IcacheAccessComplete` from `Running` only; `TrapPending`, `Idle`, and `Squashing` stand. Spec normative per contradiction-batch C5 verdict; code overwrites any status and resumes to `Running`. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C5 |
| B44 | B | open | none | Fetch ready-drop hold code fix (audit Fetch C7, contradiction) | Pop, advance, reset, and decode beat hold until `rdy()` accepts; no beat drains from the queue before acceptance. Spec normative per contradiction-batch C7 verdict; code clears pending flags each cycle and drops all four on not-ready. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C7 |
| B45 | B | open | none | Fetch duplicate-response guard code fix (audit Fetch C8, contradiction) | Response records in an `Allocated` entry only; duplicate response for a `DataValid` entry does nothing and wakes nothing. Spec normative per contradiction-batch C8 verdict; code overwrites data/fault and re-wakes. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C8 |
| B46 | B | open | none | Fetch dead parked-fault arm deletion code fix (audit Fetch C6, contradiction) | Delete the unreachable parked-fault delivery arm and its fault-pending state; the live stage-hold form is the contract: fault waits in its stage stamp, walk surfaces it when the queue has room, full stage stamp, `TrapPending` and seal at surfacing. Spec conformed per C6 ruling (a); code fault-pending valid is never set, arm cannot execute. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C6 |
| B47 | B | open | none | BACv2 dead global-status and num_taken deletion code fix (audit BAC L8, spec-ahead) | Delete callerless update_bac_status and dead num_taken local; spec removes global Active/Inactive state and _num_taken, per-thread bacStatus stands. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` L8 |
| B48 | B | open | none | ICache multi-response bypass deletion code fix (audit ICache F11, code-ahead) | Response send delivers at most one response per cycle; cap empty-ring bypass at one forwarded response and ring the rest in PyMTL3 and Nova Rust. Spec states response ring and one-per-cycle delivery. See audit F11 |
| B49 | B | open | none | ICache unspecified-input refusal code fix (audit ICache F20, code-ahead) | Flush form 3, unknown-identity translation response, and flush-identity response outside translate stage assert instead of aliasing/dropping/moving flush FSM. Spec states protocol violations. See audit F20 |
| B50 | B | open | none | Fetch macroop/delayedCommit/quiesce/issuePipelined deletion code fix (audit Fetch S1, spec-ahead) | Delete hard-False macroop chain, delayed_commit state, QuiescePending/wake (encoding 6 hole), test pokes. Spec conformed; re-add only on macroop/quiesce ruling. See audit S1 |
| B51 | B | open | none | Fetch full-decode deletion code fix (audit Fetch A1/S2, code-ahead) | Delete Fetch op_class/num_srcs/num_dests/is_nop/can_issue decode; Decode overwrites before read and owns them. Branch leg conformed 2026-12-28: keep narrow direct-control pre-decode for the control-miss resteer (Fetch §4.7); Decode owns branch facts for target, type, discontinuity, and indirect correction. See audit A1/S2 |
| B52 | B | open | none | Fetch stalls.decode deletion code fix (audit Fetch S3, spec-ahead) | Delete StallFlags state, priority-1 arm, reader gates; queue capacity only backpressure. No writer set flag. See audit S3 |
| B53 | B | open | none | Fetch fault-seal counter code fix (audit Fetch S4, spec-ahead) | Add fetch_fault_seal_cycles to Nova Fetch, narrow valid-stamped-AB0 definition. PyMTL3 already counts this form. See audit S4 |
| B54 | B | open | none | Fetch bundle dead-field deletion code fix (audit Fetch A3, code-ahead) | Delete fd_inst_slot/is_member/squashed and Decode squashed-skip arm; re-witness attach tests. Live fields stated in Fetch spec. See audit A3 |
| B55 | B | open | none | Fetch dead/debug state deletion code fix (audit Fetch A4, code-ahead) | Delete _buffer_hit, globalStatus state, wroteToTimeBuffer, _state_num_inst copy, is_drained query with tests. Perf counters testbench-only. See audit A4 |
| B56 | B | open | none | BACv2 deactivate deletion code fix (audit BAC M7, code-ahead) | Delete deactivate_thread_ifc port, deactivate leg, and its test; no production caller exists and the leg resurrects the thread at PC 0. Spec removes deactivate per M7 ruling (a); SMT thread lifecycle re-adds only under A7 ruling. See audit M7 |
| B57 | B | open | none | Fetch pre-decode control-miss resteer code fix (audit Fetch S2/A1, branch ownership) | Implement narrow direct-control pre-decode detect and registered resteer bundle to BACv2: direct control with no member record resteers to the direct target next cycle; taken exit with no control instruction resteers to fall-through. No target check in pre-decode. Decode owns target mismatch, branch type, discontinuity, and indirect correction. Spec normative per 2026-12-28 branch-ownership ruling; code pre-decodes branch facts and acts on none. See audit S2/A1. Include boundary replay, L1/L2 suppression through retry and the optional targeted clear. Verify winner arbitration, retained queue prefix, cleanup and resolve-only installs. Nova portion landed and gate-verified in `landing_2026-12-28-nova-bac-fetch-l1.md` and `landing_2026-12-28-frontend-l2-seams.md`; PyMTL3 parity remains open. |
| B58 | B | open | none | Fetch successor pointer | Apply Fetch §4.1 on shift. A taken branch at the window edge must seat the successor at its own start slot. Translate only after actual tail consumption. Test aligned and interior targets, delayed and staged. |

The [Nova BACv2 and Fetch implementation record](records/landing_2026-12-28-nova-bac-fetch-l1.md)
tracks the verified L1 Ratchet changes for the BACv2 and Fetch items
above. B57 still includes the L2 finalize, retry and cross-level clear
work. Rows that also cover PyMTL3 retain their source scope.

## Spec migration — BAC v2, fetch, and ICache

Migration items are separate from the parity counts above,
except code gaps a migration ruling queues into Category B
(B13, B14, B15, B16, B17, B18, B19, B20, B21, B22, B23, B24,
B25, B26, B27, B28, B29, B30, B31, B32, B33, B34, B35, B36,
B37–B58). The parity
total is 171 open. M0 (dictionary, registry, Frontend
parent) is in `landing_2026-12-27-spec-migration-m0-frontend.md`.
M5 closure audit landed as partial. Residue split into
M6 (fact-once conform batch) and M7 (owner decisions).
The closure re-audit closes M1 to M5 with residue in M8.
A1 count note: the 22 moved issues enumerate 23 legs. The F42 knob
leg already stood in Category B batch B1. The leg is not a new move.
Totals hold at 171 open, 14 Category A, 157 Category B.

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
