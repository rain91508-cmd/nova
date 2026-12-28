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
Category B batches B8–B12, still open. Totals now: 132 open —
14 Category A (A2–A7), 118 Category B (111 at seeding, plus B13
added 2026-12-27 by M10-1 ruling, plus B14 added 2026-12-27 by
High-1 ruling, plus B15 added 2026-12-27 by High-2 ruling, plus
B16 added 2026-12-27 by High-3 ruling, plus B17 added
2026-12-27 by High-4 ruling, plus B18 added 2026-12-27 by
High-5 ruling, plus B19 added 2026-12-27 by High-6 ruling).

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

118 judgment carries: 89 batched by mechanism as grouped in the
source record, plus 22 from the A1 ruling in B8–B12, plus 1
M10-1 code gap in B13, plus 1 High-1 code fix in B14, plus 1
High-2 code fix in B15, plus 1 High-3 code fix in B16, plus 1
High-4 code fix in B17, plus 1
High-5 code fix in B18, plus 1 High-6 code fix in B19 (plan:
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
| B8 | B | open | none | BPU L2/TAGE transport | F15–F25 transport legs, F26 dual install + refusal counters |
| B9 | B | open | none | Predictor selection / parameter branches | F27 cpred type, F28 L2 type + TAGE checks, F29 knobs/validation, MM17 checkpoint-image ports, MM24 parameter branches |
| B10 | B | open | none | Geometry defaults (BPU) | MM10 composed BPU geometry below source defaults |
| B11 | B | open | none | Testbench geometry | unified parameter issue (ICache/L1D/PL2/ROB testbench geometry, store drain width) |
| B12 | B | open | none | Knob legs | lq F21, icache F7, MM20 RV64E, F42 knob leg |
| B13 | B | open | none | ICache flush fence code gap (M10-1) | Implement `flush_req_fence_form`/`flush_req_fence_scope` on Fetch→ICache flush and `mmu_fence` forward to MMU, drain-then-sweep, ack after fence completion. Spec normative per M10-1 ruling (b); code carries neither field |
| B14 | B | open | none | Fetch queue backpressure code fix (audit High-1, Fetch C1) | Queue capacity backpressures assembly; no entry drops on shared-queue-full. Spec normative per High-1 ruling (a); code drops entries. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C1 |
| B15 | B | open | none | Fetch squash-drain code fix (audit High-2, Fetch C2) | Squash cleanup orders before drain; squashed entries never drain to Decode in the squash cycle. Spec normative per High-2 ruling (a); code drains same-cycle. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C2 |
| B16 | B | open | none | Fetch straddle-fault seal code fix (audit High-3, Fetch C3) | Straddle fault seals once and enters `TrapPending`; fault never repeats. Spec normative per High-3 ruling (a); code has no seal. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` C3 |
| B17 | B | open | none | Fetch txn_id uniqueness code fix (audit High-4, Fetch P2) | `txn_id` globally unique across threads; ICache responses match owning thread, no broadcast aliasing at MaxThreads>1. Spec normative per High-4 ruling (a); code txn_id per-thread, responses broadcast. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` P2 |
| B18 | B | open | none | Fetch window shift/mask code fix (audit High-5, Fetch P5) | Window bytes shifted/masked from full-line storage; upper-half window reads its own half. Spec normative per High-5 ruling (a); code full-line storage, no window shift/mask, conditional on FT_SIZE < CacheBlkSize. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` P5 |
| B19 | B | open | none | Target-valid code fix (audit High-6, BACv2 H1) | Add `pred_target_valid` on BPredUnitv2→BACv2 response and `ftq_pred_target_valid` on FTQ insert/entry; BACv2 demotes taken terminal with valid 0; Fetch keys on valid, no zero sentinel. Spec normative per High-6 ruling (c); code has no valid bit and no demote. See `audit_2026-12-27-bac-icache-fetch-spec-vs-pymtl3.md` H1 |

## Spec migration — BAC v2, fetch, and ICache

Migration items are separate from the parity counts above,
except code gaps a migration ruling queues into Category B
(B13, B14, B15, B16, B17, B18, B19). The parity total is 132 open. M0 (dictionary, registry, Frontend
parent) is in `landing_2026-12-27-spec-migration-m0-frontend.md`.
M5 closure audit landed as partial. Residue split into
M6 (fact-once conform batch) and M7 (owner decisions).
The closure re-audit closes M1 to M5 with residue in M8.
A1 count note: the 22 moved issues enumerate 23 legs. The F42 knob
leg already stood in Category B batch B1. The leg is not a new move.
Totals hold at 132 open, 14 Category A, 118 Category B.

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
