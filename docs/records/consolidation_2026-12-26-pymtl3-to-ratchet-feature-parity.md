---
kind: consolidation
date: 2026-12-26
topic: pymtl3-to-ratchet-feature-parity
queue-id: none
blocks: []
supersedes: [audit_2026-12-26-pymtl3-to-ratchet-feature-parity-GLM5.3Flash.md, audit_2026-12-26-pymtl3-to-ratchet-feature-parity-MiniMaxM4.md]
---

# PyMTL3 to Ratchet CL feature parity — consolidated validation of two audits

Status: **findings only — no decision taken, no code changed.** This record
re-verifies every finding of the two superseded audits against current code
and queues the residue. It does not establish parity.

## Baseline and method

- Audits consolidated: the GLM5.3Flash audit (per-group ledgers, unified
  29 High / 61 Medium / 35 Low as stated) and the MiniMax-M4 audit
  (inventory diff, 27 findings: 11 High / 11 Medium / 5 Low). Both were
  baselined at nova `d0e56f4` against the pyo3 snapshot `539475dd` held in
  the nova-docs repository (`pyo3/pymtl3/`).
- Re-verification baseline: nova `439f6cc` (26 commits past `d0e56f4`),
  same pyo3 snapshot as source. Every unified issue below was re-checked
  first-hand against current target code and source code, in seven
  clusters (frontend/bpred, LSQ high, LSQ medium/low, caches, MMU/TLB,
  commit/ISA/icache-decode, parameters + ruled-record sweep), with
  coordinator spot-checks of headline verdicts. Static reading only: no
  build, no elaboration, no simulation was run for this consolidation, so
  nothing here is runtime evidence and no suite result is claimed.
- Classification: still-valid / partial (residue named) / fixed-since-
  baseline (fixing commit cited) / invalid (premise wrong, evidence) /
  already-ruled (ADR, landing record, or spec settles the mechanism) /
  duplicate (same defect as another unified issue). Queue class:
  Category A = design/function/scope decision no ruling settles, routes
  to grill one at a time; Category B = judgment carry under the parity
  contract and existing rulings, lands in batches.
- Path convention: source paths relative to `pyo3/pymtl3/` in nova-docs,
  target paths relative to the nova repository root.

### Evidence-of-record gap

The seven per-group ledgers the GLM audit cites as its evidence of record
(under a `reviews/pymtl3_to_ratchet_feature_audit_2026-12-26/` directory
in nova-docs) **do not exist in either repository** at this baseline.
GLM row-level citations are therefore not reproducible from the record;
its findings were re-derived from the consolidated one-liners plus
first-hand source/target reads. Where a one-liner names only a class
(diagnostic asserts, debug hooks), the class was verified but the exact
per-ID mechanism split is unverifiable and is flagged per row. Such rows
must not land as separate items until the ledgers are recovered or the
rows are re-derived.

### Count reconciliation (defects in the audit evidence, flagged not fixed)

- GLM states 142 findings (36 High / 71 Medium / 35 Low) unified to
  29 / 61 / 35. Enumeration of its own findings sections gives 29 High
  and 61 Medium unified issues, but only **32 Low** issues are enumerated
  in its Low section; 3 stated Low findings are never named and cannot
  be verified — they are carried below as unverifiable/withdrawn pending
  the ledgers. Constituent counts also do not reconcile: the 29 High
  issues name 42 ledger findings (stated 36) and the 61 Medium issues
  name 65 constituents (stated 71). The unified-issue counts below are
  the enumerated ones.
- MiniMax 27 findings deduplicate into the GLM set as: 10 duplicates
  (MM1, MM4, MM6, MM7, MM8, MM9, MM11, MM12, MM19, MM22) and 17 issues
  with no GLM counterpart. Unified total: 122 enumerated GLM issues +
  17 MiniMax-only issues + 3 unenumerated GLM Low = **142**.

## Headline tally at `439f6cc`

| Class | Count |
|---|---|
| Still-valid | 85 |
| Partial (residue named) | 40 |
| Fixed since baseline | 5 |
| Already-ruled / superseded by ruling | 6 |
| Invalid (premise wrong) | 3 |
| Unverifiable (unenumerated, ledger absent) | 3 |
| **Total unified issues** | **142** |

85 + 40 + 5 + 6 + 3 + 3 = 142. Of the 125 still-valid/partial issues,
**36 are Category A** (gated by 7 grouped decisions, section 6) and
**89 are Category B**. Parity is not established: 125 issues remain open,
39 source blocks still have no per-unit ledger (section 5), and behavior
inside port-parity blocks remains unverified.

