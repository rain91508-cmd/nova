---
kind: landing
date: 2026-12-31
topic: mmu-hlvx-spvp-mpv
blocks: [MMU, LSQv2]
supersedes: []
---

# MMU HLVX/HLV/HSV and MPV carriage landing, audit item ii.5

Base HEAD e7f6d97 (GPA cluster and class (i) alignment),
on top of the uncommitted class (ii) batch slice. This
landing is uncommitted. No push and no CI ran; targeted
tests only, the full suite stands with CI.

## Ruling

Human-ruled 2026-12-31, option (a) of the priced options
in `landing_2026-12-31-mmu-class-ii-batch.md` item 5:
implement the carriage. Option (b), an MMU-side contract
with no producer, and option (c), a claimed exclusion
with a trap at decode, are recorded there and do not
land.

## Golden semantics census

The Sail model in tree names the forms. HLV is a load
and HSV is a store, each virtualized at the effective
privilege of the hypervisor status SPVP control: set
names virtual-supervisor, clear names virtual-user.
HLVX is a load whose translation checks execute
permission in each stage in place of read permission;
the user bit and the supervisor user-access control
check as for a load, the make-executable-readable
control admits nothing, the accessed bit sets and the
dirty bit neither checks nor sets, and faults take the
load class (13, 5, guest 21). The platform attributes
must grant read and execute for that class. A modified
access with the machine status MPV control set is
virtualized at the modified privilege; MPV at machine
modified privilege is ignored and that access
identity-translates. The modified-privilege controls
name no privilege for a force-virtualized access.

## Design and hardware price

One new command value, load-execute (4), at the MMU
request port and the LSQ-internal request: the command
field widens from two bits to three at each. No new
entry state stands for the class. The pre-decoded allow
bits answer it from the fetch bit of its privilege,
plus the user fetch bit under the supervisor
user-access control at supervisor privilege: two mux
selects, one AND, and one OR, the same form as the
cache-block-maintenance leg. Load-execute is its own
permission class for waiter fan-out.

Two raw context bits ride each data request beside the
existing controls: `spvp` from the hypervisor status
register and `mpv` from the machine status register.
The MMU folds them by access class: a force-virtualized
access takes its privilege from `spvp`, a modified
access with `mpv` set below machine modified privilege
is virtualized, and the miss key carries both bits so
no folded answer crosses a control change. The priced
option named one folded effective-privilege field from
the register neighbour; the raw pair lands instead, so
context identity stays exact and the fold stays in one
place. Same bit count.

One `load_execute` bit rides the load path only: decode
record, rename record, dispatch insert, core queue
entry, parent insert and pending record, scalar execute
request, LRQ uop record, and the direct data TLB lane
request. Decode classifies the two HLVX encodings
(halfword and word, execute marker in the rs2 field);
the load unit and the direct lane each present the
load-execute command from that bit. HSV needs no new
bit: the existing force-virtualized mark and store
class already name it. No fetch, store, or vector
record widens. The fetch contract is untouched; the
dual fetch enables stand as they are.

Neighbour scope, named: decode classification and
records, rename record, dispatch insert, the core
adapter queue entry, LSQ parent insert and pending
record, load unit command formation, LRQ uop record,
direct data TLB lane, register context presentation,
and the LSQv2 block, load-unit, parent, and
testbench-injection spec restatements of the command
set and insert tuple. Two of those restatements also
gain the cache-block-maintenance value they already
lacked. The direct lane identity fold now calls the
MMU pure helpers instead of restating the privilege
rule.

## Judgment calls

A bare virtual-supervisor root skips its stage, so no
supervisor user-access control gates the guest user
page. The folded entry check forced that control on
user pages before this slice, for ordinary
virtual-supervisor access and for SPVP-set HLV alike;
the check now takes the stage-skipped form, and a fetch
in that form checks the guest user bit at virtual-user
privilege. Spec sections 4.3 and 4.10 state the form.

The MPV producer bit legalizes clear while the
hypervisor extension is unsupported in the ISA
configuration, so no composed access presents it set
yet. The context field, the MMU check, and the directed
tests stand; enabling the extension in the ISA
configuration unmasks the bit with no MMU change. That
enable is an ISA-configuration neighbour step and does
not land here. SPVP presents set from the hypervisor
status register today.

The legality trap for the hypervisor load and store
forms (virtual instruction in virtualization mode,
illegal instruction at user privilege with the HU
control clear) is execute-neighbour-owned. The ISA
layer models it; the composed execute path does not
yet raise it. It is a named leftover, not claimed by
this landing. Pointer masking for these forms stands
unsupported in the ISA configuration and is out of
scope.

## Wired verdict

Wired end to end where producers exist: decode
classifies HLV, HLVX, and HSV; the load-execute bit and
the force-virtualized mark ride rename, dispatch, the
core adapter, the LSQ parent and load unit, and the
direct lane to the MMU command; `spvp` presents from
the register file through both context paths; `mpv`
presents through the same paths and is checked by the
MMU, with its producer bit legalized clear as above.
Nothing in this slice is contract-only at the MMU port.

## Evidence

Red first, with the context fields plumbed and behaviour
unchanged, the three new directed tests in
`tests/mmu_b59.rs` failed: an SPVP-clear HLV on a
supervisor page granted where fault 13 stands, an HLVX
on execute-only pages faulted 13 where a grant stands,
and an MPV access at virtual-supervisor privilege
faulted where the guest translation stands. Green after
the slice, targeted only: mmu_b59 34, mmu_b60 13,
mmu_b61 17, mmu_b62 24, mmu_b63 8, mmu_b64 60, mmu_uvm
16, itlb 10, mmu_census 9, mmu_pma 18, lsqv2_uvm 63,
csr_file 62, decode 4. The mmu_uvm reference model
classifies the load-execute command in the load fault
class with execute permission; its random generation
does not present the class yet. A compile check of all
targets leaves one pre-existing failure in an untouched
phase-0 contract test file, unrelated to this slice.
