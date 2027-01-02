# ADR-0014 — Compact the banked ROB with derived identity and shared exceptional state

## Status

Design direction agreed on 2026-12-30 and refined by the owner on
2026-12-31 after the [independent audit](../records/audit_2026-12-30-compact-banked-rob.md).
This revision supersedes the original 50-bit/forced-BB-split proposal;
see the [audit ruling record](../records/landing_2026-12-31-compact-banked-rob-audit-rulings.md).
The owner refined the experiment again on 2026-12-31 and 2027-01-01
after the [second independent audit](../records/audit_2026-12-31-compact-banked-rob.md).
The four human rulings are sticky LSQ frontier expiry per row, chunk-major
segment stores, chunk-major segment loads with chunk-group release, and
retirement-only NOPs. The remaining findings have semi-auto dispositions
under the existing contracts; implementation and qualification remain open.
The dense target is **49 bits plus a parameterized PC-base selector**.
It is an experiment reference, not a measured area, timing or IPC result.
Keep the functional unbanked model as the comparison baseline until the
experiment passes its qualification gates and the owner selects a layout.
This ADR records the proposed ROB contract and cross-block dependencies,
not an operative LSQ spec change. The LSQ spec owner will conform the
LSQ homes separately; the existing conflicting clauses are not evidence
of vector qualification.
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
S = ceil(log2(P+1)); P >= 1 unless a proven progress escape exists.
P is an experimental parameter, not a ruled depth.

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
metadata (including terminal owner); overflow base records (address,
valid/ownership, references and reservations); LSQ row sidecar including
expiry and wrap shadow; independent queue age and physical cursors;
generation/attempt state and queues; fault, vector fault and
serialized records; per-class FIPs; WB buffers and upstream reservations;
checkpoint table, head windows, and read/write/arbiter circuitry.
Re-derive vector storage from configured widths: the LSQ-10 95-bit fault
record subtotal is 1+64+8+8+7+7 at VLEN=128 before its named thread and
qualified instruction owner, required cancellation/finality/repair and
lifetime state. Count every copy in completion and write staging.
For 256 physical VEC registers, PhysVecRegW is eight, not seven. These
are accounting requirements, not a final vector record size.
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
Assert legal combined resource tuples, not merely legal ROB geometry.
Per register class provide disjoint initial mappings for enabled threads
plus a proved usable progress reservation; checkpoint capacity must cover
each boot owner plus usable saves. At 256 FP/VEC registers, eight sets of
32 consume the entire class before any rename. Do not share reclaimable
initial mappings across threads. Unused ROB partitions do not silently
change LSQ active-thread divisors. Derive widths and admission credits
from the configured resource tuple.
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
with deferred free, not an inappropriate live-ROB check. After transfer,
exclude such committed owners structurally from speculative ROB-age
cancellation: an aged committed LR can compare as younger before tag wrap.
Keep queue, destination and attempt ownership through the last result,
wakeup and deferred release, including same-edge response and overwrite.
No debug sequence number participates in functional identity.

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
recovery on a new base. NOPs are admitted and retired as described below,
and require the same PC anchor/base lifetime as any admitted uop.
Re-evaluate worst-case base demand including discontinuities and retained
squashed positions; a pool with capacity N is a conservative upper bound
for N resident slots alone, not a bound on delayed users or reservations.
A smaller pool deliberately allows capacity stalls. Compare capacities and
stalls, not just selector bits. No forced compression-related BB split.

