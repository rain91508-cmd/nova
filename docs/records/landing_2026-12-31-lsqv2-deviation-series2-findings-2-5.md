---
kind: landing
date: 2026-12-31
topic: lsqv2-deviation-series2-findings-2-5
queue-id: DEV2-S1,DEV2-S3,DEV2-S7
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_VirtualStoreQueue, LSQv2_StoreUnit, LSQv2_LSQParentCL, LSQv2_LoadUnit]
supersedes: []
---

# LSQv2 deviation series 2 — findings (2) and (5) landing

Branch `deviation/lsqv2-main-audit`, base `2d3964c`
(origin/main merged fast-forward from `f98744c` before
the slice; the MMU PMA changes are orthogonal). This
landing is uncommitted. Rulings:
`adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`,
semi-auto-ruled (spec stands; bandwidth coherence;
rare-case low cost), plan slices DEV2-S1/S3/S7 relevant
parts only. Scope is ranked findings (2) and (5) plus
the vse `delivered_mask` item of finding (9). No spec
clause proved functionally wrong; the implementation
aligned to spec. No queue row is removed: DEV2-S1, S3
and S7 each keep their remaining groups.

## Finding (2) — PSQ identity and park overcommit

Reserve-on-preview (PSQ section 3.1 preview/confirm,
judgment call J2). `write_addr` and park-form
`write_data` reserve their free-list slot at preview,
in call order, each counting the other's reservations.
The returned `ps_idx` is the slot commit allocates. A
reservation dropped at commit (redirect, cancel,
replay-free, chain completed, park already resident)
confirms and frees through `free_mask`, a one-cycle
return on the rare path, instead of shifting the slots
preview already returned. Park overcommit now Nacks at
preview (PSQ section 3.2); an accepted park is never
dropped at commit. A park that needs no slot (chain
complete, park resident, dead owner) reserves none and
does not Nack.

Incarnation checks on every meta/slot writer in scope.
`PsqWriteDataReq` carries owner `vsq_pos` and
`alloc_gen`; cflow and resolve writes land only on a
live, non-park entry whose tid, `vsq_pos` and
`alloc_gen` all match, so a stale write onto a recycled
slot drops. `alloc_gen` rides the `write_addr` response,
`read_uop_entry_info`, and the AMO old-value/resolution
path. Vec-uop and park scatter key on `vsq_pos`, not
`vsq_id`, and owner-check each chain entry.
`w1a_alloc_clear` clears only the named incarnation.
`reserve_credits` asserts instead of overwriting a live
meta of a different incarnation. `set_can_wb` and
`redirect_clean` ingress are batched (depth 4, fail-loud
on overflow); a second batch in one cycle no longer
overwrites the first in the Parent forwarding path.

## Finding (5) — VSQ staged canWB/redirect

Root1 pacing extended to the staged outputs. A 4-deep
skid queue stands behind each staged emit slot
(`set_can_wb`, `redirect_clean`); a producer batch
never overwrites an unsent staged batch, the slot
refills oldest-first on drain, and skid overflow
asserts instead of losing the edge. The retire walk
stops when the canWB batch is full instead of marking
entries canWB while dropping their positions, and a
grant batch flushes before a retire batch of another
thread mixes into it.

## vse delivered_mask