What changed since the audit baseline, in one paragraph: the LSQv1
blocks (`lq_core`, `sq_store`, `lsq_parent`, `store_set`) were retired
and the LSQv2 subsystem cut over (`d4a106b`, merge `0d0cc7c`), which
fixed or re-based most LSQ High findings; interrupt injection was
implemented (`aa85c2b`/`01d1bc0`), closing GLM H29. The frontend/bpred,
cache, and MMU files are essentially unchanged since `d0e56f4`, so
findings there stand as audited. One structural fact governs every LSQ
verdict: the core-visible LSQ is the bridge
(`src/cl/lsq_v2/core_adapter.rs`), while the 13-component spec subsystem
is instantiated with its external outputs sunk to no-ops
(`core_adapter.rs:2349-2361`) and its insert callers bound but never
called. "The subsystem has it" is residue, not carriage, until the
bridge is replaced by subsystem wiring.

## 1. Disagreement between the audits

- **Coverage shape.** GLM ledgered 7 groups per-unit (842 units) and
  explicitly did not audit 39 source files. MiniMax inventory-diffed all
  live blocks at port level and claimed interface carriage for ~20 blocks
  with behavior explicitly UNVERIFIED. These do not contradict: where
  both looked (caches, MMU), MiniMax port parity verified first-hand and
  GLM behavioral partials live inside those ports — exactly the gap
  MiniMax flagged. MiniMax section 3 must not be quoted as parity
  evidence for any block.
- **Severity disagreements.** Resolve-training: GLM Medium (bpred F3),
  MiniMax High (MM1) — MiniMax is right; no correctly-predicted branch
  trains. Forward-progress detector: GLM Low (bpred F32), MiniMax High
  (MM9) — the code is diagnostic-only (Low as code) but it is the
  deadlock detector for the release-strand class; both facts recorded,
  counted once at Low.
- **What each missed.** GLM missed the commit-side surface MiniMax
  caught (MM13–MM15, MM26 — of which MM13 proved invalid) and the
  composed-geometry divergence in the dark default (MM10). MiniMax
  missed nearly all intra-block behavior GLM ledgered (release walk,
  GHR repair, PL2 freshness, MMU drop paths, violation CAM filters).
  Neither audited behavior inside ROB/IQ/ReadOperand/FUPool/CSRFile/
  rename/dispatch/fetch/commit beyond the items listed.
- **Invalid findings.** Three MiniMax items do not survive re-check:
  MM13 (`can_commit` clear was removed in the source itself,
  `o3/commit_cl.py:2715-2719`; dead port both sides), MM23 (the FTQ
  query is a deleted v1 stub that raises in the source,
  `o3/ftq_cl.py:755-771` — absence is parity; `storage_manager.depth`
  is a const generic in the target, compile-time equivalent), and MM27
  (environment, correctly dispositioned ENV-NOT-CARRIED by its own
  audit; not a CL-parity finding). One GLM premise is wrong in part:
  H25's source parking state is dead code (section 4, MMU).

## 2. Already-ruled scope (checked by mechanism, not title)

- **LSQv2 supersedes the pyo3 LSQ.** ADR-0002 + LSQv2 spec set +
  landing records: memory-ordering parity is now judged against the
  LSQv2 spec, not the pyo3 LSQ blocks. Reduced LSQ geometry in the
  composed core (Minimal tier, VLQ 24 / VSQ 32) is ruled, not a defect.
  No equivalent ruling exists for BPU, cache, or ROB geometry.
- **Vector E4 core wiring deferred** (ADR-0002): GLM H9 / MM6 is a
  deferred-scope item, not an unruled gap; revisiting it is Category A.
- **Sail ISA replacement**: pyisa decode/compute non-parity is
  ISA-EXPECTED and ruled (README, Sail gate records; ADR-0001's
  mechanism is superseded by the Sail route, its frozen-pyo3 principle
  survives). GLM icache F10 closes under this.
- **Not ruled anywhere** in ADR/records/plans/README: non-LSQ config
  contract, TLBI integration architecture, MMU two-stage/L2-TLB/Q30a
  scope, perf-counter registry, parameter-branch config space.

## 3. Frontend / branch prediction

No bpred file changed since `d0e56f4`; nothing here is fixed or ruled.
`S=` `o3/bpred_unit_v2_cl.py`, `T=` `src/cl/bpred_unit_v2.rs`,
`BAC=` `src/cl/bac_v2.rs`, `FE=` `src/cl/frontend.rs`. Config-scope
items (absent configuration space; source default `L2Enable=False`,
`o3/params.py:260`) are marked (cfg) and queue under decision A1.

