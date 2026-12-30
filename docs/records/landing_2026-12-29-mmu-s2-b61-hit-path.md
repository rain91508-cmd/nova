---
kind: landing
date: 2026-12-29
topic: mmu-tlb-audit
queue-id: B61
blocks: [MMU, ITLB, DTLB]
supersedes: []
---

# MMU hit path landing, S2 and B61

Slice S2 of `docs/plans/mmu-b59-b64-implementation.md` on branch
`mmu-s1-b62`, after S1 commit `3b10eb0`.
No push, no cosim, and no CI ran. Spec sections: 2, 3.1, 3.2,
4.3, 4.4, 4.6, 4.12, and section 5. Code scope is
`src/cl/mmu.rs`, `tests/mmu_b61.rs`, and geometry parameters at
the composed and test instantiation sites. No LSQ interface
changed: the request and response ports keep their fields, and
callers already loop while ready, so seven lanes present and
answer through the same ports.

## Per item

- M11 technique 1, parallel compare, human-ruled: the lookup
  compares the ways of one set only. Tag, identity, and allow
  inputs compare in parallel in `pure::entry_matches`. Only hit
  select and the physical address mux serialize after.
- M11 technique 2, permission pre-decode, human-ruled: each
  entry stores allow bits at fill, one per access class,
  privilege, supervisor user-access selection, and
  make-executable-readable selection. The hit path selects one
  bit. A directed test proves the bits equal the old permission
  tree for each permission, user bit, privilege, and selection.
- M11 technique 3, banked set-associative arrays, human-ruled:
  data TLB default 64 entries, 4 ways, 8 banks; instruction TLB
  16 entries, 4 ways. The set index comes from the virtual page
  number low bits. A large-page fill writes one copy in each
  set. Two lanes naming one bank: the oldest wins, the other
  queues in the hold queue and retries the next cycle. No lane
  request drops on contention.
- M11 technique 4, last-page entry, human-ruled: one entry per
  data lane and one for the instruction lane. A hit uses no
  bank. A success answer updates the lane entry. A fault or
  identity answer updates no entry. A fence invalidates each
  entry. An overlap fill invalidates a covered entry. A root
  context change misses to the array.
- M24 hit bandwidth, human-ruled: seven data lanes present in
  one cycle and seven hit answers send in one cycle. The miss
  path stays narrower: coalescing from S1, the L2 request rate,
  and the walker count bound it. A hit never waits behind a
  miss grant.
- L2 TLB form, human-ruled: `L2ReqPerCycle` parameter range 1
  to 7, default 2; `L2Banks` parameter, default 2; construction
  refuses a rate outside the range. One bank serves one probe
  in one cycle. Bank contention queues and retries; no request
  drops to the walker on contention. The L2 read path is live:
  each L1 miss probes the L2 before a walker grant, a hit
  refills the requesting L1 at native size and answers with
  `l1_hit` clear, a permission fault answers with no walk, a
  deficient accessed or dirty bit goes to the walk, and a miss
  grants a walker and is not probed again. The 2M cap for a 1G
  leaf stands from S1.
- M23 victim choice, semi-auto: tree pseudo-LRU per set in both
  L1 arrays and the L2 TLB. An invalid way fills first. The
  timestamp arrays and the wide minimum tree are gone. The walk
  cache victim stays with S3.
- M25 completion serialization, semi-auto: one parked
  completion fills and fans out in one cycle. Excess
  completions wait in their walkers. A completion that lacks
  response space stays parked and does not block a later
  deliverable completion.
- Walker count, human-ruled: the existing `NumWalkers`
  parameter now refuses values outside 1 to 8 at construction,
  default 4. The plan assigns the parameter to S2; the
  two-stage use of the pool stays with S3.

## Timing estimate

Structural estimate by the hardware design guidelines delay
table; the model is a cycle model, not a synthesis result.
Before, from the audit: data hit about 22 to 33 FO4,
instruction hit about 16 to 24 FO4, from a 64-entry fully
associative compare, priority mux, and permission tree in one
stage. After: last-page hit about 4 to 6 FO4 (one masked range
compare in parallel with context compare, one allow mux, one
address mux); banked hit about 8 to 12 FO4 (set decode, 4-way
tag and identity compare in parallel, hit select, address
mux). Both fit the high tier at 8 to 10 FO4 for the common
last-page case and near it for the banked case. No merge point
defers to a later cycle; the hit completes in the accept cycle
and answers the next cycle, per spec section 5.

## Judgment calls

- Lane identity is presentation order in the cycle; held lanes
  keep their lane slot and new lanes take free slots. The port
  carries no lane field, so this is the only lane naming the
  current interface supports.
- A last-page hit answers with `l1_hit` set; an L2 hit answers
  with it clear, per spec section 3.2.
- An L2 probe whose answer lacks response space defers and
  retries; it consumes no bank or rate slot that cycle, so a
  later miss can probe first under backpressure.
- A waiter whose class the L2 outcome cannot answer re-queues:
  a deficient accessed or dirty waiter goes to the walk, an
  answer that lacks response space probes the L2 again.
- Overlap eviction is set-local in the L2 TLB: each overlapping
  entry shares the set index above the 2M offset, so the fill
  path no longer sweeps each set.
- Composed and small test geometries state the new parameters
  explicitly (composed data TLB 16 entries in 4 sets and 4
  banks; small tests 8 entries in 2 sets and 2 banks) because
  construction refuses a bank count above the set count.
  Geometry census against the spec defaults stays with B64.
- Set counts must be a power of two, because the set index is
  the virtual page number low bits. Construction refuses each
  other set count.

## Verification

- `tests/mmu_b61.rs`, 17 directed tests: seven same-cycle lane
  hits, same-bank conflict oldest-wins and retry, last-page hit
  with no bank, last-page invalidation by fence and by overlap
  fill, L2 refill with no walk, L2 permission fault and
  deficient-bit walk, pseudo-LRU victim, completion
  serialization, instruction hit and user-page fault, allow-bit
  equivalence, supervisor user-access and
  make-executable-readable selection, L2 rate bounds 1 and 7
  with refusal at 0 and 8, walker bound refusal at 9, and L2
  probe rate at 1, 2, and 7 plus one-bank conflict queueing.
  Before the fix, 6 of the first 10 tests failed and 4 passed.
- S1 semantics stand: `tests/mmu_b62.rs` 16 of 16.
- `tests/mmu.rs` 3 of 3, `tests/itlb.rs` 6 of 6.
- Composed suites: `o3_cpu` 1 of 1 and `o3_core_cachehier_tb`
  8 of 8.
- Full locked suite: 568 passed, 2 failed, 1 ignored. The
  failures are the known pre-existing `decode_differential`
  and `test_mem_ro_std_routing_and_vec_lsu_pack`, outside this
  diff. Gates pass with the record index regenerated.

## Residue

- Two-stage walk and walk cache form stay with S3 and B59; the
  L2 probe here serves the single-stage paths S2 touches.
- Fence producer scope and the guest fence producer stay with
  S4 and B60, from the S1 residue.
- Standalone instruction TLB form and direct data TLB
  connection stay with S5 and B63.
- Geometry census, dead state, and composed fence tests stay
  with S6 and B64.
