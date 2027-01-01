---
kind: landing
date: 2027-01-01
topic: redirect-clean-chunk-per-queue-walk
queue-id: LSQ-35
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_LSQParentCL, LSQv2_VirtualStoreQueue, LSQv2_VirtualLoadQueue, LSQv2_MergeBuffer]
supersedes: []
---

# Redirect clean chunked walk, per-queue walk chunks

Human-ruled 2027-01-01, array read
audit, ordered scans 1-by-1:
`redirect_clean` (R1, E128, B5,
640 endpoints) takes the chunked
walk at width 16, and the chunk
width is configurable per queue.
Baseline Nova 372f017 plus the
uncommitted banking, NSQ ring,
pending-integration, held-dest,
victim presearch, LRQ counter,
DTLB tracker, W46 custody,
retry-index, and park-rerun
batches. Uncommitted at landing.

- Per-queue parameters: the single
  `FrontierWalkChunk` splits into
  `PsqWalkChunk`, `VsqWalkChunk`,
  `VlqWalkChunk`, `NsqWalkChunk`,
  and `MergeBufferWalkChunk`. Each
  defaults to 16 at every tier,
  minimal config included (Block
  2.3, 2.4). Each carries its own
  floor (Block 2.6): PSQ covers the
  frontier and drain sustained
  rates, VSQ the retire rate, VLQ
  the dequeue rate, NSQ the
  dispatch hole rate, MergeBuffer
  at least one candidate per cycle.
  Every walk site names its owning
  queue's parameter: PSQ frontier
  folds, drain cursor, and clean
  walk; VSQ retire walk and free
  pacing; VLQ dequeue scan; NSQ
  promotion-head skip; MergeBuffer
  completion scan. No
  `FrontierWalkChunk` name stands
  in the spec set.
- Redirect clean form: the call
  latches the cancel range into
  `state_redirect_clean[tid]`, a
  pending clean-range queue (PSQ
  2, 3.7). The clean walk examines
  at most `PsqWalkChunk` range
  positions in each cycle, in
  VSQ-id order, oldest range
  first. At each position the walk
  clears the cflow chain fields,
  the `sta_done` record, and the
  reached slots' `settle_record`
  pairs. A full-range clean takes
  at most 8 cycles at the parity
  default. A new range that
  overlaps or touches a queued
  range merges into it. A disjoint
  range queues behind the older
  ranges. Queue depth is
  `ceil((VSQSize /
  NumEnabledThreads) /
  PsqWalkChunk) + 1` for each
  thread: 9 at parity.
- Logical death does not wait for
  the walk. The VSQ `marked` bit
  sets in the same fan-out pass
  (VSQ 3.3 step 1). Every PSQ
  consumer guards on that bit by
  direct index: forwarding
  eligibility (PSQ 3.3), write
  drops, section 3.9 re-issue and
  deferred fire suppression, drain
  disjointness through `canWB`,
  and the frontier skip term. No
  guard scans the pending ranges.
  Frontier re-base stays at the
  call. Credit payment is
  unchanged: per-entry frees pay
  as the walk reaches slots, and
  `cancel_return` pays the derived
  remainder at the VSQ free edge,
  whichever order the two take.
- Sites conformed: Block 0, 2.3,
  2.4, 2.6, 6.6, 9; Parent 3.2
  order 3, 3.4, 3.6, 4.2; PSQ 1.1,
  2, 3.3, 3.5, 3.7, 3.8, 4; VSQ
  1.2, 3.2, 3.3; VLQ 3.3, 4;
  MergeBuffer 3.2.
- Judgment calls, flagged
  strikeable: the pending-range
  queue form and its derived depth
  (a second redirect during an
  active clean merges or queues,
  never stalls the fan-out); the
  per-queue floor split; a
  data-only park clears through
  its owner position test, the
  same keyed-test form victim
  selection already uses; a
  settle pair for an unreached
  slot can set `raw_check_settled`
  on the dead entry, with no
  consumer release behind the
  frontier skip term.
- Residue: code conformance owed
  to the deviation chat, clean-walk
  lag qualification (second
  redirect merge and queue arms,
  forwarding and write guards
  before walk arrival, credit
  total across both payment
  orders).
Clarity expansion (2027-01-01 audit, no mechanism change):
- Notation at Block 0. `redirect_clean` was R1,
  E128, B5: 640 endpoints. B5 is the range
  predicate width for each entry. The chunked walk
  bounds E to `PsqWalkChunk` positions in a cycle.
- Range merge stands at PSQ 3.7. A range is
  half-open [`lo`, `hi`) in ring space. The call
  range is `vsq_snap` to the enqueue frontier at
  the call. Overlap or touch, no gap position,
  merges. The merged range takes the older `lo`
  and the younger `hi`. A head merge keeps the
  cursor. A disjoint range queues behind older
  ranges. Queue depth is
  `ceil((VSQSize / NumEnabledThreads) /
  PsqWalkChunk) + 1` for each thread, 9 at parity.
  Residue: a new range that bridges two queued
  ranges, and the merge order of that case, stand
  in no spec sentence.
- Walk rate is `PsqWalkChunk` positions in each
  cycle, oldest range first, VSQ-id order. A
  position is one VSQ slot with its whole chain.
  Length L takes at most `ceil(L / PsqWalkChunk)`
  cycles. Queued ranges add. Residue: whether
  each thread queue walks in the same cycle, or
  one walk serves all threads, stands in no spec
  sentence. PSQ 4 step 1 states one chunk.
- Floors, Block 2.6: `PsqWalkChunk` covers the
  frontier-fold and drain-cursor sustained rates.
  The redirect clean walk takes no sustained-rate
  floor past that bound. `VsqWalkChunk` covers the
  retire rate. `VlqWalkChunk` covers the dequeue
  rate. `NsqWalkChunk` covers the dispatch hole
  rate. `MergeBufferWalkChunk` is a progress floor
  of 1, not a fire-rate floor. Each defaults to
  16 at every tier. Derived reading, flagged: the
  NSQ floor reads as sustained in its own bullet
  and as progress in the MergeBuffer bullet. The
  two bullets do not agree in words.
- Consumers test the VSQ `marked` bit by direct
  index: forwarding, write drops, section 3.9
  re-issue and deferred fire, drain, frontier
  skip. Logical death is immediate at the mark.
  Physical clear lags by the walk. No guard scans
  the pending ranges. Frontier re-base stands at
  the call, before the walk.
- Credit: per-entry frees pay 1 before the phase
  closes. `cancel_return` at the VSQ free edge
  pays the derived remainder and closes the phase.
  Later per-entry frees pay 0. The total equals
  the remainder at the mark in either order.
  Data-only parks and closed lives pay 0. Returns
  fund admission from the next cycle.

