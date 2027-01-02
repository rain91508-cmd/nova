---
kind: audit
date: 2027-01-02
topic: nova-lsqv2-revised-architecture
queue-id: none
blocks: [LSQv2, ROB, Commit, Dispatch, Rename, L1DCache, PL2]
supersedes: [audit_2027-01-02-nova-lsqv2-lsq119-125.md]
---

# LSQv2 independent audit after LSQ-126 through LSQ-130

**Hold functional sign-off.** The revised settlement mask, scalar pin check and cache departure accounting resolve the earlier examples. The new fault-only-first (FOF) retry count can still strand a legal load after a successful cache hit. Three bits also cannot distinguish zero from eight outstanding cflows. Fix the accounting and the vector completion interfaces before spending area on more ports. Keep the pooled two-bank PSQ, direct C4 bypass and per-data-uop ROB.

Reviewed [c68529bff1cbaf6e0cf92700513a1167771a48cc](https://github.com/rain91508-cmd/nova/tree/c68529bff1cbaf6e0cf92700513a1167771a48cc) on local and remote main. Compared the nine changed block specs since 26500f7 with the [previous audit](audit_2027-01-02-nova-lsqv2-lsq119-125.md) at 19af103 and the [landing record and author discussion](landing_2027-01-02-lsqv2-lsq126-130-closure.md). Applied AGENTS.md and the hw-dev hw-design-guidelines, spec-review and spec-land skills. This is a read-only specification review with small exhaustive arithmetic checks. No Ratchet or RTL review, CPU simulation, synthesis or measured timing and power.

Line numbers refer to the [block specs](../spec/block/) at this revision. Block means LSQv2, Parent means LSQParentCL, LU and SU mean LoadUnit and StoreUnit, MB means MergeBuffer, LRQ means LoadQueueReplay and VLQ means VirtualLoadQueue. A denotes a design choice. B denotes a correction to implement existing intent. Where the text permits two readings, the failing trace describes a specification gap.

## Previous findings and the author's rationale

| Prior section | Disposition at this revision |
|---|---|
| 1 · LSQ-126 | Addressed. The suffix argument is sound. Keep the counter removal. |
| 2 · LSQ-127 | Partial. Stopped fields now have a close operation and durable shape flags. Retry counting and how MB observes closure still block sign-off. |
| 3 · LSQ-128 | Main ownership, timing and width issues addressed. LU 288 still conflicts on cache-only splits. |
| 4 · LSQ-127/128 | Local byte units and delayed route storage addressed. Normalize W31 inputs and define the service bound. |
| 5 · LSQ-129 | Protected tie and streaming count fixed. First presentation of a scalar pair still has two priorities. |
| 6 · LSQ-129 | Ordered revocation and promotion priority addressed. Ordinary reacquisition and a competing group reservation need precise transitions. |
| 7 · LSQ-130 | Initial transfer and echo-preserving squash fixed. Keep the cache wait independent of killed-demand notification unless a signal exists. |
| 8 · ROB | ADR-0011 and ADR-0014 remain compatible, subject to LSQ completion and replay payload fixes. |
| 9 · Area | RAR removal is justified. The claimed range is a conditional 1T storage estimate. Retain the credit floor for overlap. See §8. |

**Settlement proof accepted.** MB 89, 159, 185, 192–193 and Block 195. With T real siblings, preset the unused bits and OR in completed positions. Cancellation starting at K sets every position from K through 7. The resulting byte is all ones exactly when all real positions below K have settled. I checked T from 1 through 8, every real settlement subset, and every K from 0 through T, including no cancellation. All 4,096 cases agreed. This validates the author's reason for deleting sib_remaining_dispatch. Keep the shifts width-safe at T or K equal to 8, guard the owner on a reused fs_idx, and OR simultaneous events before writing. Do not settle a provisional fault. MB 192–193 should refer to the mask wherever they still say counters.

**RAR removal accepted.** RAR 49, 83 and 146 use resident rob_idx for squash, lq_idx for age and the live query's uop_idx and is_multi_uop for restart. RAW 39 needs the selected resident violator's ordinal. The two structures differ in who supplies the restart boundary. Keep the removal in RAR and the stored ordinal in RAW. Delete the stale “stored as pass-through state” clause in RAR 49. Preserve the live query inputs including park requery.

**Nine credits are a reasonable overlap target.** The author correctly distinguishes an older carrier plus a younger eight-field group from a single instruction larger than eight data uops. The example demonstrates an admission stall at eight credits. It does not establish a deadlock unless the older carrier depends on the younger instruction. Ordered dispatch and the carrier's own finality predicates give no such dependency here. Keep the configured floor and the default depth. In MB 25, 58 and 192 state the inter-instruction overlap goal consistently. If a per-thread guarantee under SMT is intended, specify how a shared pool preserves it under an unrelated backlog. An aggregate floor alone does not reserve individual shares.

## 1 · Blocking · A/B · Count unresolved cflows exactly once

MB 101, 115, 159, 185, 192–196, LU 156–158, 165–175 and 240, LRQ 103, 127–129 and 304–306, Block 210, 242 and 394.

**Missed decrement.** MB 159 increments on each FOF cflow birth and decrements on C_DONE, fault or kill. LRQ 128 and LU 240 assign C_DONE to a completed entry still awaiting an echo. A normal successful hit with its echo already consumed frees directly. Consider a two-register FOF. The first register's cflow succeeds on time. The next faults at a positive architectural index. Two births and one fault leave the written count at one. No held echo exists to generate C_DONE for the first cflow. The carrier waits indefinitely. A transient completion event common to both paths would solve this, but the retained cause is not that event.

**Overflow.** A legal first-pass unit-stride byte load with eight data registers can generate one aligned cflow per register. Delay the first eight results. The parity design has 16 MB slots and 60 LRQ rows. The serial restart sequencer is not a first-pass FOF occupancy limit. No seven-live restriction is specified. A three-bit count wraps on birth eight. Saturating loses information on the next decrement. Line splits and segmented bank conflicts can require more than one cflow per register. MaxDataUops bounds siblings, not LRQ occupancy.

**Preferred repair.** Reuse the active FOF owner's thread and fs_idx. There is at most one such instruction per thread under MB 193. Compute an accepted birth delta and an irrevocable terminal delta per owner. Count only new LRQ allocations. Reissue, park, retry, zero-count close, W40 discard and physical free of a terminal row contribute zero. Subtract exactly once on successful delivery with or without an echo, final fault, or cancellation of a still-live obligation. A kill winning over completion contributes one terminal event. Use committed next count for release, together with closed generation, settled slots and completed repair. Never count declined offers.

If each obligation retains an LRQ entry through that terminal edge, use ceil(log2(LRQSize+1)) bits per thread. This gives 5 at 24 entries, 6 at 60, 7 at 120 and 8 at 240. The parity increase over the landing is **three bits per thread**. Include up to three accepted births and three s4 dispositions across the lanes. Handle bulk kill separately. On full owner squash invalidate the owner and suppress late deltas. On a surviving partial cut, reuse the existing cancellation walk to settle affected live obligations once and interlock finality until the walk completes. Do not add a sixty-row popcount to s4. Recheck the qualified owner before applying delayed events.

An alternative if the terminal delta creates a timing problem is a paced exceptional scan after generation freezes. Inspect only live fault-capable rows for the affected owner, excluding C_DONE. Hold ownership and prohibit new affected births until the scan finishes. Prefer the counter when the existing event buses suffice. Test eight outstanding requests, direct hit followed by truncation, accepted forward with late echo, replay followed by success, simultaneous kill and fault, and same-thread owner reuse.

## 2 · High · B · Make the vector completion rules executable

**Participation and closure.** MB 96–97, 139–141, 151–153, 159, 162 and 196, LU 158 and 167–171, Parent 142 and VLQ 57, 104 and 148. The new W50a zero-count close and pre-enqueue field readiness resolve the stopped two-field example in principle. The issue is the word “full” in the clean proof. At VLEN 128 with 32-bit elements and only local element 1 active, byte_arrived can legitimately finish at 0x00f0. A policy fill initializes other bytes without setting their arrival bits. An empty uop receives no data at all.

Define coverage as every required byte present, using the stored participation mask expanded by data_width_code. Empty coverage is true. Keep required fills as separate grants. Require every active destination byte to belong to one cflow and its accepted data to terminate that cflow's fault capability. If a mode admits a later faulting rewrite, coverage alone cannot discharge it. For non-FOF trap-class work MB 185 still requires settlement of relevant retries. Specify the witness, for example an exceptional owner walk after freezing the needed prefix. Do not wait for unrelated younger chunks.

W50a writes VLQ. MB needs gen_done before enqueue but its slot census lists no such bit. Bind it to a concrete signal. Prefer forwarding the accepted close with the existing mb_index and qualified entry_id, or deriving closure from the live coalescer cursor when the owner remains stable. A local bit costs 16 bits at parity if needed. Avoid three extra arbitrary VLQ reads. A suppressed field becomes ready only after its accepted close, remaining prefix responses and repair. Pace this operation under the existing three-key W50a limit. Include a PREVAL fault before any device read and a stalled close concurrent with squash.

**Allocation shape.** MB 58, 86 and 113, Parent 123, VectorLSQ 63, 105 and 113, Block 519 and 562, LU 72 and 155, SU 27. The two shape bits and the normalized width fit in four bits. MB 58 still says sew is latched, takes no mode or normalized code and describes nf only as a reservation input. VectorLSQ 63 explicitly omits nf and prev_vec_reg, although Parent and MB require them. Make Parent W31 the single binding. Supply normalized data_width_code from decode, or explicitly derive it from the guaranteed static load flow count with whole-register and mask overrides. Derive is_last_field from field_idx == nf, and ordered release from segment membership or multi-destination FOF, independently of the indexed memory-order flag. Retain the previous register for repair. Align indexed accesses using data width rather than index width. Verify 32-bit data at an address congruent to 4 modulo 8 with 64-bit indices.

**Residual retry text.** MB 63 and 196 retire the post-delivery producer correctly. MB 89's writer column still names it. Delete that writer and keep only live-slot fault updates. MB 190's recycle bound should count granted service opportunities under WB and W5 refusal, as MB 166 and Parent 93 allow backpressure.

## 3 · High · B · Scalar refusal and split ownership

LU 51–52, 93, 97–101, 134, 139 and 287–290, LRQ 51 and 128, Parent 93–95. The new ownership row assigns cache-only refusal to ResponseBuffer and forwarded refusal to the skid. All five legal binary occupancy, drain and capture combinations still agree with next occupancy. One scalar completion grant per lane preserves the three scalar W5 positions, leaving the fourth to an AMO or MB. Keep the direct ready bypass.

LU 288 still sends a refused half to the skid without checking its source. A full skid plus a cache-only high half is precisely where the two rules disagree. Qualify that sentence by forwarded source. Keep the cache response and matching pass metadata held, with no W40 until accepted or explicitly discarded. For a forwarded half settle the pin, W3 and W6b at capture, and never repeat those on drain. Recheck sibling fault, kill and both accepted masks before the single pair completion. Exercise two simultaneous partial grants and a sibling fault during refusal.

The new **294-bit** budget is conservative at the earlier reference widths. Nine combined thread/LQ bits + ten ROB + eight destination + four split descriptor + one committed-owner + one valid = 33 metadata bits. The listed 34 allows one further bit, for example destination class if required. Name that bit or report a budget. Encode zero as unsplit and map the fourteen half/cut combinations explicitly. Preserve destination and recovery identity through hold. The earlier width correction depended on the uncompressed split description.

## 4 · Medium · B · Delayed route delivery

LRQ 79, 102, 179–185, LU 73 and 162, MB 61–62 and 141. The new shared delayed operand, pinned capture and fair bank turn solve the simultaneous index 0 delayed return and index 3 replay conflict without a second route read on bank 0. Scalar launches correctly bypass this arbitration. Keep the held replay candidate and recheck it at grant.

Bind delayed_route_buf to the same stable response owner until delivery or discard. If using a six-bit LRQ index plus thread and valid at parity, the quoted 72 bits fit only while index reuse cannot alias the held response. Prevent early reuse or retain a qualified response-buffer identity. Specify same-cycle drain/refill, kill, and how a denied held replay interacts with candidate replacement. Mirror the LRQ launch sideband in LU 73. Count only route-ready response openings in LU 162's 2k bound or add the fair prefetch delay. A ready VRF port alone does not imply ready scatter data. Test sustained replay conflicts with policy fills and back-to-back delayed returns. Reuse the departing operand's register on simultaneous replacement to avoid a throughput bubble.

## 5 · PSQ banks and store delivery

### LSQ-129 · Capacity addressed, arbitration clarification B

PSQ 41–49, 70–71, 236, 291 and 382. Keep two banks and global reservations. A credit promises capacity under the existing over-reserve and recovery policy. Fresh allocations can use either bank. A reused park, paired data write or pinned read has a fixed home. Banking reduces local selection depth and distributes bandwidth even though it does not partition admission credits.

For K fresh requests the attainable grant count is min(K, sum over banks of min(free rows, residual write ports)). I enumerated attainable integer sums independently for K in 0–6, saturating free rows at the per-bank write limit. All 1,792 two-bank cases and 45,927 four-bank cases agreed. This checks residual capacity after fixed charges. It does not prove scheduling fairness. The phase-qualified streaming assertion and duplicate release test at 236 now allow a denied high half to append safely.

The protected turn resolves the prior aged-vector versus held-pair tie. PSQ 41 gives protected rank to pair_write_aged, while 48 and 291 can still be read as reserving any pair ahead of fresh addresses. With two free ports and an unaged pair targeting the only bank with an allocatable row, the two readings can reverse the first grant. Prefer ordinary priority on first attempt, atomic acceptance of both sides, and promotion after first denial as the named bit implies. Tie the bit to the retained request and clear on grant, withdrawal, kill or reset. Keep one protected pair owner or provide a deterministic oldest-held selection if more than one can wait. Toggle protected_turn only on actual contested service. Verify repeated fresh pairs, two-bank atomic denial and a protected vector waiting across a resolution write.

### LSQ-129 · High · B · Reacquire delivery credit before clearing the debt

VectorLSQ 129, Parent 161, 184–186 and 285–289, SU 218–220 and 227–231. The new priority, explicit revoked ordered bit and zero refund on death address the earlier steal and ordered double-refund traces. The per-holder vstd_owed bit is a reasonable cost for arbitrary ordinary holes. Parent's PSQ balance after dispatch is distinct from the VStd priority.

**Remaining trace.** Ordinary V loses an unbound promise, so vstd_owed becomes one. V reacquires one credit at promotion. Squash V before STD binds. No rule clears the ordinary bit at reacquisition. Treating it as still revoked returns zero, leaking the new promise. Treating any later death as owning a credit can instead double-refund before reacquisition.

Define the ordinary bit as a current debt. Initialize to zero on fresh accepted dispatch with credit. Set on actual refund that leaves a live replayable holder without a promise. Do not set on occupied-to-promised conversion. Clear on a joint accepted reacquisition and on invalidation. On squash refund only the live owned claim once. Define which event wins if revocation, binding, promotion and kill coincide. A safe choice is kill first, then actual old-owner transition, then accepted new claims from the registered balance. Guard every update with the full VSQ tag.

When a revoked eight-field group needs all eight credits, reserve its accumulating share against younger bypass before it has all eight. Otherwise a succession of one-credit admissions can keep the count below eight while the group is considered ineligible. Specify the head selection point independently of VStd availability. Keep the thread turn stable until service or withdrawal, and never reserve against an older prerequisite. Test both threads, one credit returned per cycle, revoked group removal and repeated retreat. Check free + promised + occupied = 8 and separately check progress under fair service.

## 6 · Cache ordering and atomics

L1DCache 43–45, 108–117, 262–270, 378–384 and 403, PL2 660–667. LSQ-130 now subtracts an actual transfer on initial detection and uses post-transfer downstream occupancy. I checked 252 capacity-consistent one-edge cases with 1–4 upstream notices, 0–8 downstream, and independent upstream push, absent push and legal old-head pop. Both count equations matched explicit FIFO updates. A sole upstream match transferred on detection remained represented downstream. The test does not model arbitration or a blocked retry sink.

An unrelated squash leaves the hold intact and a killed owner still owes one echo. The fast exit needs a qualified kill indication at L1D. LU 86 defines no cache cancel port. If none exists in composition, **let the cache finish its normal ordering wait and discard at the LSQ**. This avoids a new interface for a rare optimization. If a qualified indication already exists, name it, release only that owner's wait and retain its response until W40. Regress simultaneous match and pop, output refusal and same-index reuse.

LU 287 correctly separates translation from NC high-half drain. Block 474–475, PSQ 56, 102 and 416–432, SU 188 and 200, Parent 113 and 159 and PL2 735–736 preserve the earlier fixes for split identity, exclusive issue and terminal accounting. Retain coherent SC local fast failure with granted no-op pop, post-commit NC SC issue independent of head movement, and AMO response retention until terminal grant. Check W20 conflict, same-core reservation break and uncached order wrap together.

## 7 · ROB compatibility

[ADR-0011](../adr/ADR-0011-per-uop-rob.md) 22–44, [ADR-0014](../adr/ADR-0014-compact-banked-rob.md) 264–271, 444–449, 483–494 and 548–562, Block 194–196 and 550, Parent 138, 164 and 312–322. The core contracts remain compatible. Consecutive data uops, one ROB slot per AMO, local index beats, sparse sibling-zero custody and the clipped inclusive vector restart all fit. The prefix and suffix masks do not change the W46 exit count. Settled in MB, exited from ROB and accepted W46 free are three different events.

For total T, already exited E including sibling zero, allocated A and newly granted exits G, all 330 combinations satisfying 1 ≤ E ≤ A ≤ T ≤ 8 and 0 ≤ G ≤ A−E gave min(T−E,A−E)−G = A−E−G in 0–7. Keep the nine-bit stamp, nine-bit pending register and owner hold through a refused free. Recheck same-cycle last exit, new capture, redirect and wrap. An LSQ completion stall from §1 can still block a compatible ROB.

**B · Complete the query payload.** LU 72–73 and LRQ 79 and 97 carry is_multi_uop. Block 562 and VectorLSQ 55 omit it from the execute tuple. Sibling zero cannot derive this predicate from its ordinal. Carry the decode-time data-count predicate on W2, or explicitly derive it from equivalent existing issue metadata. Recheck the live pass on replay and park. No RAR row or dense ROB bit is needed. Verify a single-uop vector and sibling zero of a multi-uop vector after a park requery with a sticky RAW collision.

## 8 · Area, ports and timing

**The landing's area arithmetic is a conditional storage estimate.** The author lists −192 bits for MB compression, +3 per thread for FOF, +78 for staging and skid, +129 for NSQ and arbitration, and −96×B for the removed RAR ordinal. B is the previous physical ordinal width. Counting the stated fields gives the following parity changes relative to 26500f7. Negative values save bits.

| Assumption | 1T | 2T |
|---|---:|---:|
| Previous RAR ordinal 3 bits | −270 | −267 |
| Previous RAR ordinal 6 bits | −558 | −555 |
| No physical RAR bits because unused state was already eliminated | +18 | +21 |

The opening range matches the first two 1T rows. The landing table's +6 FOF figure is 2T. With the six-bit parity counter in §1 add three bits per thread to each estimate. A specification deletion of an unread field can save zero synthesized area. Verify before claiming a physical reduction. No additional full associative search appears necessary. The assertion of no additional ports depends on control-state write scheduling.

| Structure | Hardware review and recommendation |
|---|---|
| MB 113–129 | 1T parity = 1,248 + 624 + 1,280 + 608 + 453 + 62 = **4,275 bits**. Minimal = **3,254**. Parity 2T = **4,299**. Hot indexed readout is 78×3 = 234 wires. Keep ordinal narrowing and the normalized shape packing. |
| Fault state | 32×40 bits. Three enqueue candidates, up to three arrival faults and a suffix cancellation can affect different owners. Same-owner OR is useful but does not eliminate distinct-owner writes. Use isolated settlement bit enables, independent minimum/detail enables and a paced cancellation path with release interlock. Do not replicate a full-row port per event. |
| NSQ debt | 128 one-bit positions. Birth initialization, promotion clear, release and recovery updates may coincide. Share slot decode and use existing walk positions for revocation. A one-bit field does not justify a new fully multiported payload RAM. |
| LRQ | Three 150-bit replay addresses already move 450 bits. Three active 64-bit route launches can add 192. A single delayed buffer solves one held response at a time. Gate unused lanes and upper origin bits. Check owner lifetimes and sustained delayed delivery separately. |
| PSQ | Two 32×128 banks at 2R3W expose 256 read and 384 write bits each. The write side exceeds the guideline's 256-bit screening threshold. Use segmented enables and local steering. Three queries across 64 entries and 64 beat records still represent 384 first-stage predicates. Gate invalid rows and hash activity while preserving exact verification. |

**Further low-risk optimization.** LU 141 retains operand, plan and IQ identity state until MB fire or kill. Once the last generation close is accepted, live-entry replay uses LRQ state without rereading the operands (Block 567). Split the narrow completion identity from wide generation scratch. Release or clock-gate the scratch at accepted close after all index beats, route copies and sequencer uses finish. Keep early-wake, kill and retry identity alive. Start with gating only. Pool storage only after measuring simultaneous active plans and proving no oldest-owner starvation. A retained 128-bit operand per 120 VLQ positions alone would represent 15,360 logical bits if implemented literally. This is exposure, not a claimed saving. Verify whether the active-plan latches already share it.

**Deferred options.** I agree with the author on deferring the irregular route pool. Sixteen 64-bit rows plus sixty four-bit indices save 2,576 gross bits before allocation, ownership and port cost. A lookup bubble or gather admission bottleneck could dominate. Splitting birth-invariant VPN and offset from translation is a better first experiment. Three 105-bit translation writes become three 41-bit updates, 315 to 123 wires, only if the original VA is already preserved and birth wiring is priced. Do not add another VA copy.

**Timing and release criteria.** LU 157 cites the high tier. The guideline leaves about 5–8 usable FO4. A balanced 32:1 flop mux alone estimates at 10 FO4. A small-array read near 5 plus a 2:1 selector near 2 leaves little wire margin. Precompute bank charges and winner decode. Keep settlement reduction and retry deltas off the C4 data path, and preselect finality from registered state. Validate grant timing with actual fanout. Compare latency and three-lane conflict-free bandwidth, store grants, FOF completion, route wait and SMT recovery before and after the fixes. No zero-penalty claim is verified without those measurements.

The [queue](../queue.md) still labels LSQ-126 through LSQ-130 open at lines 371–375. These are review recommendations. Only this audit was written. No specification, implementation, queue, prior report or tracked index was edited, committed or pushed.
