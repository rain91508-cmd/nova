---
kind: landing
date: 2026-12-30
topic: lsqv2-deviation-resolution
queue-id: DEV-S4
blocks: [LSQv2_LSQParentCL, LSQv2_MergeBuffer, LSQv2_PhysicalStoreQueue, LSQv2_Block, LSQv2_TestbenchInjection, LSQv2_VirtualStoreQueue]
supersedes: []
---

# DEV-S4 landing — DEV-07 coupled fault-record free mechanisms

Ruling source: human-ruled H1 (presentation guarantee, two
mechanisms), semi-auto-ruled F1/F3/F4 (contradiction: spec
stands; rare-case rule against payload widening), judgment J2
(payload stays `(tid, fs_idx)`, exactly-once by construction, no
generation field), per
`adjudication_2026-12-30-lsqv2-deviation-grill.md`. Plan:
`docs/plans/2026-12-30-lsqv2-deviation-implementation-plan.md`
DEV-S4. Landed in working tree only, on top of the uncommitted
DEV-S1 to DEV-S3 stack at `304245e`; not committed, not pushed
(owner word owed, exact file list in the session report). The
untracked `=` file was left untouched. The DEV-S3 breaker
`gen_stalled` gap is untouched; no DEV-S4 mechanism forces it.

## Defect (audit DEV-07 F1 to F4)

The Parent fired `fault_state_free` when the retire watermark
passed sibling 0, freeing the fault record under live younger
siblings, which then consulted a reallocated record. The squash,
fault-retire, and interrupt arms did not exist in the Parent;
MergeBuffer bulk-freed fault records on squash by sibling-0
`rob_idx` range, against its own absence statement. Free
delivery used a depth-4 batch against commit width 8 with the
`try_call` result discarded, so burst frees leaked permanently.
`alloc_slot` `ok:false` (full fault table) still enqueued the
dispatch with an invalid `fs_idx`, silently vanishing the load.
The double-free guard was valid-plus-tid with no generation.

## Changes

- `src/cl/lsq_v2/parent.rs`: owner bit `fs_owner` on
  `PendingLqRecord` (line 346), latched at the pending-record
  latch from `sib_total` (`uop_idx + 1 == sib_total`, line
  4917). Commit release queues a free only for the owner
  record the retire watermark covers (line 5052), so the last
  surviving sibling frees and a repeated watermark finds no
  owner. Squash runs a single-pass collect-reduce over
  fault-record groups keyed directly by `fs_idx` (line 4607):
  a group with no surviving sibling queues exactly one free; a
  group whose owner is killed, or was never dispatched
  (in-order dispatch puts it past the boundary), promotes its
  last surviving sibling to owner. Generated frees wait in a
  retention queue (circular buffer, depth `VLQ_SZ`, lines
  805-817) and deliver to MergeBuffer at the batch rate,
  4 per cycle, popping only successful calls (line 3387), so
  no free is lost to a discarded `try_call`. Queue depth
  `VLQ_SZ` bounds by construction: each queued entry names a
  distinct still-valid fault record. Sibling-0 admission gates
  on a sampled fault-record free count (line 1530), so a full
  table NACKs the whole dispatch at `insert_load`;
  `alloc_slot` `ok:false` past that gate is now a loud assert
  (line 4014), never a silent vanish. The external Parent
  `fault_state_free` callee and its forwarding are deleted;
  the Parent auto-fire is the only producer, payload unchanged
  `(tid, fs_idx)`.
- `src/cl/lsq_v2/merge_buffer.rs`: bulk squash free of
  `instr_fault_state` deleted in the same slice (absence
  statement at line 802); new combinational `fs_free_count`
  read mirroring `mb_free_count` (line 663) for the Parent
  admission shadow. The MergeBuffer `fault_state_free` callee
  stays as the W46 target.
- `tests/lsqv2_uvm.rs` (DEV-S1 to S3 environment extended):
  commit-loads, squash, and vector-exec agents; a W46 tap
  monitor observing every Parent fire; directed scenarios for
  last-sibling-only free with no realloc under live siblings,
  partial-squash promotion, squash-no-survivor free,
  fault-retire and interrupt in both presentation forms
  (squash covering the instruction, retire watermark covering
  the last sibling), 8-free commit burst, bulk squash drain
  with an older survivor, table-full NACK with post-drain
  no-vanish checks, and double-free alias across reallocation.
  Siblings execute vacuously so retire watermarks are legal
  presentations; fault-record validity is peeked in
  MergeBuffer state because no external port exposes it.
