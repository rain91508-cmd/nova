---
kind: adjudication
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S1,DEV-S2,DEV-S3,DEV-S4,DEV-S5,DEV-S6
blocks: [LSQv2_Block, LSQv2_MergeBuffer, LSQv2_LSQParentCL, LSQv2_LoadUnit, LSQv2_StoreUnit, LSQv2_VectorLSQ, MemIQCL, ReadOperandMemCL]
supersedes: [landing_2026-12-30-lsqv2-deviation-resolution]
---

# LSQv2 deviation grill — adjudication record

Semi-auto grill, no HW diagram, 2026-12-30, over the code
deviation-to-spec audit at `052ff93`. Rulings recorded only.
No code, spec, or ADR landing here; no ADR by owner direction
(record only). Implementation plan:
`docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`.
Queue rows DEV-S1 to DEV-S6. Nothing is implemented, committed,
or pushed by this record. Each item names its ruling source:
`human-ruled` by the owner, or `semi-auto-ruled` by a named
class rule. A later human ruling on the same item supersedes.
This record supersedes
`landing_2026-12-30-lsqv2-deviation-resolution.md` in part:
the DEV-07 mechanism form and the DEV-08 mechanism form below
replace that record's code-owed forms; its DEV-01 to DEV-06
dispositions stand.

## Audit census

Baseline `052ff93`. All five queued items stand, none already
fixed, two worse than queued (scalar cross-line live-path with
STD partial-chain hang; DEV-07 three coupled defects).
Severity: 4 high (A3 cross-line/STD, DEV-07 F1/F2/F3),
3 medium (A1 `fs_idx` pc shadow, DEV-07 F4, DEV-08 pacing),
2 low-medium (A2 `include_anchor`, C-M1 sampled shadows),
plus 1 spec-internal inconsistency (`alloc_slot` caller) and
ledger/queue hygiene. No LSQ UVM environment exists;
verification is block tests plus cosim ELFs.

## DEV-01 to DEV-08 dispositions (stand)

- DEV-01 agnostic fill: spec adopts undisturbed,
  human-ruled (a); code conforms, no residue.
- DEV-02 per-uop ROB: spec adopts per-uop ROB, ADR-0011
  supersedes D-1=B/G-38, human-ruled (a); squash boundary
  per-uop (a); delete `include_anchor` (a); `fs_idx` sibling
  range identity `rob_idx == base + uop_idx` (a), delete pc
  shadow. Code owed: DEV-S2, DEV-S3.
- DEV-03 dual-path drain gate: retired, no residue.
- DEV-04 cancel-hole free edge: folded into Parent and VLQ
  spec, no code residue.
- DEV-05 insert_load MergeBuffer gate: retired, no residue.
- DEV-06 PSQ FIFO `link_tail` chain: folded into PSQ spec;
  code owed scalar cross-line low-line-first (V8), DEV-S1.
- DEV-07 `fault_state_free` caller: spec adopts Parent
  auto-fire, last-sibling gated, human-ruled (a); mechanism
  form refined by human ruling H1 below. Code owed DEV-S4.
- DEV-08 `vec_busy` pacing: spec stands, native
  backpressure, human-ruled (b); mechanism form ruled H2
  below. Code owed DEV-S5.

## Human-ruled

### H1 DEV-07 collapse — presentation guarantee, two mechanisms

Ruled (A), 2026-12-30. Spec folds a presentation guarantee:
fault-retire and interrupt present as a squash covering the
instruction, or as a retire watermark covering the last
sibling. Parent implements two mechanisms: commit-release of
the last surviving sibling, and squash-no-survivor free with
owner promotion (owner bit, 1 bit per record; partial squash
sparing sibling 0 waits for the last surviving sibling commit
arm). MergeBuffer bulk squash free is deleted in the same
slice (DEV-S4); the MergeBuffer absence statement stands.
Rejected: (b) distinct fault/interrupt event presentation
(new cause/kind fields plus producers, no functional gain);
(c) keep MergeBuffer bulk free as the squash arm (wrap
aliasing, contradicts the absence statement). Spec fold owed
with DEV-S4.

### H2 DEV-08 (d′′) — full pipeline matching

