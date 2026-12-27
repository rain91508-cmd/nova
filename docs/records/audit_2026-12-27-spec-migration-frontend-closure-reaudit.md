---
kind: audit
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M5
blocks: [Frontend, BACv2, BPredUnitv2, BTBv2, CPredv2, TAGEv2, RAS, IndirectPred, FTQ, Fetch]
supersedes: [audit_2026-12-27-spec-migration-frontend-closure.md]
---

# Spec migration frontend closure re-audit — M1 to M4

Status: **close with residue. M1 to M4 close. M5 closes.**
Baseline `e4d7f4d`. The prior closure audit fail items and
the M6 and M7 landing claims were checked first-hand.
Occurrence counts use occurrence counting, not line counting.
No spec text changed in this pass. No commit or push.
Residue stands in queue M8. The residue alters no mechanism.

## Verdict per check

| Check | Verdict |
|---|---|
| 1. Reference resolution | Closed. 372 section references stand in the 10 files. 225 name another file. 74 take identifier form. Broken references 0 by the checker reference mode. |
| 2. Dictionary both ways | Closed. 159 frontend terms stand registered. Every term occurs in the set, in exact or regularly inflected form. One exception stands. The `bare bitmap` entry names a prohibited form and occurs zero times. Bare `bitmap`, bare `skid`, and bare `train buffer` occur zero times outside qualified forms and identifiers. |
| 3. Fact once | Closed with residue. Prohibition boilerplate and parameter duplication conform. Duplicate mechanism sentences remain in classified classes. Four residue items stand in M8. |
| 4. Contradictions | Closed with residue. Every M7 geometry and contract tension conforms. One latency naming tension remains in M8. |
| 5. STE100 mechanical | Closed. Checker result is 0 errors and 217 warnings. The warning count equals the M6 residue baseline of 217. Warnings are 180 paragraph-length and 37 -ing form. |
| 6. Queue cross-check | Closed. Parity arithmetic holds at 125 open, 14 Category A, 111 Category B. Migration rows stand outside the parity count. |

## Fact-once census

Prohibition boilerplate: Frontend §5 is the one home.
Each of the nine child files states one reference sentence
plus one local key sentence. `bacResteer` and
`branchPlaceholder` occur once each, in Frontend §5.
Bare `seqnum` occurs once, in Frontend §5. The Fetch
occurrences stand inside longer field names.
`ftq_branch_taken` occurs twice. One occurrence stands
outside the home. That occurrence is M8 residue.

Parameter tables: 69 parameter names stand in parameter
tables. 20 names stand in two or more files. 19 of the 20
carry one value row plus reference rows with no value.
`BTBEntries` carries the derived value 4096 in Frontend
§2 and in BTBv2 §2. The Frontend row references the
BTBv2 home. No other duplicated name carries two values.

Duplicate sentences: prose only, tables and template
boilerplate excluded, 177 distinct sentences repeat.
Extra copies number 195. The classes are section 0
invariant restatement, prohibition restatement, parallel
RAS and IndirectPred mechanism, and both-sides interface
contract. The census method differs from the M6 residue
census. The M6 claim of 105 distinct and 122 extra does
not reproduce under this method. The class split agrees.

Template boilerplate stands in every file. The three
head sentences occur 10 times each. The parameter
introduction sentences occur 7 times each. The form is
template, not mechanism fact. No queue item carries it.

## M6 and M7 spot verification

M6: `minInstSize` home is Frontend §2, parity default 2,
configuration 2 or 4 by `misa.C`. BACv2, BPredUnitv2,
and Fetch rows are references. `instShiftAmt` home is
Frontend §2, shared value 2, no derivation statement.
Window senses stand qualified. Identifier references
number 74 by this census.

G1: BACv2 §2 states the structural member cap 16.
`misa.C` does not change the cap. G2: no derivation of
`instShiftAmt` stands. G3: BPredUnitv2 §4.6 pairs the
short name `ready` with the guard level once. The
dictionary registers `ready`. G4: FTQ §3.5 pairs each
query form with its `ftq_` level signal. No rename stands.

M7-1: BTBv2 §2 derives `BTBEntries` as
`btbWindows * num_sets * ways`, parity 4096.
M7-2: BPredUnitv2 §2 states one depth, parity 64.
No 32-row restatement stands.
M7-3: BPredUnitv2 §4.2 lists `valid`, `tid`, `bb_idx`
only. BACv2 §3 states the same three-field form.
`train_taken` occurs zero times.
M7-4: BPredUnitv2 §6.6 owns transport and in-flight
records. BTBv2 §1 owns the arrays only.
M7-5: CPredv2 §2 gives 4096 L1 and 8192 L2 counters.
M7-6: IndirectPred §2 gives 256 entries, 4 ways,
12 tag bits, 12 path history bits.
M7-7: BPredUnitv2 §4 derives `BBRowIdxWidth` as
`log2(BBRowDepth)`. Absence stands out of band in FTQ.
The retired width name occurs zero times.
M7-8: Frontend §2 states the whole-frontend bound.
No per-thread form stands.
M7-9: BACv2 §0 and Fetch §4.8 state the positional
exit test by `term_slot`. No address form decides.
M7-10: Frontend §2 is the `GHRWidth` home, parity 20.
CPredv2 and IndirectPred rows are references.
The retired per-predictor width names occur zero times.

## Residue in M8

- BACv2 §9, lines 1414 to 1418: one paragraph repeats
  the section head. The BB row key sentence stands twice
  in the section. `ftq_branch_taken` and the FT end kind
  sentence repeat Frontend §5. Deletion conforms.
- Window width naming: the `FT_SIZE` derivation stands
  in BACv2 §2, FTQ §2, and Fetch §2. `fetchTargetWidth`
  is a second name for the same width. `MaxWidth` stands
  in the derivation with no parameter row. One home and
  one pairing sentence conform.
- Latency naming: Frontend §2 `BPULatency` states 1 or
  2 cycles. BPredUnitv2 §2 states `bpuLatency` 1 and
  `predict_latency` 2, with 4 for TAGE. No pairing
  sentence relates the three names. The Frontend range
  excludes the TAGE value under a plain reading.
- BTBv2 §2 names `L1Entries` and `L1Ways` in two
  relations. Neither name has a parameter row. The
  geometry rows give `BTBEntries` and `ways` instead.

## Counts reconciled

Migrated set 5,610 lines in 10 files. References 372,
broken 0. Dictionary frontend terms 159, unused 1
prohibited-form entry. STE100 0 errors, 217 warnings.
Gates pass. Parity queue untouched at 125 open,
14 Category A, 111 Category B. M1 to M5 close.
M6 and M7 stand landed. M8 carries the residue above.