- `tests/lsqv2_integration.rs`: the W46 test no longer drives
  the deleted external callee; it executes both siblings and
  retires them, checking the record stays live until the last
  sibling retires and frees on the Parent auto-fire.

HW price: 1 owner bit per pending record; squash
collect-reduce is one pass with direct-indexed group state on
the rare squash path, no `VLQ_SZ`-squared compare; retention
queue is a `VLQ_SZ`-deep circular buffer of `(tid, fs_idx)`
drained at the existing batch rate, absorbing commit-width
bunching without widening the batch; admission adds one
sampled count shadow mirroring `mb_free_shadow`. No payload
widening, no generation field, no common-case merge-point
deferral: free delivery may lag generation by the drain rate,
which only delays fault-record reuse, never correctness.

## Spec fold (H1 presentation guarantee)

- Parent W46 restated as the two mechanisms plus the
  presentation guarantee: fault-retire and interrupt present
  as a squash that covers the instruction, or as a retire
  watermark that covers the last sibling; no distinct fault
  or interrupt arm exists; the Parent retains each free until
  MergeBuffer accepts it. Parent §2 pending-table row now
  carries `fs_idx` and states one record per instruction
  carries the W46 free, moving to the last surviving sibling
  record on a partial squash.
- MergeBuffer §1.1 `fault_state_free` row and §3.3 fault-record
  exclusion now reference Parent W46 instead of restating the
  arm list; the absence statement stands.
- Restatement sweep by meaning class (fault-retire, interrupt,
  four arms, squash cancel of sibling 0): TestbenchInjection
  two-configuration paragraph and `fault_state_free` driver
  row conformed to the presentation guarantee and the W46
  reference, with the ruling provenance removed from spec
  text. Remaining hits classified: MergeBuffer wiring/consumes
  headers and §2 table row name the W46 edge only; VSQ
  interrupt composition is the drain-then-interrupt rule, a
  different mechanism, unchanged.

## PSQ low-first conformance (owed S1 flag, recorded separately)

The carried PSQ hi-first stale statement is folded in this
spec-land pass, separate from DEV-S4: PSQ §0 single-address
paragraph now presents the low line first, conforming to PSQ
§3.1 and StoreUnit §3.6 #2. The meaning-class sweep widened
the site set: Block cross-line row, Parent cross-line bullet
(prepend form removed; low side appends as link head),
TestbenchInjection responder paragraph, and the VSQ
`link_head` row (prepend wording replaced by first-allocation
write plus tail append) all conformed. No code change; DEV-S1
already landed the low-first mechanism.

## Red evidence (before the fix)

`cargo test --release --locked --test lsqv2_uvm dev_s4` on
the pre-fix tree (DEV-S1 to S3 stack plus the new DEV-S4
tests): 0 passed, 10 failed, each naming its defect signature:

- Last-sibling: `early_free_sibling0` at sibling-0 retire,
  then `realloc_under_live_siblings` (new instruction took
  `fs_idx` 0 under the live sibling).
- Partial-squash promotion: `early_free_sibling0` when the
  promoted owner's older sibling retired.
- No-survivor, fault-squash, interrupt-squash, bulk drain,
  alias: `bulk_squash_free_without_w46` (record freed by the
  MergeBuffer bulk path, W46 log empty).
- Burst 8: `lost_free` on `fs_idx` 4 to 7; only 4 of 8 frees
  fired.
- Table full: dispatch into the full table accepted instead
  of NACK; after retire 20 of 24 records remained, 4 frees
  fired.

## Verification (after the fix, exact configuration)

All on whss5, release profile, locked dependencies:

- `cargo test --release --locked --test lsqv2_uvm` — 26
  passed, 0 failed (16 DEV-S1 to S3 plus 10 DEV-S4).
- `cargo test --release --locked --test lsqv2_integration` —
  12 passed, 0 failed.
- `cargo test --release --locked --test lsqv2_store_vec` — 6
  passed, 0 failed.
