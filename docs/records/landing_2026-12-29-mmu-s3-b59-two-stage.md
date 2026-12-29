---
kind: landing
date: 2026-12-29
topic: mmu-tlb-audit
queue-id: B59
blocks: [MMU, ITLB, DTLB]
supersedes: []
---

# MMU two-stage landing, S3 and B59

Slice S3 of `docs/plans/mmu-b59-b64-implementation.md` on branch
`mmu-s1-b62`, after UVM commit `6d626c8`.
No push, no cosim, and no CI ran. Spec sections: 2, 4.1, 4.2,
4.6, 4.7, 4.9, 4.10, 4.11, 4.12, and 4.13. Code scope is
`src/cl/mmu.rs` and `tests/mmu_b59.rs`, plus one test premise
repair in `tests/mmu_b61.rs` and one state name in
`tests/mmu_b62.rs`. No interface changed. The instruction port
keeps one request in one cycle.

## Per item

- M3 two-stage walk, human-ruled: a virtualized walk roots at
  the virtual-supervisor tables in `pure::grant_root`. No guest
  request walks the first-stage tables. Each guest table address
  translates through a nested guest walk. The guest leaf address
  translates in a final guest walk. A bare virtual-supervisor
  root skips its stage. A bare guest root skips its stage. Each
  skipped stage folds full permission. One combined entry fills
  once, with both identity tags and the smaller page size.
- Permission fold: the combined permission is the intersection
  of both stage leaves. The user bit and the global bit fold the
  same way. The accessed and dirty bits are the intersection.
  Each stage leaf checks against the command before any update.
  A guest leaf without the user bit faults in the guest stage.
- M4 fault taxonomy, human-ruled: a virtual-supervisor failure
  answers the page code with clear tail fields. A final guest
  failure answers the guest code with clear tail fields. An
  implicit fetch denial answers the guest code, the table guest
  address shifted right two, and instruction value `0x3000`. An
  implicit store denial answers the guest code, the leaf guest
  address shifted right two, and instruction value `0x3020`.
  A table read or write fault answers the access code. The
  fault address is the guest virtual address. Waiters answer in
  the same taxonomy class, each with its own access class.
- A/D update: hypervisor delegation gates the
  virtual-supervisor leaf. Machine delegation gates the guest
  leaf. The guest update runs first. The virtual-supervisor
  update follows as an implicit store, and guest write
  permission checks before the swap. An implicit fetch checks
  guest read permission and the accessed bit. A shortage
  without delegation keeps the S1 split release. A mismatch
  re-reads the leaf and retries, at most four retries.
- M21 walk cache: one array stands for each stage and each
  pointer level. The stages are first, virtual supervisor, and
  guest. The levels are root and middle. Each array holds
  `WalkCacheEntriesPerLevel` entries, default 32. The key names
  the stage, the level, the address prefix, and the identity
  tags. Stages never alias. A walker consults the cache before
  each table read. A hit supplies the next table base and skips
  that read. Each pointer read fills its array. The victim is a
  precomputed round-robin pointer per array.
- Lookup bandwidth: at most `WalkCacheLookupsPerCycle` lookups
  run in one cycle, default 1, shared by the walkers. An excess
  walker waits and retries in a later cycle. No lookup drops.
  No walk restarts on lookup contention. Construction refuses a
  capacity or a lookup rate below 1.
- M5 L2 state: the nested guest walk consults L2 guest-stage
  rows under the section 4.6 probe rate and bank rule. A guest
  leaf fill writes that row, capped at the 2M unit. Entry kind
  separates single-stage, combined, and guest-stage rows. Kinds
  never match or evict across kinds. No write-only L2 or walk
  cache state remains.
- Fence: a virtual-memory fence kills first-stage pointers. A
  virtualized fence kills virtual-supervisor pointers. A guest
  fence kills guest pointers. The covered range names the
  address scope test. Combined entries die to both guest fence
  forms, as before. Epoch kill covers a nested walk in flight.

## Judgment calls

- The existing `MMUTC_SZ` parameter now names the per-array
  capacity. The default moves from 64 total to 32 per array.
  Composed and test sites keep their numbers as per-array
  capacities. The parameter census stays with S6.
- A guest fence kills guest pointers only. A
  virtual-supervisor pointer names a guest table address, and
  the nested translation of that address sees the new guest
  mapping, so the pointer stays sound.
- An L2 guest row with a deficient accessed or dirty bit and
  delegation on falls through to the guest walk. The update
  needs the leaf entry, and the row stores no leaf address.
- A combined hit fault answers the guest code. The entry does
  not record which stage denied, and the tail fields clear.
- The B61 overlap test premise changed. A page table change in
  place now leaves a legal stale walk-cache pointer, so the
  overlap fill arrives as a global leaf from a second root.

## Verification

- `tests/mmu_b59.rs` 10 tests: nested walk and combined fill,
  context isolation, guest and virtual-supervisor superpages,
  permission fold, implicit fetch and store denial taxonomy,
  A/D update in each stage, delegation refusal, walk cache hit
  read count, fence invalidation, bare stage forms, fence
  during a nested walk, and parameter refusal. The suite first
  ran red against the absent walk.
- Preserved suites: `mmu_b61` 17/17, `mmu_b62` 16/16, `mmu`
  3/3, `itlb` 6/6, `mmu_uvm` 16/16, composed `o3_cpu` 1/1 and
  `o3_core_cachehier_tb` 8/8.
- Full suite: 594 passed, 2 failed, 1 ignored. The failures
  are the 2 pre-existing failures outside this diff.
- Gates pass. STE100 0 errors. INDEX holds 109 records.
- The UVM census moves to 19 of 29 rows covered, 6 partial,
  and 4 unmatched. The unmatched rows are S4 and S5.

Residue: S4 external invalidation and fence producer, S5
direct data TLB and standalone form, S6 parameter census.
