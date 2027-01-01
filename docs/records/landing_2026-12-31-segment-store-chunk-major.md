---
kind: landing
date: 2026-12-31
topic: segment-store-chunk-major
queue-id: LSQ-11
blocks: [LSQv2_Block, LSQv2_VirtualStoreQueue, LSQv2_VirtualLoadQueue, LSQv2_MergeBuffer, LSQv2_LSQParentCL, LSQv2_VectorLSQ]
supersedes: []
---

# Segment chunk-major both directions, chunk validation and release

Ruling (review finding 4, option 2): segment stores split
chunk-major (F0C0, F1C0, F0C1, F1C1), loads stay field-major.
Verification: chunk-major order alone still lets F0C0 drain
before F1C0 faults, so the retire and head grants gain a
chunk-validation conjunct: no field of a chunk drains before
every field of that chunk validates fault-free. A chunk's
total PSQ credit need can exceed PSQCredits (nf=7, EEW=8:
8 fields x 16 flows = 128 > 80 at parity), so parked fields
validate by a translation-only probe without credits
(Parent section 3.6 rule 7); otherwise admitted fields wait
on validation that parked fields can never reach and the
chunk deadlocks. Redirect/TLBI epoch changes clear
validation on undrained segment entries.

Contradiction reconciled (at f964faf): Block section
3.5(a) rule 3 (line 478) made segment retirement
field-major, while VSQ section 3.2 rules 3-4 (lines
159-160) made trap grant and post-vstart cancel
chunk-indexed across fields. Chunk-major segment stores
reconcile retirement toward the VSQ fault-recovery order.

Sites: Block section 3.5(a) #3 order and source-register
formula; VSQ nf/validated entry fields, set_validated port,
retire conjunct 5, head-grant eligibility; Parent NSQ rule
7 probe; VectorLSQ dispatch order; ADR-0014 partial
retirement; queue LSQ-11 updated (FOF residue remains).

Judgment calls: validation probe mechanism and epoch clear
are the landing's design, not the ruling's text; VSQ carve
counts corrected to 14 written / 11 cleared. Code slice
owed: decode chunk-major store split, source operand
selection, validated bit, probe.

Addendum (review finding 6, option 2 ruled): segment loads
also split chunk-major. The MergeBuffer segment hold waited
for whole-instruction fault finality, so a legal 24-uop
segment load filled all 16 slots and uop 17 could never
dispatch under LSQ-10 streaming. Now admission reserves a
complete chunk group (nf+1 <= 8 slots, chunk_reserved in the
fault record, mb_free_count net of reservations) and slots
release at chunk resolution across all fields; a later
chunk's fault covers only its own and later chunks, so
released chunks need no cover. The qualified fault record
stays under the W46 lifetime. A segment FOF vl_new carrier
releases its slot into the completion queue with the fire
gated on instruction resolution, else a held carrier plus
the next chunk reservation deadlocks the minimal tier
(MergeBufferSize = 8 = nf+1). FOF/vstart chunk semantics
unchanged: ctx_arrived chunk bits, e_first finality below
the chunk, trap vstart at chunk start; first-active wording
residue stays LSQ-11. Also fixed: VLQ section 3.4 cancel
range sentence (boundary below dequeue cancels every
resident entry from dequeue onward, matching its formula).
Code slice owed additionally: decode chunk-major load split
and destination selection, chunk-group reservation, chunk
resolution release, carrier record fire gate.