| ID | Verdict | Evidence | Cat |
|---|---|---|---|
| H1 Step-4b demote absent, BAC steers to PC 0 | still-valid, High | S:3043-3065 demotes terminal with `pred_target==0`; T:678-749 emits it, BAC:424-455 steers `bac_pc` to `pred_target` | B |
| H2 commit release frees squash anchor early | still-valid, High | S:5599-5657 latch row survives; T:348-403 frees head..=target inclusive | B |
| bpred F3 resolve training absent (=MM1) | still-valid, **High** (upgraded) | S:4967+ `_do_resolve` only training site, D6 filter S:5030-5060; T:450-492 trains only in corrective; resolve events discarded `src/cl/iew.rs:314`; no `BranchResolve` in `src/` | B |
| F4 release unbounded/event-driven, no budget/assert | still-valid | S:5599-5725; T:348-403 | B |
| F5 row/checkpoint release not atomic | still-valid | S:5689-5725 gated on `rdy()`; T:359-385 skips non-ready sub-calls, frees row | B |
| F6 absent-anchor squash does not re-arm ANB | still-valid | S:5258-5318; T:413 no state change; `bb_idx: usize` cannot express absence | B |
| F7 GHR repair one bit short, unconditional terminal | still-valid | S:2057-2068; T:470-475 extra shift only for conditional | B |
| F8 GHR fallback 0, no I1 counter | still-valid | S:5328-5345; T:457-463 | B |
| F9 RAS/iPred `squash_to` unconditional clear-all | still-valid | S:~5428-5435; T:423-437 with `None` anchors | B |
| F10 iPred correct requires taken + allocated ckpt | still-valid | S:~5480-5495; T:502-514 | B |
| F11 counter write in corrective, no D6 (half of F3) | still-valid | S:5346-5349; T:450-456 | B |
| F12 predict response +1 cycle (registered slot) | still-valid | S:3199-3220 synchronous; BAC:234-237,412-455 | B |
| F13 `hist_full` ignores checkpoint alloc readiness | still-valid | S:2254-2267; T:580-610 bare row on alloc-not-ready | B |
| F14 branch-less FT overwrites `ft_wbase`/`ft_bitmap` | still-valid | S:2833-2915; T:624,722,741 | B |
| F15–F25 L2 transport legs (accept/ring/finalize/vet/retry/probe/fill/skid/void/ftq-full/TAGE) (=MM12) | still-valid (cfg) | S:3222,3260+,3843,3412,3716,2211,3331,4558,4339,4364,849-902; absent in T/BAC/FE; `tage_v2.rs` never instantiated FE:249-273 | A1 |
| F26 atomic dual BTB install + refusal counters | partial (cfg) | S:543-700 only under `cfg_l2_enable`; T:481-492 single install correct for dark default, no counters | A1 |
| F27 `cfg_cpred_type` fixed gshare | still-valid (cfg) | S:195,766-810; FE:214,256-259 hard-wires gshare, bimodal unbound | A1 |
| F28 `cfg_cpred_l2_type` + TAGE checks absent | still-valid (cfg) | S:202,302-341,848-902; absent | A1 |
| F29 `cfg_l2_enable` knobs/validation absent | still-valid (cfg) | S:379-429; no knobs in `src/cl/params.rs` | A1 |
| F30 pending-slot drain order unwitnessed | partial (UNVERIFIED stands) | T:197-203 class-less bypass slots, fixed order, no `order_before` witness | B |
| F31,F33,F34,F35,F36,F40 diagnostic asserts/shadow checkers | still-valid as class; per-ID split unverifiable (ledger absent) | S:47 asserts + `assert_should_never_fire` S:7027+; T:263 construct assert only | B |
| F32 forward-progress detector absent (=MM9) | still-valid, Low | S:5726+, queries S:1559-1587, `o3/o3_core_cl.py:392-395`; none in T/BAC; `rob.rs` inflight query unbound | B |
| F39 perf counters (3 of ~48) | still-valid, Low | S:7140-7286; T:189-193 | B |
| F41 terminal mux/checkpoint residue | partial, Low | S:2995-3042; T:678-720 order + `Some(..)` ckpt on empty/miss, bogus `bb_idx=0`, `update_hist` dropped if not ready T:670-673, window-key shape | B |
| F42 squash response discarded, counters, advance-front, knobs | partial, Low | BAC:240-243,548; T:545; `cpred_advance_front_req` unbound FE:306-314; knobs hard-coded FE:213-216 (cfg leg) | B/A1 |
| MM10 composed BPU geometry below source defaults | still-valid (cfg), High | `o3/bac_v2_cl.py:195-238`, `o3/params.py:292-313` hist32/GHR20/4096 ctrs/RAS32/iPred64/banks16; `src/cl/o3_core.rs:36`, FE:206-216 hist16/GHR10/256/RAS16/iPred16/banks2/train-buf1. BTB geometry matches | A1 |
| MM16 BAC train buffer/companion/books + control ports | still-valid | `o3/bac_v2_cl.py:257-441`; BAC:144-208 state only | B (transport books A1) |
| MM17 checkpoint-image sharing + cPred/RAS/iPred ports | still-valid | S:838-844,1811-1875; T:210-253 caller set has none | A1 (advance-front leg B, =F42) |

H2+F4+F5 are one mechanism (catch-up walk) with three residues; land
together. F3/F11/MM16 are one resolve-training carry.

## 4. LSQ (judged on bridge + wiring; subsystem sunk)