**Retirement-only NOPs (human-ruled).** Decode may eliminate execution
of a legal, side-effect-free no-op (including C.NOP or eligible x0-destination
operations), not its architectural retirement. Allocate one ordinary ROB
entry with can_commit set at accepted admission, is_last_uop set, no
destination, and its actual PC/length/BB stamp. It consumes admission,
ROB and Commit bandwidth, not IQ, LSQ, PRF or execution/WB resources.
A fault, required debug/trigger action or other non-eliminable effect retains
ordinary service. Retire under the normal counter-inhibition and retirement
ordering rules; squashed no-ops do not count. All-NOP and mixed-length runs
must progress and support precise interrupts, single-step and PC observation.
Trace capture represents the no-op or falls back to ordinary service;
do not silently discard its retirement. No extra dense field is required.
This follows the retirement-resource treatment documented for Intel
Goldmont and later ([optimization manual, section 6.8.2.6](https://cdrdv2-public.intel.com/821614/356477-Optimization-Reference-Manual-V2-050.pdf)).
Existing Decode absorption and its co-sim alignment workaround remain
baseline code until ROB-1 conformance; replace both in the experiment.

Keep the three-bit decoded branch type. Repurpose unused IndirectCond to
ReturnAndCall for JALR exchanging x1/x5: RAS pop then push. Verify all
Decode/BTB/BAC/BPU/RAS encoding consumers and old producers; supported RISC-V
conditional branches are direct, JALR is unconditional. Retain both actions
in prediction, training and correction, including trace delivery. Do not
infer decoded type from BTB hits. Treat combined RAS pop-then-push as one
atomic checkpoint transaction: read old top, retain overwritten value,
save/restore and release once, including empty/full/bypass cases. Equal
link-register operands use push only. Privileged returns take the serialized
action path. Keep resolved actual_taken even for a taken branch whose target
equals fall-through.

For a non-sequential taken branch, the dynamic BB ends at that transfer.
Commit obtains the exact architectural successor from the successor BB's
entry PC, not an arbitrary subsequent ROB uop. Bind that successor or
fallback to a qualified surviving nonsequential terminal owner in frontend
metadata (or an equally exact terminal predicate). A taken nonterminal that
targets fall-through still retires to fall-through. Older corrections override
younger apparent terminals; late killed resolves cannot replace them. If
the matching successor BB is not allocated or correction is pending, retain
the precise resolved terminal target, including address zero with explicit
validity, until all required consumers accept it. Do not block retirement
on successor BB allocation or use a predicted target as a resolved target.
If not taken, use exact fall-through.
At an actual instruction boundary inclusive replay starts at the original
instruction PC and exclusive replay uses its exact successor (including
16/32-bit length). An interior vector load violation snaps to the chunk
boundary (`max_age(rob_head, rob_idx - uop_idx)`, inclusive) and restarts
from PC under architectural VSTART below; no suffix continuation exists. Empty ROB commit PC
and interrupt EPC reflect the precise architectural boundary. Protect BB rows and both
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
uops retain one ordinary destination each. Per RVV §7.8 (`(nf+1) * max(1, data_EMUL) <= 8`),
every legal vector instruction allocates at most `MaxDataUops = 8` data-uop ROB
slots (distinct from up to `MaxIndexBeats = 64` execution-local index operand
beats, which allocate no ROB slots). No assumption that sibling
physical destinations are consecutive. Distinguish transport ordinal,
architectural data-register offset and the qualified physical destination;
a repeated transport slice is not another architectural destination.
The LSQ owner must reconcile the indexed expansion and mapping protocol
before the full vector experiment. Do not enlarge dense ROB mappings or
assume an extra new architectural mapping per transport slice.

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
pre-row frontier bases, two eight-bit masks of actual queue allocations,
and one sticky expiry bit for each queue. Use the same generation/partition
identity as the ROB. One slot can allocate
zero or one of each queue; an AMO or aq-load placeholder may allocate both;
a barrier placeholder allocates VSQ. Capture acceptance in order at Dispatch,
not predictions at Rename; no partial multi-queue acceptance.

```text
post_vsq(i) = vsq_base + popcount(vsq_mask[0..i])
post_vlq(i) = vlq_base + popcount(vlq_mask[0..i])
pre_Q(i)   = Q_base + popcount(Q_mask[0..i-1])
```

Age-key arithmetic follows the LSQ configured modulus. Exclusive recovery
uses the post-frontier; inclusive recovery uses the actual dispatched
boundary's pre-frontier, including at head. If the killed suffix never
dispatched, there are no accepted allocations to cancel in that suffix.
Do not read an unwritten row or use an ancient committed sample as a live
queue cursor. The allocation id for a set mask bit is pre_Q(i)
(equivalently post_Q(i)-1). Preserve actual accepted masks across a dispatch
split, partial retirement and squash; no loss of older bits or accepted
allocation history needed by younger slots. A physical row can overlap
two live generations at ring wrap; provide one protected shadow row per
thread or an equivalent bounded mechanism, only reuse when references
drain. Expiry belongs to the same protected row owner.

**Frontier expiry (human-ruled).** Set a row's queue-specific sticky bit
at or before that queue's monotone dequeue/deallocation cursor reaches
Q_base + 8, the latest possible derived frontier of an eight-slot row.
Clear only on a new row owner, not on age-key wrap; preserve partial-row
and shadow lifetimes. Track the crossing from the prior bounded cursor
and its advance before ambiguity, including same-edge dequeue, dispatch
and redirect. If the bit is set, every frontier of that row is at or before
current dequeue; use current dequeue as cancel start. Before expiry lift
the specified frontier in the proven bounded epoch and clip against dequeue.
Prove per configuration that the crossing and unexpired comparisons fit
their age windows; if not, use a correct bounded crossing mechanism before
admitting that configuration. Older uncommitted ROB loads may already
have left the VLQ; queue residency, not ROB retirement, governs expiry.
The VSQ and VLQ are independent.

For a lifted boundary b, cancel the intersection of [b, enqueue) and
[dequeue, enqueue). A boundary before dequeue cancels all remaining killed
resident entries, not zero. Bound the clipped mark walk by queue depth,
and consistently include or exclude same-edge accepted allocations.
Mark once, discard killed arrivals and preserve asynchronous echo/free
rules. No cancellation of committed or otherwise irrevocable owners.
Allocation remains forward-only; never rewind queue pointers.

Keep separate coherent age and physical cursors. In depth D, a proven
resident allocation at offset d from the dequeue age maps to
(dequeue_slot + d) mod D; check the matching owner. Do not compute the
physical slot by truncated age modulo D for non-power-of-two depths
(e.g. VLQ120). Bounds cover delayed references, not just live occupancy.
Use exact accepted normally retiring allocation identities/ranges with
owner checks; skip canceled holes separately and skip already freed
allocations, never write recycled slots via a stale retirement watermark.

For single-thread VSQ128/VLQ120, age keys are 9+9 bits. Two eight-bit masks
and two expiry bits make 36 bits per row, 4.5 nominal bits/uop before
overhead, versus 18 bits/uop for unqualified direct snapshots. Account
valid/dispatch watermark, reservation, shadow, expiry update logic, physical
cursors, ports and timing separately. Derive widths per configuration.
No additional dense payload bit or queue-pointer rewind.

Remove is_load and head_release. Publish exact accepted retirement
identities/bounds for both queues from normally retired uops, never
squashed positions. Publish a valid,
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

**Vector segment expansion and partial retirement (human-ruled).**
Supersede the field-major sibling ordering from the first audit rulings:
expand, admit and allocate consecutive ROB uops in chunk-major order for
both segment stores and segment loads. Visit every field of a chunk
before the next chunk; destination mapping remains independent of
transport order. Execution may still issue out of order. Preserve
chunk-based trap grant/cancel, ordered drain and per-uop ROB retirement;
do not infer survival merely from the retired ROB prefix.

Grant irrevocable segment-store effects only for chunks proven safe across
all fields and all earlier chunks; a later field's fault must never cancel
already granted bytes in an earlier field. No global drain gate. For segment
loads, release MergeBuffer work slots for the oldest resolved chunk group
after all its fields have resolved, all older chunks are final, and required
writes or cover/repair transfers are accepted. Do not hold all segment
slots until full instruction finality. Reserve admission resources for a
complete chunk group (up to the supported field count, eight) and guarantee
at least one group progresses under SMT and streaming. At parity, two concurrent 8-field segment loads or SMT threads contend for
a 16-slot MergeBuffer (`MaxDataUops = 8` per legal RVV instruction, distinct from
`MaxIndexBeats = 64` execution-local index beats);
backpressure alone is not a progress proof. Prove bounded progress across
ROB, PRF, VLQ/VSQ, PSQ, MB and checkpoints without assuming larger capacities.
An individual transport completion or MB slot recycle does not publish a
partial architectural data register as ready, or lose repair metadata.
Commit enforces a chunk-atomic commit gate on segment loads with two exits at
`field_idx == 0` head: clean retirement of all `nf + 1` fault-free `can_commit`
fields (deferring interrupts and younger violations until `field_idx == nf`,
and updating `committed_vec_vstart = max(incoming_vstart, next_chunk_elem)` at
`field_idx == nf`), or definitive chunk trap at `field_idx == 0` head after
prefix repair. For ordered device loads and restarted unsequenced device vector loads
(`retry_mode = 1`, `nf >= 0`), Commit and the LSQ share a persistent
element-level commitment phase (`state_ord_seq[tid].dev_phase == ELEM_COMMITTED`)
plus 1-bit `chunk_dev_committed` after pre-validating all participating fields of
element `e` fault-free. This is
a narrow exception to the general head-authorize rule above:
once the first element enters `ELEM_COMMITTED`, `chunk_dev_committed` defers
asynchronous interrupts, TLBI, and inclusive replays across the irreversible prefix
until Commit accepts the final-field retirement (including positive-index FOF
truncation retirement at `vl_new = e`; cursor end stops issue only, and nonfinal
chunks advance `committed_vec_vstart` and re-qualify the next chunk head at that
handshake) or takes a synchronous pre-validation trap at element `e` (with
`vstart = e` and elements `0..e-1` preserved in `dest_vec_reg`). Fields
`0..nf` reuse the latched PA pair without re-translation or paired C1, and the
transient LRQ grant rebinds per field while overriding both `head_gated` and
`C_SO`.

Reuse the qualified MergeBuffer instruction-fault record (`instr_fault_state[32]`)
for precise fault element, truncated VL, `next_release_chunk` (gating chunk release
on earlier-chunk finality against late FOF truncation), and durable `alias_old_mask`
(suppressing dependent `sb_setReg` until Commit/Rename repair restores the old
mapping). House the 9-bit sibling-0 W46 stamp (`1 + 5 + 3` for `MaxDataUops = 8`) in a
sparse fault-owner sidecar outside the `49+S` dense ROB word, and track W46
exit via a 3-bit `sib_remaining_exit` counter (safe on small rings including `C = 8`). Keep the
instruction owner and W46 duty independent of recycled VLQ/MB slots until Commit
consumes the disposition and acknowledges exactly one free. Track accepted,
resolved, canceled and undispatched siblings distinctly, including partial
squash; elect one carrier for simultaneous minimum faults with a deterministic
tie-break. Cancel a killed suffix without awaiting its missing admissions.
Keep repair ownership across chunk release and repeated destination slices;
publish mappings/data only where architecturally allowed.

Commit owns VL truncation for FOF success, VSTART for trap entry, and
VSTART reset on successful vector retirement, including stores with no
destination. A FOF exception at architectural element zero traps; later
elements truncate VL even if element zero was masked. For segment FOF
use the zeroth segment. Express fault/restart once in architectural
element/segment units (data EEW for ordinary memory chunks, data SEW for
indexed, with mode-specific mask/whole-register handling), not a generic
chunk times VLEN/SEW formula. E.g. with VLEN=128 and EEW=32, chunk 1
starts at element 4 even if SEW=8. Preserve architectural nonzero VSTART
through speculative redirects; do not confuse retry with trap resume.
Reconcile current first-active wording, restart units, segment hold,
grant/cancel, and W46 homes with these rules; verify against golden Sail.

**Split-instruction recovery (supersedes continuation, closes audit R1–R3).**
Split-instruction suffix continuation (`state_continuation`, `state_store_continuation`,
W51/W52, and functional template retention) is eliminated. Scalar loads retain
ADR-0011 `rar_flush_after` (`include_inst = False`). Any RAR or RAW violation
inside a multi-uop vector load, any vector LRQ `breaker` victim, or any
unsequenced vector device restart (`vec_dev_restart` on W8, including
single-uop vector loads, never using scalar-style exclusive `rar_flush_after`),
snaps the squash boundary to `max_age(rob_head, rob_idx - uop_idx)` with
`include_inst = True`, killing all unretired uops of the instruction so every
killed slot drains cleanly out of the forward-only ROB (closing R1 with zero
spare ROB credits, including `C = 8`).
When no prefix chunk has retired (Regime A), Fetch restarts at PC with original
architectural VSTART unchanged. When earlier chunks have retired (Regime B),
Commit latches `vstart = committed_vec_vstart[tid]` (exact chunk boundary,
guaranteed for segment loads by the chunk-atomic commit gate above) and Fetch
restarts at PC so retired chunks execute as below-VSTART no-ops (MergeBuffer §3.5),
protecting legal RVV source/destination overlap without preserving old source
registers. Every restarted execution allocates one contiguous ROB run (`rob_idx
== base + uop_idx`, closing R2) with its own fresh `fs_idx` (closing R3). A
1-bit `vec_retry_ordered[tid]` flag claims `state_ord_seq[tid]` in `retry_mode`
(bound to the restarted owner's `fs_idx` at ROB head across all vector modes,
exempting the head chunk from per-uop `C_SO` while later chunks wait, closing
empty/masked cursors vacuously, and releasing later FOF chunks to vacuous
zero-access settlement once `vl_new` truncates below them), clearing on
`is_last_uop` commit, trap, or older squash. On Regime B squash,
`state_w46_pending[tid].sib_remaining_exit` clamps to the allocated suffix
still owing an exit before subtracting accepted same-edge exits, firing W46
once at zero and holding until W46 accepts (eliminating modular `release_rob_idx`
aliasing on `C = 8`). Vector stores never take RAR or RAW squashes and rely on
chunk-indivisible authorization (Parent §3.9) plus architectural VSTART.

The detailed segment, transport, restart, repair and progress contracts
and all LSQ restatement corrections are owned by the LSQ spec owner (LSQ-11,
with the landed LSQ-10 streaming decision). This ADR deliberately does not
modify those specs or their queue/record files.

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
Reserve downstream capacity rather than pop failed calls. Carry credit
to FU launch or retain the result at the producer until accepted, including
LSQ finals, SC verdicts, direct completion, partial writes and kill settlement.
No finite FIFO plus fail-loud overflow proves arbitrary downstream stall
safety. Scoreboard wakeup must coincide with accepted data or a guaranteed
qualified bypass; otherwise retract/replay dependent work. Jointly reserve
all required sinks of a multi-effect uop or track each effect exactly once;
independent fair arbiters may otherwise deadlock on opposite halves.
Independent narrow status updates may have more write bandwidth than payload RAM; price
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
transport ordinal and qualified fault owner, type, length,
mapping and real flags remain. Explicit Commit retirement
observation records report reconstructed functional PC, register/CSR effects,
trap/interrupt, successful FOF and partial-vector outcomes including absence
of original last sibling. Assert derived_pc == independently captured original
probe_pc for every relevant valid uop and check live BB/base ownership; probe
values never feed functional logic. Compare functional retirement records
to the unbanked model and upstream Sail independently of debug probes.
Compare full XLEN virtual start PC, successor and EPC, not a physical
address normalization such as norm_pa; test differing upper halves and
perturb each oracle independently. Aggregate vector effects until explicit
architectural success, trap or cancellation; do not infer retirement from
a last-sequence match. Count NOP retirement exactly.

Rejected options: two general destination descriptors or per-uop full PC/CSR;
branch-type table per BB; forced offset-overflow BB allocations; silently
absorbed NOP retirement or a separate NOP-run accounting queue for the
baseline; field-major segment order with irrevocable later-chunk grants;
full-instruction MB work-slot hold under streaming; per-FT PC rows
regardless of live ROB references; per-entry fault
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
remain open; FE-9 checkpoint/trace integration is already landed. LSQ-10
ruled streaming expansion 2026-12-31. LSQ-11 tracks vector trap/FOF/alias
conformance and must incorporate the second-round chunk-major and
chunk-group rules above. The LSQ spec owner owns the operative updates;
ROB-1 owns the compact layout, frontier and retirement interfaces,
chunk-boundary restart integration, NOPs, RAS, and independent observation.
Current LSQ formulas, field-major and segment-hold wording, stale
watermark/zero-mark clauses, grant/cancel, W46 and width census are
explicit dependent-site obligations, not changed by this ADR. Resolve
them before claiming full vector coverage. Existing historical audit
and landing records remain unchanged; this ADR records the superseding
decisions. No source or operative spec changed in this revision.

Qualification: compare banked vs unbanked across power-of-two depths,
full/empty, offsets, partial accept, wrap with shadow and same-edge reuse;
wrong-path and stale WB at each effect point and generation wrap, sanctioned
post-retire LSQ writes, multiple WB conflicts, exact fault arbitration and
serialization ACKs. Exercise long all-NOP and mixed-length NOP streams,
instret reads/inhibit, trace fallback, precise interrupts and single-step,
PC-base exhaustion and recovery, mixed length/straddle/trace, taken-to-
fallthrough before another terminal, corrected/missing successor BB and
valid target zero, atomic dual RAS action, boot/empty-ROB faults.
Exercise both allocation masks and sticky expiry across multiple age wraps,
shadow lifetime, VLQ120 physical projection, clipped cancel and stale
watermark with holes, same-edge dequeue/redirect/admission, AMO/fence
placeholders and undispatched recovery. Verify committed LR/SC long latency
across more than half a ROB tag range, upstream full/credit backpressure and
wakeups, partial FIP grants, checkpoint and resource-admission races.
Exercise inclusive/exclusive mid-vector replay, chunk-major segment
grant/cancel, multi-instruction 8-data-uop pressure in 16-MB slots, 64-beat
index operand streaming, illegal expansion rejection,
multi-thread group progress, fault-unit conversion (EEW!=SEW), FOF alias/
truncation/restart, tied faults, canceled undispatched siblings and W46
custody after slot reuse. Test full-width PC oracle and disabled probes. Compare retirement and free-list state with
unbanked reference and independent Sail, run Ratchet driver, measure total
storage/ports, bank and buffer conflicts, first-head/redirect latency,
sustained retirement, base stalls and predictor pool pressure. No hardware
equivalence, area, timing or IPC result is claimed yet.
