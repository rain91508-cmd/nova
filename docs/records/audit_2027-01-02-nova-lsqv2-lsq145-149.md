---
kind: audit
date: 2027-01-02
topic: nova-lsqv2-revised-architecture
queue-id: none
blocks: [LSQv2, ROB, Commit, Dispatch, Rename, L1DCache, PL2]
supersedes: [audit_2027-01-02-nova-lsqv2-lsq141-144.md]
---

# LSQv2 independent audit after LSQ-145 through LSQ-149

**Decision — withhold functional sign-off.** The new head test, s1 replay settlement, scanner arithmetic and scoreboard-only wake direction are sound. The most important remaining problem is that the full-LRQ breaker can select an interior vector field and take precedence over the very restart that would protect its chunk. The restart also needs a consistent identity from dispatch to Commit. Both fixes can stay off the ordinary hit path.

Reviewed 2027-01-02 at local main and remote HEAD `f2b5a8890f913ee94ed6ab3cb2cc90628dbbf431`. Compared six block specs and ADR-0014 with `f879edd`. Checked the [previous report](audit_2027-01-02-nova-lsqv2-lsq141-144.md) at `e48c2c3` against the [landing record and author's arguments](landing_2027-01-02-lsqv2-lsq145-149-closure.md). This is a read-only specification audit under AGENTS.md and hw-dev hw-design-guidelines, spec-review and spec-land. No Ratchet implementation, RTL, cosimulation or physical results are used as evidence.

Line numbers refer to the pinned [block specifications](../spec/block/). LU, LRQ, MB, Parent, VLQ and PSQ denote LSQv2 LoadUnit, LoadQueueReplay, MergeBuffer, LSQParentCL, VirtualLoadQueue and PhysicalStoreQueue. A indicates a design choice. B indicates a correction within the existing ruling.

## Previous findings

| Landing | Verdict | Basis |
|---|---|---|
| LSQ-145 · device restart | Head predicate fixed. Integration incomplete | LU 143, 198 and Parent 26, 97, 271–275 supply an independent level trigger, a fourth non-training W8 kind and inclusive restart. The original base no longer has to come round again. See §§1–2. |
| LSQ-146 · replay pin | Functional correction accepted | LRQ 46, 305–307 release the actual first-pass or reissue bit on consumed scalar diversion and unsequenced vector park. Echo ownership survives. Same-edge squash owes no W53 for a released lane. See §3 for interface qualification. |
| LSQ-147 · scanner | Core mechanism accepted | LRQ 116, 309 and MB 184 include element-zero FOF, all fields of the faulting segment, four request classes at 2T, latched keys, fair bank service and a held replay loser. Current-row arithmetic and the 25-bit sum check out. See §4 for owner replacement and progress. |
| LSQ-147 · late FOF | Recycled-slot protection and terminal debit fixed. Tie case incomplete | MB 135, 159, 191–195 distinguish slot mutation from the logical terminal. An equal-index contender must be resolved before irreversible carrier selection. See §5. |
| LSQ-148 · IQ identity | Main producer paths fixed. Contradictory kill rows remain | Parent W15/W23 and 222, Block 477–478, 583–585, LU 141, 306, 314 and MB 71, 160, 173, 201 now support scoreboard-only vector wake. See §6. |
| LSQ-149 · VStd | Closed | VectorLSQ 129 distinguishes a killed group from a surviving group, clips the walk and retains idempotent debt and dispatch exclusion. See §7. |

## 1 · Blocking · A/B · A breaker can split the head vector chunk

[LRQ 273–283](../spec/block/LSQv2_LoadQueueReplay_SubBlock_Spec.md) selects an uncommitted side-effecting or blocking row outside the head. Its final exclusion is equality of the row's own rob_idx to rob_head. [Parent 273–275](../spec/block/LSQv2_LSQParentCL_SubBlock_Spec.md) gives breaker priority over vec_dev_restart and sets the breaker boundary to the victim's own ROB index. [ADR-0014 420–440, 470–494](../adr/ADR-0014-compact-banked-rob.md) clips RAR, RAW and vector device restarts. A generic breaker is absent from the list.

**Witness.** Hold the ROB at field 0 of a two-field segment. Field 1 hits a device mapping, parks under C_SO and becomes the pending restart. Its own ROB index differs from head. Fill the LRQ and maintain a refused generation on that thread for detection and recheck. Make field 1 the oldest eligible victim. It qualifies through the side-effect predicate, or the blocking class even if class 1 is interpreted as scalar-only. The breaker wins W8 and cuts at field 1. The pending hit is covered and cleared. Field 0 survives while its chunk partner is killed. The clean exit needs both fields and no suffix-continuation machinery exists. A fault-free execution has no trap exit to repair this. A similar interior cut is possible on a vector waiter before the instruction reaches head.

**Preferred correction.** All vector breaker victims must obey the same whole-unretired-instruction boundary. At the existing indexed candidate recheck read uop_idx, isvec and existing identity. If the head lies in the run and a device restart is eligible, merge the requests and issue one qualified inclusive restart. For a vector victim ahead of head, take an inclusive cut at the run base with correct recovery identity. Arm ordered retry for the applicable refetch, never for unrelated older work. Defer cuts crossing an irreversible chunk to the existing safe point. Cover breaker_pending and device pending with the actual accepted cut. Keep ordinary scalar breaker semantics.

A cheaper special case is to let an eligible device restart cover a conflicting younger breaker before presentation. This alone does not handle non-device vector victims. Simply excluding all vector rows can eliminate every victim of a full queue. Avoid that change without an independent progress proof. Reuse the registered victim path and one distance calculation outside the entry scan. Price any extra exceptional cycle against breaker throughput only.

**Verification.** Exercise the two-field witness, a vector waiter before head, a partial prefix after wrap, a repeated refusal, both threads blocked and a deferred cut during ELEM_COMMITTED. Require a reclaimed row, no orphan field, exactly one redirect per covered range and a fresh fs_idx on refetch.

## 2 · High · B · Close the W8 identity and acknowledgment path

**Missing source.** Block 76, 455, 472, 492 require a unique sre_id minted for each inserted load and carried with the ROB anchor. Block 562, VectorLSQ 55 and LU 72 omit it from execute_vec_load. LRQ 97 expects it at generation, LU 143 stores it at discovery and LU 98 still lists only RAR in violation_req. A first-pass vector hit cannot obtain an arbitrary dispatch-minted ID from an ordinal or a reused IQ index. This also affects vector RAW and RAR registrations.

Carry the dispatch ID through the beat-zero issue echo, generation context and existing LRQ uop field, and use the LRQ copy for reissue. Keep later index beats unchanged. If the ID is already an explicitly unique load tag, specify the minting equivalence once and prove the no-reuse interval through cancellation. Avoid a new VLQ read per lane. Update all W2 declarations and the LU-to-Parent request source. The field-width consequence is in §8.

**Detection versus cut.** W8 carries load_rob_idx and load_sre_id, with no uop_idx (Block 472, 829). Parent 273 requires Commit to subtract uop_idx. A field-1 detection behind field 0 has a different per-load ID from the actual cut. Mixing the head's ROB number and field 1's SRE violates I13. The author's fourth-kind encoding is sufficient to distinguish requests, but the kind alone does not supply the ordinal or the boundary's identity.

There is a low-cost simplification for **device restart**. For a live consecutive run with detected ordinal d and validated head distance h ≤ d, the original base is d−h positions at or behind the current head. The clipped cut is exactly the current head. Keep the matched detecting pair for stale-request validation, explicitly distinguish it from the architectural cut for this non-training kind, and recover the PC and VSTART at the qualified head. If I13 must apply literally, source the matched head pair from existing head custody and name that producer. Revalidate head membership and chunk safety at acceptance, especially after a refused presentation. This avoids a new W8 ordinal field for this case. A pre-head breaker still needs the base or an equivalent existing recovery lookup.

**Sticky arbitration.** One oldest tracker is sufficient when every serviced cut kills its younger discoveries. Preserve that invariant under backpressure. LU 143 updates oldest-wins on every hit, whereas Parent 266–275 promises a sticky presentation. An earlier sibling may classify while a later sibling's request awaits acknowledgment. Freeze the offered identity through acceptance, coalesce same-run discoveries under the same cut, and attribute an acknowledgment to the sampled request even if a breaker intervenes. Drop covered RAW/RAR and stale device requests using the actual squash interval. Define the producer of chunk_commit_in_progress and the same-edge exclusion against starting a clean chunk exit. An already accepted interrupt or redirect must not arm retry for a different refetch.

**Check.** Vary SRE independently of ROB and VLQ position. Delay ack, inject another field, then a breaker and a covering squash. Validate the observed pair, the recovered PC and preserved committed_vec_vstart, one accepted restart, zero training and no stale retry flag.

## 3 · Medium · B · Make W35's three cases executable

LRQ 46 and 307 correct the original leak. A replay hit after C_TM now clears pass_in_flight, preserves outstanding echoes and releases the lane. Subsequent kill need not manufacture W53. Retain that order. LRQ 35, 93, 103–104, 305 still omit some s1 pass clears or cause/blocking writes. Bring them into line with the operative rule.

Parent 127 and LRQ 46 carry translation fields and memory_type. The listed payload does not distinguish a speculative vector translation from the sequencer's PREVAL translation. LU 172 explicitly pre-translates fields in PREVAL with PA suppressed. It is essential that such a hit cannot create a fresh device restart. ELEM_COMMITTED is already too late to disambiguate that translation.

**Fix.** Specify that PREVAL hits write only the sequencer's PA pair and issue no ordinary W35 park, or qualify the existing s1 write with a lane-local normal-pass enable. Use the same qualified predicate for the restart tracker. Test retry-mode PREVAL, field crossing into a second page, ordinary unsequenced hit and scalar NC LR. On actual scalar diversion or speculative device park the old pass must be settled exactly once. Confirm same-edge kill plus late echo. No new address port is justified.

## 4 · High · B · Keep scanner results attached to the requesting fault

[LRQ 116, 309](../spec/block/LSQv2_LoadQueueReplay_SubBlock_Spec.md) correctly sample the current row after events and subtract terminal events for already visited positions, including while the bank stalls. [MB 184](../spec/block/LSQv2_MergeBuffer_SubBlock_Spec.md) now checks through the final field of a segment. That catches the prior field-0 element-7 fault with a field-1 element-3 retry.

**Remaining gap.** MB 100 permits an older faulting instruction A to displace younger B's detail. Suppose the scanner has already accepted B, and A has a higher numerical fault element. This need not be a lower fault of B, a cut or a full squash. B's scan can finish with zero while A has a live older retry. The scanner latches the right key, but publication is not explicitly conditioned on the still-current requester. Consuming a thread-level zero for A is unsafe. A second ambiguity is a nonzero trap result followed by the last terminal event while the scanner serves the other thread. Clearing the scanner on publish must not lose the wake that requests another pass.

**Fix.** Return the latched mode, tid, fs_idx and bound with result-valid. Accept only against the still-held request and unchanged frontier. Withdraw or invalidate on detail displacement, changed bound, owner release, cut or same-edge replacement. Prevent old results surviving fs_idx reuse. Keep an unsatisfied trap request level-active until a matching zero is accepted. The simplest fallback is round-robin recheck of any unresolved owner. To avoid continuous scans, reuse a per-owner needs-check bit set on qualifying terminals while waiting, with terminal-set winning a coincident clear. Specify that frozen generation means all active lower work has been issued or resolved and the remaining affected generators are closed. An empty LRQ cannot prove absence of unborn work.

**Cost and checks.** Use direct comparison against existing held control, outside the replay winner path. No new row field. Test A displacing B on the last scan step, withdrawal during denial, nonzero publish followed by a terminal while another thread scans, and a fresh cut concurrent with publication. The quoted 120 cycles is a bound for an uninterrupted 60-row sweep with alternate grants, excluding owner arbitration, new cuts and waiting for real memory progress.

## 5 · High · B · Resolve equal-element fields before dropping a suffix

MB 135 tests slot validity and owner identity. MB 139 masks data at and beyond the truncation index. MB 159 now separately debits an excluded terminal through the original LRQ fs_idx. That is the right separation. However, a live slot with a matching owner passes the identity filter even for an excluded return. MB 195's first sentence still holds all slots until every fault-capable retry settles. Its subsequent late-discard rule assumes that a slot can leave earlier. LU 232 and 298 also presume a live target for every fault.

**Witness.** In a two-field FOF, field 1 faults first at active element e > 0. All active bytes below e have arrived in both fields. Field 0's access at e is unresolved. MB 159 attaches “no unresolved lower-field equal-index contender” to non-carrier release. Field 0 itself has no lower field. The prospective carrier is field 1. If the group transfers before the late field-0 fault, the returned fault can fail the recycled-slot check and only decrement the count. MB 192 requires field 0 to win that tie, and MB 195 disallows later carrier mutation. The final count protects fire but cannot correct which record was enqueued. This is an ambiguity in the proof of field_ready_mask, even when the numeric VL would be identical.

**Fix.** Define readiness for the whole candidate chunk against the **winning** pair (element, field). Require active bytes below the element and resolution at the element for fields earlier than the proposed winner, before any release that could destroy the evidence. Use existing byte coverage and fault latches while the slots are resident. If the field evidence is insufficient, reuse the exceptional scanner over earlier fields of the same chunk before carrier transfer. A conservative wait for those fields is cheaper than a second carrier. For a matching live owner, classify an excluded suffix before fault-detail or VRF mutation. For a retired or reused slot drop on the identity check first. Both forms still settle the original live obligation once. Scope MB 195 and LU's live-target assertion to returns that can still change disposition.

Test field 1 first, field 0 first, both in one cycle, late data instead of a fault, and a wholly truncated later sibling after slot reuse. Require the correct carrier, no stale write, one terminal debit and exactly one VL update. For trap-class equal faults, apply the same deterministic comparison to FaultInfo selection at MB 100, 180 so the reported field and detail agree.

## 6 · Medium · B · Remove residual vector compensation instructions

The author's scoreboard-only baseline now reaches the main completion and squash producers. The earlier alias is eliminated if those rules govern. LU 75 still requires vector kill compensation conditional on deleted uop_early_fired and mentions a removed MB drop-naming input. LU 103 and LRQ 259 also read the deleted flag. LU 164 still ends coalescer lifetime at early-pair settlement. These statements cannot all describe the new machine. This is a contract inconsistency, not evidence that the implemented mask misfires.

**Fix.** Delete vector IQ compensation and early tracking at those sites. Keep W53 for every held killed pass, including vector passes. Keep scalar and split compensation and the store W19b residence rules. Retain only the vector state needed until its named completion or squash. LU 159 still puts cluster_id and iq_local_id on all generation elements despite LU 141 removing their vector storage. Mark the pair scalar-only or unused for vector rows at LRQ 44, 99 and kill notification. Check a reused IQ index during late vector kill, below-vstart completion, no-access completion and simultaneous scalar compensation.

I agree with deferring destination-tagged speculative wake. The author's one-to-two-cycle estimate is a hypothesis. Independent vector throughput and dependent load-to-use latency need separate measurements. Instrument last required VRF write, MB queue acceptance, scoreboard set and consumer operand read under free and congested WB. Keep the ordinary scalar s4 bypass and cache-only refusal ownership unchanged.

## 7 · Store progress and ROB fit

**VStd and PSQ.** VectorLSQ 129 closes the interrupted-refund case. If G survives, clip to the new frontier and retain the claim hold through both sweep completion and reacquisition. If G dies, tag-qualified squash refunds supersede the walk. Require no refund from a stale wrapped tag. A cursor already past the clipped frontier should finish immediately. Keep older prerequisites eligible and check both SMT heads with pending drain.

PSQ 41, 48, 291, 382 still support a global ledger. Fresh placement falls back to either bank. Placement fixes all subsequent bank demand. Debit fixed uses first, grant a pair against its complete bank histogram or neither half, and bound fresh requests by the sum of min(free rows, remaining ports). Keep identical-winner broadcast, contested-service aging and pre-pin C_PSQ_BANK retry. Banking reduces local port complexity while leaving placement flexible. It cannot make three distinct winners in one bank conflict-free. No per-bank reservation ledger is warranted.

**ROB.** [ADR-0011 22–33](../adr/ADR-0011-per-uop-rob.md) and [ADR-0014 420–440, 470–496, 550–564](../adr/ADR-0014-compact-banked-rob.md) fit data-uop allocation, local index beats, head-authorized elements, precise VSTART and W46 custody. The amended restart source list explicitly includes single-uop device loads. Preserve sparse nine-bit stamp and pending ownership through refusal. Compatibility remains conditional on the breaker boundary and request identity in §§1–2. No dense ROB enlargement follows from these findings.

## 8 · Hardware cost and optimization priorities

**Scanner.** I reproduce the author's 2T parity sum. Cursor including IDLE 6 + subtotal 6 + mode 1 + tid 1 + fs_idx 5 + bound 3 + request turn 2 + bank turn 1 = **25 bits**. At 1T with implicit tid and a one-bit mode turn this is 23. Use cursor code LRQSize and width ceil(log2(LRQSize+1)), including at minimal and scaled sizes. A literal code 60 is not portable. The +10 is relative to the earlier 15-bit approximation. Relative to the prior enumerated 18-bit 2T fields the change is +7. Neither comparison includes any extra result buffering.

**Tracker.** LU 143's estimate of 18 bits per thread lacks a stated SRE width. The actual formula is 1 + ROBIdxW + ceil(log2(MaxDataUops)) + SreIdW. With the ten-bit ROB example in LU 134 and eight data uops, 18 leaves only four SRE bits. Block 492 requires uniqueness among live loads. Four bits cannot name a seventeenth live load. If the 120-position parity VLQ can fill with simultaneously live loads, uniqueness alone needs seven bits at 1T or six per thread at 2T, before epoch protection. Under those assumptions the tracker is at least 21 or 20 bits per thread. Use the actual dispatch ID width and live bound. Do not introduce a 16-load throttle.

**Whole delta.** With 20 bits per thread, +7 scanner bits and 120 physically present early flags removed, the illustrated 2T change is 40 + 7 − 120 = **−73 logical bits**, before new identity routes, owner holds or any additional savings. The sign is conditional. The optional 1,320 bits assumes 120 independent 11-bit IQ copies really existed and were otherwise unused. If the new SRE propagation needs part of that space, charge it. A previous estimate of already dead state cannot establish physical savings.

| Priority | Suggested implementation | Cost and timing guard |
|---|---|---|
| 1 | Use the now-unused vector IQ routing lanes for dispatch-minted SRE after their final IQ consumer, if the width fits. Leave scalar routing unchanged. | Reuse the LRQ's existing SRE field. No dual-purpose value may be read as both identities. Prefer a static payload projection to a new mux on s4. |
| 2 | Keep one registered pending device candidate per thread. Compare existing candidate plus up to three lane hits using precomputed age and qualify the head test from registered state. | No per-row subtraction. If SRE is wide, retaining a six-bit pinned LRQ index instead can save SreIdW−6 bits per thread, but only if an exceptional indexed read is available before W8 presentation. Prefer the direct copy for a small gain. |
| 3 | Gate the wide coalescer operands and plans after accepted close and last sequencer/index use. Keep recovery and owner state live. | Avoid a shared pool until active lifetimes and oldest-owner progress are measured. Retain the six-bit parity VLQ birth and return counts across repeated AMO re-promotion. |
| 4 | Keep narrow owner checks and enables separate from data. Qualify commit-mark comparison activity with actual scalar diversion. | MB 113–129 still budgets 79 × 3 = 237 hot wires and 4,294/4,321 logical bits at 1T/2T parity. A scanner or W35 park write must not imply another full payload port. Use existing indexed decode and explicit conflicting-write priority. |
| 5 | Preserve the three simultaneous forwarding searches and exact verification. Gate invalid predicate rows and inactive hash inputs. | PSQ has 3 × (64 entries + 64 beat records) = 384 first-stage predicates. Two 32×128 data banks at 2R3W expose 256 read and 384 write bits per bank. Segment writes locally. Four 2W banks provide eight opportunities for six sources and increase steering. |

**Port and path audit.** LRQ 100–102 can expose three 150-bit replay addresses plus three 64-bit routes. Keep scanner requests narrow. A translation-write split from 315 to 123 wires is attractive only if VA is already available at birth. Three colocated 64-bit VAs, 48-bit maps and 64-bit routes would move 528 bits before identity. W35 now also sets cause and blocking on parks. Derive these locally, avoid three extra wide row writes, and explicitly resolve overlap with W6b, wake and squash.

LU 158's high tier leaves roughly 5–8 usable FO4 under the guideline. A balanced 32:1 flop mux alone estimates about 10. A small array near 5 and another selector near 2 leave little wire margin. Register exceptional arbitration and indexed rechecks. Avoid a same-cycle three-lane age reduction followed by ROB subtraction, global W8 arbitration and Commit redirect. A rare extra control cycle is preferable to a common s1 stall. Verify conflict-free hit bandwidth, replay and route arbitration, three concurrent device discoveries, WB refusal and back-to-back vector dependence before claiming no performance loss.

## 9 · Bounded checks and release criteria

I ran independent Python enumerations against abstract invariants. They do not exercise the design's actual redirect or handshake logic.

| Check | Method and result |
|---|---|
| Device eligibility | Rings of 8 and 16 positions, every base, run length 1…8, detecting ordinal and head position. In all **2,880** in-prefix cases the forward-distance test admitted exactly the head positions from base through detector and the clipped target equaled head. **2,016** of those heads differed from base. Assumes a live contiguous run and a legal chunk cut. |
| Scanner | Four rows, independently zero or one bank denial before each read. Each row absent, surviving or terminating in one sweep cycle, excluding more than three terminals per cycle. Post-event sample plus subtraction for earlier rows matched the final live count in **71,624** schedules, with no new owner births. |
| VStd sweep | G takes 2…8, Y ranges from zero to 8−G younger promises. Vary already swept prefix and surviving prefix independently. First refunds plus outstanding killed suffix plus outstanding surviving prefix returned exactly Y in **336** cases. Assumes qualified tags and no new younger claim. |
| PSQ | Vary free rows clipped to P and fixed use independently from 0…P for each bank. Enumerate placements z satisfying z ≤ free and z + fixed ≤ P for 0…6 requests. Residual capacity matched all **1,792** two-bank P=3 and **45,927** four-bank P=2 cases. |
| Sibling masks and W46 | For totals 1…8, all **4,096** mask and suffix-cut cases preserved prefix settlement. For 1 ≤ exited E ≤ allocated A ≤ total T ≤ 8 and 0 ≤ granted G ≤ A−E, min(T−E,A−E)−G = A−E−G in **330** cases. |

**Release order.** First demonstrate the full-queue segment collision and correct W8 identity across refusal. Then require a stable scanner result under owner displacement, deterministic carrier and fault detail under reordered fields, and zero vector IQ effects after free. Retain all qualification cases from the landing. The [queue](../queue.md) still marks LSQ-145 through LSQ-149 open at lines 392–396. That tracking label is independent of these technical findings. Only this audit record was added.