| ID | Verdict | Evidence | Cat |
|---|---|---|---|
| H3 AMO forwarding self-match | **fixed** `e55684d` (+cutover `d4a106b`) | `core_adapter.rs:1017-1019` own-SQ skip; AMO blocked by older stores | — |
| H4 SC success has no LR program-order test | still-valid, High | Bridge `core_adapter.rs:1508-1515` granule+rob-inequality only; younger LR overwrites `:2061-2071`; spec §6.3a rules the verdict; dead subsystem `store_unit.rs:538-541` does it right | B |
| H5 reservation clears | **fixed/ruled** | Snoop leg wired `o3_cpu.rs:573-575`, bridge clears `core_adapter.rs:1559-1570` (`d4a106b`); AMO-writeback clear ruled out by spec §6.3a closed mutator list | — |
| H6 store-fault entry never completed | partial | Fault resp + head pop exist `core_adapter.rs:1455-1470,2186-2192`; residue: pop gated on `can_wb`, resp droppable on not-ready (=H8) | B |
| H7 split/unaligned two-fragment accesses | partial | Bridge frag translate/merge/dedup `core_adapter.rs:318-337,864-978,1145-1157,1407-1470` (`d4a106b`,`1b51b91`,`e55684d`); residue: second leg dropped if not ready yet marked issued (hang), split load never forwards | B |
| H8 one-shot completions dropped when consumer not ready | partial, High residue | Dropped-but-marked: fault resp, dcache resp, forward hit, vec resp, squashed `fu_real_complete` (`core_adapter.rs:830,902,1100,1190,1377,1422,1445,1463`); source retries until delivered `o3/sq_store_cl.py` L2710-2793 | B |
| H9 vector LSU channel (=MM6) | partial, ADR-deferred | Legacy element walk wired `iew.rs:719-720` to bridge; residue: precomputed addresses, no per-element translation/fault, no segment/fof/vstart, spec E4 only in sunk subsystem | A2 |
| H10 squashed/predicated execute bypass | partial (predicated ruled out by spec) | Squashed load/store get at most `fu_real_complete` `core_adapter.rs:829-832,898-904`; no squashed execute resp / force-complete / pair-kill; whether WriteBack still needs the resp is unverified (needs trace) | B |
| H11 StoreSet never functions | still-valid (core), High | Bridge has no StoreSet, insert carries no ssid; subsystem alloc/training bound but check never called, dep flags hard-false `parent.rs:1552,1588,1838-1840` | B |
| H12 backward-bus LSQ term (=MM7+MM8+MM22 legs) | partial, High | `IEWBackwardContrib{dispatch,iq}` only `types.rs:4095-4097`; rename sees constants `[32;NT]` `o3_control.rs:59-60`; bridge free-count callees unbound; `has_stores_to_wb`/`sbuf_empty` unconsumed — fence can retire before sbuf drains (no gate found). Mitigation: dispatch insert `rdy` is a real capacity gate | B |
| H13 insert capacity guard | partial (fixed at NT=1) | Bridge insert `rdy` `core_adapter.rs:703,714`, dispatch stalls; residue: `rdy` reads thread-0 counts for any tid | B |
| H14 TLBI/snoop reaches LSQ (=MM4) | partial | Snoop fixed in E1 form (`d4a106b`); TLBI absent core-wide, controller never instantiated, subsystem `tlbi_sync_comp` asserts immediately (false-positive) `parent.rs:881-924`; spec §6.7 rules squash-uncommitted form | A3 |
| H15 deferred-violation repair | partial (covered by alternative) | No callee; issue-gate + RAW scan at store-translate cover it; residue = H18 filter | B |
| H16 trap-carrier LSQ release | **already-ruled/fixed by boundary** | Commit trap squash boundary `commit.rs:587-594` + bridge suffix kill releases carrier; residue: a `can_wb` SQ carrier would survive (no such fault path identified) | — |
| H17 load-on-load violation scan | partial | RAR scan exists `core_adapter.rs:2088-2119`; residue: `pc+4` assumes 4-byte insn (RVC wrong), same-line only, no min-seqnum guard | B |
| H18 violation CAM drops translated-not-issued; strictly-ordered not skipped | partial | RAW scan requires issued/executed `core_adapter.rs:1972`; mitigated by issue-gate; spurious violations possible | B |
| H19 L1/L2 speculation slots | partial (leak invalid, feature absent) | No spec slots in bridge, early-complete caller bound never fired — nothing to leak; early wakeup absent (perf) | B |
| H20 strictly-ordered load hold | still-valid | Field dropped at insert latch; no commit-head hold; spec LoadUnit rules the hold | B |
| MM3 residue: nonSpec IQ fanout | partial | LSQ leg exists `commit.rs:857-858` to bridge; IQ fanout absent, mem-IQ stub empty, no float/branch/vector callers | B |
| MM5 VIPT VA-probe path unwired, DTLBProbe not in core | still-valid, High | L1D probe callees exist undriven `l1dcache.rs:609-619`, resp drained `o3_cpu.rs:364`; subsystem probe outputs sunk; ADR-0002 placement claim not realized | B |
| MM18 residue: `dcache_resp_stall` absent | partial | Rest decomposes into H5/H10/H14/H15/H19; bridge resp callee always-ready, batch overflow semantics unverified | B |
| sq F7 can_wb squash credit/sticky | already-ruled | Spec: `squash ∩ canWB = ∅` always; adapter exempts can_wb | — |
| sq F8 non_spec park | **fixed** `d4a106b` | SC resp gated on release, fence pops at can_wb | — |
| sq F13 same-cycle callee vs forward visibility | still-valid | Bypass pendings read same cycle; forwarding reads committed state, visible next cycle | B |
| lq F9 violator re-fire until ack | already-ruled | Spec mandates sticky+ack; IEW oldest-wins + commit ack verified | — |
| lq F10 D-cache arbitration order | already-ruled | Spec abolishes v1 ReExec; snoop is RAR-mark only | — |
| lq F13/F15 spec-slot cancel / push timing (=H19) | partial | Mechanism absent in composed core; timing moot until built | B |
| lq F14 force_complete (=H10) | partial | Squashed exec: fu_real only, no resp/completed mark | B |
| lq F16 dcache_resp same-cycle vs FIFO | still-valid | Source FIFO-staged next cycle; bridge consumes+emits same cycle | B |
| lq F17 commit hold / oldest-unscanned watermark | partial (stronger) | No watermark/hold at all; popped load invisible to later older-store scan | B |
| lsq F11 acquire barrier disable | already-ruled | Spec records ROB-head timing delta explicitly | — |
| lsq F12 violation_ack no caller | **fixed** `d4a106b`, extended `2a6896b` | Commit acks on enact/supersede/branch-wins | — |
| lsq F14 translation-response gates | still-valid | Epoch-equality only; identity tie, capture-stale gate, fault re-validation absent | B |
| lsq F15 StoreSet squash off-by-one | partial (wiring residue) | Offset bug gone by redesign; composed core never populates StoreSet, mirror squash would clear all | B |
| lsq F16 insert non_spec/populate | partial (=H11) | No ssid on insert req; populate/check never runs in core | B |
| lq F19 commit stops at invalid head | partial (latent) | Bridge breaks on invalid head; SQ pop skips; reachability narrow after suffix squash | B |
| lq F20 squash rewinds tail | partial | Spec snap design; slot-reuse timing differs from source | B |
| lq F21 block-size/dep-check-shift parameters | still-valid, Low | Hard-coded 64/masks, no dep-shift knob; defaults agree | A1 |
| lq F22 LR/AMO data on faulting resp | partial (transformed) | Bridge ignores `resp.fault`, emits data with FAULT_NONE — fault loss, not suppression | B |
| lq F23 ignored-responses counter | still-valid, Low | Silent drop, no counter | B |
| lq F24 / lsq F19 / lsq F21 diagnostic asserts | partial; exact rows unverifiable | Class verified; adapter carries ~1 assert vs source checkers | B |
| lq F25 debug/trace hook | partial, Low | No line-trace/dump hook; largely moot | B |
| lsq F20 update_next_cycle pulse/snapshot | still-valid, Low | Spec status surface lists it; zero hits in `src/` | B |
| lsq F22 epoch reset 0 vs 1 | partial (reset fixed `d4a106b`) | Residue: strict equality drops unstamped-0 resp source accepts | B |
| MM21 LRSC exponent constant | partial (value ruled 3) | Parameterized in subsystem; bridge hardcodes default, dead `params.rs:244` still says 6 vs ruled 3 | B |

