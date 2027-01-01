---
kind: landing
date: 2027-01-01
topic: pending-vlq-integrate
queue-id: LSQ-27
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_VirtualLoadQueue, LSQv2_LoadUnit, LSQv2_StoreUnit, LSQv2_VectorLSQ, LSQv2_VirtualStoreQueue, LSQv2_TestbenchInjection]
supersedes: []
---

# Pending table integrated into the VLQ entry

Human-ruled 2027-01-01: integrate the unique
pending fields into the VLQ entry. Delete the
separate table. The audit found no functional
reason for the separate table. The table was
already VLQ-shaped: the same per-thread
partition, the same `lq_idx` index, the same
dispatch write edge, and the named VLQ entry's
lifetime. Baseline Nova 372f017 plus the
uncommitted RAW, RAR, StoreSet banking, and
NSQ ring batches. Uncommitted at landing.

- The dispatch marks latch in the VLQ entry
  at `enq_alloc` (VLQ 1.1, 2; Parent 3.7
  point 2, W18a). The parent computes the
  marks at dispatch. The router role is
  unchanged. The storage moves. The marks are
  `sq_snap`, `ss_dep`, `aq_class`, `aq_ref`,
  and `strictly_ordered`. The pair fields are
  `amo_sq_phys_idx`, `amo_std_done`, and
  `pair_live`. The issue fields are
  `force_virt` and `load_execute`. The entry
  grows by about 46 bits. The table held
  about 78 bits for each entry. The overlap
  saving is about 32 bits for each entry,
  about 3.8 Kb at depth 120.
- Overlap is deleted. `valid` derives from
  `allocated` and not `marked`. `lq_idx` is
  the index. `rob_idx`, `isvec`, and `fs_idx`
  are entry fields already. `uop_idx` and
  `mb_index` ride the IQ dispatch echo (W1g).
  No copy stands in the entry.
- Reads run through `entry_marks(tid,
  lq_idx)` (VLQ 1.2, Parent mesh row 1,
  W18b). The read is combinational and
  indexed. Worst-case reads are at most 4 in
  one cycle. The read form passes the array
  read budget at depth 120.
- `set_amo_std_done` is a new VLQ setter
  (W18c). The STD accept names a `vsq_id`.
  The parent reads that VSQ entry's
  `amo_pair_lq_idx` by direct index. The
  setter names the load entry. The old
  match scan over the table is deleted. The
  vec width is the STD accept rate.
- `pair_live` closes the replay lifetime
  mismatch. A replay-free clears `pair_live`
  and `amo_std_done` through `set_pair_live`
  (W18c, Parent 3.7 point 8). The marks stay
  latched. No presenter reads the marks in
  the replay window. The LRQ entry dies at
  the same edge. Re-promotion sets
  `pair_live` again. `amo_std_done` stays
  clear until the re-STD accept. The gate
  reads a clear `pair_live` as `amo_std_done`
  clear.
- Squash runs no invalidation walk (Parent
  3.2 order 7c). The order 1 VLQ mark kills
  the entries. The marks die by derivation.
  The pending rob scan is deleted. The index
  reuses only after the dequeue advance
  passes the marked entry.
- `w46_duty` is an explicit entry bit. The
  last sibling request sets the bit at
  dispatch. A partial squash moves the bit
  to the last surviving sibling in the order
  1 pass (VLQ 3.4). The check reads position
  `boundary_pos - 1` for a live entry with
  the same `fs_idx`. One write lands.
- The W46 custody capture closes the
  dequeue-before-commit gap. The duty entry
  can dequeue at completion. Commit release
  comes later. The slot can re-allocate
  after the ring wraps. The VLQ
  `w46_capture` read publishes the pair at
  dequeue and at the retire watermark. The
  parent captures the pair into
  `state_w46_custody[tid]` (Parent 2, 3.7
  point 6). One record stands for each live
  fault record. The depth is at most
  `FaultRecordEntries`. The fire edges are
  the watermark edge, the whole-instruction
  squash edge, and the partial squash
  re-target edge. The fire is exactly once.
- The dictionary term `pending table` is
  replaced by `entry marks`. Block 3.6,
  LoadUnit, StoreUnit, VectorLSQ, VSQ, and
  TestbenchInjection conform to the entry
  carrier. `amo_pending` keeps its name. The
  producer is the VLQ `entry_marks` read.

Judgment calls, strikeable: the custody
record form. The audit named a retained
queue with capture at dequeue or watermark.
The landed form creates the record at
sibling 0 dispatch with `first_pos`. The
partial squash re-target uses `first_pos`
and `release_pos`. No chunk walk over the
marked range runs. The duty move plus the
custody record cover the marked cases. A
regenerated suffix creates no second record
for the same `fs_idx`. The `set_pair_live`
vec bound is 2: one clear and one set in
one cycle.

Code conformance is owed in the deviation
chat: widened `enq_alloc` payload, entry
mark fields, `entry_marks` read, the two
setters, `pair_live` replay form, and
deletion of the pending table and its squash
walk. Queue LSQ-27 carries the residue.

Later change, same day: LSQ-32 deletes the
`w46_duty` bit, the `w46_capture` read, and
the custody queue described above. The W46
free duty takes the stamped, pending, and
freed form of Parent 3.7 point 6. The entry
marks, setters, and `pair_live` form of this
landing stand. Read the two W46 bullets
above as history, not as the current form.
