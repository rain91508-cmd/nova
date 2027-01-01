---
kind: landing
date: 2027-01-01
topic: victim-presearch
queue-id: LSQ-29
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit]
supersedes: []
---

# Victim s0 presearch, s1 recheck

Human-ruled 2027-01-01, array read audit:
start the PSQ victim search at STA s0 when
the PSQ cannot cover the uop. Select the
victim at s1. The CAM search then takes two
cycles. Baseline Nova 372f017 plus the
uncommitted banking, NSQ ring, and
pending-integration batches. Uncommitted at
landing.

- `W` is the waiting store, the uop whose
  `write_addr` finds the PSQ free list empty
  or predicts that outcome. At STA s0, a
  lane that predicts a shortfall registers
  the window mask only:
  one bit for each VSQ position in
  `(W, psq_resv_ptr]`, tagged `(tid, W)`
  (PSQ 3.1, StoreUnit 3.1). The prediction
  compares the free-list count with the
  remaining cflow count, or the `nsLsElem`
  upper bound for a streaming or indexed
  uop. The s0 phase changes no state.
- At STA s1, the lane ANDs the mask with
  fresh eligibility bits and encodes the
  youngest set bit. The commit rechecks
  free-list empty, `W` live, and the victim
  in the current window, in pass order.
  Retreat, window cancel, credit remainders,
  and the `eorn` debit compute from live s1
  state. No accounting rides the mask.
- The victim need not be the current
  youngest. An older in-window victim is
  sound. A failed recheck, a false-empty
  mask, a forwarding pin, or an unpredicted
  shortfall stalls the lane one cycle and
  rescans. The rescan repeats the same
  two-cycle form with a fresh mask: register
  at the stall cycle, select and recheck in
  the next cycle. One rescan stands. A
  second failure self-replays `W`. The lane
  never loops in the search.
- Mid-run vector exhaustion starts the mask
  in the allocation cycle before the
  predicted failure. Same-cycle commits
  serialize in pass order with recheck. The
  STD park-triggered search has no s0 and
  keeps the single-cycle selection.
- Residual, stated in the spec: the window
  cancel at commit still tests each
  cancelled entry in the commit cycle. The
  presearch splits victim selection only.
- Code conformance is owed by the deviation
  chat (LSQ-29).