## 5. Caches, MMU, commit/ISA, parameters

### Caches (unchanged since baseline except LSQv2 bank-map in L1D)

| ID | Verdict | Evidence | Cat |
|---|---|---|---|
| H21 L1D probe PA/cancel leg dropped on FIFO-full | still-valid, High (latent until MM5 wiring) | Source holds legs, raises on unmatched key `o3/l1dcache_cl.py:1684-1747`; target unconditional drain `l1dcache.rs:1079,1143`, track entry never freed, unmatched silently ignored | B |
| H22 PL2 refill-push content fixed at upsert | still-valid, High | Source recomputes fresh line at send `o3/pl2_cache_cl.py:2254-2261`; target sends stored `pe.line_data` `pl2_cache.rs:1578-1585`. Not TSO-permitted once the store has drained: L1D can install a pre-store line and hit stale indefinitely | A5 |
| H23 PL2 MSHR waiter reads latched fill_data | still-valid, **downgraded High→Medium** | `o3/pl2_cache_cl.py:2397-2420` vs `pl2_cache.rs:1686-1699`; TSO covers most interleavings, narrow same-hart case remains; R3 fresh-at-response contract broken | A5 |
| l1d F5 evict-room pop credit | still-valid | `o3/l1dcache_cl.py:1329-1343`; `l1dcache.rs:580-583` no credit, ≤1 cycle stall | B |
| l1d F6 ack staging depth 2 vs 1 | still-valid (partial) | `l1dcache.rs:19,638`; near-inert in composition | B |
| l1d F7 CLEAN refill suppression | still-valid | Source suppresses for any cbo op `o3/l1dcache_cl.py:1083-1089`; target INVAL/FLUSH only `l1dcache.rs:760-778`; contract-or-accident question | A6 |
| l1d F8 attach-miss second MSHR | still-valid (narrower) | Late-state correctly retries; waiter-full falls through to second same-class MSHR, serialized by mem-issue gate, data stays correct | B |
| l1d F9 same-tick issue one cycle early | still-valid, ADAPTED | Single process mutates working copies across phases; response floors preserved | A6 |
| l1d F10 cbo.zero normalization | still-valid (NC/IO arm) | No CBO_ZERO handling in PL2; raw address+payload reach memory on NC/IO path | B |
| l1d F11 load-hit drain overlay fresher | still-valid, Low | Target fresher; TSO-legal either way | B |
| l1d F12 token alloc first-free vs cursor | still-valid, Low | Emission order under contention only | B |
| l1d F13 construct validation gaps | partial, Low | Several checks carried; PL2 port/depth pow2 and index-width checks missing, some moot under const generics | B |
| l1d F14/F15 diagnostic asserts | still-valid as class; split unverifiable | Source 20+34 asserts; target 6+4, construct/sbuf only | B |
| l1d F16 peek TB APIs | still-valid, Low | Zero hits in `src/` and `tests/`; shares the fresh-line view H22/H23 need | B |

