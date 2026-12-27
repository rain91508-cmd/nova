---
kind: audit
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M5
blocks: [Frontend, BACv2, BPredUnitv2, BTBv2, CPredv2, TAGEv2, RAS, IndirectPred, FTQ, Fetch]
supersedes: []
---

# Spec migration M5 closure audit — BAC v2 and fetch set

Status: **partial. M1 to M4 do not close yet.** Baseline `555df1a`.
Landing records were treated as claims and checked first-hand.
Residue fixed in this pass is listed below. Remaining residue is
queue M6 (Category B conform batch) and M7 (Category A decisions).
No code changed. No commit or push in this pass.

## Verdict per check

| Check | Verdict |
|---|---|
| 1. Reference resolution | Partial. 300 references resolve, 0 broken. Contents, registry (26 Block files), and Frontend decomposition reconcile. No reference carries the identifier form. Short names stood in the registry, not the dictionary. BAC/BTB/TAGE dual naming remains. |
| 2. Dictionary both ways | Partial, improved. 94 frontend terms, 91 used in exact form. Three unused terms and the false record-sense claim are fixed below. Coined-term and collision residue remains in M6. |
| 3. Fact once | Not addressed. Duplication is systemic. Prohibition boilerplate stands in all 10 files. Concept, interface, and parameter restatements stand across files. M6 carries the conform batch. |
| 4. Source fidelity | Addressed on sample. 34 mechanisms sampled, at least 3 per file. No altered, dropped, or invented mechanism found. M2 and M4 delta adjudication rows re-checked. Two source tensions are M7 items. |
| 5. STE100 mechanical | Addressed in the 10 specs. Sentences over 25 words 0, semicolons 0, contractions 0, provenance and host tokens 0. Notation blocks classified exempt. |
| 6. Queue cross-check | Partial, improved. Queue IDs stand in records only, zero in spec text. Parity arithmetic holds with the F42 note now in the queue. M5 is landed-partial. M6 and M7 carry residue. |
| 7. Internal contradiction | Partial. Hard contradictions found. The wording class is fixed below. The geometry and contract class is M7. |

Parity configuration stands as ruled. The set states parity
defaults and configuration space. A7 Fetch statements stand as
source truth in Fetch sections 3.2, 3.3, 4.9, and 4.12. Source
gaps stay silent. RAS and IndirectPred geometry and the CPred
table size have no invented values.

## Residue fixed in this pass

- BPredUnitv2 all-not-taken end now states the window edge law.
  The last-leading-member sentence contradicted BACv2, FTQ, Fetch.
- BPredUnitv2 taken-terminal provider claim now states demote.
  The prior sentence denied the demote case at the predict site.
- RAS and IndirectPred demote actor now names the producer.
  BPredUnitv2 does not demote. The fall-through alternative is gone.
- Fetch `is_branch` gloss now states the FT ends the BB.
  The window-hit gloss disagreed with BACv2 and FTQ at straddle.
- Fetch placeholder wording no longer uses the prohibited sense.
- Frontend head wording now states FTQ peek presentation.
  The consume-from-head gloss named the deleted delivery form.
- End-of-BB absence statements now scope beyond `ftq_is_branch`.
  Raw byte size absence now scopes to key paths. Branch start
  address absence now scopes to record key derivation.
- Provenance wording "source default" is "parity default" in
  all 10 files. Anchor count after the sweep is zero.
- Dictionary: `drop_oldest` and useful field forms match text.
  Lookahead PC and buffer merge homes match sole use sites.
  The record-sense claim now states compound terms only.
  Squash anchor, corrective, fall-through FT, history image,
  checkpoint, and provider senses now match operative text.
  Checkpoint list, checkpoint index, finalize, tick, leg,
  admission, beat, history list, row bitmap, parked fault,
  priority chain, retry notice, and neighbour names Decode,
  Commit, Control, and ICache are registered.
- Queue: F42 count reconciliation stated. M5 landed-partial.
  M6 and M7 rows added. Parity totals untouched at 125 open,
  14 Category A, 111 Category B.

## Remaining partials and decisions

M6, Category B judgment batch: prohibition boilerplate in nine
child files, concept restatements under non-restatement claims,
interface tables on both sides of each wire, 20 parameter names
in two or more parameter tables, identifier-form references,
dual BAC/BTB/TAGE naming, remaining coined terms and sense
collisions (bitmap, window, parked forms, train buffer, skid).

M7, Category A owner decisions, one grill at a time: BTB
capacity meaning (4096 against 64 windows, 16 slots, 4 ways);
history depth 64 against row depth 32; `update_req` payload
fields; multi-cycle BTB read ownership; CPred table size;
IndirectPred table geometry; row index width 5 against 8 and
the absent-value encoding; thread scope of `maxFTPerCycle` and
FTQ fullness; exit-test address form against positional form;
`term_slot` sentinel against inert slot. Each pose needs
premise verification against source and code before ruling.

Record staleness noted, not rewritten: M0 and M1-M2 records say
landed uncommitted and now stand committed. The M1-M2 record
term count reads forty against 39 term rows plus 4 prohibited
rows. The M3-M4 record queue-id reads none against M3-M4 scope.
History-image and checkpoint-count scope now stand corrected
in the dictionary. The set text still restates both in places.
That restatement class is M6.

## Counts reconciled

Migrated set 5,599 lines in 10 files at baseline. References
300 total, 155 cross-file and 145 bare, 0 broken. Dictionary
frontend terms 94 at baseline, 91 used in exact form, plus 17
terms registered in this pass. Prohibited frontend terms 40
hits, 10 per term, all inside prohibition chapters. Registry
26 Block files. Queue parity 125 equals 14 plus 111. Migration
rows M1 to M4 landed-pending-review, M5 landed-partial, M6 and
M7 open.
