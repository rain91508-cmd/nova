---
kind: audit
date: 2027-01-02
topic: nova-lsqv2-revised-architecture
queue-id: none
blocks: [LSQv2, ROB, Commit, Dispatch, Rename, L1DCache, PL2]
supersedes: [audit_2027-01-02-nova-lsqv2-lsq126-130.md]
---

# LSQv2 independent design audit after LSQ-131 through LSQ-135

Reviewed 2027-01-02 against Nova main `1b6dd495e0fc9b05f969e89878f7c197dbbf7788`, verified against origin HEAD. Compared the eight changed specifications with `c68529b`, the [previous audit](audit_2027-01-02-nova-lsqv2-lsq126-130.md) at `242cf33` and the [author's landing record](landing_2027-01-02-lsqv2-lsq131-135-closure.md), including the arguments and outstanding qualification cases. Excluded implementation changes. This is a specification review under AGENTS.md and hw-dev hw-design-guidelines, spec-review and spec-land. References below are line numbers in [the pinned block specifications](../spec/block/). LU, SU, MB, Parent, LRQ and PSQ denote the LSQv2 LoadUnit, StoreUnit, MergeBuffer, LSQParentCL, LoadQueueReplay and PhysicalStoreQueue.

**Disposition — withhold functional sign-off.** The revised normal load and store paths are substantially coherent. I would keep the current bank organization, direct hit path and ROB layout. The outstanding risks concentrate in exceptional progress and event ownership. Two cases below can strand work even with fair service. Resolve them before using the specification as a reference model. Other findings distinguish underspecification from a demonstrated failure. No Ratchet, RTL, cosimulation, timing or power result is implied.

## Recheck of the previous review

| Previous item | Verdict at this revision | Evidence and remaining scope |
|---|---|---|
| §1 · LSQ-131 | Direct hit and overflow fixed. Partial recovery incomplete | MB 159 charges new births only, retires delivery with or without an echo, final fault or live kill once. Late W40 discard and physical free cost zero. Widths for 24, 60, 120 and 240 rows are 5, 6, 7 and 8 bits. See §3. |
| §2 · LSQ-132 | Masked and empty coverage fixed in principle. Interface edits remain | MB 58, 159 and LU 155, 188 use normalized data width, explicit close and participating bytes. The W31 tuples agree. See §§2, 3 and 5. |
| §3 · LSQ-133 | Source split and bit count fixed | LU 51–52, 134, 288 retain only refused forwarded halves locally. Cache-only refusals stay at W40. Replacement uses (valid AND no drain) OR capture. Metadata 9+10+8+4+1+1+1 = 34, total 294 bits. Completion timing still conflicts in §5. |
| §4 · LSQ-133 | Closed | LRQ 79, 102 and LU 73, 162 pin the qualified owner, hold losers, clear on kill and permit drain/refill. Count 2k route-ready opportunities only. Arbiter fairness alone gives no wall-clock bound under downstream refusal. |
| §5 · LSQ-134 | Pair priority and ordinary debt repaired. Group progress conditional | PSQ 41, 48, 291 and VectorLSQ 129 separate first attempt from protected retry and current debt from historical refund. See §4. |
| §6 · LSQ-135 | Closed | L1DCache 43–45, 110–117, 378–384, 403 and PL2 660–667. I agree with retaining the ordering wait on kill. The response must still drain through W40 discard. A cancellation wire buys little here. |
| §7 · LSQ-135 | Closed for W2 and ROB shape | Block 562, VectorLSQ 55, LU 72, LRQ 79, 97 and RAR 49, 83, 146 now supply the live query's multi-uop predicate through replay. Sibling zero needs this distinction. No RAR copy is required. |
| §8 · accounting | Declared field arithmetic checks out | The author's distinction between structural targets and measured performance is appropriate. Scan access, event merging and control still need a budget in §7. |

## 1 · Blocking · A/B · First kill and W53 can miss each other

[LRQ](../spec/block/LSQv2_LoadQueueReplay_SubBlock_Spec.md) 234, 304–306, LU 96 and Parent 146. Take a scheduled pass with no echo. A redirect drops the lane in the first cancellation cycle. W53 has room, so the lane presents settlement that cycle. Step 0 accepts only an allocated matching row already marked C_KILLED. It drops the event. Step 1 marks the row but preserves the pass bit. Step 2 suppresses any competing fate. The lane is gone and owes no later presentation. Even a later echo clear cannot release this row. W50b and ultimately VLQ reclamation can stall. The special s1 diversion case does not cover this trace.

**Fix.** Apply settlement to the old occupant after computing step 1's kill mark, before testing free. Qualify by allocated, matching tid, held pass and (already killed OR killed on this edge). Use the existing indexed clear and kill mask. If notification is registered, retain the settlement obligation until the mark is visible. Specify that a direct redirect cannot consume it earlier. Charge the live kill once, never again at W53. No new CAM or live-lane stall is necessary.

Also reconcile step 0's clear-wins rule for two different requests with echo-gated reuse (LRQ 108, 163, 185). Assert that a given echo kind cannot be replaced that cycle if this is the intended interlock. If replacement is permitted, clear the old request before setting the new pending bit. Otherwise the new echo loses its pin.

**Check.** Exercise redirect before notification, coincident mark/drop, delayed settlement beyond three lanes, simultaneous echo issue, late landing and immediate index reuse. Require one physical return per birth and no free while an outstanding request can still name the row.

## 2 · Blocking · A/B · A diverted vector prefix can wait on its own fault

Block I11 (70–72), LU 156, 165–173, 197–198, MB 159, 185, 192. Consider a first-pass unit-stride byte FOF load with 16 active bytes starting eight bytes before a page boundary. Map the first page to device memory and fault translation on the second. The two line cflows are individually aligned. This is outside the scalar page-crossing rule and the ordered-indexed or restarted sequencer.

1. The lower cflow diverts. Its read needs the commit mark. Diversion is neither delivery nor a terminal fault.
2. The upper cflow faults at element 8. LU 197 now forbids the vector retire-ready report because one cflow faulted.
3. Partial success needs the lower bytes and the FOF count at zero. Both depend on the unissued device read. The commit mark in turn depends on retirement. Draining every unrelated request changes nothing.

A non-FOF trap with an outstanding lower device element has the analogous older-prefix dependency. Reversing the mappings also requires suppressing unaccepted device accesses above the winning fault. Testbench-served memory removes bus modeling but leaves the I11 ordering requirement intact.

**Preferred fix.** On a first device diversion in an unsequenced vector, inhibit normal retire-ready and route the exceptional owner through the existing ROB-head element commitment mechanism in LU 171–173. Freeze speculative generation, quiesce or cancel unissued copies, preserve prior completed bytes and determine the earliest unresolved active element. Prevalidate all fields of each required element before granting its device effects at the head, honoring the drain frontier and interrupt hold. Stop at the earliest fault, close generation, settle cancelled suffix obligations exactly once and publish the repaired prefix or FOF result. Never replay an accepted device read. Explicitly extend I11 to authorize this case and specify how the sequencer acquires the owner even when a younger request is waiting. This costs takeover control and exceptional serialization. Reuse the cursor and field scratch. Keep ordinary cache hits unchanged.

A narrower alternative is to switch only on detected fault plus diversion, provided the ordinary diversion path cannot exhaust the resources needed to discover that fault. Simply decrementing on diversion, ignoring the fault for retirement or waiting for a restart after a blocked trap is unsafe. Test both mapping orders, pending interrupts and an earlier fault discovered late. Require exactly one read per committed device element and none past the cut.

## 3 · High · B · Specify the exceptional scan and the count it proves

MB 159 names an LRQ cancellation walk. LRQ 47, 83, 228–234, 304–306 and Parent 210 describe range cancellation, immediate eligibility for free, a bounded pending-free drain and pass notifications. Those operations do not specify a lossless stream of live FOF deltas. The notification lacks fs_idx and W53 only covers held passes. Physical return includes already terminal rows.

**Failure if the walk is implemented literally after cancellation.** Start with two outstanding obligations of a surviving owner. Kill the younger blocked one with no pass and no echo. Its row can return and be reused before a later scanner reads it. The older direct delivery brings the count to one forever. Counting every returned row instead double-debits delivered C_DONE rows. If no legal cut can split this owner, prove that boundary invariant and delete the partial-owner rule. The landing explicitly requires this case today.

**Preferred implementation.** For the rare surviving cut, rebuild from surviving obligations instead of recovering identity after reuse. Inhibit finality and new births for this owner, let fixed responses drain, and scan allocated vector rows matching tid and mb_link.fs_idx, excluding pending-free, C_DONE and C_KILLED. Use post-event state at the current position. Subtract terminal events for previously visited rows only. A new cut restarts the scan. Full-owner cancellation overrides everything and suppresses late deltas. Do not reuse fs_idx until the scan and affected live ownership are retired. An alternative is to snapshot qualified kill bits before free and consume them in chunks, independent of row reuse.

Share the scan with MB 185's non-FOF trap check. Freeze the fault frontier and establish that no earlier element can still be born. Include lower active elements in the faulting uop and earlier fields of the same element where applicable. Do not filter solely by sibling index, omit live diverted rows or count discard-only echoes. A lower winning fault invalidates the sampled frontier. Test an older retry returning on either side of the cursor, two cuts, a row recycled for another owner and a tail miss that never responds until after trap issuance.

**Cost.** One shared one-row-per-cycle parity scanner needs a six-bit cursor, a six-bit subtotal or reuse of the inhibited count, busy/mode and stable owner selection. Sixty granted positions per sweep, plus arbitration. Reuse a narrow LRQ bank read with bounded progress even under saturated replay. Specify which read yields and where prefix identity comes from. Avoid sixty parallel compares feeding a popcount. The landing's zero extra array ports is feasible only with an explicit access schedule or equivalent existing taps. Merge ordinary accepted births and terminal lanes into one signed net delta per active owner, with no arithmetic wrap before the final bounded update.

## 4 · High · B · Accumulating refunds cannot recover an outstanding younger promise

[VectorLSQ](../spec/block/LSQv2_VectorLSQ_SubBlock_Spec.md) 129, Parent 161, 186, 279–285 and SU 227. The debt bit now has the right meaning. Occupied-to-promised retains credit, actual revocation creates debt, and accepted reacquisition clears it. Exclusive accumulation prevents repeated bypass once the revoked group reaches the head. There is still an interval before that point.

| Event in one thread | Free | Promised or occupied |
|---|---:|---|
| Eight-field group G is revoked for older replay V | 8 | 0 |
| V reacquires one | 7 | V |
| Ordinary younger vector Y dispatches while G is still parked behind older work, taking one promise | 6 | V, Y |
| V frees and G reaches promotion head | 7 | Y |

Insert another older parked prerequisite if needed to keep G off the head until Y dispatches. The ordered fence excludes a second ordered group. It does not explicitly exclude ordinary Y. Parking does not reject dispatch. Y cannot promote past G, G needs eight together and no refund is coming. The ledger sums to eight throughout. A fair arbiter and a held thread turn cannot create the missing credit. This is a permitted schedule unless an additional age interlock is intended.

**Fix.** Use the existing per-thread ordered fence and revoked bit to stop new younger same-thread VStd promises from revocation through atomic reacquisition or removal, including the revocation edge. Leave scalar dispatch, older prerequisites and independent-thread progress alone. Extend the existing retreat walk through the enqueue frontier for any pre-existing younger unbound promises, including parked ones. Set debt and refund exactly once using the full tag. Alternatively, allow intervening dispatch and trigger that sweep on head shortfall, blocking replacement claims during the sweep. Never seize occupied sources or blindly reclaim another thread's credit. Qualify the held SMT turn so prerequisite refunds can proceed. Check G with 2–8 fields, Y, two competing threads, squash during sweep and vacuous W19. Require eventual joint promotion assuming older work drains.

### Two-bank PSQ reservation remains valid

PSQ 41, 48, 291, 382. A new row can use any bank. Its returned ps_idx fixes all later updates and reads. Global capacity reservation is therefore sufficient with fallback on a full preferred bank. The banks buy narrower local arrays and lower port counts per array. They do not guarantee six independent writes into arbitrary existing destinations. Reserve fixed operations first, then admit fresh requests up to the sum of min(free rows, remaining write slots) over banks. A paired update must fit its actual bank histogram or consume nothing. Do not debit twice on retry. Only a denial raises the pair to protected priority. Advance the protected turn on contested service.

Two reads per bank handle two distinct winners locally. Three different winners on one bank, or a drain reservation, can still cause C_PSQ_BANK. Keep identical-index broadcast and arbitration before pinning. I would retain two banks and the global ledger. Address-based placement would invalidate that argument and demand per-bank capacity control or a fallback. Four banks at two writes each also provision eight physical write opportunities for six sources.

## 5 · High · B · Align result ownership and vector close events

**Scalar.** LU 312 still fires real completion at s3. LU 52, 97, 99, 134 and 288 allow s4 retry, refusal, split staging or later acceptance. An s3 hit prediction followed by refusal must not release MemIQ as a completed result. LU 137 keys unsplit early state by LRQ index. Forwarded capture settles W6b, so LRQ 128, 234 may release the row or retain only a discard echo. A later squash of the skid cannot depend on receiving kill_cflow from a live row.

Use one per-uop completion event at accepted final WB, accepted final split join or accepted terminal fault. Keep early wake separate. On capture transfer the remaining completion and unconditional kill-compensation duty to the skid owner, clearing or detaching the LRQ-indexed state before reuse. Use the existing tid/lq and ROB identity, retaining the IQ routing context until settlement. If the context cannot be addressed that way, price the missing routing bits. Kill of a speculative owner wins over drain, committed owners survive, and a late echo only discards. Check capture, reuse of the same LRQ index, redirect before WB, simultaneous drain/refill and both split orderings. Require one real completion or compensation per issued uop.

**Vector.** Parent 142 sends W50a to VLQ with no MB index. MB 159 expects a qualified local close. Define a parallel tap of the accepted generation grant carrying the already available slot and entry identity, including zero-count close. Use a separate bit enable with kill and reallocation priority. MB 141, 153 must treat fill grant as satisfying the fill obligation only. If close is late, retain initialized and covered state and reconsider on close without repeating the fill. Test masked-empty, all-below-vstart, last beat before close and simultaneous close plus kill. No new VLQ read is needed.

**Lower priority text fixes.** VectorLSQ 63 lists nf then denies carrying it. Preserve nf at allocation for deriving group and last-field flags. Use the normalized data width for chunk geometry there and for store alignment in VectorLSQ 105, 113 and SU 27, 46, 133. Explicitly separate index width. Test 8-bit indices with 64-bit data and the reverse. MB 25, 58 and 192 should consistently call the ninth credit overlap capacity for an older retained carrier plus a younger eight-uop group. This example demonstrates concurrency, not a proof that eight credits deadlock one instruction. Keep nine for performance.

## 6 · ROB, commit and bounded checks

[ADR-0011](../adr/ADR-0011-per-uop-rob.md) 22–44 and [ADR-0014](../adr/ADR-0014-compact-banked-rob.md) 264–271, 444–449, 483–494, 548–562 remain compatible with Block 194–196, 550 and Parent 138, 164, 312–322. Keep consecutive ROB data uops, local index beats, one AMO slot, sparse sibling-zero custody and clipped inclusive restart. Keep the nine-bit stamp and nine-bit pending register stable through a refused W46 free. MB settlement does not count as ROB exit or accepted release. No dense ROB field is required by this landing. The device exception in §2 needs an explicit head handshake, and §5 needs one completion convention across MemIQ and ROB.

I ran the following independent finite enumerations in Python. These validate arithmetic and allocation assumptions only. They do not exercise the pipeline traces above.

| Check | Domain and result |
|---|---|
| Suffix settlement | For T = 1…8, every T-bit settled mask and cut k = 0…T, OR with the cancelled suffix yields all ones iff the low k bits were settled. All 4,096 passed. This says nothing about unsettled bytes inside a sibling. |
| W46 clamp | For 1 ≤ exited E ≤ allocated A ≤ total T ≤ 8, 0 ≤ granted G ≤ A−E, min(T−E,A−E)−G = A−E−G. All 330 passed. Separately exercise refused last exit, new owner capture, redirect and wrap. |
| Fresh PSQ steering | Independently vary each bank’s free rows F and fixed port use r from 0 through port count P. For 0…6 fresh requests enumerate placements z with z ≤ F and z+r ≤ P in each bank. Feasibility matched the sum of min(F,P−r) in all 1,792 two-bank P=3 and 45,927 four-bank P=2 cases. Includes reuse writes at zero free rows. |

## 7 · Hardware budget and further reduction

**Accept the reported incremental state, with a scope limit.** MB 113–129 sums to 1,264 + 624 + 1,280 + 608 + 453 + 65 = **4,294 bits** at 1T parity, **4,321** at 2T and 616 + 312 + 1,280 + 544 + 453 + 59 = **3,264** at 1T minimal. Changes of +19, +22 and +10 respectively match the field edits. The 79×3 hot slice is 237 bits. These sums exclude the additional control choices in this review. They certify neither macro ports nor timing. Keep the local close bit, since deriving it from VLQ would spend read bandwidth on three lanes.

| Priority | Recommended implementation experiment | Benefit and limit |
|---|---|---|
| 1 | Separate narrow update enables from payload. Share accepted slot decode for MB close and birth, combine same-owner settlement masks and arbitrate distinct-owner writes separately. Keep the fault minimum separate from settlement. Reuse NSQ tag decode for debt. | Three transfers, three fault candidates and cancellation need not target one owner. A logical OR does not provide unrelated write ports. Use bit slices and pace recovery under a finality interlock. Avoid a wide read-modify-write per event. |
| 2 | Gate LU 141's wide coalescing operands after accepted close and last route, index and sequencer use. Preserve kill, completion and IQ identity. Gate scalar route data and invalid PSQ/RAR/RAW comparisons locally. | Agree with the landing's deferral of pooling. Gating reduces activity without adding allocation misses. Do not presume a literal wide scratch copy at every VLQ row or count dead fields as savings. |
| 3 | Investigate narrower VLQ 102–104, 148, 182 birth and return counters. For one generation bounded by MaxFlowNum = 16, modulus 32 distinguishes zero from every live gap. | Six to five bits in each plane across 120 rows would save **240 logical bits** at parity. First prove that the maximum unreturned gap over overlapping generations, including pending-free, killed, echo-held and repeatedly re-promoted AMO children, stays below 32. Unlimited lifetime totals are fine. A gap of 32 is fatal. Keep six until proved. Do not stall AMO or add a comparison network solely to obtain this saving. |
| 4 | Split birth-invariant VPN and page offset from translated PPN and status in LRQ 100–102. Source VA once. | Three 105-bit updates become three 41-bit updates, 315 to 123 translation wires. If VA, bank map and route share a birth path, 3×(64+48+64) already moves 528 bits before identity. Reuse existing birth wiring or separate local slices. Avoid a second VA copy or another hit stage. |

**Port and timing limits.** Two 32×128 PSQ banks at 2R3W expose 256 read and 384 write bits per bank. The write side exceeds the guideline's 256-bit screen. Keep local byte enables, predecoded fixed charges and registered winner indices. Three queries over 64 entries plus 64 beat records still entail 384 first-stage predicates. Maintain final exact checks after filtering. Do not narrow a safety-critical match solely for power. Share the same query hash across local partitions with buffered fanout. Do not time-share the three simultaneous load queries.

LU 157's high tier allows roughly 5–8 usable FO4 under the guideline. A 32:1 flop mux alone estimates about 10. A small local read near 5 plus a final selector near 2 leaves very little routing margin. Keep retry arithmetic, kill recount and steering off C4. Precompute age and bank requests before late verify, then qualify grants. Check the skid drain/refill ready chain and three independent hits with actual placement. Compare common hit latency, conflict-free bandwidth, same-bank retry rate, dispatch stalls during recovery, FOF completion time and SMT fairness before accepting any optimization. No measured zero-impact claim is warranted.

**Close criteria.** Require directed progress witnesses for §§1–4 and single-owner assertions for §5 before sign-off. Keep the landing record's qualification cases, including eight or more FOF births, clean direct hit then positive-index fault, late discard, empty close, contested paired stores and parked RAR requery. The [queue](../queue.md) still shows LSQ-131 through LSQ-135 open at 376–380. Treat that as tracking status independent of the technical verdict. This review adds only this record.