### MMU/TLB (files unchanged since baseline; nothing fixed)

| ID | Verdict | Evidence | Cat |
|---|---|---|---|
| H24 accepted translate req lost when ring/missq full | still-valid, High | Unconditional consume `mmu.rs:792,888`, guarded enqueues drop silently; source holds pending until room `o3/mmu_cl.py:1636-1843` | B |
| H25 walk response dropped when ring full | partial, High | Target drop real (guarded enqueue, walker cleared unconditionally); **source premise wrong**: source `done/result` parking is dead code, never set — source overwrites instead. Fix to spec intent, not literal parity | B |
| H26 shared L2 TLB write-only | still-valid, High | Fills only `mmu.rs:1240-1253`, no probe/refill read path; source `_l2_probe` + L1 refill `o3/mmu_cl.py:1119-1155,1687-1832` | A4 |
| H27 two-stage VS+G walk absent | still-valid, High | Single-stage from satp, `combined` flag only `mmu.rs:1347-1352`; inputs live (`hstatus.v`, force_virt) | A4 |
| H28 Q30(a) fault taxonomy never produced | still-valid, High | All `fault_addr2/fault_inst` literal 0; inseparable from H27 | A4 |
| mmu F6 duplicate-miss coalescing absent | still-valid | Each miss takes a walker; fan-out/AD-union semantics lost | B |
| mmu F7 L1 fill overlap eviction absent | still-valid | Bare LRU writes; overlapping 4K/2M/1G coexist, first-match lookup; header comment falsely claims eviction | B |
| mmu F8 walk cache never consulted | still-valid | Written always at index 0, never read; implement-vs-delete scope call | A4 |
| mmu F9 L2 fill policy absent | still-valid | Always way 0, no overlap kill/PLRU/1G cap, no fill after A/D CAS; depends on H26 | A4 |
| mmu F10 fence sweep DTLB/ITLB only | still-valid | L2/walk-cache not swept; moot until they have readers | B |
| mmu F11 `wait_ad` set before rdy guard | still-valid | `mmu.rs:1210-1212`: not-ready ⇒ walker hangs forever, fence drain blocks; A/D CAS is routine (hade hardcode) | B |
| mmu F12 walk timing −1 cycle/level, grant −1 | still-valid | Same-cycle missq push+grant and timer decrement vs source staged commit | B |
| mmu F13 response-ring enqueue order reversed | still-valid | Request path first vs source walk-results first | B |

MMU scope evidence conflicts and is unruled: the Sail config has H
unsupported, while the DTLBProbe spec mandates two-stage walk and
fault taxonomy and the MMU header claims them as built architecture.
State/flags are carried and written; only read/use halves are missing —
unfinished conversion shape, not a cut. Also noted, outside both
audits: MMU instantiated shrunk (16/16/16/16 vs source 64/64/256×8)
with PL2 ports unbound in the composed core, and Sv48 mode
identity-translates (only mode 8 accepted).

### Commit / ISA surface / icache-decode

