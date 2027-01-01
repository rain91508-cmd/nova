---
kind: landing
date: 2027-01-01
topic: window-cancel-chunk
queue-id: LSQ-37
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_LSQParentCL, LSQv2_VirtualStoreQueue, LSQv2_StoreUnit, LSQv2_StoreSetCL]
supersedes: []
---

# Window cancel chunked walk, progressive credit

Human-ruled 2027-01-01, array read
audit, ordered scans 1-by-1: chunk
the window cancel, credit pays as
the walk progresses, same chunk
width for the queue
(`PsqWalkChunk`, default 16). The
commit-cycle scans were the VSQ
meta window test (R1, E128, B24,
3,072 endpoints) and the PSQ chain
accounting (R1, E64, B21, 1,344
endpoints). Baseline Nova 372f017
plus the uncommitted banking, NSQ
ring, pending-integration,
held-dest, victim presearch, LRQ
counter, DTLB tracker, W46 custody,
retry-index, park-rerun,
redirect-clean, and preselection
batches. Uncommitted at landing.

- Form: the search commit latches
  `state_window_cancel[tid]`, one
  mask bit per VSQ partition slot
  plus span registers `lo`,
  `cursor`, `hi` (PSQ 2, 3.1). The
  commit sets the window bits by
  range broadcast and retreats
  `psq_resv_ptr` in the same cycle.
  Logical cancel is immediate at
  the mask bit. Physical cancel is
  the chunked walk: at most
  `PsqWalkChunk` positions in each
  cycle, VSQ-id order, every cycle
  while a bit stands. A
  full-partition window takes at
  most 8 cycles at parity, absent
  a pin deferral. The victim,
  self-replay, and park frees stay
  immediate in the search pass.
  Only the younger window positions
  take the walk.
- Arrival effects, per position:
  chain and park slots return to
  the free list, per-key records
  clear, `replay_freed` sets, the
  VSQ entry clears `executed`,
  `fault`, `validated`, and
  `link_head`, the derived
  remainder pays to `free_credits`
  and leaves `outstanding_credits`,
  `eorn` debits by the chunk sum
  saturating at zero, the phase
  closes, and W34 `replay_free`
  fires. At most `PsqWalkChunk`
  W34 calls land in one cycle
  (Parent W34, StoreSetCL 1.1).
  Credit, slots, and fan-out
  therefore return progressively.
  An unwalked balance stands in
  `outstanding_credits` beside the
  undebited `eorn` cap, so no
  over-admission opens mid-walk
  (PSQ 3.0). Registered visibility
  is unchanged: an arrival payment
  funds admission from the next
  cycle.
- Skip and defer arms: a
  cancel-marked position skips,
  and `redirect_clean` clears the
  mask bits inside its range in
  the call pass, so the redirect
  form owns those positions with
  no double free or payment. A
  `canWB` position skips and is
  never cancelled. A position
  before the dealloc pointer skips:
  a placeholder or
  zero-participation store can
  free and recycle before arrival.
  A skip moves no credit, fires no
  W34, and debits no `eorn`. A
  forwarding-pinned chain defers
  its position to the next sweep,
  mask bit standing.
- Guards before arrival, each a
  direct slot-index mask-bit read,
  no span scan: forwarding
  eligibility and verify-time
  classification exclude the owner;
  `write_addr` and `write_data`
  drop; STA and STD passes die
  (StoreUnit 3.9); section 3.9
  re-issue, deferred fire, and
  fresh-result landing suppress;
  frontier facts read false in all
  seven folds, so retire-ready
  holds at the oldest mask
  position and no retire, trap, or
  head grant takes it or a younger
  position (VSQ 3.2, 3.3b); drain
  never selects the entry; a
  reserve take for the position
  does not happen, promotion treats
  a mask-bit head as unready, and
  the segment probe waits (Parent
  3.6); victim selection excludes
  the position. A second search
  commit ORs its window into the
  mask. The mask is exact: no
  position outside a committed
  window cancels.
- Sites conformed: PSQ 1.2, 2,
  3.0, 3.1, 3.2, 3.3, 3.6, 3.7,
  3.8, 3.9, 4; Parent W34, 3.6,
  3.7 point 8; VSQ 3.2, 3.3b;
  StoreUnit 3.9; StoreSetCL 1.1;
  dictionary `window cancel` added
  and `replay-free` conformed.
- Judgment calls, flagged
  strikeable: the mask-plus-span
  state form over a range queue
  (exact bits, second commits OR
  in, guards read one bit); the
  skip arms pay and debit nothing,
  so a squashed or granted
  position leaves its `eorn` debit
  unmade and the cap reads high
  until recovery, a cap-only
  effect behind the credit
  invariant; `validated` clears at
  arrival with `executed` and
  `fault`; the AMO load-half kill
  and StoreSet addr-ready clear lag
  to arrival inside the bounded
  walk span, with re-issue
  overwriting the load destination
  and no atomic drain standing in
  the window; a recycled slot can
  alias a standing mask bit after a
  placeholder or zero-participation
  free, and the guards then hold
  the new occupant conservatively
  until the walk skips the
  position; the walk frees a whole
  chain per position, as the
  redirect clean walk clears a
  whole chain per position.
- Residue: code conformance owed
  to the deviation chat, walk-lag
  qualification (guards before
  arrival, progressive credit and
  `eorn` totals, squash overlap,
  pin deferral, second-commit OR,
  placeholder alias hold).
