# ADR-0014 — Compact the banked ROB with derived identity and shared exceptional state

## Status

Design direction agreed with the owner on 2026-12-30. The 50-bit entry below
is the reference for the banked ROB experiment, not a measured area or timing
result. Keep the functional unbanked model until the experiment passes its
qualification gates. Refines only the proposed physical ROB organization of
[ADR-0012](ADR-0012-rename-checkpoint-sharing.md#proposed-physical-rob-organization);
checkpoint sharing itself and [ADR-0011](ADR-0011-per-uop-rob.md) remain in force.

## Context and decision

The present [ROBEntry](../../src/cl/rob.rs) carries wide Rust fields, duplicate
identity and register representations, full PC and instruction word, and
exception/CSR payloads. The actual functional users are the head/commit
interface, generation-checked completion, recovery replay and reclamation,
and indexed branch/violation queries. The Sail testbench also reads observation
data that is not implementation state.

Use eight interleaved banks as proposed by ADR-0012. Separate frequently
updated status from banked allocation payload and mapping records. Derive
identity from the ring, reconstruct PC from stable frontend metadata, and
move sparse wide control effects to tagged per-thread records. Preserve one
ROB entry per uop, independent completion, ordered prefix retirement and
uop-granular squash. Do not pack branches or sibling uops into a shared
retirement unit.

## Logical common-entry budget

This is the reference configuration (64 BB rows, 32 architectural indices,
256 physical registers per INT/FP/VEC class, 64 physical fflags registers).
Widths follow configuration; the numbers are not limits on future configurations.

| Group | Field | Bits | Reason |
|---|---|---:|---|
| Status | can_commit | 1 | Commit eligibility |
| Status | squashed | 1 | Exclude killed uops |
| Status | reclaimed | 1 | Prevent duplicate register reclamation |
| PC/control | bb_idx + valid | 7 | Six-bit BB row index; absent anchor only on specified exceptional path |
| PC/control | last-halfword PC offset | 8 | 512-byte address span |
| PC/control | 32-bit instruction indicator | 1 | Reconstruct first halfword |
| PC/control | is_last_uop | 1 | Count original instruction retirement |
| PC/control | branch_type | 3 | Actual decoded classification |
| PC/control | head_release | 1 | Non-speculative release at head |
| Mapping | normal destination kind | 2 | none, INT, FP, VEC |
| Mapping | architectural index | 5 | Destination within kind |
| Mapping | new physical index | 8 | Destination within kind |
| Mapping | allocated_new | 1 | Existing commit/replay/reclaim allocation qualifier |
| Mapping | fflags valid | 1 | Optional second renamed destination |
| Mapping | fflags physical index | 6 | Index in fflags register class |
| Mapping | fflags allocated_new | 1 | Preserve independent recovery qualifier |
| Vector effect | VS dirty | 1 | Retirement-time dirty side effect |
| Vector effect | VXSAT set | 1 | Retirement-time sticky saturation |
| | **Total** | **50** | Excludes shared state, ports, validity derived from occupancy, ECC and debug |

The two mapping records occupy 16 + 8 = 24 bits. PC/control occupies 21
bits. The three status and two vector-effect bits occupy five bits; place
WB-written bits in the narrow update plane rather than in the wide payload
RAM. At 32/192 entries the unreplicated logical common storage is 1,600/9,600
bits. These are storage counts, not synthesis estimates.

## Derived identity and banking

Use static, eight-bank-aligned thread partitions, each with a capacity
divisible by eight. Logical indices within a partition remain consecutive.
Bank = physical slot mod 8; row = physical slot div 8. A single contiguous
eight-uop head or tail window hits each bank once, including partial groups
and ring wrap. Simultaneous windows from different threads require explicit
port arbitration. No implicit throughput guarantee applies to random
lookups or recovery walks.

A ROB entry stores neither thread ID, logical index, allocation number nor
generation. Thread and logical index follow from the partition and slot.
Occupancy comes from the head, tail and count. Keep the generation in the
external ROB tag under [ADR-0005](ADR-0005-hw-ordering-tag-and-debug-seqnum.md).
For a live, contiguous ring whose tail is the next allocation position and
whose generation increments on wrap:

```text
live(i) = ((i - head) mod capacity) < count
gen(i)  = tail_gen - (i >= tail ? 1 : 0)   (mod generation count)
```

The formula is valid for a full ring too; do not use it for an empty slot.
A squash retains the allocated positions until the normal reclaim/retire
walk drains them. No holes or tail rewind may be introduced without
revisiting this derivation. The allocation position is likewise derived
from the tail and allocation frontier, not stored per entry.

Validate thread, range, generation and squash state before accepting any
WB, lookup or delayed side record. The present two-bit generation does not
by itself protect a response delayed across four wraps: drain or cancel
outstanding old owners before ambiguous reuse (or widen the tag as an
explicit design decision). Same-edge retire/reuse consumes the old entry
and matching events before publishing the new owner; a late old event must
never complete the replacement. Do not substitute a debug sequence number.

## PC and branch information

The current [BAC/BB contract](../spec/block/BACv2_Block_Spec.md) allocates a
row at BB start; multiple branch-less FTs can reuse the row. An all-not-taken
FT with BTB members ends its BB. A BTB miss may conceal a real branch, so
absence of predicted members is not proof of no decoded branch. Today
[ANBRow.ft_wbase](../../src/cl/bpred_unit_v2.rs) is overwritten on successive
FTs; it is not a stable base for the older uops.

Add a stable BB-start base, aligned to the first confirmed FT window.
Retain the existing mutable ending-FT base/bitmaps for predictor operations.
The ROB carries the offset of the last halfword, as in ADR-0052's addressing
convention:

```text
last2_pc = bb_start_base + (offset << 1)
pc       = last2_pc - (is_32bit ? 2 : 0)
fallthrough_pc = last2_pc + 2
```

Force a new BB at the 512-byte span before confirming an FT whose last2
address could exceed the representable offset. Do not force an extra
direction-history update for the artificial boundary. Its new BB row has
the correct history image, with normal row/checkpoint allocation, credit
and release accounting. Never overwrite a base that still has a live
reference. At straddle use the BB stamp of the last halfword, even when
the first halfword is in the preceding window/BB. Preserve exact PCs for
faults and interrupts; an exceptional absent anchor carries its precise PC
in the fault record and cannot silently reconstruct a guessed address.

Keep branch type in the ROB. A BB row can contain many distinct branches and
does not currently retain every actual decoded type. A table of per-branch
types in the frontend would add capacity and Decode-update ports. Do not
derive type from a speculative BTB hit. For ordinary branches derive
unconditional classification from the type, with producer consistency
checked; a privileged return uses its exceptional serialization/trap
action, not a guessed ordinary branch classification. Do not rely on
successor PC to infer a branch result. Branch resolve and mispredict
queries use the generation-checked tag and reconstructed PC.

Full PC stays in a Ratchet ProbeVal for observation; it may never feed
functional logic. Trace capture retains original templates and live tags
through its separate Rename/retirement tap (ADR-0013). Each trace uop uses
the correct dynamic BB stamp, not the cached trace's old stamp.

## Compact destination mappings

Normal Decode destinations are INT, FP or VEC. Encode a two-bit kind
(0 none, 1 INT, 2 FP, 3 VEC), five-bit architectural index and eight-bit
physical index within the class. The physical class is implicit and the
flat physical index is reconstructed from the class's configured base.
Use the existing allocation qualifier independently for the two mappings:
no new allocation must not cause a spurious map update or physical free.
If future move elimination distinguishes ownership from map update, price
the separate state before changing this qualifier.

The only second renamed destination in the present Decode contract is
fflags (scalar FP arithmetic, comparison/conversion, vector FP and fcsr
family instructions). Its architectural index is always zero. A flags-only
uop has normal kind none and valid fflags. Segment, LMUL-expanded and
whole-register vector loads allocate multiple consecutive uops, each with
one ordinary destination; indexed-width expansion may revisit the same
architectural destination. Preserve per-uop mapping/reclamation semantics,
including a fault or squash between siblings.

Keep the fflags mapping alongside the ordinary mapping: a separate sparse
queue would require admission credits, ordered commit and recovery
ports even in sustained FP code, for only eight common bits saved.
Commit and the forward/backward walks read the mapping plane, not the
debug payload. Old committed mappings are returned by RenameMap when
committing the new mapping, as in the current implementation.

## Shared records and side effects

**Fault.** Keep the oldest definitive fault per thread, with a complete
generation-qualified owner tag and the precise fault information. A shared
record replaces both per-entry fault data and a per-entry fault-present
bit. Include decode-time faults and LSQ/vector fault metadata, not just WB.
Select the oldest among simultaneous valid reports before updating the
record. Commit clamps its ready prefix before this owner; take the trap
at the head when its readiness and vector partial-retirement rules permit.
An older fault supersedes a younger one only because taking it squashes
the younger. A replay that can revoke the selected fault without killing
all younger reports breaks the single-record proof: defer recording until
definitive or retain/reconstruct the younger reports without loss. A
squash, reset, trap or reuse must invalidate a killed owner. Interrupts
and trap-entry CSR updates are generated at Commit, not stored in each uop.

**Serialization.** Keep at most one active serialize-after owner per
thread, with its bounded ROB tag and post-retirement action. Rename accepts
through the last required sibling, then blocks younger original instructions
from allocating in the ROB until that owner completes. This is stronger
than stopping Dispatch alone. Existing serialize-before and mandatory
checkpoint constraints remain. Cancel a killed owner, complete a pending
action only once, and do not resume on a fault as if it retired normally.
Fence.I, translation fences, context/CSR or vector-configuration changes
need their required flush, invalidation, revalidation and acknowledgements
before frontend work resumes. Do not keep a per-entry serialize-after bit.
The serial record owns any fence scope and resume information not derivable
from the surviving tag/BB.

**CSR and vector effects.** Do not replicate `TrapUpdateSet` (15 x 64-bit
values plus 15 presence bits), MMU fence payload or exception fields in
every entry. The current type is a generic multi-CSR update envelope, not
an ISA requirement. Use a tagged, bounded shared exceptional-result record
or queue for serialized full CSR/fence/return operations. Reserve capacity
before admission or backpressure/retry on full; do not drop an older result
or let a younger record deadlock its producer. Retain all architecturally
required effects, including precise vector `vstart`, fault-only-first
`vl` updates and privilege/virtualization state. Only the normal effects
may use dense VS-dirty and VXSAT-set bits; merge sticky set operations in
retirement order, and explicit CSR writes/clears take their correct ordered
effect. FP dirty can follow the ordinary/fflags destination classes where
that covers the instruction; check any destination-less state-changing
operation. If an effect cannot be expressed by those flags or by a
serialized record, add a bounded tagged result path rather than lose it.
The 50-bit budget is conditional on proving those interfaces complete.

**Checkpoint owner.** RenameMap already retains each checkpoint's thread,
owner index and generation. Release the matching owner(s) using the exact
normal retirement range, and invalidate killed owners on squash. Remove
per-entry has_ckpt and ckpt_id. Preserve simultaneous save, retirement,
restore, boot and reuse ordering. Price range comparators/port fanout in
the checkpoint table; do not spend a new common-path cycle silently.

**Load release.** Delete is_load from the ROB. Advance the LSQ retirement
bound for both loads and stores using the last normally retired ROB
position; the LSQ selects its own eligible entries and ignores empty
intervals. Do not signal squashed entries as normally committed. Encode
the current head-only release policy into head_release at allocation;
release only the live, not-ready head tag. Keep distinct AMO/LR/SC and
load/store functional state in their controlling LSQ/execute structures.

## Observation versus functional state

Existing seqnum is already ProbeVal. Move instruction word, full PC,
executed status, memory/atomic/LR/SC classification used only for debug
or performance, uop_idx, miscellaneous CSR observation values, and the
duplicate fflags value to ProbeVal or a testbench observation path where
no functional reader remains. Preserve functional uop/segment identity
in the LSQ, branch classification in the payload, and real flags in the
renamed register file. Co-simulation and retired trace capture must still
observe the same values. Any field with a remaining checked hardware
consumer is not a probe until that consumer is migrated; the Ratchet
driver must reject functional probe reads.

## Considered options and timing consequences

- Two generic destination descriptors, full PC and wide CSR data per uop:
  simple software representation but expensive RAM width, writeback ports
  and replicated recovery reads. Rejected.
- Put all branch types and instruction lengths in BB metadata: requires
  per-branch actual-type updates and lookup bandwidth including BTB misses
  and corrections; rejected for this design. Retain three type bits and one
  instruction-size bit per uop.
- Allocate a new PC metadata row for every FT, independent of the BB:
  stable 4-bit offset but more references and capacity/credit management.
  Prefer a bounded larger offset and forced BB break.
- A per-entry fault bit or serialization flag: convenient local test but
  unnecessary with a definitive oldest-fault record and a single serialized
  owner plus commit-range comparison. Revisit only if those invariants fail.
- Derive status in every wide payload read: rejected; keep dense narrow
  completion/recovery status with generation-checked update masks.

For a single head and tail window budget one read and one write per bank.
An 8–10 FO4 stage cannot combine small RAM access, full eight-way rotation,
BB lookup and a ready prefix without checking the implementation path.
Stage the head data, look up PC bases only for the required consumers
(e.g. last retirement, trap head and branch resolve), and retain the valid
suffix on partial retirement. Fault/serialize bounds can be predecoded
against the head range. Never assume an extra stage preserves redirect
latency or sustained commit IPC.

Mapping recovery may conflict with Commit or indexed reads. Compare extra
narrow read ports with explicitly arbitrated, bounded recovery stalls;
the bank mapping does not guarantee conflict-free arbitrary accesses.
Account for vector sticky effects, multiple status writers in one bank,
same-slot reuse, and metadata port/coherence costs independently.

## Homes, dependents and qualification

- [ADR-0011](ADR-0011-per-uop-rob.md): uop identity, retirement and squash.
- [ADR-0012](ADR-0012-rename-checkpoint-sharing.md): snapshot/recovery base
  and eight-bank geometry; [ADR-0013](ADR-0013-decoded-trace-delivery.md):
  trace template capture and dynamic identity.
- [BACv2](../spec/block/BACv2_Block_Spec.md) §§0, 5.6, 7.3, BPredUnitv2,
  Fetch and Decode: stable BB base, forced boundary, live BB anchor,
  straddle, actual branch metadata; [Rename](../spec/block/Rename_Block_Spec.md)
  admission, checkpoints and reclaim; LSQv2 Commit and vector interfaces;
  CSRFile and Commit: precise side effects and retirement.
- [FE-9](../queue.md) and [phase 5E](../plans/2026-12-30-paired-frontend-trace-implementation.md):
  keep the implementation/physical qualification open.

Implement the design against the unbanked reference. Mechanical gates
include all head/tail/generation offsets, wrap, empty/full and same-slot
retire/insert; stale WB and tag reuse; static partition and alignment;
branch-less BB growth beyond 512 bytes, not-taken/BTB-miss, straddle,
redirect and trace path changes; precise interruption and wrong-path
fault/serialize records; multiple simultaneous WB and faults including
replay, partial vector traps and FOF; all three destination classes,
fflags-only and two-result paths, same-register writers, checkpoint-owner
retirement and concurrent replay/reclaim. Compare ordered architectural
retirement and the free list against the existing model and Sail, and run
the Ratchet driver. Measure actual bank/metadata conflicts, first-head and
redirect latency, sustained eight-wide retirement, forced-BB frequency
and predictor pool pressure in both 32- and 192-entry configurations.
No RTL area, timing or IPC result is claimed by this decision.
