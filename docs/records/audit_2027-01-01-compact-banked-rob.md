---
kind: audit
date: 2027-01-01
topic: compact-banked-rob
queue-id: ROB-1
blocks: [ROB, Rename, RenameMap, Commit, WriteBack, Dispatch, FreeList, BACv2, BPredUnitv2, Decode, LSQv2, CSRFile, Sail]
supersedes: []
---

# ADR-0014 review after the second set of rulings

**Verdict — Needs revision as an implementable banked ROB contract.** The scalar layout merits a controlled experiment. The ring arithmetic, retirement-only NOPs, independent PC bases and row compression survive review. The blocking problem is the combination of **retained killed positions, a surviving head that needs its siblings, and fresh slots for the replay suffix**. At full occupancy each can wait for another indefinitely. Neither faster writeback nor a larger finite ROB eliminates this case.

The next ADR edit should define how recovery makes room, how an instruction survives discontinuous slot allocation, where its retirement and repair metadata reside, and which stage owns each admission credit. The published 49 + S is an accurate sum for the listed fields. It is incomplete as a price for a functional slot with the current peer interfaces.

**Review boundary.** The subject is the [ADR-0014 update at 617c869](https://github.com/rain91508-cmd/nova/commit/617c869f8bcc81c7673afae75b86482c2e70326a), compared with [bf0e911](https://github.com/rain91508-cmd/nova/blob/bf0e9110aed1d65638ba4f1198efb34b6b119a46/docs/adr/ADR-0014-compact-banked-rob.md). I verified the updated ADR is unchanged at the [reviewed checkout e7768f7](https://github.com/rain91508-cmd/nova/tree/e7768f7b6731baceee0fcb093e13de633d2e90e8). **A** followed by line numbers refers to [that ADR](../adr/ADR-0014-compact-banked-rob.md). Other line numbers use the checkout, including peer contracts that landed after the ADR edit. They are evidence only where a ROB interface depends on them. This is a review of ROB-1. It does not adjudicate the separate LSQ array or cache designs.

The [owner record](landing_2026-12-31-compact-banked-rob-audit-rulings.md), [first audit](audit_2026-12-30-compact-banked-rob.md), [second audit](audit_2026-12-31-compact-banked-rob.md), [phase 5E](../plans/2026-12-30-paired-frontend-trace-implementation.md#L176) and [ROB-1](../queue.md#L192) establish provenance and gates. A9–22 supersedes earlier rulings on ordering and NOPs. [LSQ-10](landing_2026-12-31-lsq10-streaming-expansion.md) settled streaming. Open dependencies now include [LSQ-11 through 14](../queue.md#L243-L246) and [LSQ-15](../queue.md#L272). A574–585 describes the handoff at edit time. Some dependent clauses have since landed.

**Evidence convention.** Citations identify verified text or wiring. Scenarios below are deductions from those rules, with conditional reachability identified. Arithmetic checks are independent of the simulator. Budget choices are illustrative. “Closed by contract” discharges a policy counterexample, without claiming the RTL or current cycle model passes.

## 1. What changed since the second audit

| [Dec 31 finding](audit_2026-12-31-compact-banked-rob.md#L56-L171) | Disposition | Reassessment |
|---|---|---|
| 1 · cancel clipping | Closed by contract | A343–349 intersects the killed suffix with actual residency. An old boundary 10 with dequeue 11 and enqueue 12 kills 11. |
| 2 · queue age, slot and watermark | Closed by contract | A315–364 uses actual pre-frontiers, sticky expiry, separate physical cursors and qualified retirement. The old jump assertion is still a reference blocker, R7. |
| 3 · mid-instruction replay | Still unsound | A244–247,441–455 correctly demands suffix-only recovery. The proposed machine can lack a slot for the very first replacement, R1. The join and retirement owner also need R2–R3. |
| 4 · irreversible field-major stores | Superseded | A394–405 orders chunks first and forbids unsafe grants. The original older-field/later-chunk inversion goes away. A legal recovery cut after a partial grant needs an explicit ROB rule, R5. |
| 5 · architectural restart units | Closed by contract | A428–439 fixes the EEW=32 example and preserves nonzero VSTART. Keep the old architectural prefix protected, including on a second fault. Verify the producer actually supplies architectural units. |
| 6 · group progress and W46 | Still unsound | A406–426 replaces whole-instruction holds, requires complete-group reservation and names one free. Release after replay can still name a killed slot, R1–R3. |
| 7 · aged committed LR | Closed by contract | A150–157 excludes retained committed owners from speculative cancellation before any age compare. Still test the final result, overwrite, wake and free on the same edge. |
| 8 · absorbed NOPs | Superseded | A203–218 requires a normal retirement slot. The retired count and precise boundary become observable even at the end of a NOP-only stream. Remove the old count queue estimate. |
| 9 · unusable SMT geometry | Closed by contract | A100–114 explicitly requires usable disjoint resources beyond boot. Geometry alone no longer admits an eight-thread, 256-FP-register dead configuration. Admission ownership needs R6. |
| 10 · terminal owner | Closed by contract | A232–253 distinguishes a taken fall-through from a younger nonsequential terminal, handles older corrections and preserves a valid zero target. |
| 11 · upstream loss and wake | Closed by contract | A508–524 extends credits to launch, covers early effects and requires joint grants or per-effect settlement. Queue depths and service bounds remain to be demonstrated. |
| 12 · pop then push | Closed by contract | A220–229 specifies one checkpoint, old-top read, overwrite restore and one release, including equal-link behavior. |
| 13 · PC oracle | Closed by contract | A537–554 explicitly requires XLEN comparison, separate probe checks, actual disposition and exact NOP count. The existing checker still masks high bits. |
| 14 · storage census | Deferred | A82–96 calls out the old undercount. Subsequent changes add a Dispatch-written ROB stamp, templates and revised record sizes. See R8 and §5. |

## 2. Ranked findings against the update

Each finding gives a recommended first implementation, an alternative with its tradeoff and a closure test. These are reviewer proposals. The §5 subtotal remains the original sizing example. Count any extra state once when evaluating an option. Resolve the replay progress bound in R1 together with the credit ownership in R6 before choosing a physical layout.

### R1 · Blocker — A full retained ring can prevent its own recovery

**Sites and invariant.** A35–41,124–138,403–416,441–455 and [ADR-0011 lines 22–33](../adr/ADR-0011-per-uop-rob.md#L22-L33). Every surviving head must eventually complete under fair service, including when all younger positions die. A chunk can release after all fields resolve. Recovery regenerates the missing fields in fresh ROB slots. Killed slots remain in the occupied interval until ordered removal.

**Witness at the integrated depth.**

1. Fill C=32. The oldest instruction is a two-field segment load. Field 0 occupies slot 0, field 1 slot 1. Slots 2–31 hold younger work. Field 1 has a delayed constituent access. A younger independent load to the same line as field 0 read an earlier version and registered before a release.
2. Field 0 observes the newer version and triggers [RAR flush-after](../spec/block/LSQv2_LoadQueueRAR_SubBlock_Spec.md#L135-L143). Preserve 0, kill 1–31. The late field-1 response belongs to the killed attempt. [MB chunk release](../spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md#L150-L154) cannot complete the group with that response.
3. Even after all killed register frees are accepted, the ring still contains 32 positions. The head needs a resolved group. Group completion needs the new field 1. Rename needs one free position. Ordered removal needs the head to progress. The [current ROB removal path](../../src/cl/rob.rs#L1679-L1726) illustrates the head constraint. Reclamation alone does not move the tail.

**Impact.** Permanent stall under one thread and finite response latency. A410–414's initial group reservation has already been spent. The same dependency occurs if the released prefix still needs suffix finality for a fault or repair. A design allowing independent internal head departure must explain where the unresolved survivor, precise state and ownership go.

**Minimum correction.** Give one explicit progress mechanism with a bound. For example, guarantee replacement capacity for the entire unresolved dependency before permitting a vulnerable head to fill the ring, including repeat cuts, or detach sufficient surviving execution and ownership state to let the old interval drain. Reserving a single spare and consuming it on the first retry is insufficient. Any early suffix removal needs a new generation and stale-reference proof under A135–138. Carry the guarantee through the mandatory post-recovery checkpoint, PC owner, queue reservation and destination credits. Test every head offset with one and two successive cuts.

**Recommendation.** For the first banked experiment, protect capacity before exposing a group to an interior replay. Define K as the maximum number of fresh positions needed to make the oldest survivor independently removable. Include every later dependency that can hold its completion. For a group of g fields with one ROB position per field that waits only for its own fields, K ≤ g−1 after a nonempty prefix. The example needs one replacement. With eight such fields the worst cut needs seven. Do not assume that bound if a carrier waits for instruction-wide finality. Withhold K slots from unrelated admission and reserve the corresponding resources in R6. After a cut, give the oldest continuation first use of those credits.

**Tradeoff and alternative.** The reserve reduces effective capacity and guarantees only one repair unless replenished. For the initial control, allow a speculative cut only if the reserve is protected and recovery can run in an ordered mode that prevents another credit-consuming cut before replenishment. For load-order hazards, settle older stores and finish earlier load checks before permitting later loads to register. Keep checks enabled. Prove coverage of other legal redirects separately. Where the reserve cannot fit, enter the ordered mode **before** admitting the vulnerable work. If a legal source can still exhaust the reserve, reject this implementation option. Evaluate a separate, bounded holding record for the surviving prefix that lets killed positions drain, with explicit transfer of fault, map and queue ownership. Changing the retained-ring rule requires owner review.

**Closure test.** Cover the last ordinary credit, every interior cut, and a new cut on each regenerated suffix. Under fair service and eventually quiescent redirects, demonstrate either that the unsafe admission is unreachable or that the head advances with unrelated Rename blocked. In particular C=8 cannot hold eight original fields plus seven spare slots. Show progress on that configuration or exclude the resource tuple explicitly.

### R2 · Blocker — A continuation needs an identity independent of its original slot run

**Sites and invariant.** A244–253,261–271,418–426,441–455,539–543. A continuation must recover the correct dynamic template, preserved operands, mappings and disposition for every regenerated ordinal. [ADR-0011](../adr/ADR-0011-per-uop-rob.md#L28-L34) and [VectorLSQ line 128](../spec/block/LSQv2_VectorLSQ_SubBlock_Spec.md#L128) still use base plus ordinal. [MB lines 240–275](../spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md#L240-L275) expects the template at the nuke, before the continuation register has it.

**Witness.** Original positions 29,30,31,32 have ordinals 0–3. Allocate two younger positions 33,34. Preserve through 30. With no rewind, the replacement ordinals 2,3 occupy 35,36. Base+2 is 31, even with correct generation arithmetic. The current [range join](../../src/cl/lsq_v2/vector_lsq.rs#L351-L390) rejects that replacement. After another cut through 35 the instruction can consist of three runs. Retiring position 29 first also removes an assumed template source. A PC, length and BB stamp cannot distinguish two different decoded shapes at the same PC across executions. The trace cache may never have captured this load.

**Impact.** Rejecting valid replay, joining a replacement with dead work, or using an observation-only instruction word as execution input. A447 asks for a repaired join but gives no interface that selects it. The [current redirect](../../src/cl/lsq_v2/core_adapter.rs#L3214-L3230) carries a scalar PC.

**Minimum correction.** Name a lifetime-protected functional template source, retained before loss of the last recoverable copy. Define its capacity and backpressure. Use the original arithmetic only on a verified contiguous run. At a cut carry an instruction handle, expected ordinal, attempt and surviving operand/mapping context into Rename, Dispatch, fault, trace and Commit. Explicitly invalidate a superseded continuation and kill its outstanding effects. An exclusive cut **after ordinal zero** has one survivor. Only a cut **before zero** has none. Define this by the first killed ordinal and include/exclude semantics.

**Recommendation.** Reserve a functional record for each active split instruction before accepting its first uop. Name it by thread, record index and incarnation. Retain the template, expansion context, source bindings and valid destination assignments until the last possible replay has passed. Hold physical source references across prefix retirement. At a cut, preserve the bindings below the first killed ordinal. Associate the new suffix with the same instruction handle and a fresh attempt. Check each result against its own live ordinal and attempt so a surviving prefix response remains admissible. Backpressure record reuse until stale replies drain or can be distinguished.

**Tradeoff and alternative.** A direct per-uop binding simplifies lookup but adds storage to every slot. A bounded table of contiguous runs can save those bits. Give each run a first ordinal, first qualified position and length. Split or truncate runs at a cut, then append the new run. Reserve run capacity before allowing another cut or provide a fallback. The 32-entry template allowance in §5 does not price an unbounded run list.

**Closure test.** Execute the 29–36 example, retire the original first position, evict the trace, cut again through 35, and delay replies from both old attempts. Accept each surviving result once, reject every killed result and reconstruct the original operands with probes disabled.

### R3 · Blocker — One replay producer does not imply one outstanding retirement association

**Sites and invariant.** A418–426,441–455,521–524 and [Parent W46](../spec/block/LSQv2_LSQParentCL_SubBlock_Spec.md#L312-L342). Only the true final disposition can release the fault and repair record. [MB lines 269–287](../spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md#L269-L287) retain a rewritten endpoint in one per-thread record until the pending register captures it, another capture overwrites it, or the record frees.

**Witness.** An old divide delays Commit. Load X has original positions 4–6. A cut preserves 4 and replaces 5–6 at 9–10. W52 arrives before sibling 0 retires, so no pending X register exists. X's continuation is now free to admit subsequent instructions, with release endpoint 10 still in its side state. Younger load Y captures another replay before the divide retires. This overwrites the only saved X endpoint. When 4 retires, the original stamp gives 4+2=6. The head can pass 6 while position 10 still waits. The serial-regeneration premise excludes concurrent production, yet permits this sequence of completed regenerations. A blanket ban on dispatching Y until X retires would be an additional interlock.

**Impact.** Premature W46 free, later alias against a recycled record, or indefinite hold. In a C=16 partition, even a contiguous 64-position expansion spans the entire two-generation-bit tag modulus. At C=8, ordinal 63 and 31 have the same tag. A future endpoint is not automatically a live comparable position.

**Minimum correction.** Record the latest release binding per affected dynamic instruction, or block overwriting until acknowledged. Update it on every cut and close only on accepted final consumption, including a final truncation without an original last sibling. Prefer explicit terminal events over comparing against a future unallocated tag. Assert unique release through simultaneous retirement, squash-walk stamp, W51/W52, trap and retry. Count the write port and lifetime in the ROB experiment.

**Recommendation.** Keep one regeneration engine per thread and store the release obligation with each live instruction record. At acceptance of the first sibling, assign sole custody to its stamp. On accepted first-sibling retirement, transfer custody to the instruction record atomically. The capture notice (W51) invalidates the old terminal binding even if custody is still stamped. The regeneration notice (W52) records the new generation-qualified terminal for the matching attempt, without freeing anything. Consume W46 only on an accepted terminal outcome or a whole kill from the current custodian. A trap or truncation can provide that outcome without a last sibling. Hold an unacknowledged release and block reuse. Give a same-edge superseding cut priority over a stale terminal notification.

**Tradeoff and alternative.** The endpoint allowance in §5 is 32(t+2) bits before any additional incarnation and attempt fields. A single pending register costs less, but requires an interlock that prevents a second instruction from needing that register while the first still owns it. Do not stall an already required redirect to protect the register.

**Closure test.** Force W52 for X before X's first retirement, then W51 for Y. Include a stale X terminal on the new cut, delayed release acceptance and a full-width retire batch. For each instruction, allocated records minus acknowledged frees must equal live obligations, with exactly one custodian per live obligation and zero left after drain.

### R4 · High — Commit lacks a durable per-destination decision for partial success

**Sites and invariant.** A273–283,383–392,418–439,543–554 requires a per-sibling disposition bitmap that survives through Commit. The [MB record and completion format](../spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md#L87-L109) instead puts alias-old in a transient completion kind. The producer can discover truncation after an earlier clean result has left. A completion is not proof of installation permission.

**Witness.** Two-register unit-stride FOF, tail undisturbed. The higher register completes cleanly and its WB indication is consumed. A fault in the first register then limits VL to three. If the tail position is killed, ordinary squash must return its new allocation and inhibit installation. If it instead retires with alias disposition, Commit cannot recover that decision from the departed completion. The two routes must be mutually exclusive. Harder case — two fields in the same chunk, field 0 faults at segment 3, field 1 already has valid segments 0–2. Squashing everything after the carrier by ROB position loses those elements of field 1. Keeping the entire field-1 mapping without repairing its tail can expose stale data. See [MB lines 175–187](../spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md#L175-L187).

**Impact and minimum correction.** Specify Commit's qualified disposition read and ACK, including a winner arriving after WB. Retain the proposed bitmap or an equivalent proven derivation, plus the repaired mapping and initialization evidence. Distinguish retained, repaired, alias-old and killed destinations. Do not release a predecessor needed by a pending fill. Cut successful FOF retirement after the required surviving field results, count once, and restart younger consumers with the correct VL even for agnostic tail. The [RISC-V V rules](https://docs.riscv.org/reference/isa/unpriv/v-st-ext) refer to the zeroth **segment**. Segment 3 in chunk zero truncates. A430–435 is correct here. Reject a producer that equates chunk zero with segment zero.

**Recommendation.** Key Commit's read by the R2 handle and architectural destination offset. Track which field results must survive, which allocations alias the predecessor, and which partial values still need repair. Hold old physical values through the last repair read. Permit installation only after the producing attempt is final and all required writes are acknowledged. For each allocation, route release exclusively through either squash reclaim or the accepted retirement disposition. Stall the affected architectural outcome while required evidence is missing and allow unrelated older work to advance.

**Tradeoff and alternative.** For a first implementation use explicit per-destination state. Four mutually exclusive outcomes need two bits per destination if encoded directly, plus any independent readiness and acknowledgment state. Eight destinations across 32 records cost 512 bits for that encoding, 256 more than §5's alias-only example. A derivation from final VL and field ranges can replace stored outcomes only if it reproduces the same mapping and repair actions for masked, prestart and repeated slices.

**Closure test.** Deliver WB for the higher destination first, then inject the segment-3 fault. Check every field's elements 0–2, all protected tail bytes, predecessor lifetime, one VL update and one retirement. Repeat with the carrier killed and with a stalled release sink. No allocation may appear on both release paths.

### R5 · High — The ROB needs a single effective store cut

**Sites and invariant.** A297–326,343–349,394–405,441–455. The ROB kill, Rename recovery and queue cancellation must describe the same survivors. [Store continuation](../spec/block/LSQv2_LSQParentCL_SubBlock_Spec.md#L401-L449) permits conditional rounding, while [ADR-0011](../adr/ADR-0011-per-uop-rob.md#L22-L38) preserves an exact uop boundary.

**Conditional witness.** In a four-field chunk an inclusive cut at ordinal 6 leaves 4 and 5 alive by ROB age. With neither irrevocable, the store rule can regenerate 4–7. The nominal pre-frontier at 6 still includes 4 and 5. Extending cancellation only in the queues leaves two surviving ROB owners without stores and creates two replacements. If 4 already drained, rounding instead repeats a store. A later fault on regenerated 6 also makes a blind chunk-start architectural restart unsafe. This is a contract case in the [updated landing record](landing_2027-01-01-store-continuation.md), not evidence that a load RAR can directly target a store.

**Minimum correction.** Enumerate reachable cuts by source, including external invalidate, trap, replay and interrupt. Exclude impossible cuts by assertion. Select any effective rounded cut before projecting the two masks or accepting a reclamation beat. Use that cut for ROB, checkpoints, queue frontiers, IQ, trace, credits and attempt transfer. When irreversible, exclude an interior cut or prove a persistent completion path that will never repeat committed effects. Preserve chunk-major order. No general drain barrier follows from this finding.

**Recommendation.** Put final cut selection in the ROB recovery controller. For each source, translate its inclusive or exclusive request into the first killed ordinal, qualify the instruction and consult the store grant state. Before any irrevocable field, round a permitted interior cut to the chunk start and use the pre-frontiers of that effective position. Freeze new grants for the affected chunk while the decision is pending. A grant already accepted counts as irreversible. Publish one decision to every recovery consumer and invalidate any pending work computed from the original cut.

**Tradeoff and alternative.** Prefer preventing an interior cut after the first irrevocable grant where the source can legally wait. Finish that chunk before servicing a deferrable request and measure the added latency. For a source that cannot wait, retain evidence of the irrevocable fields, their validation and the new suffix binding until disposition. Require an explicit safe late-fault path before permitting that combination. If neither approach works, escalate the conflicting grant and redirect rules in §8.

**Closure test.** For the cut at 6, compare every consumer's first killed position and both queue frontiers. Inject the request before, on and after the grant of 4, then force a fault in regenerated 6. Each irreversible byte must be observed exactly once. Cover every legal source and assert the others unreachable.

### R6 · High — Rename and Dispatch can charge the same last resource twice

**Sites and invariant.** A192–196,203–214,299–307,501–506, [Rename §§1–2](../spec/block/Rename_Block_Spec.md#L5-L32), [Dispatch §§1–2](../spec/block/Dispatch_Block_Spec.md#L5-L55) and [the tuple check](../spec/block/LSQv2_Block_Spec.md#L821-L822). Each capacity debit has one owner. Physical queue positions are assigned only on actual ordered Dispatch acceptance.

**Witness.** At n, an overflow load takes the last ROB slot and last base at Rename. At n+1 the registered FIFO presents it for Dispatch. A fresh test of global free ROB and PC credits now returns zero. When the older prefix drains, the load can remain holder of the only base at P=1, waiting for itself. Conversely, two stages each promising the same unreserved last queue slot can overcommit. The ambiguity also affects a ready-at-admission NOP if its FIFO representation later expects a live ROB slot after retirement.

**Minimum correction.** Define two ordered accepted masks and one reservation ledger. Rename owns slot, map, save, PC and serialization. Dispatch consumes the carried entitlement and its own live IQ/queue credits once, recording actual VSQ/VLQ bits then. Reserve prospective capacity without creating fictitious age positions. On refusal retain the exact suffix. Cancel outstanding reservations once. Bypass the NOP's execution path completely or define an ordered zero-allocation token that cannot mutate a recycled row. Keep the trace capture and checkpoint countdown aligned with accepted positions. Define simultaneous debit, return and forwarding priorities.

**Recommendation.** Start with registered credits and no same-edge return bypass. Give each accepted FIFO item its qualified ROB identity and enough information to distinguish resources already owned, reserved for transfer, and still required. Dispatch checks ownership for the first class, converts reservations for the second and debits available capacity only for the third. Write the queue masks on actual acceptance. For a retirement-only NOP, bypass execution insertion and preserve a zero-allocation position in the ordered frontier calculation. Never send a late write to that position after reuse.

**Tradeoff and alternative.** Returning credits next cycle shortens the control path but can leave a slot idle. Add forwarding one resource at a time if measurement justifies it. Preserve the invariant that available, reserved and allocated units sum to capacity, with each unit in exactly one class. For shared PC bases count distinct records for capacity and track the references separately.

**Closure test.** With P=1 give the last base to the oldest waiting item, stall its IQ, then release only the IQ. It must dispatch without another base becoming free. Repeat with squash instead of acceptance, an AMO refused by one queue and a NOP retiring before the next memory admission. Check the ledger on every edge.

### R7 · High — The revised retirement interface cannot rely on the current watermark oracle

**Sites and invariant.** A315–358,367–379 says to skip canceled and already freed allocations. [VLQ lines 171–175](../spec/block/LSQv2_VirtualLoadQueue_SubBlock_Spec.md#L171-L175) agrees. [Lines 181–195](../spec/block/LSQv2_VirtualLoadQueue_SubBlock_Spec.md#L181-L195) and [vlq.rs lines 486–523](../../src/cl/lsq_v2/vlq.rs#L486-L523) still bound the jump and walk every intervening position.

**Witness.** Retire load position 0. Across several branches allocate, kill and drain 120 wrong-path loads. The next good load is 121. Its one-element retirement advances the old watermark by 121. The reference now asserts at depth 120 if supplied those positions. A shorter gap can set a retired bit in a reused slot. This is a conditional reference failure, not a measured failure of the integrated adapter or a fault in A351–358.

**Minimum correction.** Make the accepted bounded identity list authoritative on both sides. Remove distance checks based on retired count across gaps. Check residency and exact owner before touching state. A diagnostic unbounded log can check the skip behavior without driving it. Run this case before comparing banked and unbanked runs.

**Recommendation.** For the reference and first banked comparison, replay the accepted retirement lanes against an independent log of actual Dispatch allocations. For hardware, derive an ordered list per queue from those same accepted lanes and masks. For each set bit, use the row expiry and lifted cursor to skip departed entries, then verify the surviving allocation's owner before marking it. An unexpected live-owner mismatch is an assertion failure. The diagnostic watermark may advance across gaps without generating writes. Keep the existing completion and echo conditions for physical dequeue.

**Tradeoff and alternative.** An explicit list needs up to eight identities per queue at width eight. Coalesce consecutive qualified allocations into ranges only after proving that no killed hole or change of owner is hidden. If the receiver accepts fewer ranges, reduce the Commit prefix or reserve a lossless queue before publication.

**Closure test.** Run the 0→121 witness and gaps exceeding a full age modulus. Compare the exact set of writes with the log. The only candidate is the newly retired allocation, and if it has already departed there are zero writes. No unrelated resident slot changes.

### R8 · Medium — The published dense sum omits a named ROB write and its readers

**Sites and invariant.** A43–96,418–426,526–543, [dispatch stamp](../spec/block/LSQv2_Block_Spec.md#L455) and [Parent exit events](../spec/block/LSQv2_LSQParentCL_SubBlock_Spec.md#L335-L342). State that drives a free must be functional and priced.

**Witness.** A sibling-0 load that never issues is killed before retirement. The backward walk must present its record index atomically with the reclaimed stamp. No field in A54–73 or A301–303 identifies that index. A prefetched head read made before Dispatch can also contain a false negative. Clearing the wrong record can corrupt another instruction.

**Minimum correction.** Specify a coherent 12-bit stamp plane at current width, or a sparse reverse lookup with qualified owner, uniqueness, age, capacity and bandwidth proof. Price Dispatch write, allocation clear, retirement and walk reads, window forwarding and terminal bypass. Also locate the surviving ordinal and template. If stored elsewhere, preserve their lookup and cancellation through replay. Keep 49 + S as the common-plane subtotal.

**Recommendation.** Use the direct 12-bit stamp plane for the first comparison. Clear valid on allocation, write the stamp only on accepted sibling-0 Dispatch and read it on both Commit and backward reclaim. Qualify pending updates by the old or new slot owner. A same-edge old release reads the old stamp before initialization. A stalled release retains its association. Invalidate or forward into every prefetched copy when Dispatch creates a stamp.

**Tradeoff and alternative.** The direct cost is 384 / 1,536 / 3,072 bits at the three depths, already charged in §5. At larger depths compare a sparse directory indexed by the 32 instruction records. For the stamped phase, storing valid, qualified slot and six count bits costs 32(t+7) = 448 / 512 / 544 bits for one thread before reuse of existing fields. In the sparse design the record index implies the five-bit record ID. Reverse lookup can require 32 tag matches per queried slot, plus arbitration for concurrent retirement and reclamation. Measure that cost and any extra cycles before choosing it.

**Closure test.** Prefetch a head before stamping it, then kill a never-issued sibling 0 while reclaim and Commit contend. Apply backpressure, reuse the slot and deliver a delayed old update. Both layouts must return the same one record ID, with no update to the replacement owner. Report actual reader count, stalls and timing for each layout.

## 3. Cross-check of all 22 original findings

This table evaluates the original failure, independently of the rank of a later integration finding. A superseded mechanism can leave a new verification dependency.

| ID | Disposition | Current ROB rationale |
|---|---|---|
| B1 | Closed by contract | A299–364 now defines mask provenance, expiry, clipping and independent cursors. R7 is a consumer mismatch. |
| B2 | Closed by contract | A140–157 requires full live, kill, attempt and owner validation before any effect, with separate committed ownership. |
| B3 | Superseded | A394–405 changes field order and grant safety. R5 covers the new recovery contract. |
| B4 | Deferred | A428–439 fixes CSR ownership and architectural units. Partial outcomes still require R4 and upstream Sail. |
| B5 | Deferred | A273–283 defines allocation separately from installation. Commit still needs the persistent association in R4. |
| B6 | Closed by contract | A232–253 determines the actual instruction successor and fallback. Interior replay is a separate operation, R1–R2. |
| B7 | Closed by contract | A285–295 requires largest fitting atomic prefix, acknowledged dequeue and unchanged refused suffix. |
| H1 | Closed by contract | A383–392 admits only definitive reports. A surviving replay or truncation that revokes the winner must never have entered that reduction. |
| H2 | Deferred | A475–488 retains the producer classification and successful VSTART-reset proof as conditions. |
| H3 | Closed by contract | A462–473 covers first reservation through post-retirement ACKs, with irrevocable actions protected. |
| H4 | Superseded | A161–218 keeps natural BB allocation, gives P a progress condition and retires each NOP. |
| H5 | Closed by contract | A165–171,186–195,248–253 requires a real anchor and protects delayed references. |
| H6 | Deferred | A100–117 fixes geometry and boot resources. Recovery and shared progress need R1 and R6. |
| H7 | Closed by contract | A150–157,367–379 distinguishes eligible qualified head service from irrevocable device authorization. |
| H8 | Closed by contract | A490–497 puts exact snapshot ownership and reuse ordering in RenameMap. Exercise mandatory post-cut save under pressure. |
| H9 | Still unsound | A501–506 fixes partial Rename publication internally. The composed admission rule still permits R6. |
| H10 | Closed by contract | A508–524 covers upstream returns, validated wakeup, joint grants and atomic retirement. |
| M1 | Closed by contract | A220–229 gives both RAS actions one rollback and release. |
| M2 | Deferred | Streaming is ruled. A261–271 and A411–416 still require a consistent transport unit, map ownership and progress proof. |
| M3 | Closed by contract | A539–554 requires direct Commit observations, two independent PC checks and full XLEN. |
| M4 | Deferred | A526–535 has the right access constraints. Expiry broadcast, stamps, head supply and timing need measurement. |
| L1 | Deferred | A89–94 is historical sizing. Parameter assertions, revised record layouts and stale default widths remain to reconcile. |

## 4. Independent checks of the revised mechanisms

### Ring and frontier arithmetic

For next absolute position a and count n, the occupied interval is [a−n,a). The backwards distance d from tail to occupied index i is (tail−i) modulo C with zero interpreted as C. Position a−d belongs to the previous generation exactly when i ≥ tail. Thus A131–132 works for empty, full and retained kills. A legal pop p and push q produces n−p+q. Old effects see old ownership first. A canceled-but-resident slot is occupied and ineligible. An accepted replacement initializes all planes last. With two generation bits equality repeats after 4C allocations and signed ordering becomes ambiguous at 2C. At eight allocations per cycle the earliest equality repeat at C=32/128/256 is 16/64/128 cycles. A repeated execution of the same slot needs separate attempt protection before that. No tag width covers unbounded responses without a reuse interlock.

The row arithmetic is exact under ordered actual dispatch. For VSQ/VLQ bases (510,511), lanes [ALU, load, AMO, fence, aq-load with placeholder, store] set masks 0x3c/0x16, lane zero low. Pre-AMO is (510,0), post is (511,1). Either half refused stops before both. An inclusive cut uses pre and an exclusive cut uses post. Preserve bits for accepted, later canceled positions because the cursors move forward. A deferred suffix contributes nothing. A full ring starting at 3 touches the end and beginning of the same physical row with different owners. A length-C interval intersects at most C/8+1 aligned logical rows. One shadow suffices for resident positions, provided delayed readers copy, cancel or block reuse.

**Sticky expiry proof.** Let b be the absolute pre-row base, h dequeue and D queue depth. Before crossing h=b+8, b−h ≥ −7. Since b was an enqueue frontier and dequeue is monotone, b−h ≤ D. A derived accepted frontier b+j, 0≤j≤8, is also ≤ enqueue, so its displacement is in [−7,D]. For the listed tiers this fits the signed half-range. When h≥b+8, all frontiers are stale or equal and the correct clipped start is h. A partial row need never expire while its queue is idle. A dequeue jump requires a **crossing**, not an equality pulse. From the prior unexpired state test advance ≥ (b−h)+8 with a widened positive threshold. Initialize from the actual pre-row dispatch frontier and qualify simultaneous shadow changes. Expired retirement references are skipped, never translated into a fictitious allocation at h.

A328's “at or before” is safe only with A334's implication. For instance b=10, h=11 and a partially filled row can still allocate position 11 in a later lane. Expiring when dequeue catches the current partial post value would mis-handle a later exclusive cut after 11. Prefer exact crossing or prove the row closed and all its possible frontiers behind dequeue. Zero-allocation rows can share a threshold. Expiry must cover **all** such rows, even if a single write port is available. An indexed expiry cursor with catch-up stalls or a small separate bit plane can do this. No full-ROB content search is needed.

**Checks performed.** Exhaustive in-memory enumeration of head/count states, live slot generation differences, bank uniqueness, overlap bound and legal pop/push counts up to eight gave the following. C=8 and 16 also passed. The generation proof is independent of a common whole-ring epoch offset.

| C | States | Live positions | Count transitions |
|---:|---:|---:|---:|
| 32 | 1,056 | 16,896 | 71,328 |
| 128 | 16,512 | 1,056,768 | 1,280,640 |
| 256 | 65,792 | 8,421,376 | 5,215,488 |

For D=24/32/120/128 I enumerated all age bases × 256 masks × eight lanes, checked pre/post counts, signed lifting and clipping for all feasible relative offsets, and physical projection over every distinct phase of the depth and age moduli. All passed. The projection test exercised 9,216 / 4,096 / 921,600 / 65,536 positions respectively. At D=120, positions 0 and 512 both have age zero but physical slots 0 and 32. The tests check the arithmetic under its stated premises. They do not prove a physical update schedule.

### PC, branch and retired no-ops

W−2 as the origin for aligned first FT W covers W−2 through W+508. W+510 overflows. Check the even XLEN difference before truncation. Preserve the actual start, last-halfword prediction key and actual BB entry as distinct values. A four-byte instruction at 0xffe with a second-parcel fault at 0x1000 has EPC 0xffe and informative fault address 0x1000. Keep a real anchor at boot and after empty-ROB interrupts. No compression-driven BAC split is needed.

Removing NOP absorption **changes the earlier capacity argument**. In a contiguous overflow-only run packed from its first start, a new base at that start covers at least 128 consecutive starts at maximum length four, or 256 at length two. A fresh uninterrupted run of N real starts needs at most ceil(N/128) such bases. This is not a global bound for a sliding window with an older partially used base, redirect gaps, discontinuous delivery, reservations or pending readers. Count each distinct owner until its last functional use. With P=1 test exhaustion and recovery without younger allocation. For full-width NOPs across a single BB, test the first out-of-span start and reference turnover under a blocked head. Preserve one accepted trace event or fall back before consuming the unsupported trace. The [ISA NOP and jump rules](https://docs.riscv.org/reference/isa/unpriv/rv32) require checking PC and counter effects and the JALR hint combinations. An x0 destination alone does not make a load, CSR access, control transfer or required trigger a no-op.

A taken branch to its own fall-through must still train taken. A later terminal's Y cannot supply its successor. Retain a qualified terminal and valid fallback even for address zero. Release the row only after outstanding correction, capture, recovery and training readers have acknowledged or been invalidated. Exercise simultaneous younger resolve and older correction with no allocated successor row. For JALR with distinct x1/x5 links, pop and push share one checkpoint. Equal link operands push only.

### Shared effects and ownership

The single oldest fault optimization is valid under A383–392's revocation condition. If X displaced Y, any cancellation of X must kill Y too. Keep all provisional retry and FOF reports at the producer until that implication holds. Reduce the previous winner, accepted Decode, buffered and fresh WB candidates under the effective kill mask. Select the cause and its matching payload for each owner under [architectural trap priority](https://docs.riscv.org/reference/isa/priv/machine) before age selection. Never allow readiness to pass a pending winner. An interrupt, xRET and successful truncation are separate outcomes.

Reserve serialization before the first sibling and permit its remaining siblings through both frontend modes. Commit explicit changes exactly once and retain scope, context, resume PC and ACK identity through retirement. Flush service must proceed while younger Rename is blocked. Set, clear, set of VXSAT yields 1, while stopping after clear yields 0. Preserve FRM on flags changes, derive SD, and prove FS/VS and VSTART handling for destination-less and zero-participation operations. Audit explicit replacement separately under [Zicsr](https://docs.riscv.org/reference/isa/unpriv/zicsr). No proof yet shows a general VS-dirty bit doubles as a successful vector reset classification.

For x5 P10→P20→P21 the committed map fold returns P10 then P20. Killing the second writer returns P21 instead. Fold fflags separately. A wholly truncated P31→P72 alias preserves P31 and releases P72 only after repairing younger references. For [INT+flags, no-free, INT+flags, VEC] with credits INT=2, flags=1, VEC=1 accept exactly two positions. Do not skip to the fourth. Stamp the accepted prefix only, retry the third, and drain each class only on FreeList acceptance. Exclude retiring and killed checkpoint owners from same-edge restore, forward the surviving map, and start replay immediately after it or from the post-retirement committed map. See [ADR-0012](../adr/ADR-0012-rename-checkpoint-sharing.md#L19-L25).

### The transport count is a ROB parameter

A261–271,411–416,602–604 calls for 24 and 64 transport uops. [Block line 194](../spec/block/LSQv2_Block_Spec.md#L194) and [the newer beat contract](../spec/block/LSQv2_Block_Spec.md#L536-L543) can represent the same work with fewer ROB positions. With eight fields, SEW=8, LMUL=1 and index EEW=64, data occupy eight registers and index EMUL is eight, legal under [V §30.1.7.8.3](https://docs.riscv.org/reference/isa/unpriv/v-st-ext). The current [Decode formula](../../src/cl/decode.rs#L1108-L1142) emits 64 positions. The beat contract gives eight data uops × eight beats. At three fields the alternatives are 24 positions or three positions × eight beats. An eight-beat carrier retained in one IQ/ROB position does not test a 64-position ROB stream.

Publish for each vector mode the count of positions, dispatched fields, accepted beats, allocated destinations and completion/retirement notifications. Derive the final ordinal and W46 release from the same count. Retain the settled streaming policy. If the accepted beat form replaces ROB expansion for these cases, relabel the long-position stress tests as synthetic unless another legal producer exists. Do not expand both axes by eight. Field order inside a chunk alone does not establish the required element order of ordered indexed segments. Require a matching completion/visibility guarantee at the ROB boundary.

## 5. Revised logical bit and port budget

One enabled thread, N=C, k=log2 C, R=C/8, r=k−3, qualified local tag t=k+2. Eight banks, 64 real BB rows, XLEN=64, VLEN=128, VSQ128/VLQ120 and the [integrated register widths](../../src/cl/params.rs#L69-L85). P=7 is illustrative. S=ceil(log2(P+1)). Use physical partition bits or a thread field for global tags. Counts below are logical bits.

| Common slot at A54–73 | Independent sum | Bits |
|---|---|---:|
| Status | ready + squashed + reclaimed | 3 |
| PC/control | 6 BB + 8 offset + S selector + 1 length + 1 last + 3 type + 1 taken | 20+S |
| Normal destination | 2 kind + 5 arch + 8 physical + 1 owned | 16 |
| Flags destination | 1 valid + 6 physical + 1 owned | 8 |
| Ordinary effects | VS dirty + VXSAT set | 2 |
| **Common total** | **3 + 20 + S + 16 + 8 + 2** | **49+S** |

| Component | 32 | 128 | 256 |
|---|---:|---:|---:|
| Rows per bank / row bits / tag bits | 4 / 2 / 7 | 16 / 4 / 9 | 32 / 5 / 10 |
| Before selector, 49N | 1,568 | 6,272 | 12,544 |
| P=1 common | 1,600 | 6,400 | 12,800 |
| P=7 common | 1,664 | 6,656 | 13,312 |
| P=N common, S=k+1 | 1,760 | 7,296 | 14,848 |
| P=N base store alone, N(67+k) | 2,304 | 9,472 | 19,200 |
| Direct 18-bit frontiers, before lifetime costs | 576 | 2,304 | 4,608 |
| Two bases, masks and expiry, 36R | 144 | 576 | 1,152 |
| Raw rows plus one shadow, 36(R+1) | 180 | 612 | 1,188 |
| Increase over prior raw 34(R+1) | 10 | 34 | 66 |
| Full PC and direct queues control, (49−8+64+18)N | 3,936 | 15,744 | 31,488 |
| P=7 common + protected sidecar + bases | 2,410 | 7,994 | 15,426 |

The last two rows isolate representation. The direct control needs its own lifetime checks. Both designs can share exceptional records. At 32 slots even adding only 64×59 new origin bits would exceed the 1,526-bit gross difference if the direct control needed none. This is why delta accounting must use the actual frontend inventory.

### One reproducible system of assumptions

The following **accounted subtotal** mixes reused state, example implementations and explicit allowances for gaps. It is neither a proposed minimum nor incremental area. The previous review's NOP run queue, 120-entry fault-record model and W46 free queue are removed. A89–94's 95-bit number is correct for its historical field list, not today's [32-record peer design](../spec/block/LSQv2_Block_Spec.md#L216-L218).

| Storage item and formula | 32 | 128 | 256 |
|---|---:|---:|---:|
| Common 52N | 1,664 | 6,656 | 13,312 |
| Sidecar with shadow 48(R+1)+r | 242 | 820 | 1,589 |
| Ring head/tail/count/generation 3k+3 | 18 | 24 | 27 |
| Four squash records, walks, dispatch and queue cursors 4(2t+2)+3+4t+t+1+64 | 167 | 193 | 206 |
| BB origins, entries and terminal fallback 64(188+t) | 12,480 | 12,608 | 12,672 |
| Overflow bases 7(67+k) | 504 | 518 | 525 |
| Two eight-lane head windows 16(53+t) | 960 | 992 | 1,008 |
| Two-bit attempt example 2N | 64 | 256 | 512 |
| Optional outstanding writer table 832(t+3) | 8,320 | 9,984 | 10,816 |
| Eight checkpoints 8(774+t+2)+14 | 6,278 | 6,294 | 6,302 |
| Speculative and committed maps 2×774 | 1,548 | 1,548 | 1,548 |
| ROB definitive fault 257+t | 264 | 266 | 267 |
| Persistent action 1,431+t | 1,438 | 1,440 | 1,441 |
| Per-class FIPs 32(3×8+6)+64 | 1,024 | 1,024 | 1,024 |
| LSQ held-owner projection and deferred free 248×22+16×10+13 | 5,629 | 5,629 | 5,629 |
| WB queues and bank round-robin 16(491+t)+48 | 8,016 | 8,048 | 8,064 |
| Trace candidate endpoints 32×2t | 448 | 576 | 640 |
| W46 direct stamp view 12N | 384 | 1,536 | 3,072 |
| MB listed slot fields, completion and staging 16×104+32×19+3×152 | 2,728 | 2,728 | 2,728 |
| Extra slot identity and shape 16(t+23) | 480 | 512 | 528 |
| Instruction records 32(24+t) | 992 | 1,056 | 1,088 |
| MB trap detail 257+5+8+t | 277 | 279 | 280 |
| Completion credit and group reservation 6+3 | 9 | 9 | 9 |
| Load/store continuation and pending W46 (144+t)+(148+t)+(7+t) | 320 | 326 | 329 |
| Example alias dispositions, 32×8 | 256 | 256 | 256 |
| Example replay endpoint repair, 32(t+2) | 288 | 352 | 384 |
| Example retained template sources 32(141+t) | 4,736 | 4,800 | 4,832 |
| **Accounted subtotal** | **59,534** | **68,730** | **79,088** |

**Derivations and sensitivity.**

- Sidecar overhead is generation 2, valid, reserved and eight dispatched bits per row, plus a physical row index for the shadow. Base widths per queue are ceil(log2 D)+2. Use R+T rows before delayed readers at T partitions. One shadow is charged per partition. Charge two age/physical cursors per queue at 9+7 bits each. Four [SREs](../../src/cl/rob.rs#L63-L70) have two tags and two state bits each plus an active selector. Two walkers use tag, count and active each. The dispatch watermark adds tag and valid.
- Each BB has 59 aligned FT bits, two exact 64-bit PCs, terminal valid and owner. Reuse BB allocation/link state only with safe delayed access. Each base has address, valid, reserved and k+1 reference bits assuming at most C references. Replace that count by ceil(log2(C+delayed+reservations+1)) if interlocks do not bound them. A head copy includes tag and valid. Add 192 bits for 16 cached W46 stamps and 2,048 for both cached PCs per lane if copied.
- Writer ownership assumes 3×256+64 class-local IDs, each with valid, tag and two attempt bits. Block ambiguous fifth attempts. The compact map stores 3×32×8+6. Checkpoints include boot, valid/reserved, eight availability bits and six counter/force bits. Each 32-deep FIP has two five-bit pointers and a six-bit count. Held-owner projections assume 9-bit queue age, class 2, physical 8 and flags 3. A 16-token deferred queue adds two four-bit pointers and five count bits. Actual overlap with existing scoreboards, maps and LSQ must be subtracted once.
- [FaultInfo](../../src/cl/types.rs#L120-L144) is 1+4×64. The action estimate is 15×65 trap values/presence, [fence scope](../../src/cl/types.rs#L4213-L4223) 107+1, CSR 12+64+1, resume 64, phase/ACK/op 3+4+4 and assumed context 196. WB assumes eight two-event FIFOs. Each event carries valid, attempt 2, mapping 24, data 128, composite flags 8, four status bits, target 64, fault 257, route 3 and t. Add 24 FIFO control bits and 24 arbiter turn bits. Each additional buffered beat costs 8(491+t) plus control growth. Each launch credit counter with capacity d costs ceil(log2(d+1)) plus any reserved result storage. A two-event FIFO fails if three unstoppable returns remain after stopping launch.
- [MB lines 81–121](../spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md#L81-L121) list 9+5+7+7+18+8+5+11 = **70** identity and flag bits, two short of the stated 72. Using eight-bit destinations makes the listed sum 72 and the slot 104 with mask and byte state. Mechanically widening the published 104 gives 106 instead. Identify the missing two or remove that discrepancy. Separately count a live tag, VL/VSTART 8+8, SEW/EEW 2+2 and three bits of field-count information if held locally. A direct read of that illustrative slot costs 3(127+t) = 402 / 408 / 411 bits. The old 312-bit readout waiver at line 111 cannot be assumed to cover it. The compact instruction record uses valid, VL 8, two seven-bit counts, missing-detail and owner, with implicit thread. The MB detail holds an index and element alongside fault and tag.
- The [load continuation](../spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md#L102) and [store register](../spec/block/LSQv2_LSQParentCL_SubBlock_Spec.md#L162-L164) are 154 and 158 at t=10. The prior source **before capture** is a separate cost if no functional backing survives. The allowance per template is 112+8+8+7+3+2+1+t, with speculative inputs and map references still to prove. A 32-entry pool needs capacity backpressure. The endpoint example adds a tag and two state bits per record. Eight alias bits suffice only for eight distinct destination decisions. A literal 64-sibling bitmap adds 1,792 bits over this estimate. Dense ordinal and count-minus-one copies add 12N, independent of stamps. A dense VSTART-reset discriminator or initialized status costs another N each.
- For SMT charge private windows or arbitrate and retain thread context. Multiply private base pools, boot/committed state, FIPs, fault/action state and continuations by provisioned count. Include thread in shared owners. At four active threads a rule reserving eight MB seats per thread needs 32, exceeding 16. Reject unsupported tuples or prove a different allocation guarantee before enabling them. The subtotal excludes full PRF/IQ/LSQ data, added pipeline stages, optional readers, ECC, wiring and macro rounding.

### Port demand and timing

The [configured widths](../../src/cl/params.rs#L150-L220) and A526–535 give service targets. Simultaneous maxima are pressure tests. A scheduler can reduce ports only by guaranteeing bounded arbitration or proving exclusion.

| Demand or alternative | 32 | 128 | 256 |
|---|---:|---:|---:|
| Aggregate one head read and tail write per bank, bits R/W | 416/416 | 416/416 | 416/416 |
| Additional two mapping views at 24N each, bits | 1,536 | 6,144 | 12,288 |
| Two extra protected sidecar views, bits | 484 | 1,640 | 3,178 |
| Seven more BB / overflow views for eight independent reads, bits | 87,360 / 3,528 | 88,256 / 3,626 | 88,704 / 3,675 |
| Distinct live colliders per bank from eight lanes | 4 | 8 | 8 |
| Expiry predicates for all rows and shadow, both queues | 10 | 34 | 66 |
| One full eight-wide walk, cycles before stalls | 4 | 16 | 32 |
| Eight WB events, bits | 3,984 | 4,000 | 4,008 |

- One contiguous head is conflict-free. A simultaneous forward and backward walk adds two narrow reads per bank, plus status and disposition. Two resolves and a redirect can hit that same bank. A full stamp view adds up to 96 bits per head or walk read, a clear on insertion and an independent Dispatch write. A new status initialization, WB, squash and reclaim can target four rows in one bank. Price mask merge, old-data forwarding, query queues and kill priority. Same-edge ACK must not stamp the replacement.
- A rotated Dispatch or head can span two sidecar owners. Budget two masked row updates, two independent head reads plus a redirect read, and both expiry broadcasts including shadow. Up to eight starts and terminal successors, two resolution writes and a correction exceed a single BB read. Full copies above illustrate the cost of brute-force replication. Prefer coalescing, prefetch or bounded service. Measure the [single-row BPU release](../../src/cl/bpred_unit_v2.rs#L1389-L1454) under sustained boundaries.
- Eight WB heads by eight banks require 64 requests and eight fair grants. With independent uniform bank requests and one grant per bank, the expected first-cycle total is 8[1−(7/8)^8] ≈ 5.25. Under continuous eligibility and rotating priority, a head should win within eight opportunities. That does not bound time to eligibility. Include upstream launch, kill and bypass service, and sustained same-bank traffic. No finite FIFO sustains arrival above service.
- Eight normal and eight flag transitions at retirement can overlap another eight plus eight recovery returns before deferred frees. A 16-wide sink must arbitrate. Account for 28 earlier-lane comparisons for eight same-group normal map updates, prefix packing and same-class turns. Let the FIPs drain without requiring a new allocation. The one serialized ACK path and committed-result path must progress even when younger traffic stops.
- With the hw-dev 8–10 FO4 estimate and 2–3 sequential overhead, only 5–8 remain. Small RAM ≈5, rotation ≈6 and ready reduction ≥3 already total about 14. A nine-bit prefix add alone costs about 6.3 and a 64-bit prefix add about 12. Stage row read, rotation, prefix and PC arithmetic. Precompute expiry thresholds independently. Register port reservations and revalidate ownership at publication. At refill latency L, eight sustained departures need 8L positions of lookahead or equivalent supply plus suffix retention. At C=32 a head of 29 popping three holds 0–4 and appends 5–7. Do not invalidate the whole window for this case. Measure the first head after redirect separately.

## 6. Reference boundary and verification gates

[ROBEntry](../../src/cl/rob.rs#L76-L112) still carries full PC, word, destinations, exception and serialization data. [WB](../../src/cl/write_back.rs#L699-L752) can affect a destination before [ROB update](../../src/cl/rob.rs#L1501-L1557). [Rename](../../src/cl/rename.rs#L1196-L1339), [RenameMap](../../src/cl/rename_map.rs#L452-L514), [Commit](../../src/cl/commit.rs#L1200-L1288) and [FreeList](../../src/cl/free_list.rs#L157-L161) have to be compared at accepted boundaries. The updated [Dispatch](../../src/cl/dispatch.rs#L422-L505) now limits shared vector insertion. That check alone does not implement R6. [Decode](../../src/cl/decode.rs#L2318-L2329) still suppresses true NOPs. [The checker](../../src/tb/sail-cosim.rs#L2385-L2427) still collects writes until a last uop and aligns through NOP skipping, and [its PC comparison](../../src/tb/sail-cosim.rs#L2050-L2060) still uses [32-bit normalization](../../src/tb/sail-cosim.rs#L180-L185). These are baseline differences, not evidence that a conforming experiment fails.

| Gate | Directed stimulus | Pass criterion |
|---|---|---|
| Occupancy and attempts | All head offsets, empty through full, same-edge WB/kill/pop/push, multiple redirects, at least 2C and 4C allocations, repeated retries | Qualified tags and exact interval match an absolute-position oracle. Zero stale PRF, scoreboard, predictor, map, CSR, exception or trace effects. Reuse blocks before ambiguity. |
| Row history | Both queue masks, partial grants, AMO refusal in either half, fences, empty rows, undispatched cuts, shadow swap, crossing by a jump, several age wraps | Each pre/post frontier and exact retirement matches an independent acceptance log. No early expiry, missed simultaneous crossing, recycled write or committed cancellation. |
| Admission and progress | Last slot and P=1, stopped Dispatch, new thread, all downstream refusals individually and together, full FIP and ACK stalls | Only accepted prefixes change state. Credits conserved. No self-wait or dependency on younger admission. Test R6 and every legal resource tuple. |
| NOP, PC and predictor | 16/32-bit runs longer than 4,096, mixed triggers and faults, inhibited counters, single-step, interrupt while empty, FT straddle, address wrap, traces and P=1/2/7/N | One architectural observation per retired original. Correct XLEN start, next PC, EPC, fault value and last-halfword key. No artificial split. Read instret, three NOPs, read again gives a difference of four with counting enabled. |
| Branch and RAS | Taken-to-fall-through then terminal, zero target, no successor BB, late killed resolve, distinct/equal link registers with one checkpoint free | Correct outcome independent of prediction. One reversible RAS transaction and one release. Same behavior under [confirmed trace delivery](../adr/ADR-0013-decoded-trace-delivery.md). |
| Definitive fault and action | Decode vs buffered WB vs incoming fault, tied causes, late older fault, trigger, interrupt, repeated redirect after xRET, CSR or FENCE.I | One precise winner, no success on trap. Commit-only explicit CSR visibility. No duplicate action or early unblock before all ACKs. Exercise flags-only, VXSAT clear and destination-less VSTART reset. |
| Maps and reclamation | Multiple writes to same destination, simultaneous checkpoint save/release/restore, alias-old and younger readers, partial INT+flags FIP prefix, stalled class | Exact prefix map at save and restore. One final owner or accepted release per allocation lifetime. No reuse while reachable by a consumer, checkpoint, fill or delayed result. |
| Replay | Full C=8/16/32/128/256, both cuts at every ordinal, killed fields with old responses in flight, cut during regenerated suffix, two younger captures under blocked Commit | R1–R3 complete without new unrelated work. No old attempt joins a new run. One original outcome and W46 free. No dependency on a debug template or dead position. |
| Vector outcome | Count ROB positions separately from index beats. Cover eight fields, 24 and 64 transport units, zero/masked-zero/later/tied FOF faults, later-field earlier fault, nonzero VSTART, EEW≠SEW, mask/whole-register forms | Architectural element or segment index, correct surviving bytes and maps, VL and VSTART, one disposition including missing original last. No irrevocable effect intersects the effective cancel set. Verify R4–R5 against upstream Sail and a memory-effect log. |
| Head and late results | Delayed device load, NC LR/SC and younger overwrite, same-slot reuse, squash after half-range, AMO and placeholder | Only the matching speculative head acts. No device access before committed mark. Exactly one late result, wakeup and deferred release using retained ownership. |
| WB and liveness | Same-bank storms, blocked FIFO head, launch after stop, opposite half-grants, concurrent walks and SMT replenishment | Every event held, canceled legally or published once. No data-less wake. Under explicit fair memory, ACK and ready assumptions prove both eventual eligibility and bounded service. Capture the wait graph on timeout. |
| Observation | Flip only probe PC, only functional high PC bits, a CSR effect, one canceled vector write and one retirement count independently | Probe-only perturbation fires local assertion with identical execution. Functional perturbations independently fail the architectural checker. No residual vector state after cancellation. |
| Physical comparison | Equal-depth corrected unbanked, full-PC banked, compressed banked, aligned vs rotated, identical workloads and frontend, sweep queue depths, P and pipeline latency | Report area and timing with identical technology assumptions, conflicts, occupancy, base and BB stalls, overflow retries, recovery and refill cycles, architectural IPC, uops/cycle, per-thread progress and frequency-adjusted throughput. Publish losses and seeds. |

Retain a pinned-reference run to identify baseline deltas. Establish phase 5E prerequisites 3E, 1P, 2G and 2H first. Test the corrected control and the candidate independently against upstream golden Sail under [AGENTS §2](../../AGENTS.md#L40-L55). Keep the code-generation Sail tree out of that comparison. The local ProbeVal assertion must read an independently captured original address. The functional retirement stream must come from accepted Commit effects, never a pre-tick snapshot or debug value. Rerun with probes disabled. Execute the Ratchet driver and synthesize the actual port and bypass implementation before approving a layout.

## 7. Recommendations for remaining qualification work

The following items from §§1 and 3 still need evidence or an interface decision. The ranked findings above cover the other unresolved cases.

| Earlier item | Recommended next step | Evidence needed to close |
|---|---|---|
| B4, B5 and Dec 31 items 3, 5, 6 | Use R1–R4 together. Carry architectural element or segment coordinates into Commit and preserve the incoming VSTART on speculative recovery. | With nonzero VSTART and EEW different from SEW, verify a second fault, a truncation and a successful retry against the retirement stream and Sail. Check mapping and release ownership after each. |
| H2 · ordinary effects | Build a table of producers for FS, VS, VXSAT and VSTART reset. Prefer an explicit success-qualified reset indication where classification cannot be proved. A dense one-bit fallback costs N bits. | Cover stores, flags-only operations, zero participation and explicit CSR clears. A killed operation cannot clear VSTART. |
| H6, H9 · SMT and admission | Apply R6 to the actual resource tuple. Start with guaranteed capacity for each enabled thread. If shared capacity is insufficient, restrict the configuration or prove bounded service for a different sharing rule. | A continuously active peer cannot consume the oldest thread's last progress reservation. Include R1 recovery demand in the proof. |
| M2 · expansion count | For the indexed cases in §4, use the landed beat contract as the first comparison. Count positions by data uop and beats by index transport. Retain longer position streams as separate stress tests. | Decode, Rename, Dispatch, completion, W46 and Commit agree on the original instruction count, ordinal range, destination set and final event. |
| M4 · physical implementation | Start with one rotated head window and an independently scheduled narrow recovery read. Add a second recovery view only if contention warrants it. Use exact threshold crossing on a separate expiry plane. | Report simultaneous walks, prefix stalls, refill latency, multiple rows expiring together and the effect of additional stages on throughput. |
| L1 and Dec 31 item 14 · sizing | Generate a field inventory from enabled widths. Start with R8's direct stamps, then price any replacement metadata and readers. | Reconcile the two-bit MB discrepancy, derive every tag and selector at all three depths, and identify any feature whose state is outside the common slot. |

## 8. Decisions needed

1. **Recovery policy, only if progress cannot be guaranteed within the existing rules.** R1 demonstrates a dependency cycle. If reserving capacity or retaining a detached survivor suffices, keep the chosen ring policy. If the fix needs early removal of retained slots or changes preserved results, the owner must approve that change and its identity proof.
2. **Reachable irreversible store cuts.** If an interior cut after a grant is architecturally reachable and no exact continuation exists, decide where to defer that redirect or which grant becomes indivisible. First establish reachability. Do not reopen chunk-major ordering.
3. **Physical selection after measurement.** Keep the current baseline until the owner reviews the measured performance and area tradeoffs. No IPC threshold is implied.

**Implementation conformance.** Resolve the transport-to-position table with the landed beat contract, add the credit ledger and recovery bindings, implement the durable disposition and stamp readers, qualify all committed traffic and update the observation path. The four human rulings and LSQ-10 streaming decision need no repeat vote. Keep ROB-1 open.

**Limits.** Static review and independent arithmetic checks only. The counterexamples are specification traces. No Ratchet, RTL, co-simulation, synthesis or workload run was performed. Only this audit record was updated. No ADR, operative spec, source, index or queue edit, commit or push.

