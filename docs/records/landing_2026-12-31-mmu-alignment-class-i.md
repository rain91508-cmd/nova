---
kind: landing
date: 2026-12-31
topic: mmu-alignment-class-i
blocks: [MMU]
supersedes: []
---

# MMU alignment landing, class (i) items 1 to 6

Base HEAD `2d3964c` (origin/main), on the uncommitted
GPA cluster diff. This landing is uncommitted. No push
and no CI ran; targeted tests only, the full suite
stands with CI. It closes class (i) of
`audit_2026-12-31-mmu-spec-alignment.md` under the
standing rule: unless the spec is functionally wrong,
align the implementation with the spec. No item needed
a human ruling. Item 2 was already correct as written;
the record below names the evidence.

## Item 1: identity cache block operation, platform check

The identity path named the store class from store and
atomic write only, so an identity cache block operation
to the read-only device-tree range passed the platform
access check. The check now takes the store-class
predicate of section 3.1, which the intake already
computes. No state and no datapath change: one select
input moves to the existing predicate.

## Item 2: modified privilege, machine value

Already correct. Effective privilege took the modified
value only below machine, so a machine access with the
modified value at machine still named machine privilege
and identity-translated; the extra current-privilege
term in the identity test could never bind. A directed
test now pins the form, with a supervisor-value control
that walks. The code now states the spec form at each
site: the modified value names the effective privilege,
machine included, and effective machine privilege alone
names identity. Five sites: three in the MMU, two in
the paired lane adapter. No behaviour change.

## Item 3: accessed and dirty re-read revalidation

A swap mismatch re-read checked only the memory-type
gate and the accessed and dirty mask, so a leaf changed
to invalid, read-only, or a new page filled and
answered from the stale leaf. A re-read leaf with a
change past the accessed and dirty bits now starts the
walk again: the new walk checks the current tables, so
permission, page number, and size come from the re-read
value at each stage and purpose with one mechanism. A
guest-stage row filled from the stale leaf dies before
that walk, so the row cannot answer it. A change in
the accessed and dirty bits alone retries the swap in
place, as before. Restarts bound at four, like the
swap retries; a fifth material mismatch faults in the
stage taxonomy. Spec section 4.10 states the form.

Price: one restart counter per walker, three bits used.
The restart reuses the grant path; the row eviction
compares the ways of one L2 set in the response cycle.
The cost is rare-case latency, one full re-walk, with
no hit-path change.

## Item 4: paired retry presentation cap

New paired presentation capped at the three reserved
lanes, but retry presentation after a fence or
invalidation kill had no cap: a full tracker presented
all twelve slots in one cycle, across the legacy lanes.
New and retry presentation together now stay inside the
reserved lanes in one cycle, in slot order; excess
re-presentation waits for a later cycle and each killed
slot still re-presents exactly once. Spec section 3.8
states the cap. Price: one count compare on the
presentation path, no state. Worst case, a full killed
tracker drains over four cycles.

## Item 5: hold queue backpressure and acceptance credit

Three forms stood against section 4.16. Page table and
update responses asserted on a full hold queue; the
response ready levels now fall at the hold depth and
the neighbour holds the response, which each composed
producer already does. The data ready level ignored
the response queue and the miss queue; a full queue of
either kind now lowers ready and the requester
re-presents, which each composed producer already
does. The ready level names the queue state at
presentation, so a seven-lane hit burst still accepts
in one cycle under section 4.3; work accepted past the
queue space holds in the hold queue and never drops.
The hold-queue overflow asserts are gone: the ready
levels bound each queue by construction. Spec section
4.16 states the burst form. Price: count compares on
the ready paths only, no state, no hit-path change.

Three directed tests that presented into a full queue
now present under the ready discipline and re-present
after the drain; each outcome assertion stands.

## Item 6: global fold and pointer global bit

The combined global bit was the AND of both stage bits.
The entry global bit governs address-space matching and
the virtual-machine identity binds a combined entry in
each case, so the fold is the virtual-supervisor bit
alone; a bare virtual-supervisor stage folds global.
A global bit on a pointer entry was also dropped: each
stage now accumulates the bit from each level, the
walk cache entry carries it, a walk cache hit gives it
to the walk, the fill evicts each pointer with an
intersecting identity scope, and a global pointer dies
to an all-identity fence only. Spec sections 4.7, 4.8,
and 4.9 state the form; section 4.9 was silent on the
fold before this landing.

Price: one global bit in each walk cache entry, 192
bits at the default geometry. The walker accumulation
bits already stood. The hit path is unchanged; the
fill and fence paths take the scope compare.

## Red before, green after

Directed tests ran red first against the tree as found:
identity cache block operation answered success for
fault 7; a revoked, invalid, or moved re-read leaf
answered from the stale leaf; retry presentation took
12 lanes in one cycle; each full queue left ready high;
a virtual-supervisor-global combined entry and a
pointer-global entry missed under another address-space
identity. The item 2 pin passed before and after, as
recorded above.

After the fix, targeted suites pass: `mmu_b59` 27/27,
`mmu_b60` 13/13, `mmu_b61` 17/17, `mmu_b62` 24/24,
`mmu_b63` 8/8, `mmu_b64` 60/60, `mmu_uvm` 16/16,
`itlb` 10/10, `mmu_census` 9/9, `mmu_pma` 18/18. New
tests: three in `mmu_b59`, eight in `mmu_b62`, one in
`mmu_b63`. Gates: `tools/run_gates.sh` with the STE100
check at 0 errors, run after this record lands in the
tree.
