---
kind: landing
date: 2026-12-29
topic: mmu-tlb-audit
queue-id: B62
blocks: [MMU, ITLB, DTLB]
supersedes: []
---

# MMU correctness landing, S1 and B62

Slice S1 of `docs/plans/mmu-b59-b64-implementation.md` on branch
`mmu-s1-b62` from `origin/main` at `5a4f06d`. No push, no
cosim, and no CI ran. Spec sections: 3.1, 3.4, 4.5, 4.10, 4.12,
4.13, 4.16. Code scope is `src/cl/mmu.rs` plus
`tests/mmu_b62.rs`. No LSQ interface changed.

## Per item

- M8 leaf permission, human-ruled: already correct for load,
  store, atomic, and fetch at the base; the leaf check stood
  before the accessed and dirty update. One gap fixed: cache
  block maintenance is store class, so it now needs the write
  bit and the dirty bit, per spec sections 3.1 and 4.10. The
  PyMTL3 golden defect stands noted in the ruling record; this
  side does not match it.
- M12 fence gate and epoch kill, human-ruled: fixed. A fence
  gates hit answers and miss grants. Identity answers continue.
  Queued pre-fence responses, queued misses, joined waiters, and
  held translated requests epoch-kill at acceptance. A pre-fence
  walk drains and fills, but its answer never delivers; the
  requester re-issues. Work presented after the fence holds
  until the sweep ends, then re-walks.
- M1 silent drop: fixed. A request that needs a full response
  queue or a full miss queue holds in a one-entry skid register
  per side. The ready level falls while the skid holds.
- M2 walk completion drop: fixed. A terminal walk result parks
  in its walker until the response queue has room. Fill and
  fan-out happen at delivery.
- M6 instruction fill identity: already correct at the base;
  the fill carried the live address-space identity. A guard
  test now pins same-identity hit and other-identity miss.
- M7 single-stage fill identity: fixed. A single-stage fill
  carries no virtual-machine identity and the combined bit is
  clear, in both L1 arrays, the L2 TLB, and the walk cache. It
  hits under any virtual-machine identity and dies to a
  virtual-memory fence.
- M9 accessed and dirty wait: fixed. The wait state sets only
  when the compare-and-swap issue succeeds. A not-ready port
  retries the issue in a later cycle. Mismatch retry was
  already bounded: initial swap plus four retries, fifth
  mismatch faults. A guard test pins both.
- M10 page table responses: fixed. Responses drain into a hold
  queue per port. A claimable response applies; an unclaimable
  or excess response holds until its walker waits. A response
  identity outside the walker range asserts as a protocol
  violation. Hold overflow asserts; nothing drops silently.
- M19 coalescing: fixed. A duplicate miss of the same page,
  latched context, and fence generation joins the in-flight
  walk or the queued miss and occupies no walker. Each waiter
  keeps its identity fields, offset, permission check, and
  fault class. A waiter the primary outcome cannot answer,
  for example a load behind a store permission fault or a
  store behind a dirty shortage, faults or re-queues by its
  own class. Same-side only: a fill writes the requesting
  array only, per spec section 4.12.
- M20 fill dedup: fixed. Overlap eviction precedes each fill
  in the L1 arrays and the L2 TLB. Scope intersection follows
  spec section 4.2: a global entry intersects each identity, a
  single-stage entry intersects each virtual-machine identity.
  The L2 fill caps at the containing 2M unit.
- M22 fence scope and sweep: fixed inside the MMU. Scope
  applies as presented to both L1 arrays, the L2 TLB, and the
  walk cache. The sweep is a multi-cycle state machine: eight
  L1 or walk-cache entries each cycle, one L2 set each cycle,
  after in-scope and out-of-scope walkers drain. Residue
  outside S1 scope: the commit producer still emits an
  all-scope virtual-memory fence and no guest or virtualized
  fence producer exists. That producer sits in commit and
  fetch, outside the S1 file scope, and needs its own slice
  with the S4 invalidation work.
- M33 canonical address: fixed. A translated request with a
  non-canonical virtual address asserts at presentation, per
  spec section 3.1. Identity regimes do not assert. The old
  silent fault answer is gone.

Delegation split, spec section 4.10: an accessed shortage
without delegation faults each requester and fills nothing. A
dirty shortage faults store-class requesters; load and fetch
waiters release and the entry fills dirty-clear. A pure
store-class shortage fills nothing.

## Judgment calls

- Waiter storage reuses miss queue slots. A joined waiter
  holds its queue slot, so coalescing adds no new array. A
  full miss queue backpressures a duplicate like any miss.
- Under response pressure, a parked completion delivers the
  primary and as many waiters as fit; excess waiters re-queue
  as normal misses. No answer drops. One-cycle fan-out holds
  in the common case.
- The fence drains every walker before the sweep, not only
  in-scope walkers. An out-of-scope walk continues and its
  fill stands; the sweep waits for it. Fence is rare, and the
  form keeps a late fill from landing after its sweep visit.
- Epoch-killed answers need the requester re-issue contract in
  spec section 4.13. Composed-core re-issue rides the squash
  path; cosim proof waits for the owner word on a long run.
  A translated request in the fence presentation cycle stamps
  the registered generation and epoch-kills: stamping from the
  fence pending slot closed a combinational schedule cycle
  through the fence producer in the composed core, proved by
  the composed test suites failing to elaborate until the read
  was removed.

## Tests

`tests/mmu_b62.rs` adds 16 directed block tests. Before the
fix, 12 failed and 4 passed; the 4 passes pin already-correct
behavior. After the fix all 16 pass, with the existing MMU
suite at 3 and the standalone instruction TLB suite at 6.
Exact commands and the broader suite result stand in the S1
report to the owner. Gates: `tools/run_gates.sh`.