- Cosim vec_lsu ELF: skipped. Only `tests/isa_vectors/vec_lsu.S`
  exists in the tree, no prebuilt ELF, and rebuilding
  `nova_run` plus the ELF and locating the Sail simulator is
  the same long setup recorded at DEV-S1, outside the
  short-run scope. Owed with the next cosim run.
- Gates: `tools/run_gates.sh` passed (record gate
  indexed=168 topics=37 unindexed=0, generated lint PASS,
  STE100 0 errors / 150 pre-existing warnings over the 14
  migrated files). The LSQ spec files are not in the STE100
  gate set; `check_ste100.py` over the six changed LSQ files
  directly reports 99 errors / 822 warnings, all pre-existing
  in the unmigrated set, with no error on any line this slice
  changed. The gates do not check LSQ behavior or coverage.

## Coverage

DEV-S4 clause coverpoint 12/12 bins hit, arm-by-shape cross
8/8 cells hit, no waivers beyond the declared ignore cells
(`lsqv2_dev_s4_free_clause` 12 samples,
`lsqv2_dev_s4_arm_x_shape` 11 samples):

- Hit cells: commit-release by single-sibling, multi-sibling,
  and burst-8 shapes; squash-no-survivor by single-sibling,
  multi-sibling, and bulk-many shapes; promotion-commit by
  partial-squash shape; alloc-NACK by table-full shape.
- Waived (ignore) cells: partial-squash shape under the
  commit-release and squash-no-survivor arms (it is the
  promotion arm's shape), bulk/burst/table shapes under arms
  that do not own them, and every non-table shape under the
  alloc-NACK arm. Reasons are stated at the cross declaration.
- Illegal bins `early_free_sibling0`, `double_free`,
  `lost_free`, `bulk_squash_free_without_w46`,
  `alloc_ok_false_vanish`, and `realloc_under_live_siblings`
  name the defect signatures; none hit after the fix, each
  hit in the red run above except `double_free` and
  `alloc_ok_false_vanish`, whose scenarios failed earlier on
  the bulk-free and NACK legs.

Scope honesty: the fault table depth equals the VLQ depth, so
the table-full NACK at the Parent seam is jointly gated with
VLQ room in some presentations; the directed scenario fills
the table through vacuous execution (VLQ entries dequeue,
fault records stay), which isolates the fault-table gate, and
the discriminating legs are the NACK itself and no
accepted-but-vanished dispatch after the drain. Fault-retire
and interrupt are verified in their two presentation forms at
the Parent boundary, which is the H1 guarantee; Commit-side
generation of those presentations is outside this environment.

## Judgment calls (strikeable)

- Free generation moved into `commit_state` (owner commit
  scan and squash collect-reduce) with delivery from the
  retention queue in the next `#[once]` passes, instead of
  firing in the generation cycle. Delivery lags generation by
  one cycle plus drain position; reuse of the fault record is
  delayed, never early. This is what makes exactly-once and
  losslessness structural: the owner record clear and the
  queue append are the same commit edge.
- Promotion also covers the owner-never-dispatched case: on
  any squash, an ownerless surviving group promotes its last
  surviving sibling. In-order dispatch puts an undispatched
  owner past the squash boundary, so it cannot arrive later;
  a group whose owner survives already carries the bit and is
  untouched.
- `alloc_slot` `ok:false` past the admission gate asserts
  loudly. The gate (sampled free counts minus pending
  inserts, mirroring `mb_free_shadow`) makes it unreachable
  for an accepted dispatch; the assert keeps a future gate
  hole from reintroducing the silent vanish.
- The hi-first sweep widened past the owed PSQ site to the
  Block, Parent, TestbenchInjection, and VSQ restatements,
  recorded separately above; strikeable if the owner wants
  those sites in their own slice, but leaving them would keep
  the spec set internally contradictory.

## Plan versus actual

Plan DEV-S4 items all landed as one coupled slice: owner bit
latch, last-surviving commit release, squash-no-survivor free
with promotion, bulk squash free deleted in the same slice,
lossless retention delivery, alloc NACK of whole dispatch,
exactly-once payload `(tid, fs_idx)`, external callee deleted,
H1 spec fold with restatement sweep, owed PSQ low-first fold
recorded separately. Additions beyond the plan text: the UVM
environment extension (owner rule), the integration W46 test
rework forced by the callee deletion, and the widened
hi-first sweep, each named above. Queue row DEV-S4 removed
with this record; records INDEX regenerated by the gate
script.
