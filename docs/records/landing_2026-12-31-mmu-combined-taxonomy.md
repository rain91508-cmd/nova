---
kind: landing
date: 2026-12-31
topic: mmu-combined-taxonomy
blocks: [MMU, ITLB]
supersedes: []
---

# MMU combined-entry taxonomy and standalone mask landing

Branch `mmu-s1-b62`, base HEAD `14ddccf`. This landing
is uncommitted. No push and no CI ran; targeted tests
only, the full suite stands with CI. It closes ranked
gaps 1 and 2 of
`audit_2026-12-31-mmu-spec-wiring.md`. The audit record
carries the disposition. No census row changes: this
slice re-audits no clause group.

## Gap 1: denying-stage taxonomy

A combined-entry permission fault always answered the
guest code (23/21/20). The entry stored folded
permission only, so the denying stage was unrecoverable
at a hit, an L2 answer, or a waiter answer. The walk
answers the virtual-supervisor code (15/13/12) for a
virtual-supervisor denial.

The entry and the L2 row now carry the
virtual-supervisor permission bits beside the folded
permission: 3 bits in each L1 entry, last-page entry,
and L2 row. That is the whole storage price. No
per-stage allow array stands: the folded allow bits
still decide the hit, and the fault path alone reads
the 3 bits. The success path gains no logic and no
merge point moves.

One stage suffices. A guest leaf without the user bit
faults in its own walk, so no filled combined entry
folds the user bit clear from the guest side; the
entry user bit is the virtual-supervisor user bit.
With that, a folded denial is a virtual-supervisor
denial, a guest denial, or both. The walk checks the
virtual-supervisor leaf before the guest leaf, so a
both-deny answer is the page code, as the walk answers
it. A guest-only denial answers the guest code. A
bare virtual-supervisor stage folds full permission
and never denies; a bare guest stage never denies.

`pure::d_deny_code` and `pure::i_deny_code` name the
code at each answer site: data and instruction intake
hits (array and last-page), L2 primary and waiter
fan-out on both sides, and walker waiter fan-out,
including the dirty-shortage fill release. The walker
waiter reads the stage bits from walk state; no extra
storage stands there. Single-stage answers keep the
page code by construction.

Spec sections 4.2, 4.3, and 4.11 state the bits and
the rule.

## Gap 2: standalone reserved mask

The standalone form masked reserved bits 58 to 54 and
accepted leaf bits 59 and 60. The mask now covers
bits 60 to 54, the composed field. Spec section 4.8
states the field and that each form checks it in full.

## Red before, green after

New directed tests ran red first. Each taxonomy test
failed on its first virtual-supervisor denial with
the guest code: store hit, walker waiter, and L2
waiter answered 23 for 15; fetch L2 answered 20 for
12. The standalone test accepted a bit 59 leaf with
no fault for code 12.

After the fix, targeted suites pass: `mmu_b59` 19/19
(4 new taxonomy tests: hit, L2, walker waiter, L2
waiter, each over virtual-supervisor, guest, and
both-deny cases), `itlb` 10/10 (1 new reserved-bit
test), `mmu_uvm` 16/16, `mmu_census` 9/9, and
`mmu_pma` 16/16.
