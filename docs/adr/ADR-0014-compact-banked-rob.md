# ADR-0014 — Compact the banked ROB with derived identity and shared exceptional state

## Status

Design direction agreed on 2026-12-30 and refined by the owner on
2026-12-31 after the [independent audit](../records/audit_2026-12-30-compact-banked-rob.md).
This revision supersedes the original 50-bit/forced-BB-split proposal;
see the [audit ruling record](../records/landing_2026-12-31-compact-banked-rob-audit-rulings.md).
The dense target is **49 bits plus a parameterized PC-base selector**.
It is an experiment reference, not a measured area, timing or IPC result.
Keep the functional unbanked model and the operative specs until the
experiment passes its qualification gates and the owner selects a layout.
Refines only the proposed physical ROB organization in
[ADR-0012](ADR-0012-rename-checkpoint-sharing.md#proposed-physical-rob-organization);
checkpoint sharing and [ADR-0011](ADR-0011-per-uop-rob.md) stay in force.

## Context and decision

The present [ROBEntry](../../src/cl/rob.rs) carries wide Rust fields, duplicate
identity and register representations, full PC and instruction word, and
exception/CSR payloads. Its functional users are head/commit, completion,
recovery replay and reclamation, and indexed branch/violation queries.
Observation data is not hardware state.

Use eight interleaved banks. Separate frequently updated status, allocation
payload and mappings. Derive identity from the continuous partition ring,
reconstruct PC from an immutable BB origin or an independent overflow base,
derive LSQ allocation frontiers from a row sidecar, and move wide rare
effects to tagged shared records. Preserve one ROB slot per uop, independent
completion, ordered prefix retirement and uop-granular squash. Do not combine
siblings into a shared retirement unit.

## Logical common-entry budget

Reference widths: 64 BB rows, 32 architectural indices, 256 physical registers
per INT/FP/VEC class and 64 fflags registers. All widths are configuration
derived. Let P be the per-thread overflow PC-base capacity; the reference
selector encodes 0 = immutable BB origin, 1..P = overflow record. Let
S = ceil(log2(P+1)); P is an experimental parameter, not a ruled depth.

| Group | Field | Bits | Reason |
|---|---|---:|---|
| Status | can_commit | 1 | Commit eligibility |
| Status | squashed | 1 | Exclude killed uops |
| Status | reclaimed | 1 | Prevent repeated acknowledged allocation free |
| PC/control | bb_idx | 6 | Live BB anchor for every occupied entry |
| PC/control | start-halfword PC offset | 8 | 512-byte address span |
| PC/control | PC-base selector | S | Select BB origin or overflow base |
| PC/control | 32-bit instruction indicator | 1 | Exact fall-through and predictor last2 key |
| PC/control | is_last_uop | 1 | Count original instruction retirement |
| PC/control | branch_type | 3 | Actual decoded type, including dual RAS role |
| PC/control | actual_taken | 1 | Resolved direction, not inferred from successor PC |
| Mapping | normal destination kind | 2 | none, INT, FP, VEC |
| Mapping | architectural index | 5 | Destination within kind |
| Mapping | new physical index | 8 | Destination within kind |
| Mapping | allocated_new | 1 | Independent physical ownership |
| Mapping | fflags valid | 1 | Optional second renamed destination |
| Mapping | fflags physical index | 6 | Index in fflags register class |
| Mapping | fflags allocated_new | 1 | Independent physical ownership |
| Vector effect | VS dirty | 1 | Retirement-time dirty set |
| Vector effect | VXSAT set | 1 | Retirement-time sticky saturation |
| | **Total** | **49 + S** | Excludes shared structures, ports, derived validity, ECC and probes |

The common mapping records occupy 24 bits; PC/control 20+S; status and
vector effects five. Place WB-written fields in a narrow update plane.
For N ROB slots, unreplicated common storage is N*(49+S). For example,
P=7 gives S=3 and 52 bits per slot (1,664 at N=32; 13,312 at N=256).
This example is not a capacity recommendation. The selector can instead
reside in a coherent sidecar; charge its storage and reads either way.

Price all shared state separately: immutable BB origins and exact successor
metadata; overflow base records (address, valid/ownership, references and
reservations); LSQ row sidecar and wrap shadow; generation/attempt state and
queues; fault, vector fault and serialized records; per-class FIPs; WB
buffers; checkpoint table, head windows, and read/write/arbiter circuitry.
Do not compare 49 or 52 alone against the audit's conservative 70-bit
starting estimate. Report total storage, replication and measured ports.

## Derived identity and banking

Use equal static, eight-bank-aligned partitions with a power-of-two capacity
C >= 8 per thread. The configured total is a power of two; equal partitions
require a power-of-two active partition count or explicitly provision unused
partitions. Use one descriptor for base, C, mask, bank geometry and tag
semantics across ROB, Rename, Commit, LSQ, WB, scoreboards, checkpoints and
recovery. Each thread has a valid committed recovery base and boot checkpoint;
prove initial physical allocation ownership and arbitration fairness.
The 32-entry integrated configuration remains the reference. Replace the
old non-power-of-two 192-entry scaling point with 128 and/or 256 entries.
Do not silently change executable baseline parameters.

Bank = physical slot & 7; row = physical slot >> 3. Logical slots are
consecutive inside the partition. Any contiguous eight-slot window uses each
bank once, including across wrap. Different thread windows and arbitrary
reads or recovery walks must arbitrate.

No resident tid, rob_idx, allocation number or generation field. Derive tid
and local index from the physical partition; occupancy from head, tail and
count. Keep generation in the external ROB tag under
[ADR-0005](ADR-0005-hw-ordering-tag-and-debug-seqnum.md). For next-allocation
tail and generation incremented on ring wrap:

```text
live(i) = ((i - head) & (C - 1)) < count
gen(i)  = tail_gen - (i >= tail ? 1 : 0)   (mod generation count)
```

For occupied slots only, including a full ring. Squash retains allocated
positions until ordered reclamation/retirement drains them. No holes or tail
rewind without revisiting the derivation. Derive allocation position from
the monotonic allocation frontier and tail.

ROB publishes per-thread ring control state. WB lanes validate the incoming
thread, live range, derived generation, effective squash state and execution
attempt/destination ownership locally before any PRF, fflags, CSR,
scoreboard, bypass, branch, fault or ROB side effect. Earlier writers (such
as vector partial writes) apply the equivalent check at their acceptance.
A live-window check alone does not exempt a squashed-but-resident position.
Revalidate buffered events after redirect and before processing. Same-edge
retire/reuse must consume old matching events before publishing new identity.
Prove outstanding-response lifetime or drain/cancel before generation wrap
makes identity ambiguous; current two-bit generation alone is insufficient.
The LSQ's expressly sanctioned post-retirement accesses (device, NC LR/SC)
use retained, generation-qualified LSQ allocation and destination ownership
with deferred free, not an inappropriate live-ROB check. No debug sequence
number participates in functional identity.

## PC, BB and branch information

Keep real BAC/BPU BB allocation and release policy unchanged for compression.
The current [BAC/BB contract](../spec/block/BACv2_Block_Spec.md) allocates a
row at BB start; consecutive branchless FTs can reuse it. A BTB miss does
not prove absence of decoded branches, and ANBRow.ft_wbase changes during
reuse. Keep an immutable origin per real BB (separate from mutable FT
metadata). Reference origin is first confirmed aligned FT base minus two
bytes so an instruction straddling the first window has an unsigned offset.
The first admitted instruction always has a valid real BB stamp, including
fault placeholders. Allocate an anchor before recovery needs it, including
at boot or an empty-ROB interrupt; never synthesize row 0 as absence.
The actual BB entry PC is distinct from this biased origin.

For an offset that cannot fit the origin's 8-bit halfword range, use the
independent PC-base buffer. Allocate an immutable base for an actual
accepted uop (for example its instruction start), then share it among
subsequent uops whose starts fit. Retain real bb_idx for predictor queries,
training and release. No artificial BAC BB breaks on offset overflow.

```text
base = selector == 0 ? bb_origin(bb_idx) : pc_base[selector-1]
pc = base + (offset << 1)
fallthrough_pc = pc + (is_32bit ? 4 : 2)
bpu_last2_key = pc + (is_32bit ? 2 : 0)
```

Check range before truncation. Support wrap, mixed length, straddlers,
faults, trace discontinuities and generation-qualified references. Preserve
the existing last-halfword stamp and BPU address convention. Bases do not
change while a live or buffered reference can read them. The overflow
buffer is credit-controlled with reference/lifetime tracking; release on last
retirement or squash and completion/invalidation of delayed references.
Reserve bases atomically at Rename with ROB slots and all other resources.
If the next uop needs a new base and none is free, stop admission before it;
allow uops using available bases in the prefix. Do not stall retirement or
recovery on a new base. Absorbed NOPs acquire no bases. Unbounded gaps from
NOP absorption mean N resident entries can require N distinct overflow bases
in the worst case; price reservations too. A smaller pool deliberately
allows capacity stalls. Compare capacities and stalls, not just selector bits.
This avoids forced-BB exhaustion on an all-absorbed stream; ordinary NOP
retirement/PC/count and interrupt accounting remain conformance obligations.

Keep the three-bit decoded branch type. Repurpose unused IndirectCond to
ReturnAndCall for JALR exchanging x1/x5: RAS pop then push. Verify all
Decode/BTB/BAC/BPU/RAS encoding consumers and old producers; supported RISC-V
conditional branches are direct, JALR is unconditional. Retain both actions
in prediction, training and correction, including trace delivery. Do not
infer decoded type from BTB hits. Privileged returns take the serialized
action path. Keep resolved actual_taken even for a taken branch whose target
equals fall-through.

For a non-sequential taken branch, the dynamic BB ends at that transfer.
Commit obtains the exact architectural successor from the successor BB's
entry PC, not an arbitrary subsequent ROB uop (absorbed instructions may
intervene). If that BB is not yet allocated or a correction is pending,
retain the precise resolved terminal target in existing frontend BB metadata
until consumed. Do not block retirement on successor BB allocation or use a
predicted target as a resolved target. If not taken, use exact fall-through.
Inclusive replay restarts at instruction start; exclusive restart uses actual
successor (including exact 16/32-bit length). Empty ROB commit PC and interrupt
EPC reflect the precise architectural boundary. Protect BB rows and both
types of PC-base record against recycle until buffered head windows,
lookup replies, branch resolves, training companions, trace stamps and
recovery consumers are done or safely invalidated. Use qualified references
or a drain-before-reuse protocol. An already stale index must never read a
replacement owner.

## Compact destination mappings and reclamation

Normal destinations are INT, FP or VEC. Two-bit kind, architectural index
and class-local physical index reconstruct flat physical class from configured
base. The optional second destination is only fflags; its architectural
index is zero. A flags-only uop has normal kind none. Retain independent
allocated_new qualifiers. Keep both mappings together in the narrow payload;
do not require a sparse fflags mapping queue. Segment and expanded vector
uops retain one ordinary destination each; the index-chunk expansion
envelope streams under LSQ-10 ruling a (2026-12-31): up to 64 chunks, dispatch backpressure, capacities unchanged. No assumption that
sibling physical destinations are consecutive.

The committed RenameMap supplies old mappings to retirement; no old physical
mapping per ROB slot. Do not confuse ownership of a new allocation with
permission to install it. For exceptional FOF alias-old disposition, keep
one record for the affected vector load instruction in the existing
generation-qualified MergeBuffer instruction fault state with a per-sibling
alias-old bitmap. A wholly truncated, tail-undisturbed destination may retain
the old mapping. Retire it without installing the new physical mapping, and
release the new allocation only after dependent recovery/repair ensures it
is unreferenced. Do not free the old committed mapping; preserve precise
checkpoint/rename repair. The rule is not a generic trap/store alias bit.
No extra dense disposition bit.

Separate FIP queues by register class (INT, FP, VEC, fflags) per thread;
a uop can return one normal allocation and one fflags allocation. Compute
the largest eligible walk prefix that fits all class credits. Admit all
required frees for each accepted uop atomically, including no-free entries.
Set reclaimed only after acceptance of every required free. Return the
accepted count; retain the suffix unchanged for retry. Each FIP dequeues only
on its FreeList acceptance, not just presentation. Account class write/read
bandwidth and progress/fair arbitration. The same transactional ownership
discipline applies to commit-time reclamation (including LSQ deferred
destination release). Treat the independent class paths separately without
duplicating reclaimed bits.

## Shared LSQ frontier sidecar

LSQ recovery requires exclusive post-dispatch VSQ and VLQ age frontiers per
uop. Store the information in a shared row sidecar, not the dense payload.
For each fixed eight-consecutive-slot row across all banks, latch the two
pre-row frontier bases and two eight-bit masks of actual queue allocations.
Use the same generation/partition identity as the ROB. One slot can allocate
zero or one of each queue; an AMO or aq-load placeholder may allocate both;
a barrier placeholder allocates VSQ. Capture acceptance in order at Dispatch,
not predictions at Rename; no partial multi-queue acceptance.

```text
post_vsq(i) = vsq_base + popcount(vsq_mask[0..i])
post_vlq(i) = vlq_base + popcount(vlq_mask[0..i])
pre_Q(i)   = Q_base + popcount(Q_mask[0..i-1])
```

Age-key arithmetic follows the LSQ configured modulus. Exclusive recovery
uses the post-frontier; inclusive recovery uses the pre-frontier, or
committed frontier at head. The allocation id for a set mask bit is pre_Q(i)
(equivalently post_Q(i)-1). Honor the undispatched suffix and
committed boundary: do not read an unwritten sidecar as a frontier. Preserve
actual accepted masks across a dispatch split and partial retirement; no
loss of older bits needed by younger slots. A physical row can overlap two
live generations at ring wrap; provide one protected shadow row per thread
or an equivalent bounded mechanism, only reuse when references drain.
Account valid/dispatch watermark, reservation, shadow, ports and timing.

For single-thread VSQ128/VLQ120, age keys are 9+9 bits. Two eight-bit masks
make 34 bits per row, 4.25 nominal bits/uop before overhead, versus
18 bits/uop for direct snapshots. Derive widths for every queue configuration.
This changes the representation of the existing LSQ frontier contract,
not the recovery semantics or queue-pointer rewind policy.

Remove is_load and head_release. Publish retirement bounds for both queues
from normally retired uops, never squashed positions. Publish a valid,
generation-qualified non-speculative head tag and derive its exact live LSQ
allocation identities from the sidecar. Only the matching queue allocation
may take a head action; no SQ-first search by stale ROB slot. LSQ owns the
barrier/SC/strict-order classification and derives nonSpecInstReady as needed
from the eligible head. Respect settled fault/squash/interrupt ordering.
Existing LSQv2 I11 device accesses issue once only after their committed mark;
the head indication alone is not irrevocable authorization. SC results and
LR/AMO ordering stay in LSU. The spec already defines ordered LSQ head walks;
qualify their identity and complete implementation rather than add another
generic head-authorize path.

## Shared records and side effects

**Fault.** One oldest definitive fault per thread, with complete qualified
owner and precise fault data. Decode, buffered and new completion reports
use one reduction; exclude current killed candidates and resolve same-owner
cause/tval priority before declaring finality. Provisional faults, replay,
and FOF success remain at the producer. When an older definitive report
replaces a younger one, revocation is possible only by a squash that kills
every discarded younger owner. Publish the final fault decision before or
atomically with retire-ready; clamp Commit before the owner then take the
precise trap at head when eligible. Separate xRET, interrupt and FOF success
from synchronous fault. No per-entry fault presence or payload.

**Vector partial retirement.** Preserve LSQv2 chunk-major sibling order for
segment loads and stores (validate a chunk across fields before any
irrevocable grant; segment-load chunk groups reserve MergeBuffer slots
and release at chunk resolution), chunk-based trap grant/cancel and
ordered drain policy; ROB age alone
does not select surviving chunks. Verify already irrevocable effects obey the
existing trap/retire contract (B3), not a new global drain gate or reordered
vector split. Reuse the MergeBuffer instruction-fault record with a tagged
notification/read and keep precise fault element, truncated VL and alias-old
disposition until Commit consumes them under the W46 lifetime rule.
Commit owns architectural VL truncation for FOF success, VSTART for trap
entry, and required VSTART reset on successful vector retirement. A FOF
synchronous exception at architectural element zero traps; later elements
truncate VL even if element zero was masked. For segment FOF use the zeroth
segment. Reconcile LSQv2's current first-active-element wording with the ISA
and verify against upstream golden Sail. Keep partial vector writes and
destinations consistent with the current trap-survival contract.

**Serialization.** One active tagged owner per thread, capacity reserved
at Rename before first admitted sibling. Accept through the last required
sibling; block younger admission even on following cycles. Respect mandatory
checkpoint and serialize-before constraints. State lifecycle:
idle -> admitted/executing -> retired/action pending -> acknowledged -> idle.
At retirement complete architectural effects once; keep action scope,
translation context and precise resume PC until all required flush,
invalidate, revalidate and redirect acknowledgements. Kill/reset a speculative
owner; do not discard an irrevocable committed action during a later redirect.
Fault does not resume as normal serialization success. Gate ordinary and
trace delivery/admission where required. Preserve independent ordinary LSQ
memory-fence ordering. No per-entry serialization bit.

**CSR and vector effects.** Do not replicate the generic TrapUpdateSet
(15 values and 15 presence bits), MMU fence payload or exception state.
Reserve a shared result slot for explicit CSR replacements/clears,
configuration, fence and xRET effects. Ordinary vector/FP effects must not
compete for it. Execute explicit CSR operations with the required ordering
and apply architectural updates at Commit, not speculative WB. Derive ordinary
FS-dirty from FP/fflags destinations and verify destination-less cases are
covered; keep VS-dirty and result-dependent VXSAT-set. OR sticky dirty/set
effects in retirement order; do not OR explicit CSR clear/replace effects.
SD derives from extension dirty state. Vector fault/FOF uses its existing
LSQ record; Commit generates interrupt/trap effects directly. Retain precise
VSTART reset even on vector ops without a vector destination; check complete
producer classification and any bounded non-dense effect path. The budget
is conditional on verifying these interfaces, not silently dropping effects.

**Checkpoint owner.** RenameMap owns the qualified checkpoint identity and
complete lifecycle. Release matching owners in exact normally retired range;
filter retiring/killed owners from simultaneous restore selection. Capture
exact accepted prefix at the save position, including link mapping but
excluding younger writes. Replay immediately after selected surviving
snapshot or from current committed map. Preserve boot, concurrent save,
retire, restore and reuse ordering as required by Rename spec; phase
1P/2G/2H gates precede the compact comparison. No has_ckpt or ckpt_id.

## Lossless banked interfaces and timing

Use one common Rename accepted-prefix mask across ROB banks, FreeLists,
checkpoint, PC-base/serialization reservations, delivery and all other
required credits. Publish mapping/scoreboard, checkpoint countdown, trace
tap, vector expansion and allocation state only for accepted positions.
Hold remaining suffix unchanged. Use registered reservations/credits to
avoid combinational ready loops.

Give each WB lane its own buffered event path (FIFO or skid capacity derived
from conflict and credit-return latency). Grant completions per bank using
explicit accept masks and fair arbitration; retain ungranted events, recheck
ownership, and publish side effects once on their accepted transaction.
Reserve downstream capacity rather than pop failed calls. Independent
narrow status updates may have more write bandwidth than payload RAM; price
multiwriter logic, buffer depths and backpressure. Commit publishes one
accepted retirement transaction across map, LSQ, CSR, counters and ROB;
no partial side-effect publication after a refusal. Integrate class FIP
credits and recovery prefixes without double frees.

Normal paths use direct bank/row addressing, bounded head windows and
bounded forward/backward cursors (up to recoveryWidth, reference eight).
Do not translate full-ROB scans into associative hardware. Price the small
checkpoint search, indexed queries, sidecar lookups and competing read ports.
For a single head/tail window budget one payload read/write per bank; recovery
may need independent narrow read planes or bounded arbitration. At 8–10 FO4
stage target, stage RAM, rotation, PC-base selection and prefix selection;
precompute row selects, retain partial windows, and check first-head and
redirect latency and sustained commit/recovery bandwidth. Never assume added
stages preserve IPC. Measure pressure with one and multiple threads.

## Observation and qualification

Keep full original PC, sequence, word, execution status, memory classification,
uop ordinal and duplicate CSR/fflags data as Ratchet ProbeVal or observation
only when no remaining hardware reader exists. Functional identity in LSQ,
type, length, mapping and real flags remain. Explicit Commit retirement
observation records report reconstructed functional PC, register/CSR effects,
trap/interrupt, successful FOF and partial-vector outcomes including absence
of original last sibling. Assert derived_pc == independently captured original
probe_pc for every relevant valid uop and check live BB/base ownership; probe
values never feed functional logic. Compare functional retirement records
to the unbanked model and upstream Sail independently of debug probes.

Rejected options: two general destination descriptors or per-uop full PC/CSR;
branch-type table per BB; forced offset-overflow BB allocations (NOP-only
deadlock); per-FT PC rows regardless of live ROB references; per-entry fault
and serialization flags; generic head-release bit; mixed-class FIP; blind
population of rejected Rename suffix. Keep the independent credit-controlled
base over artificially changing the predictor's BB boundaries.

Homes/dependents:
[ADR-0011](ADR-0011-per-uop-rob.md), [ADR-0012](ADR-0012-rename-checkpoint-sharing.md),
[ADR-0013](ADR-0013-decoded-trace-delivery.md);
[BACv2](../spec/block/BACv2_Block_Spec.md), BPredUnitv2, Decode, Fetch,
[Rename](../spec/block/Rename_Block_Spec.md), RenameMap, ROB, Commit, WB,
Dispatch, LSQv2 Block/Parent/MergeBuffer/VSQ/VLQ, CSRFile and co-sim.
[ROB-1](../queue.md) and revised
[phase 5E](../plans/2026-12-30-paired-frontend-trace-implementation.md)
remain open; FE-9 checkpoint/trace integration is already landed. LSQ-10 ruled streaming expansion 2026-12-31; LSQ-11
tracks existing vector trap/FOF/alias conformance. Address both before
claiming complete vector coverage.

Qualification: compare banked vs unbanked across power-of-two depths,
full/empty, offsets, partial accept, wrap with shadow and same-edge reuse;
wrong-path and stale WB at each effect point and generation wrap, sanctioned
post-retire LSQ writes, multiple WB conflicts, exact fault arbitration and
serialization ACKs. Exercise long absorbed-NOP gaps and streams, PC-base
exhaustion and recovery, mixed length/straddle/trace, exact taken successor
before next BB, dual RAS actions, boot/empty-ROB faults and interrupts.
Exercise both allocation masks, AMO/fence placeholders, undispatched recovery,
multiple same-class frees and fflags frees with partial FIP grants, checkpoint
owner races, vector partial trap and FOF alias/truncation/restart, including
legal expansion envelope. Compare retirement and free-list state with
unbanked reference and independent Sail, run Ratchet driver, measure total
storage/ports, bank and buffer conflicts, first-head/redirect latency,
sustained retirement, base stalls and predictor pool pressure. No hardware
equivalence, area, timing or IPC result is claimed yet.
