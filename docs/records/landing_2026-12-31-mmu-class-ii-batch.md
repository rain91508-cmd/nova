---
kind: landing
date: 2026-12-31
topic: mmu-class-ii-batch
blocks: [MMU]
supersedes: []
---

# MMU class (ii) batch landing, items 3 to 11

Base HEAD e7f6d97 (GPA cluster and class (i) alignment).
This landing is uncommitted. No push and no CI ran;
targeted tests only, the full suite stands with CI. It
dispositions class (ii) items 3 to 11 of
audit_2026-12-31-mmu-spec-alignment.md under the class
rules of the batch: the architecture form wins where the
spec is functionally wrong, a cheap functional fix lands
red-first, a config claim aligns to the implemented form,
and a hard residue with a new contract or neighbour-owned
producer stops with priced options. Each item below is
semi-auto-ruled; the deciding rule stands with the item.
Item 5 stops. Each other item lands.

## Item 3: non-canonical address faults at intake

Semi-auto-ruled, deciding rule: architecture form wins,
cheap functional fix. An operative first-stage or
virtual-supervisor address that is not Sv39 canonical
page-faults at intake in the access class (13, 15, or
12), with a clear tail, no fill, and no table read, on
the data lanes and both instruction lanes. A bare
virtual-supervisor stage presents a guest physical
address and keeps the guest canonical check. Identity
forms take the address as physical. Spec sections 3.1,
4.1, 4.11, and 4.15 state the form; the standalone
carve-out list drops to three because each form now
faults the same way.

## Item 4: cache block maintenance permission and A/D

Semi-auto-ruled, deciding rule: architecture form wins,
cheap functional fix, rare-case cost rule. Command 3
(clean, flush, inval; zero routes elsewhere as a store)
takes read permission or write permission in each stage,
the make-executable-readable leg included, and neither
checks nor sets the dirty bit; the accessed bit still
applies. The fault class stays store. The hit path
selects the load allow bit or the store allow bit: two
mux selects and one OR, no extra allow state. The
platform access check takes the read leg for this class,
so the read-only device-tree range admits it; this
supersedes the class (i) item 1 store-class reading of
the same check. A coalesced waiter fault now shares by
permission class (load, store, cache block maintenance),
so a store primary fault copies to no cache block waiter;
that waiter re-queues and walks to its own outcome.
Spec sections 2, 3.1, 4.3, 4.5, 4.10, and 4.11.

## Item 5: HLVX and HLV/HSV privilege, stopped

Semi-auto-ruled stop, deciding rule: hard residue, new
contract and neighbour-owned producer. No code or spec
change lands for this item. The request carries one
force-virtualized bit and a two-bit command with no free
encoding: HLVX needs a load-execute class (execute in
both stages, load fault class, accessed bit only), and
HLV/HSV effective privilege comes from hstatus SPVP
while an MPRV access with MPV set is virtualized at the
modified privilege; neither fact is representable today.
Decode folds all three forms into load or store plus
force-virtualized, and the bit then rides 29 fields in
19 files through rename, dispatch, and the queue before
the context sample. Priced options for a human ruling:
(a) full form, recommended if hypervisor loads are in
scope: one load-execute command value (command width 2
to 3 at the MMU port, or a side bit beside
force-virtualized through the queue), one
effective-privilege override in the sampled context
(SPVP and MPV folded by the register neighbour), decode
classification split, and queue carriage; medium,
neighbour-owned, no new MMU state, allow-bit select
gains one leg. (b) MMU-side contract only: command and
privilege fields land with unit tests and no producer;
small, but a dead contract until (a) lands, against the
no-dead-state rule. (c) claim exclusion: state HLVX and
SPVP or MPV forms out of claim and trap them at decode;
smallest, but a claim change for the human to rule.
Until a ruling, an SPVP-clear HLV checks at supervisor
privilege and an HLVX checks read permission: both can
grant or fault against the architecture.

## Item 6: SUM and MXR sources per stage

Semi-auto-ruled, deciding rule: architecture form wins,
cheap functional fix. Two raw fields join the sampled
context and the data request: vs_sum and vs_mxr from
vsstatus, beside sum and mxr from mstatus. The first
stage takes mstatus SUM and MXR. The virtual-supervisor
stage takes vsstatus SUM and the OR of both MXR bits.
The guest stage takes mstatus MXR and no SUM. The
folded combined check takes the virtual-supervisor SUM
and mstatus MXR, which grants past no stage; a folded
denial with a granting virtual-supervisor stage
re-walks, as a guest denial already did, and the walk
answers the true outcome, so the inexact fold costs a
rare re-walk and no entry state. The miss join key now
includes the four control bits. Spec sections 3.1, 4.3,
and 4.10.

## Item 8: Svadu claim aligned to implemented

Semi-auto-ruled, deciding rule: config claim aligns to
the implemented form. Svadu stands unsupported in the
golden config, so both stages update A/D unconditionally:
hade_h now presents set like hade_m, and the ADUE bits
of menvcfg and henvcfg read clear under storage
legalization. The delegation mechanism and its shortage
faults stand in the MMU for a future claim change, which
must name the extension first. Spec sections 3.1 and
4.10.

## Item 9: Sv48 claim aligned, roots WARL-legalized

Semi-auto-ruled, deciding rule: config claim aligns to
the implemented form. The golden config now claims
Sv39 and Sv39x4 only: Sv48 and Sv48x4 clear, and the
virtual-supervisor and guest mode lists clear Sv48,
Sv57, Sv48x4, and Sv57x4; the generated enables follow
by the config generator. Root writes legalize at
storage: a satp, vsatp, or hgatp write with a mode
other than bare or 8 leaves the register unchanged, so
software writing Sv48 reaches no MMU assert. Spec
section 4.1 states the claim and the legalization owner.

## Item 10: A/D compare-and-swap retry bound removed

Semi-auto-ruled, deciding rule: architecture form wins,
cheap functional fix. A mismatch re-reads and retries
with no bound, and a material re-read change restarts
the walk with no bound; the two retry counters leave
the walker state. Contention invents no fault. The
walker stays occupied through the retry and each other
walker still serves; a fence drain waits that walker,
as it waits any walk. Spec section 4.10.

## Item 11: assert scope wording

Semi-auto-ruled, deciding rule: architecture form wins,
text fix merging with item 3. Sections 3.1 and 4.1 now
scope the root-mode assert to operative roots and state
that inoperative roots carry no mode requirement; the
canonical assert leaves the presentation ports with
item 3.

## Evidence

Red first: the new and amended directed tests ran
against the pre-fix MMU and register file (context
fields plumbed, behaviour unchanged) and failed on each
landed item; the counts stand in the batch report.
Green targeted, full suite to CI: mmu_b59 30, mmu_b60
13, mmu_b61 17, mmu_b62 24, mmu_b63 8, mmu_b64 60,
mmu_uvm 16, itlb 10, mmu_census 9, mmu_pma 18,
csr_file 61; 266 passed, 0 failed. The UVM reference
model takes the item 4 permission and dirty form and
the item 10 unbounded retry; its random sweep caught
the waiter fault-sharing form of item 4, now directed
in mmu_b62. Gates and the exact file list stand in the
batch report. No census row changes: no clause group
is re-audited in this slice.
