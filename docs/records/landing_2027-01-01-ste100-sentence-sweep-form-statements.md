---
kind: landing
date: 2027-01-01
topic: ste100-sentence-sweep-form-statements
queue-id: LSQ-48
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_LoadQueueReplay, LSQv2_LoadUnit, LSQv2_PhysicalStoreQueue, LSQv2_MergeBuffer, LSQv2_VirtualStoreQueue, LSQv2_StoreUnit, LSQv2_LQSupport, LSQv2_LoadQueueRAR, LSQv2_LoadQueueRAW, LSQv2_StoreSetCL, LSQv2_TestbenchInjection, LSQv2_VectorLSQ, LSQv2_VirtualLoadQueue]
supersedes: []
---

# STE100 long-sentence sweep and second-tier form statements

User direction 2027-01-01: spec
landings must be clear, with enough
context for implementation, and not
so concise that meaning is ambiguous.
Baseline Nova ad23f94 plus the
uncommitted LSQ-45 echo-hold kill
settlement, LSQ-46 generation
admission order, and LSQ-47 L1D
notice serializer landings.
Uncommitted at landing. This landing
changes no mechanism, no interface,
and no width. It splits long prose
sentences and states read forms
that the text already forced.

## Long-sentence sweep

The mechanical checker
(`tools/check_ste100.py`, descriptive
maximum 25 words, procedural maximum
20 words) flagged 308 long sentences
in the 15 LSQv2 spec files:
298 `sentence-too-long` and
10 `procedural-too-long`.
Per file before the sweep: PSQ 82,
Block 36, MergeBuffer 33, LoadUnit 29,
LRQ 28, Parent 25, VSQ 20,
StoreUnit 15, StoreSetCL 10, VLQ 8,
RAR 7, RAW 6, LQSupport 3,
TestbenchInjection 3, VectorLSQ 3.
After the sweep every LSQv2 file
shows 0 in both classes.

Splits stand at clause boundaries.
A condition that scopes over the
whole original sentence repeats in
each resulting sentence.
Quantifier scope stands unchanged.
An alternation keeps its form:
the split states the number of
conditions or fates first.
Each condition or fate then stands
in its own sentence.
Identifiers, numbers, notation, and
references stand character for
character, with repeats only.
Numbered rules keep numbering and
order. Tables keep rows and order.
Semicolons inside split sentences
are removed: 49 to 30 file-wide.

Many flags were checker merges,
not long prose. A bold lead-in
after a period blocks the checker's
sentence split. The fix moves the
period outside the bold, or un-bolds
the lead-in, with wording unchanged.
Consecutive header blockquote lines
also merge into one counted unit.
Blank lines now separate the header
entries. Each entry ends with a
period. This format change is
visible in the headers only.

Out of scope and unchanged:
paragraph-too-long warnings
(330 to 340, from added sentences),
ing-form warnings (180),
noun-cluster warnings (14 to 15),
contraction errors (8),
provenance errors (21), and the
remaining semicolon errors (30).
No sentence was left unsplit.
No split needed a meaning choice.

## Second-tier form statements

Each statement states a form that
the existing text already forced.
No form was invented. Sites:

