---
kind: landing
date: 2027-01-01
topic: storeset-sweep-chunk
queue-id: LSQ-41
blocks: [LSQv2_Block, LSQv2_StoreSetCL]
supersedes: []
---

# StoreSet sweeps chunked

Human-ruled 2027-01-01, array read
audit, second tier 1-by-1: the
rare-period StoreSet sweeps chunk.
The user ruled "Chunk it" against
the chunk-or-waive choice for this
class. Baseline Nova 21cbca8 plus
the uncommitted LSQ-40 broadcast
waive. Uncommitted at landing.

- Sites and metrics at parity
  defaults before the landing, R1
  for each site: threshold-clear
  sweep over the SSIT, E1024, B8,
  8,192 endpoints, plus the LFST
  exemption test, E64, B10, 640
  endpoints (StoreSetCL 3.2 #5);
  strict-reset sweep over the
  SSIT, E1024, B1, 1,024 endpoints
  (StoreSetCL 3.5). Each site
  exceeds the scan budget B times
  E over 512 for one consumer.
- Mechanism: one shared sweep
  engine runs one sweep at a time
  at `StoreSetWalkChunk` rows in
  each cycle, default 16 at every
  tier, floor 1 (Block 2.3, 2.4,
  2.6; StoreSetCL 0, 2). The
  width is configurable per the
  per-queue walk-chunk form of
  LSQ-35. A pending threshold
  sweep starts before a pending
  strict sweep, so the two sweeps
  never examine rows in the same
  cycle and the per-cycle bound
  holds for the pair.
- Trigger form: each counter
  resets at its trigger edge and
  counts the next period while
  its sweep pends and runs. A
  retrigger while the pending bit
  stands coalesces into the
  pending sweep. A retrigger
  while the same sweep runs pends
  one more sweep. No period
  length needs a floor against
  the sweep duration: at the
  defaults the periods (250000
  and 8192 allocated records) far
  exceed the sweep durations (68
  and 64 cycles), and a short
  configured period only
  coalesces predictor decay.
- Threshold sweep phases: a
  snapshot phase walks the LFST
  at the chunk width and builds
  `exempt_tid_mask`, one tid bit
  set for each valid slot; a
  clear phase walks the SSIT at
  the chunk width and clears
  `valid` and `strict` at cursor
  arrival except where the mask
  holds the row owner's tid bit.
  The exemption reads the
  snapshot, not the live LFST, so
  the exemption test costs no
  per-row LFST read and no
  whole-table fold. A slot
  allocated after the snapshot
  does not exempt its row; a slot
  cleared after the snapshot
  still exempts its row. Both
  cost prediction quality only.
- Strict sweep: one phase walks
  the SSIT at the chunk width and
  clears `strict` at cursor
  arrival, with no snapshot and
  no exemption.
- Lag form: a row ahead of the
  cursor keeps its old value and
  answers `check_inst` until
  arrival. A training write ahead
  of the cursor clears at
  arrival. A training write in
  the arrival cycle survives,
  because the arrival clear
  precedes the write (StoreSetCL
  4). `check_inst`, `alloc_store`,
  and `violation` never stall for
  a sweep. Every lag effect is
  prediction quality only: the
  predictor is performance-only
  and RAW and RAR backstop
  correctness. No correctness
  consumer reads a swept bit.
- Endpoints after the landing,
  per cycle at the default width:
  snapshot phase B10 times 16
  rows, 160; threshold clear
  phase B8 times 16 rows, 128;
  strict phase B1 times 16 rows,
  16. Each stands under the 512
  scan budget. Sweep durations at
  parity: threshold 68 cycles,
  strict 64 cycles.
- Sites conformed: Block 2.2
  period rows, 2.3 parameter row,
  2.4 minimal list, 2.6 floor;
  StoreSetCL 0, 2 state rows and
  the new `state_sweep` row,
  3.2 #5, 3.5 decay, 4 timing and
  same-cycle composition, 5
  sizes; dictionary `sweep`
  added. No interface, port, or
  payload width changes. No
  external conformance.
- Judgment calls, flagged
  strikeable: the shared single
  engine with threshold priority
  over two parallel cursors; the
  snapshot exemption mask over a
  live per-row LFST read; counter
  reset at the trigger with
  pending-bit coalescing; a
  training write ahead of the
  cursor clearing at arrival with
  no epoch bit; the parameter
  name and default 16.
- Residue: code conformance and
  sweep-lag qualification owed to
  the deviation chat (queue
  LSQ-41). The second-tier read
  audit items that remain open
  are the data-width B times R
  sites and the remaining form
  statements, each under its own
  ruling.