| ID | Verdict | Evidence | Cat |
|---|---|---|---|
| H29 interrupt injection absent | **fixed** `aa85c2b`/`01d1bc0` | Eligibility encoder, registered latch, take at ROB head with `is_interrupt=true` `commit.rs:199-243,382-386,800-856` | — |
| MM2 external interrupt + trap port residue | partial | Internal take fixed (H29). Residue: fetch bc pending/clear hard-coded false `o3_control.rs:77-78`; no can-handle/stores-drained gates; eligibility gating diverges; latch not held. External line and `cpu_trap` sub-claims are dead in source — invalid legs | B |
| MM14 mmu_fence pending state | still-valid (stronger) | Source holds SquashAfter until fence ready + stores drained; target fires same pass, fence dropped if not ready, squash proceeds `commit.rs:607-645` | B |
| MM15 commit SM branches reduced | partial | Most named state dead/equivalent in source; live residue: `rob_empty` conjunction, trap-retire 1-cycle delay. Superseding-squash commits narrow it only | B |
| MM26 SMT commit arbitration absent | still-valid, inert at NT=1 | Source one selected thread/cycle RR; target loops all threads; scope decision before carrying | A7 |
| icache F2 Fetch→Decode registered (+1 cycle) | still-valid, ADAPTED | Bundle lands at commit, preload reads committed state `decode.rs:1084-1085,1242-1244,1969-1972` | A7 |
| icache F3 Phase-5 send order | still-valid, ADAPTED, inert NT=1 | Round-robin DR-head scan vs source per-thread batch | A7 |
| icache F4 squash during Squashing transient | still-valid | Thread stays Squashing one extra cycle `decode.rs:1265-1271` | B |
| icache F5 mem-flag extraction widened | partial, impact traced | Scalar/FP identical downstream; vector loads/stores take rename capacity, LSQ insert, perf counts where source does not. Blind revert would break the vector-LSU path — entangles with A2 | B |
| icache F7 widths capped at constants | still-valid, Low (cfg) | Defaults match; non-default geometries unreachable; source ASID width is dead too | A1 |
| icache F8 flush APPLY re-scan | still-valid, Low | Same-cycle fill matching flush ptag invalidated where source keeps it; reachable via parked-TWB MSHR alloc | B |
| icache F9 debug/trace hooks | still-valid, Low | Observability only | B |
| icache F10 vector panic / crypto off | already-ruled | Sail-owned ISA scope; vector compute is a real body, no panic stub; crypto config-off both sides | — |

### Parameters / configuration / perf counters

GLM unified parameter issue, per sub-claim: D-cache read ports **fixed**
(3, LSQv2 config); L2 shift depth **fixed/superseded**; StoreSet clear
period **fixed** (250000, spec-pinned); L1 shift depth superseded but
`L1_HIT_LAT=3` vs source 1 persists in `params.rs:239`, now consumed
only by a PL2 assert (=MM19, duplicate; spec wants `ISS_LAT=2 <
L1_HIT_LAT`, values an open assumption — 3 fits spec, not source);
SQ geometry ruled-Minimal (VSQ 32 matches, VLQ 24 ruled) with stale
16/16 const defaults in core signatures (cosmetic, B); store drain
2-wide vs source 1 write port still-valid and apparently deliberate in
the adapter (A1); composed ICache 512 B vs testbench 16 KiB still-valid
— but the audit elides that the source block default is 256 B, so the
target is 2× the block default and the divergence is vs the composed
testbench geometry (same pattern, unflagged by either audit, for L1D
4 KiB vs 32 KiB and PL2 vs 512 KiB; ROB composed 32 vs 192 likewise).
Verdict for the unified issue: **partial, Category A1**.

| ID | Verdict | Evidence | Cat |
|---|---|---|---|
| MM20 RV64E unreachable in composed core | still-valid | Decode/CSR accept 16; composed core never passes it, no arch-reg config on core build | A1 |
| MM24 parameter branches absent | still-valid, Low | No BPU/L2/TAGE/commit-policy knobs; source defaults are the inert path — config-space absence | A1 |
| MM25 no perf-counter registry | still-valid, Low | Source 65-entry registry + TB aggregation; target scattered fields in 6 files, no registry/print | B |

## 6. Queue-out

No queue file existed when this record was written; none was
created silently. Proposed queue, for the owner's word.
[Amendment 2026-12-27: `docs/queue.md` was created from this
section, with `docs/records/INDEX.md`, `tools/record_index.py`,
and `tools/run_gates.sh`; see
`landing_2026-12-27-a1-configuration-parity.md`.] Category A items are
grouped by the decision that gates them; grill one decision at a time,
in order, verifying each pose's premises first-hand before posing.

**Category A — 7 decisions gating 36 issues:**

1. **A1 Configuration contract** (22 issues: bpred F15–F29, MM10, MM17,
   MM20, MM24, unified parameter issue, lq F21, icache F7, F42 knob
   leg). Is the reduced composed configuration — one-cycle BPU without
   L2/TAGE transport, gshare-only, shrunk BPU/cache/ROB geometry, no
   parameter branches — the intended scope, or must parity reach source
   defaults / testbench geometry / config space? LSQ geometry is
   already ruled (Minimal); this decision is everything else. Gates
   the largest block of issues.
