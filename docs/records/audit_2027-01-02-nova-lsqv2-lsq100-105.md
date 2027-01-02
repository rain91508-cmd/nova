---
kind: audit
date: 2027-01-02
topic: nova-lsqv2-revised-architecture
queue-id: none
blocks: [LSQv2, ROB, Commit, Rename, Dispatch, L1DCache, PL2]
supersedes: [audit_2027-01-02-nova-lsqv2-post-pull-86326b7.md]
---

# Nova LSQv2 independent audit after LSQ-100 through LSQ-105

**Hold functional sign-off. Keep the two-bank PSQ and direct C4 bypass.** The revision fixes the previous permutation counterexample at the representation level, restores delayed NC SC eligibility and resolves the W46 counter ambiguity. The highest remaining risks are a fault-only-first completion cycle, loss of forwarded data under writeback refusal and incompatible request encodings. Resolve these before buying more array ports.

Reviewed [f5be2c21ff24c420952d8b757c389142820dc83b](https://github.com/rain91508-cmd/nova/tree/f5be2c21ff24c420952d8b757c389142820dc83b/docs/spec/block). Local HEAD, live main and remote default HEAD matched. Compared all 14 changed specification and ADR files since the [previous audit](audit_2027-01-02-nova-lsqv2-post-pull-86326b7.md) at 86326b7. Checked the [landing record](landing_2027-01-02-lsqv2-lsq100-105-closure.md) against operative rules. Applied AGENTS.md and hw-dev hw-design-guidelines, spec-review and spec-land. Read-only architecture and interface review. No Ratchet or RTL inspection, CPU simulation, synthesis, power measurement or timing closure.

References are lines at the reviewed revision in [docs/spec/block](../spec/block/). Block means LSQv2, Parent means LSQParentCL, LU and SU mean LoadUnit and StoreUnit, MB means MergeBuffer. A requires a design choice. B reconciles existing intent. A missing guarantee may admit both a correct and a failing implementation.

## Previous audit disposition

| Prior section | Verified change | Disposition |
|---|---|---|
| 1 · LSQ-100 | Bank-indexed ordinals preserve irregular routes. LRQ shares the page offset. | Partial. Width, producer payload and park storage disagree. |
| 2 · LSQ-101 | Sequential split STA, grant-before-offset and rotating background reads | Capacity addressed. Write aging and grant edge partial. |
| 3 · LSQ-101 | Empty ordered fields bypass ord_validate. VectorLSQ reserves delivery credits. | Empty witness closed. Replay and physical ownership remain open. |
| 4 · LSQ-102 | AMO uses the s1 class, W5 covers faulted MB, W45 prioritizes response, throttle scope widened | Original collisions locally covered. Forwarded result retention open. |
| 5 · LSQ-103 | Ordered release, alias wake suppression, sibling-zero ownership and equal-minimum tie-break | Partial. A faulting chunk may never produce the event that advances release. |
| 6 · LSQ-104 | NC eligibility after retirement, pin-sensitive pop and reservation handoff | Eligibility fixed. Coherent issue and terminal rules still conflict. |
| 7 · LSQ-105 | Split classifier and two bounded departure counts | Partial. Missing transport legs and moving queue boundaries. |
| 8 · LSQ-105 | W46 counter, held-owner VLQ assertion, serialization conversion and store sibling identities | Those examples closed. RAR input and transport limits remain. |
| 9 · LSQ-100/105 | MB totals and LRQ address width corrected | Logical arithmetic verified. Physical cost conditional. |

## 1 · High · B · Complete the bank-to-element route

SU 156–157, 216–217, PSQ 171–173, 289 and LRQ 102 now distinguish offsets [0,1,2] and [0,2,1]. I enumerated 92,502 permutations at VLEN 128, using widths 1, 2, 4 and 8 bytes and every nonempty length up to min(8,16/width). For each permutation of aligned contiguous destination positions every byte reconstructed its register position using normalized data width. This checks the encoding, excluding masks, multi-beat assembly and state lifetime.

PSQ 171 uses n modulo EEW in bytes. VectorLSQ 105 selects SEW for indexed data. With 32-bit data and 64-bit indices, an element starting at bank 4 requires byte offsets 0–3. Using 8 as the modulus gives 4–7. SU 65 supplies several widths. If EEW already means normalized data width here, state that equivalence. SU 116 still allocates a 16-bit membership mask and claims a 384-bit saving while SU 157 and PSQ 173 require 64 bits. SU 81, PSQ 70, 114 and Block 197 still describe the old element-set payload.

**Repair.** Define source byte as local ordinal × data_bytes + (bank modulo data_bytes), using VectorLSQ 105. Predecode the low-bit selection. Replace the existing STA payload in place. Size the held operand and reuse map to VLENB × ElemIdxW, including 160 and 384 bits at VLEN 256 and 512. Keep raw vector park writes gated. Test both directions with unequal widths, holes, a nonzero chunk, translation replay and park reuse.

LRQ 46 and LU 192 still write the full address including bank_map on translation while LRQ 100 writes bank_map at birth. Write the immutable map once at birth and only translation fields at hit or repair. Specify the register origin for the second line of an unaligned unit-stride access when LRQ 102 gates the irregular map.

## 2 · High · A/B · Preserve global PSQ credits and define each grant

PSQ 23, 41, 47, 236, 291 and SU 242 now support low-then-high STA with a joint drain gate. I repeated all 121,968 combinations of free counts 0–32 per bank, occupied writes 0–3 per bank and fresh requests 0–6. Exhaustive feasible assignments agree with min(requests, min(F0,W0)+min(F1,W1)) for independent one-slot requests. Keep 80 logical credits at parity, two 32-entry free lists and detached debt. No per-bank dispatch reservation is needed.

**Allocation.** PSQ 291 first compacts offsets over grants, then assigns offsets even beyond capacity and Nacks the park. At (1,0) free with one STA and one park the result depends on when global emptiness is sampled. Prefer a one-cycle stall for an ungranted request if space existed at cycle start. Search only on confirmed global shortage, never on port denial. Confirm exactly the compacted grants. Keep the registered empty test off the allocation-to-victim path. Name the priority of simultaneous STA and park, including a control-only vector park.

**Fairness.** PSQ 382 now rotates eligible drain and VStd reads on capture. Preserve that rule. Reserve the first cycle whose pins are still undecided, state the lead time and reset the denial count on capture or withdrawal. Include output latch readiness. PSQ 41, 47 price a one-bit aged-write flag after four denials. The bit alone cannot distinguish zero through three prior denials and read service can reset the read counter while writes lose. Prefer protecting the next unaccepted write turn after the first denial with a sticky bit bound to the held request. If four is required, use a saturating 0–4 count or identify reusable age state. Test continuous three-write pressure, scalar pairs and concurrent route/drain denials.

## 3 · High · B · Define VStd release by actual ownership

SU 227 and PSQ 442 close the empty ordered-store refund and seal case. Conform SU 117's fence-clear list and 229's validation-end wording to that exception. Test an empty group followed by FENCE, late STD and another ordered group.

VectorLSQ 129 charges an ordered group at field zero and retains claims across replay. SU 229 can fire set_executed after validation and STD capture. SU 231–233 retains sources until ordered drain ends. Returning eight credits at execution while all eight records remain occupied would advertise eight unavailable slots. SU 219 frees ordinary delivery records at routing completion, but PSQ 240 can select a younger unmarked linked store for replay. A replay after delivery may have no logical claim left to retain.

**Repair.** Require free + promised-but-unbound + occupied = VStdEntries. Convert once. Release ordered credits on actual group-source release, trap or cancellation. On ordinary replay before release keep the claim. If replay after release is legal, reacquire with older promotion priority before re-STD or prove that case ineligible. Return undispatched reservations on partial squash. Exercise a complete eight-field validation and blocked drain with other-hart allocations.

## 4 · Blocking for lossless completion · A/B · Identify the refused result's writer

LU 192 suppresses the composed AMO continuation and explicitly holds its precheck behind s4 W6b updates. Parent 93, 137 cover the previous W5 and W45 collisions. Mirror the AMO producer in Parent 95 and update LRQ 32, 35, 43, 127 to the accepted s4 disposition. Retain losers through successive refusals.

**Counterexample.** A PSQ hit supplies newer bytes than L1D. WB refuses the result. LU 133 releases the pin and echo and assigns the selected result to a pre-reserved ResponseBuffer slot. L1DCache 108–117, 260–264 defines a cache-owned demand result. No interface specifies how winning PSQ bytes replace the cache data. If the paired request missed, a delayed cache reply may still be owed. It must never overwrite the retained forward. A forward without an accepted cache request also needs a home. The capacity inequality alone does not establish data ownership.

**Repair.** Let L1D retain cache-only results until accepted. Reserve an LSU/WB result credit before committing a forward that can outlive its direct bypass. Reuse an existing WB holding path only if it preserves selected bytes, metadata and outstanding effects. Otherwise provide a credited lane skid. Stop new obligations before credits run out. Separate result ownership from late-echo disposal. Verify one W3, one W40 per actual echo and one final effect. Test a forward plus delayed miss, retry plus forward, consecutive refused hits and squash during hold. Price the selector and storage before accepting the zero-port claim.

LU 161 now covers reissues and forwarding in the throttle. Use a single future-slot grant across the stage offsets. Limit the aggregate for the target cycle. A late forward denied capacity must lose before pinning. MB 141's 2k usable-opening bound is sound with service-based alternation. Claim 4 + 2k − 1 cycles only when the first opening by four and consecutive usable openings thereafter are guaranteed.


## 5 · Blocking · A/B · Break the FOF finality cycle

MB 101, 159–160, 193 now reserve one FOF owner from sibling zero, order multi-destination release, suppress wake on alias-old and elect the lowest field for equal minima across cycles. These address the earlier reverse-completion and double-carrier examples. The new release edge can itself prevent finality.

**Two-register witness.** Use a non-segment unit-stride FOF with a positive-index fault in chunk 0 and an already admitted clean or wholly truncated chunk 1. Choose tail-agnostic policy to avoid relying on a tail squash. MB 89 counts the fault latch as settled, but the second clean sibling normally settles on enqueue. MB 159 holds chunk 1 until next_release_chunk advances. It advances only on the last field's transfer into state_completion_q. MB 158, 160 and 190 exclude normal faulted slots from that queue. MB 192 gives a carrier-enqueue exception specifically to segment loads. The non-segment faulting slot therefore waits for finality while its younger sibling waits for a queue transfer that never happens. Even a direct fault fire has no named cursor advance.

**Preferred repair.** Extend the existing queued-carrier exception to every multi-destination FOF partial success. At accepted prefix and cover completion, enqueue the carrier using its existing credit, release the slot and advance the chunk cursor once. Delay only the carrier's architectural fire until finality. Make trap and overridden fault paths explicit. An alternative is to advance on an acknowledged chunk-resolution event independent of queue insertion, retaining the fault slot until finality and proving the next group can still enter. Never advance on a provisional fault alone. Test VL spanning two registers, a fault at element 1, both tail policies, same-element segment faults and withheld WB.

**Alias lookup.** MB 160 now indexes the durable bitmap by uop_idx at fire. MB 101's queued record omits that ordinal. VLQ 51, 95, 122 provide fs_idx and rob_idx. The released MB slot is unavailable. Derive the ordinal from the qualified difference between the rechecked uop tag and the fault owner's sibling-zero tag under ADR-0011. Confirm the bounded contiguous run before using low bits. For the eight-data-uop configuration, a cheaper timing option caches the three-bit ordinal only for an active carrier and uses the already final kind for ordinary alias records, provided no disposition can change after enqueue. If it can change, retain the durable read and preselect its index. Count the fault-record read beside finality checks. Revalidate on squash and suppress wake until Rename repair accepts.

## 6 · High · B · Use one coherent atomic protocol

**Delayed NC SC fixed.** PSQ 416 places nc_sc_ready inside the drain-marked arm. PSQ 418 tests pending owner and operand receipt independently of the current ROB head. The combined predicate supplies the commit condition. Retain that nesting. A refused NC SC can now issue after head movement. Remove NC from the pre-retirement class at PSQ 422.

**Coherent request conflict.** PSQ 102 says excl is one exactly for NC SC. PSQ 424 and L1DCache 100–104 require it for both cacheable and NC SC. If the former wins, a cacheable conditional write can take the ordinary store path. SU 123 still lists four reservation mutators while Block 792 adds another local hart's coherent write. Block 794 still completes the SC at poll. SU 200 now retains the node but SU 188 still pops a composed AMO on response, contradicting PSQ 426, 432.

**Repair.** Derive excl once from the issued SC class. Use the poll to fail locally or authorize issue. Route all post-accept breaks to the tagged verdict. Retain coherent AMO and SC until terminal retirement or precise cleanup. Scope PSQ 315–317's local resolution writes to the applicable standalone path. Update Parent 159 to count the actual terminal grant, including net zero on simultaneous mark and pop. Assert that a pin-held slot is unavailable for allocation. Test no reservation, an interfering same-core write at each handoff, refusal across head movement, a delayed precise fault and W20 contention.

## 7 · High · B · Carry the split indication to its consumer

L1DCache 82, 100 and PL2 735–736 now require is_split and opposite half bits. LU 86 omits is_split. L1DCache 128 omits it on the PL2 read request. PSQ 56 and 102 explicitly force the drain half bit to zero, while PSQ 424 assigns opposite values. Two NC store halves with distinct response tags and the same order would arrive as two low halves under the former rule.

**Repair.** Derive split status and ordinal at verified page crossing. Hold both through refusal and carry them across the uncached request path. Keep store translation tags distinct from drain metadata. Preserve opposite half bits, independent store response tags and the common nonzero order through admission. For speculative loads state that the grouping id is the qualified load owner, separate from per-cflow response hints. Test an unsplit low request, two unrelated order-zero loads and a refused high half across order wrap.

**Departure retry.** L1DCache 263, 270, 403 now cover exact sticky comparison and counts 0–8 and 0–4. The full/empty alias is fixed. Define how a captured upstream notice remains owed after moving downstream. For instance, start with zero downstream and one upstream, then transfer the upstream notice into an empty release queue. Decrementing the upstream count at transfer and leaving the downstream snapshot at zero could return stale data before LSQ acceptance. Keep a matched obligation through the actual LSQ edge, using a marker or tracking its transferred position including intervening traffic. Specify whether cuts are serialized or per response. Check simultaneous transfer, unrelated insertion, acceptance and one true same-line conflict during exact mode.

## 8 · ROB and LSQ compatibility

[ADR-0011](../adr/ADR-0011-per-uop-rob.md) and [ADR-0014](../adr/ADR-0014-compact-banked-rob.md) remain compatible in principle. The reviewed tree has no standalone ROB or Commit block spec. The following assessment concerns the published interface contract.

- **Closed locally.** Block 810, 848 now use consecutive data positions and convert the existing serialization claim. VLQ 188–195 removes the arbitrary watermark bound and permits a completed but held load. Parent 138, 164, 312–322 and ADR-0014 488 now use clamp-before-subtract and hold W46 until accepted. I enumerated 766,480 combinations of total siblings 1–64, exited prefix E, allocated prefix A and accepted exits G, with 1 ≤ E ≤ A ≤ total and 0 ≤ G ≤ A−E. The revised equation always returned A−E−G. This tests arithmetic only. Keep the same-edge refusal and new-capture test.
- **RAR classification incomplete.** RAR 88 adds is_multi_uop to each resident row, but allocation payload 49 lacks it. The RAR violation in 147 concerns the querying load Q. Its classification must survive a requery even if no row is allocated for Q. Carry the predicate with the query and registered response context or directly with the live LU pass. Ensure replay reconstructs it. A scalar and sibling zero can share ordinal zero but require opposite inclusion. Keep original culprit and clipped boundary distinct through Parent 96–98.
- **Width contract.** Block 195, 549, 566, MB 89 and ADR-0014 265, 413 still mix the 64-position envelope with eight-bit alias storage and three-bit chunk index. Eight fields at LMUL 1 and index/data width ratio eight consume eight data positions and 64 index accepts. Assert the actual data-uop and chunk maxima per legal shape, or scale masks and cursors. Do not use beat count to size W46's live sibling set. Recheck recovery at partition wrap and earlier retirement.

## 9 · Hardware feasibility and further area reductions

| Structure | Rechecked parity cost | Recommendation |
|---|---|---|
| LRQ 100, 102, 183 | Shared offset saves 60×12 = 720 bits. A 64-bit route on 60 rows costs 3,840 bits. | Net increase **3,120 bits** if bank_map was already shared, or **240 bits** if a real second 48-bit copy was removed. Both include the offset saving. Do not subtract it twice. |
| VStd | 8×(64−16) = 384 bits restored | Remove the stale saving at SU 116. Retain the route without extra PSQ traffic. |
| MB 113–129 | 1,296 + 672 + 1,472 + 608 + 453 + 58 = **4,559** bits. Minimal **3,490**. | Listed sums are correct. At 2T, 115 adds 20 bits and 129 still says 19. Use 5+12+3 = 20. Include held indices and throttle ownership if physical registers. |
| RAR 88 | 96 classification bits plus write and read wiring | If consumed only for Q, keep one bit in each live query context. Three lanes instead of 96 rows could save 93 bits before replay storage. Prove all consumers first. |
| PSQ data | Each 32×128 bank has 256 read and 384 write output/input bits at 2R3W. | The write side exceeds the 256-bit screen. Compare segmented write enables and local steering. Keep simultaneous grant assertions. |

**Best new optimization to evaluate.** Split the LRQ route from the hot replay address. A bank of 20 rows can support a lane-local capture ahead of scatter if each current and delayed return has a guaranteed route read. Prove the source-bank mapping first. Three returns at 64 bits use 192 wires, but three simultaneous replay address reads already use 450. Combining route and address into each replay read would raise that to 642. Keep the route stable through the last use and clock-gate by class. If irregular occupancy is small, compare a 16-entry credited route pool with 60 four-bit indices, costing 1,264 payload/index bits before validity, free list, ports and arbitration. Gross saving versus 3,840 is 2,576 bits. Allocate before issuing an irregular access, reserve oldest progress and measure gather backpressure. Keep direct rows if the extra lookup or contention adds a common cycle.

The two-bank split still leaves three lanes searching 128 resident and outstanding records. At 14 prefilter inputs per record that is 5,376 endpoints. Gate inactive beat records while preserving the same-window bypass. Against an 8–10 FO4 target, a 32-way flop mux alone estimates near 10 FO4. Keep bank grants, route preselection and alias qualification off the final data mux. No quantitative IPC, area or power gain is established here.

**Release gates.** Prioritize §§4–7 and the route contract in §1. Then verify bank and credit invariants, query classification and W46 handoff under simultaneous refusal, SMT and wrap. Require identical architectural outcomes, unchanged direct C4 latency and conflict-free three-load throughput. Report indexed replay pressure, tail wait, accepted drains, area, slack and switching for each option separately. No specification, queue, implementation, index or earlier audit was changed.
