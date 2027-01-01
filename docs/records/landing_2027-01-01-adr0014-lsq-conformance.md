---
kind: landing
date: 2027-01-01
topic: adr0014-lsq-conformance
queue-id: LSQ-11
blocks: [LSQv2_Block, LSQv2_MergeBuffer, LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue, LSQv2_VectorLSQ]
supersedes: []
---

# ADR-0014 LSQ conformance, semi-auto batch

Semi-auto-ruled (class rules: spec stands unless functionally
wrong; width from value range; ADR-0014 text is the deciding
source). Landed: FOF architectural element-zero trap predicate
and one-time architectural unit conversion (MergeBuffer 3.4,
VSQ 3.2 #3, VectorLSQ 3.5 #3); fault-record custody counts
sib_resolved/sib_canceled at 7 bits each, carrier tie-break by
lowest uop_idx, W46 custody independent of recycled slots
(MergeBuffer 2, 3.3, 3.4 #6b); sticky frontier expiry LSQ-side
interface and clipped cancel on both queues, age/physical
cursor projection (VLQ 3.4, VSQ 3.3); committed LR/SC and
device structural exclusion, generation-qualified head tag,
writeback credit-to-launch, transport ordinal distinction,
Commit VSTART/VL ownership, serialization retention,
probe-only observation (Block 6.6a); width census reconciled
(ADR 95 subtotal + chunk_reserved 3 + custody 14 = 112 counted,
owner stored uncounted, PhysVecRegW 8 at 256 registers).

Human-ruled LSQ-12 (a), landed after the semi-auto batch:
vector-load split replay continuation home is the MergeBuffer
fault record (MergeBuffer 3.6, Block 3.5(a) #4). Fields:
cont_valid 1, cont_template 112 (TraceCache 2.2 width),
cont_vl/cont_vstart VlmaxW each, cont_next_ordinal 7,
cont_surviving_map 64, cont_attempt 2; fault owner is the
record (tid, rob_idx) plus fs_idx under W46. Record counted
width 112 to 314 bits. Regenerate killed suffix only, fresh
qualified identities, surviving prefix mappings kept, one
architectural retirement or trap disposition. Judgment calls:
template stored whole at 112 bits in every fault record (dense
price of ruling a); surviving mappings identified by ordinal
map, not copied physical registers; store-side continuation
home remains LSQ-12 queue residue.  LSQ-11 Sail verification of FOF mask
and whole-register modes; LSQ-14 head-tag code conformance.
Queue rows LSQ-12, LSQ-13, LSQ-14 added; LSQ-11 updated.

Human-ruled LSQ-13 (a), landed after LSQ-12: dispatch tuple
credit check with atomic accepted prefix across ROB, physical
register classes, VLQ, VSQ, PSQ credits, MergeBuffer,
checkpoint, PC-base, and serialization (Block 6.6a). Longest
fitting program-order prefix accepts; no partial tuple
allocation; per-structure conjunctions are tuple terms. SMT
one-group floor per enabled thread in every shared term, take
preserves other floors, progress proof sketch by older-work
drain bound. Legal combined tuple assertion at Block 2.6.
Judgment calls: floor sized one dispatch group / one chunk
group, not one instruction; proof is a sketch, bounded-progress
qualification is LSQ-13 code residue. Queue LSQ-13 narrowed to
code conformance.