2. **A2 Vector scope** (H9/MM6, icache F5 leg). ADR-0002 defers E4 core
   wiring; the legacy element walk now in the bridge has no
   per-element translation/fault. Revisit the deferral or rule the
   legacy path's contract.
3. **A3 TLBI integration** (H14/MM4). Who drives `tlbi_inv`, what is
   the sync condition, instantiate the controller or re-plan under
   spec §6.7 squash-uncommitted form?
4. **A4 MMU scope** (H26, H27, H28, mmu F8, F9). Implement L2-TLB read
   path, walk cache, two-stage walk, Q30(a) taxonomy — or delete the
   dead state and amend spec/header/Sail config to match? Evidence
   currently conflicts (section 5).
5. **A5 PL2 freshness contract** (H22, H23). Carry fresh-at-send /
   fresh-at-response, or rule stale acceptable where TSO permits?
   H22's drained-store case is not TSO-permitted either way.
6. **A6 Cache adaptations** (l1d F7, F9). Accept same-tick issue and
   CLEAN-suppression divergence as adaptations, or carry source
   phasing?
7. **A7 Decode/SMT adaptations** (icache F2, F3, MM26). Accept
   registered Fetch→Decode and round-robin send; is SMT in the
   composed-core contract at all?

**Category B — 89 judgment carries**, suggested batches by mechanism:
frontend default-path (H1, H2+F4+F5 release walk, F3/F11/MM16 resolve
training, F6–F14, F30–F42 residue); LSQ bridge (H4, H6–H8+H10 fault/
completion/retry cluster, H11 StoreSet wiring, H12 backward bus, H13,
H15/H17/H18/H20, MM3/MM5/MM18 residue, medium/low residue); caches
(H21 before/with MM5 wiring, l1d F5/F6/F8/F10–F16); MMU (H24, H25 to
spec intent, mmu F6/F7/F10–F13); commit (MM2 residue, MM14, MM15
residue, icache F4/F5/F8/F9); misc (MM21 dead constant, MM25 registry,
stale core signature defaults, README status staleness). Diagnostic-
assert rows (bpred F31/F33–F36/F40, l1d F14/F15, lq F24, lsq F19/F21)
land only after ledger recovery or row re-derivation.

## 7. What was not verified

- Behavioral equivalence inside every port-parity block (ROB, IQ
  clusters, ReadOperand, FUPool, CSRFile, Scoreboard, PhysRegFile,
  FreeList, RenameMap, Rename, Dispatch, Fetch, Frontend wiring,
  ICacheV2, ITLB-as-module) — accept conditions, return values,
  side-effect cycle, competing-request order. No overall parity claim
  can be made until the 39 unaudited source files carry ledgers and
  these blocks carry cycle-level checks.
- The 13-component LSQv2 subsystem against its own spec (this
  consolidation judged the bridge; subsystem-internal correctness is a
  spec-conformance question, not a pyo3-parity one).
- Runtime behavior of any finding: no build/sim/cosim was run here.
  Cosim and test results elsewhere do not close these issues; gates
  passing never proves issue coverage, and any green claim must name
  its exact suite and configuration.
- Named unverifiables: H10 WriteBack need for squashed execute resp;
  batch-overflow drop semantics on bridge inputs; fence-vs-sbuf drain
  gating end-to-end; NT>1 behavior generally (composed core is NT=1);
  F30 drain order; F41 update-hist readiness reachability; per-ID
  diagnostic-assert split (ledger absent); 3 unenumerated GLM Low.

## 8. Record notes

- **Kind** `consolidation`: re-verification and deduplication of two
  audit records against current code, per hw-dev `spec-review`
  (consolidate by re-verification) and `spec-land` record conventions.
  `blocks: []` — verifies code against the pyo3 reference, not a spec
  set. `queue-id: none` — no queue file existed at writing (created
  2026-12-27, see amendment below). `supersedes` names both
  audits; neither audit file was edited.
- **Process gaps flagged, not silently fixed:** at writing,
  `docs/queue.md`, `docs/records/INDEX.md`, and
  `tools/record_index.py` / `tools/run_gates.sh` did not exist in
  nova, so no index was generated and the record gate could not
  run. [Amendment 2026-12-27: all four were created, the index
  generated, and the gates run; factual correction only, no
  finding changed.]
- **Severity changes on re-verification:** bpred F3 Medium→High;
  H23 High→Medium; H19 leak leg invalid (feature absent); H25 source
  premise corrected (dead parking state). MM13, MM23, MM27 invalid.
- **Landed, not committed.** Written into the working tree only; no
  commit or push (owner's explicit word required, exact file list
  proposed first).
