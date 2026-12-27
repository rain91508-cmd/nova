---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M6
blocks: [Frontend, BACv2, BPredUnitv2, BTBv2, CPredv2, TAGEv2, RAS, IndirectPred, FTQ, Fetch]
supersedes: []
---

# Spec migration M6 — fact-once conform batch (partial)

Status: **landed-partial, uncommitted.** Baseline `ecb9a40`.
Scope is queue M6 from the M5 closure audit. No mechanism
changed. No M7 geometry or contract value changed. Residue
that needs a decision or a leg-naming pass stays open below.

## Closed in this batch

- Prohibition boilerplate: 9 child paragraphs replaced by a
  Frontend §5 reference plus the local key sentence. Each
  prohibited term now stands once in the set, in Frontend §5.
  Prohibition sentences 169 to 113. Dictionary prohibition
  homes conformed to Frontend §5.
- Parameter tables: 30 duplicated rows became reference rows
  in identifier form. One new Frontend §2 home row stands for
  `AddrWidth`. The `FTQEntries` range moved to Frontend §2.
  Duplicated parameter names 20 to 2 held names below.
- Dual naming: bare `BAC` conformed to `BACv2` at 47 sites in
  specs and 5 dictionary sites. Bare count is now zero.
  `BTB` and `TAGE` registered as structure and engine senses
  and kept. The flip form stays priced in the audit trail.
- Short names: 10 block short names registered in the
  dictionary, plus `BTB` and `TAGE`. The headerless second
  dictionary table gained a header row. Regular inflection
  of a registered term is now stated as permitted.
- Dictionary: 34 tier-1 coined terms registered. `skid` split
  into resolve skid and in-flight skid, 15 sites qualified.
  `train buffer` split into resolve and bank forms, 15 sites
  qualified. `provider` and `target provider` split.
  History list, leg, and end kind homes corrected. The
  unused `DynInst` row is deleted. `ICache` text conformed
  at 4 sites. Bare bitmap sites qualified as member bitmap.
  Parked verb sites conformed to hold and parked compounds.
- Interface tables: Fetch peek and pop table collapsed to
  FTQ §3.2 and §3.3 identifier references. BACv2 payload
  enumerations for window read, predict, squash, resolve,
  covering query, and flush collapsed to home references.
  Call timing stays in BACv2. BTBv2 install rows that repeat
  §3.1 field meanings deleted. CPredv2 checkpoint payload
  restatement collapsed to the TAGEv2 §4.3 reference.
- Concept restatements: Frontend checkpoint scope conformed
  to conditional checkpoint plus separate RAS and
  IndirectPred lists. Frontend demote restatement became a
  BACv2 §6.1 identifier reference. One deletable BACv2
  prediction-correction restatement deleted.
- Identifier-form references: 0 to 42. Thirty stand in
  parameter reference rows. The rest stand in new interface
  and concept references.

## Held or stopped

- `minInstSize`: value-form conflict. BACv2 and BPredUnitv2
  state parity default 2. Fetch states 2 or 4 by `misa.C`.
  No file states default against configuration space. The
  3 rows stand unchanged until ruled.
- `instShiftAmt`: same name and value, two glosses, no
  mechanism use. Shared against local is a batch ruling.
  Both rows stand unchanged.
- Interface wires W1 insert, W3 control names, W6
  `update_req` payload, and W10 message naming stand
  unchanged. W1 and W6 touch M7 items. W3 and W10 need a
  name choice.
- Concept clusters C4 to C20 in the inventory stand mostly
  unchanged. Exact-duplicate sentences remain across files.
  The next pass needs leg naming in target sections first.
- Identifier references: about 262 mechanism references
  need an identifier by the skill rule. About 35 were
  scriptable. The residue needs human phrase derivation
  after concept dedup, or a ruling on structural form.
- Window metonymy sites stand unchanged. The transport,
  entry, and payload senses need qualification edits that
  touch geometry-adjacent text. M7 holds that area.

## Judgment calls

- Frontend §5 is the prohibition home, not the dictionary.
  The dictionary table is an index of homes.
- `BTB` and `TAGE` register-and-keep, not conform to v2
  forms. Config value `TAGE` must stay in any case.
- Reference rows keep the parameter name in the local table.
  Value and meaning stand only at the home.
- Tier-1 coined terms registered with one-line meanings
  derived from use sites. No new mechanism is stated.

## Verification

- Set lines 5,597 to 5,534. References resolve by checker.
- STE100 checker from hw-dev, run on a temporary copy:
  0 errors, warnings 223 to 212. Paragraph and -ing
  warnings remain. The checker is not vendored into Nova.
- Gates: record gate and generated lint pass. Index
  regenerated and byte-stable on re-run.
- Parity queue untouched at 125 open, 14 A, 111 B.
  Migration M6 moves to landed-partial. M7 stays open.
  M1 to M4 close only when M6 residue and M7 close.
