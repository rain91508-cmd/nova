---
kind: landing
date: 2026-12-31
topic: mmu-guest-row-dual-fence-gate
blocks: [MMU]
supersedes: []
---

# MMU guest row fill and dual fence gate landing

Branch `mmu-s1-b62`, base HEAD `13bc593`. This landing
is uncommitted. No push and no CI ran; targeted tests
only, the full suite stands with CI. It closes ranked
gap 5 of `audit_2026-12-31-mmu-spec-wiring.md`, defects
3 and 4. The audit record carries the disposition. No
census row changes: this slice re-audits no clause
group.

## Defect 3: guest row fills before the denial check

Spec section 4.9 states both halves: a completed guest
sub-walk fill stands after a fault, and the faulting
translation fills nothing. The guest leaf path filled
the guest-stage L2 row before the permission check, so
a denied guest access left a filled row with the
denying permission. No wrong answer followed while the
page table stood still; a fence-free grant in memory
still met the stale denial from the row.

The fill now gates on the guest permission for the
implicit purpose in force: the final command, a table
fetch read, or an A/D implicit store write (sections
4.9 and 4.10). One pure predicate, `guest_perm_ok`,
serves the fill gate and the leaf check, so the two
cannot drift. A granted sub-walk still fills before
the later checks, so its row stands after an A/D or
combine fault, as section 4.9 states. No storage and
no merge point changes; the predicate reads walk state
the fill already holds.

## Defect 4: dual second response pop has no fence gate

Spec section 3.3 gives the dual form two response
ports, and section 4.13 gates each answer in a fence:
a queued response from before the fence never
delivers, and identity answers continue. The head pop
carried the fence predicate; the second pop did not.
The second pop now mirrors the head predicate on its
own generation and identity bits. A gated second
response stays queued and one pop stands.

The acceptance epoch purge removes pre-fence queued
responses in the composed flow, so the gated queue
state does not arise there; the gate is the second
line behind the purge, at the same predicate as the
head and the data-side drain. The directed gate test
constructs that queue state directly, as the census
suite constructs entry state. A composed-flow test
covers the purge itself: an identity head queued ahead
of a translated hit delivers, and the pre-fence second
response never delivers, during or after the sweep.
No dual tests stood in the MMU suites before; both
tests stand in the fence suite, `mmu_b60`.

## Red before, green after

New directed tests ran red first. The guest test
faulted 23 after the in-memory grant, from the stale
row. The dual gate test delivered the pre-fence second
response during the fence. The epoch-kill test passed
before the fix, as the purge already held there; it
stands as the composed-flow guard.

After the fix, targeted suites pass: `mmu_b59` 20/20
(1 new guest-row test), `mmu_b60` 13/13 (2 new dual
tests), `mmu_b61` 17/17, `mmu_uvm` 16/16, and `itlb`
10/10.