- Parent §3.3 ROB-head walk: at most
  `commitWidth` heads examined in
  each cycle, one head batch in each
  cycle, every matching barrier or
  SC head sets in that cycle.
  Retire entry examination is
  `VsqWalkChunk` (VSQ §3.2 #1b).
  Unconsumed heads stay latched and
  present again.
- VectorLSQ §2 iq-latch index: two
  direct-indexed arrays. The load
  slot is `lq_idx` modulo the VLQ
  partition depth. The store slot is
  the low `SQIdxW` bits of `vsq_id`.
  No CAM by `rob_idx` stands on the
  free edges. A squash drop tests
  every live latch.
- Parent §3.3 and §3.4 LRQ commit
  walk: the `committed` mark is a
  broadcast predicate match over all
  `LRQSize` entries, at most
  `commitWidth` head keys in each
  cycle. The `release_owed` compare
  is a broadcast match over all
  `LRQSize` entries. Every match
  sets in the trigger pass. The bit
  lives on the LRQ entry (LRQ §2)
  and clears at free.
- StoreSetCL §3.4 #5 `free_store`
  rate: at most
  `min(VSQ_FREE_NOTIFY_MAX, VsqWalkChunk)`
  calls in each cycle, 16 at default,
  one call for each FREE or DEALLOC
  event. A wider burst spreads over
  successive passes.
- VSQ §1.1 `set_executed` guard:
  each of five slots direct-indexes
  its `vsq_id` entry. The guard reads
  the `marked` bit only. The
  `allocated` term is the derived
  position predicate. No scan stands.
  The form is R5, B1.
- PSQ §3.1 free-list preview: the
  preview direct-indexes the bank
  free list at `headPtr + offset`.
  The offset is call order among
  that bank's allocating calls.
  At most `storeAddrPorts + VStoreAddrPorts`
  previews stand in each cycle.
  The width is `PsIdxW`. No scan
  stands.
- MergeBuffer §3.2 #6 completion
  candidate read: each examined
  clean candidate direct-indexes one
  VLQ entry. The slot is `entry_id`
  modulo the VLQ partition depth.
  The read returns `rob_idx` and
  `marked`. At most
  `MergeBufferWalkChunk` reads stand
  in each cycle. The fire reuses the
  winner read.
- LRQ forms: the `mdp_wakeup` hit
  test (LRQ §3.2 `C_MA` row) is a
  broadcast over all `LRQSize`
  entries in the step-(0) pass, at
  most `DependentBroadcastWidth`
  ids, every hit latches, no chunk
  and no queue. The detail-loss
  clear (LRQ §2) is a broadcast over
  all `LRQSize` entries. Every
  surviving younger fault-bit entry
  clears in the record-clear pass.
  No cursor stands. The free
  evaluation (LRQ §3.5) is a step-(1)
  predicate over all `LRQSize`
  entries in each pass, R1,
  E`LRQSize`, B9.
- RAW visibility release (RAW
  §3.2 #1): a broadcast scan over
  all `RAWSize` entries in each
  pass. Banking stands unchanged
  (RAW §0). The `need_check`
  snapshot (RAW §3.3 #1) is one
  snapshot over `RAWSize / RawBanks`
  bank entries, at most `P0Slots`
  snapshots in each cycle. A queued
  snapshot rides its record. No
  re-snapshot stands at P0.
- RAR frontier-free (RAR §3.3): a
  broadcast over all `RARSize`
  entries in every cycle. Banking
  stands unchanged (RAR §0). One
  VLQ gate bit-read by direct slot
  index stands for each allocated
  entry.
- StoreSetCL §2 recency: the MRU
  move and the LRU select each
  examine every rank, E`LFSTEntries`,
  B`SSIDW`, no cursor. At most
  `StoreInsertPorts` alloc-hit moves
  and at most one training move
  stand in each cycle.

Stated already, no edit: the
vacuous-squash `lq_free_edge` arm
(LRQ §3.5, VLQ §3.3 and §3.4 step 1).
One squash delivers every cancelled
entry in one pass. The delivery
batch capacity is at least `VLQSize`.

## Residue, not invented

- PSQ early-form park preview: the
  §3.2 park also pops the free list
  (PSQ §2). Its preview, offset, and
  aggregate form is unstated.
  LQSupport §1.1's aggregate count
  covers `write_addr` only.
  Question: does the park preview
  through `allocate_slot(offset)` in
  the same per-bank aggregate, in
  what offset order against
  `write_addr`, and what is the total
  `do_allocate(count)` bound when
  park and `write_addr` allocate in
  one cycle? This needs a ruling.
- Broadcast pricing excess: several
  stated broadcast forms exceed the
  Block §0 scan budget B×E ≤ 512
  with no waive in text. LRQ free
  evaluation is E60×B9 = 540. RAW
  release is about E56×B10 = 560.
  RAR frontier-free is about
  E96×B10 = 960, plus gate bit-reads.
  LRQ detail-loss clear is about
  E60×B11 = 660. The LRQ commit-mark,
  `release_owed`, and `mdp_wakeup`
  compares and the VectorLSQ squash
  drop are unpriced. Their B depends
  on `ROBIdxW` or dest width.
  Question: waive these broadcast
  endpoints as a class or per site,
  or chunk or redesign any of them?
  No waive was invented here.
- Observed inconsistency, not
  edited: StoreSetCL §3.4 #5 lists
  two `free_store` triggers. Parent
  §3.2 order 8b and VSQ §3.2 #1a
  list three: drain, retire edge,
  and cancel landing. The landed
  rate form keys on every FREE or
  DEALLOC event. It covers all three.

## Residue resolution, semi-auto

User ruling 2027-01-01: waive the
broadcast forms as a class.
Block §0 I23 records the class.
The class covers the LRQ free
evaluation, the RAW visibility
release, the RAR frontier free, and
the LRQ detail-loss clear.
The class also covers the LRQ
commit mark, the LRQ `release_owed`
compare, the LRQ `mdp_wakeup` hit
test, and the VectorLSQ squash drop.
I22 stands as the squash-mark
member. Metrics, the class
boundary, and the reopening terms
stand in I23. No mechanism changes.
No code conformance is owed.

The park preview residue resolves
semi-auto by structure reuse.
A park allocation previews in the
same per-bank aggregate as
`write_addr` (PSQ §3.2).
Offsets follow §4 step 3 pass
order, `write_addr` calls first.
One `do_allocate(count)` for each
bank confirms both forms.
The count bound is 6 at parity.
A park past the bank free count
Nacks and allocates nothing.
LQSupport §1.1 states the same
aggregate and bound.

The `free_store` trigger count
resolves semi-auto by alignment
with Parent §3.2 order 8b.
Three triggers stand: drain,
retire edge, and cancel landing.
StoreSetCL §1.1 and §3.4 #5 state
all three. The handler keys on
the FREE/DEALLOC event alone.

## Gates

`tools/run_gates.sh` and the LSQ
checker run stand in the landing
report. The LSQ checker shows
0 `sentence-too-long` and
0 `procedural-too-long` after this
landing. Other checker classes
stand as counted above.
No code conformance is owed for
the sentence sweep. The form
statements state existing forms.
Code that differs from a stated
form is a deviation to report,
not a change this landing makes.

## Clarity audit expansion (second audit)

I23 now states per-key metrics and aggregate waive cover.
Free and drop members produce no guard bit. I22 sites
stand under I22 terms. Key-count growth reopens I23.
PSQ preview count contradiction is fixed: `write_addr`
previews and park previews have separate bounds in one
aggregate. Dropped `write_addr` takes no offset. Park
offset stands on Nack and confirms no slot. VSQ garbled
cancel sentence is rewritten. StoreSet `free_store`
trigger (a) fires at FREE/DEALLOC landing, not W20.

Residue needing ruling: `release_owed` keys in each cycle;
VectorLSQ drop slot-reuse timing; `write_addr` preview
past bank free count fate or credit guarantee; RAR gate-read
and MergeBuffer indexed-read pricing; StoreSet recency and
VSQ `set_executed` aggregate pricing.