Ruled (d′′), 2026-12-30. Full pipeline matching in this
series: operand read separated scalar versus vector matching
the LSU pipelines (scalar lanes match load and STA ports;
vector lane or lanes match vector load/store entry);
per-lane issue select at MemIQ, oldest ready per pipeline
class, a blocked class stays unissued and retries next cycle
while other classes proceed; per-lane valid/ready
backpressure with skid, the LSQ pending latch as lane skid;
delete the `vec_busy` query and the adapter latch/cooldown.
No credit counter and no credit-return ownership arms;
squash kills held lane valid bits. Rejected: (a′′) contained
one-entry skid at the LSQ boundary only; (c′′) MemIQ
reservation credit; shared-pipeline stall (head-of-line block
for plan duration, bandwidth-coherence violation). Spec lane
contract fold owed with DEV-S5.

### H3 `alloc_slot` producer — Parent/Dispatch

Ruled (A), 2026-12-30. Parent W31 form stands: Dispatch to
MergeBuffer, Parent is the sole producer at dispatch insert,
so allocation NACK stays atomic with insert admission.
MergeBuffer and VectorLSQ producer statements fold to the
Parent form; VectorLSQ keeps the sibling `fs_idx` latch echo
only. Rejected: (b) VectorLSQ produces (extra cross-block
handshake on the dispatch path, admission split). Spec fold
owed with DEV-S5.

### H4 LSQ FO4 tier — high, 8–10 FO4

Ruled (A), 2026-12-30. LSQ and the pipeline-matching series
price at high tier 8–10 FO4, matching the frontend: registered
lane ready, no combinational ready chain IQ to operand read
to LSU, select merge deferred where needed. A common-case
merge-point deferral to the next cycle surfaces for ruling,
never silent. Rejected: medium ~20 FO4, low 30+ FO4.

## Semi-auto-ruled (Category B, deciding rule named)

- Cross-line low-first presentation plus STD completeness
  query, vector-STD arm included — contradiction: spec
  stands; already ruled V8. DEV-S1.
- `fs_idx` range identity, delete pc shadow — already ruled
  ADR-0011; interface existence by usage. DEV-S2.
- `include_anchor` RAR arm deletion, surviving boundary bit
  renamed `boundary_prev` — parameter: remove unused; no
  interface widening. DEV-S3.
- DEV-07 F1 early free, F3 lossy free delivery and alloc
  NACK of whole dispatch, F4 exactly-once by construction,
  external `fault_state_free` callee deletion — contradiction:
  spec stands; rare-case rule against payload widening.
  DEV-S4.
- Sampled shadows C-M1: combinational `free_credits`, no
  credit flop, response equals admission — contradiction:
  spec stands. DEV-S6.
- Ledger and queue hygiene: DEV code-slice queue rows —
  spec-land queue discipline. This record plus DEV-S1 to
  DEV-S6 rows.

## Pose corrections

- MemIQ issue-time reservation credit (audit form) is
  superseded by H2 pipeline matching; credit depth and
  credit-return ownership items dissolve.
- LoadUnit and StoreUnit already separate scalar queues/ports
  from the single vector plan entry; shared stages are MemIQ,
  operand read, FUPool mem cluster, and adapter. Backpressure
  terminates per class; scalar pipelines proceed past a
  blocked vector lane.
- Operand read is the mismatch: one `ReadOperandMemCL`
  instance, single pending slot, 1 uop/cycle, against 3 scalar
  load ports, 2 scalar STA ports, 1 vector load and 1 vector
  store entry, MemIQ issue width 5. H2 widens operand read to
  match; RF read ports and bypass comparators scale with lanes.
- Existing LSQ credit is queue capacity at dispatch/insert;
  early completion is operand wakeup. Neither paces the
  streaming vector plan slot.
- `include_anchor` conflict check: ruled deletion is the RAR
  intra-instruction anchor bit and its carriage. The surviving
  RAW-nuke and LRQ-breaker squash-boundary include-self bit is
  a different mechanism sharing the name; rename removes the
  name. Escalates only if deletion was meant at every
  interface; flagged, no objection received.

## Judgment calls (strikeable)

- J1: surviving boundary bit renamed `boundary_prev`
  (DEV-S3), not deleted.
- J2: W46 `fault_state_free` payload stays `(tid, fs_idx)`;
  exactly-once by construction, no generation field (DEV-S4).
- J3: vector-STD partial-chain arm included in DEV-S1 (same
  completeness query, same defect class).

## Spec folds owed

DEV-S4: DEV-07 presentation guarantee (H1). DEV-S5: pipeline
lane contract (H2) and `alloc_slot` producer conformance
(H3). No other spec text change is ruled; DEV-S1/S2/S3/S6
conform code to standing spec. The consolidated deviation
record closes when every code-owed row lands and ledger
dispositions read closed.
