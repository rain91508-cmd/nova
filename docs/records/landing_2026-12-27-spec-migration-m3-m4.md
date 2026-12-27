---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [Frontend, BPredUnitv2, BTBv2, CPredv2, TAGEv2, RAS, IndirectPred, Fetch, BACv2]
supersedes: []
---

# Spec migration M3 BPredUnitv2 and sub-blocks, M4 Fetch folded

Status: **landed pending owner review. No code changed.**

## Sources and sites

- M3 source: the live BPredUnit v2 block spec (2,127 lines) in the
  private source set. Sites: `BPredUnitv2_Block_Spec.md` (986),
  `BTBv2_SubBlock_Spec.md` (314), `CPredv2_SubBlock_Spec.md` (347),
  `TAGEv2_SubBlock_Spec.md` (392), `RAS_SubBlock_Spec.md` (153),
  `IndirectPred_SubBlock_Spec.md` (156). Total 2,348 lines.
- M4 sources: the Fetch block spec base (1,756 lines) and section 2
  of the FTQ/Fetch/Decode v2 delta spec. Site:
  `Fetch_Block_Spec.md` (1,022 lines).
- Shared sites: dictionary (38 frontend terms added, bank sense
  amended, prohibited-term homes extended), registry (Block set
  19 to 26 files, no planned files open), queue (M3 and M4
  landed-pending-review, M5 closure audit remains open).
- Conform site: `BACv2_Block_Spec.md` sections 3.4 and 5.6. The
  commit update request now states release only. The stale
  commit-mode train statement is removed. Resolve is the only
  counter writer and the only BTB installer. This is the training
  truth that M3 states.

## M4 adjudication

The base had absorbed the delta in place almost everywhere. The
delta contributed confirmation and sharper statements. No
base-versus-delta contradiction stands. Where the base was more
precise, the base won: inert-slot encoding, veto order, fill case
table, fault stamp forms.

| Delta statement | Disposition |
|---|---|
| Attach formulas, slot key, member completion by successor | Folded, Fetch section 4.8 and 4.6 |
| FT carry deleted, AB0/AB1 only, walk resume, spent mark | Folded, sections 4.1 and 4.6, prohibition section 6 |
| Straddle refuse on stamp mismatch, squash forces stages empty | Folded, sections 4.6 and 4.10 |
| fence.i and store freshness, exit test, absolute slot | Folded, sections 4.2, 4.8, and 4.6 |
| Exit-scoped prediction fields, no prediction leak | Folded, section 4.8 |
| No k_cnt field anywhere | Delta-only, folded, sections 4.8 and 6 |
| FT range is the entire claim, one request for each FT | Folded, sections 0 and 3.4 |
| Cache block size is not a Fetch concept, FT size bound | Folded, section 2 |
| Peek names start window, presentation decides request | Folded, section 4.3 |
| Tail-merge and merge register gone | Prohibition section 6 |
| Fault at window, first reached fault traps | Folded, section 4.11 |
| Stop-and-jump retired, terminal is finished | Folded, sections 0 and 4.5 |
| All-nonterminal ending FT form | Folded, section 4.1 |
| Control-miss trigger is Decode-owned, no resteer | Folded, sections 1 and 5 |
| Pop at fill, no pop-owner guard | Folded, section 4.4 |
| PC-below-range arm deleted, fault seal replaces it | Folded, section 4.11 |

Deleted-in-place material is excluded. Surviving names stand only
as prohibitions where the name is a live trap.

## Parity and queue flags

Spec text states source defaults and the full configuration
space. Current composed divergence stays in the queue. No queue
identifier stands in spec text.

- Not spec'd: B8 to B12 configuration parity (L2 and TAGE
  transport, predictor selection, BPU geometry, knob legs), the
  F15 to F29 and MM10 and MM17 legs inside them, and the B1
  frontend default-path residue.
- A7 flag: Fetch sections 3.2 and 3.3 (Fetch-to-Decode transfer
  form and field bundle), section 4.9 (drain), and section 4.12
  (SMT policy) state source truth. The A7 decision gates the
  code contract in this area. The text resolves nothing.

## Judgment calls

- Branch-class encoding table homes in BTBv2. Install admission
  homes in the core. Agreement evaluation homes in BTBv2. The
  checkpoint payload map homes in TAGEv2.
- RAS and IndirectPred source sections are port-only stubs. The
  specs use those ports, the v2 usage legs, and the checkpoint
  field lists. No stack overflow policy, RAS wrap, or
  IndirectPred table geometry exists in the source. None is
  invented. These are source gaps for M5 or a later grill.
- The CPred table size has no source default. It stays symbolic.
- Fetch `maxFTPerCycle` follows the Frontend parent value 1 by
  reference. The base value 4 does not stand.
- The control-miss trigger homes in Decode. Fetch states the
  carry only.
- Identifier names that contain a prohibited term as a substring
  stay as notation. The bare prohibited term stands only in
  prohibitions. Scans must use word boundaries.
- Combined M3 and M4 landing record, as with M1 and M2.
- The BACv2 conform edit lands in this slice. It is a factual
  conformance fix to M3 training truth, not a new decision.

## Exclusions

Test and acceptance sections, budget estimates, measured
anecdotes, v1 disposition history, and struck arms are excluded.
Neighbour mechanisms (Decode, ICache, Commit) stand by owner
name only.

## Verification

Spec text only. No suite or simulation claim stands. Sentence
scans found no sentence over 25 words in the seven new files.
Semicolons and contractions stand at zero. Provenance grep
stands at zero. Prohibited terms stand only in prohibitions.
Cross-references resolve to real headings. The record gate and
the generated lint pass. The generated index is byte-stable on
re-run.