`delivered_mask` is now read and written (StoreUnit
section 3.5 #3). Parent marks delivery on each accepted
whole-uop park/scatter (a Nacked park marks nothing,
section 3.5 #4) and on each per-cflow STA-s1 route;
a re-triggered STD with a full mask skips the PSQ
write, and the STA-s1 route skips delivered cflows.
The vstd record latches `sta_done` and `expected_mask`
at last-cflow STA departure and frees only when the
mask completes; it no longer frees at STA departure
with delivery incomplete. A same-occupancy STD
re-trigger preserves the mask; a recycled `vsq_id` at a
new `vsq_pos` starts fresh, and `read_vstd_for_uop`
keys on `vsq_pos`.

## Paired-echo skid (vse32 freeze root)

The vse32 freeze (committed 3140, trap-handler loads) traced
to the LoadUnit paired data echo buffer: one slot per lane,
overwritten unconditionally on each echo drain, and cleared
on a later paired-accept with a different key. A younger
echo on the lane destroyed an older unconsumed echo; the
older pass parked at s3 forever and its LRQ entry stayed
scheduled. The paired echo is exactly-once per key
(ADR-0005), so the transport now skids like the finding (5)
staged outputs.

`paired_resp_buf` is a per-lane skid queue, depth 8
(`PAIRED_ECHO_SKID_DEPTH`), oldest first. Distinct paired
passes on one lane are bounded by the s0..s3 latches
(hold_park mirrors the parked s3 pass); depth 8 is twice
that, covering a duplicate generation of the same key (an
LRQ reissue re-pairs while the prior echo is still
buffered). An echo appends to the skid and never overwrites
an unsent one; overflow asserts
(`LoadUnit::paired echo skid overflow`), because the Parent
delivery seam is fire-and-forget with no ready path back,
so backpressure would need a Parent change. The
accepted-clear is removed: Parent suppresses echoes landing
after the s3 fate, and every s3 fate clears its own matched
slot, so no stale echo accumulates. s3 searches the skid by
key, oldest first, and clears only the consumed slot,
keeping younger echoes queued behind it.

## Verification

Red first: six new UVM-style scenarios in
`tests/lsqv2_uvm.rs` (module `dev2`) failed before the
fix for the defect reasons and pass after: returned
`ps_idx` after redirect drop, park overcommit,
stale cflow/resolve on a recycled slot, vec-uop and
meta incarnation, VSQ staged overwrite under a
not-ready sink, vstd free gating. A seventh scenario
covers the paired-echo skid: two paired passes in flight
on one lane, both echoes landing in one batch before s3
consumes the older; before the fix the older pass parked
uncompleted, after it both passes complete with their own
data and no redelivery. Targeted suites green:
`lsqv2_uvm` 70/70, `lsqv2_paired_neighbour` 3/3,
`lsqv2_store_vec` 6/6, `lsqv2_pipelines` 3/3,
`lsqv2_queues` 3/3, `lsqv2_foundations` 14/14,
`lsqv2_ledgers` 5/5 (release, locked). Full suite and
ACT4 stay CI-tier.

vse32 cachehier (`Vls32-vse32.v-00.elf`): with findings
(2) and (5) alone, committed reached 3140 at 100000
cycles and did not halt. With the paired-echo skid,
committed passes the frozen point (3167 at 30000 cycles,
pc `0x80006684`), then the run panics between 30000 and
40000 cycles in `VLQ::mark_committed` (position outside
live window, `vlq.rs:527`) — the next defect past the
freeze, in an unlanded slice. The 100000-cycle run ends
in that panic, not the freeze.

## Ratchet/UVM framework notes

Two framework restrictions shaped the form, neither a
defect: a plain helper method touching pending storage
or writing component fields is rejected by the purity
check, and `macro_rules` inside a CL body is not
macro-visible. Staging and preview counting are
inlined at each site instead of shared helpers.

## Judgment calls

- Skid depth 4 with fail-loud overflow, sized to the
  Parent feedback batch depth; sustained downstream
  blockage beyond that asserts rather than dropping.
- Dropped reservations return through `free_mask` one
  cycle later (rare path) instead of a same-cycle
  free-list bypass.
- Whole-uop delivery marks every delivered bit; the
  per-cflow bits then only gate the STA-s1 route.

## Duplicate completion settlement (VLQ panic follow-on)

vse32 cachehier past the paired-echo freeze panicked at
VLQ mark_committed outside the live window: pos 896,
deq=enq=898, entry already committed and dequeued.
Root: duplicate generation of one load uop; two passes
of the same lq_pos complete, and Parent settled both,
re-responding and re-marking. Spec VLQ §3.2 makes the
duplicate mark a hard raise; settlement is exactly-once
per uop (DEV2-S3 loss-path class). Fix: Parent s3
liveness requires the pending record not completed and
not settled earlier in the same pass (same-cycle lane
duplicate); duplicate MergeBuffer create is dropped the
same way. Red UVM
dev2_duplicate_load_completion_settles_exactly_once
panicked at the VLQ assert pre-fix; lsqv2_uvm 71/71
post-fix.
