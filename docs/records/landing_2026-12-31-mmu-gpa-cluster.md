---
kind: landing
date: 2026-12-31
topic: mmu-gpa-cluster
blocks: [MMU]
supersedes: []
---

# MMU GPA cluster landing (audit items ii.1, ii.2, ii.7)

Base HEAD `2d3964c` (origin/main). This landing is
uncommitted. No push and no CI ran; targeted tests only,
the full suite stands with CI. It closes items 1, 2, and
7 of class (ii) in
`audit_2026-12-31-mmu-spec-alignment.md`. The audit
record carries the disposition update.

## Ruling

Human-ruled 2026-12-31, option C: no guest physical
address field stands in a combined entry. Options A and
B, the field-carrying forms priced before the ruling,
are recorded here as not landing. The price of C is
work, not storage: a guest denial on a combined hit, an
L2 answer, or a waiter answer is a miss and re-walks, so
the walk re-derives the guest address tail; a guest
fence address scope over-invalidates combined entries.
Zero entry bits change. The success hit path gains no
merge point: the denying-stage bits already in the entry
name a guest-only denial beside the allow select.

## Item ii.1: Sv39x4 guest stage

The guest root index is 11 bits at walker issue; each
other level index stays 9 bits. Each guest address
takes a canonical check at guest translation start:
bits at or above bit 41 make a guest page fault with
the tail, before any table read or cached row can alias
the address into the low range. The check covers the
final address, each implicit table address, and the
implicit update address, because each one starts a
guest translation at the same site. The guest root
table is 16 KiB aligned: the low two root page-number
bits clear from the base, the legalized form. Tag and
fence widths audit clean at 41 bits: a guest-stage row
tags the guest range, the walk cache guest prefix at
the root level holds the 11 index bits, and the fence
range of a root pointer covers its 1 GiB span. Spec
sections 4.1 and 4.9 state Sv39x4; each restatement of
the root modes names Sv39 for a first-stage or
virtual-supervisor root and Sv39x4 for a guest root.

## Item ii.2: guest fault tail

One park site names each guest fault tail: second
address is the guest address shifted right two, the
instruction value is the implicit pseudoinstruction
(`0x3000` fetch, `0x3020` update store) or zero for a
final failure. Sites: final and implicit permission
denial, implicit and final accessed/dirty shortage,
guest encoding faults, the re-read gate fault, the
retry-bound fault, and the canonical check. A zero
second address carries a zero instruction value, at
the one park site. An access fault of an implicit
access takes the implicit class, load for a table
fetch and store for an update, at the table read and
update write sites; each waiter answers that fixed
code. A guest-only denial at a last-page hit, an L1
hit, an L2 primary or waiter answer, or a walker
waiter answer re-queues or misses to a new walk under
option C; a guest fault outcome re-queues its waiters
the same way, so no waiter copies the primary tail.
The entry stands through the re-walk fault. Spec
sections 4.2 to 4.6 and 4.11 state the form.

## Item ii.7: guest fence address scope

The fence scope test takes the entry kind. A guest
fence address scope names a guest physical address,
which a combined entry does not carry, so the scope
over-invalidates combined entries: the address does
not narrow their kill, and the virtual-machine scope
still applies. A guest-stage entry and a guest pointer
test the address exactly. This is the second widening
in spec section 3.5, in the same form as the ruled
virtualized fence identity widening. Section 3.5 also
states the producer form depends on virtualization: a
virtual-memory fence instruction in virtualized mode
presents the virtualized form. The producer change
itself is neighbour-owned and does not land here.

## Red before, green after

Directed tests ran red first against the base:
`mmu_b59` 14 passed, 10 failed. A guest address at
2^39 aliased to the low translation (`0x5000_0234` for
`0x4000_0234`); a guest fence by guest address left
the stale combined entry standing (`0x4000_0000` for
`0x5000_0000`); walk, hit, L2, and waiter guest
denials answered a zero tail for `0x40_0000 >> 2`; an
implicit denial at guest address zero answered
instruction value `0x3000` for zero.

After the fix, targeted suites pass: `mmu_b59` 24/24
(4 new tests: Sv39x4 root index, canonical final and
implicit, root alignment; guest hit denial re-walk;
guest fence scope kill, widening, and VMID scope;
implicit tail and access class; taxonomy tests now
assert the tail and the re-walk), `mmu_b60`, `mmu_uvm`,
and `itlb` green, and `mmu_b64` green for the root
mode assert wording. Exact counts stand in the session
report. Gates: `tools/run_gates.sh` with the STE100
check at 0 errors, run after this record lands in the
tree.
