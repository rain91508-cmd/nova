# A decoded trace cache alongside Nova Fetch and Decode

**Historical study.** The [accepted design](trace-cache-grill.md) and [implementation plan](2026-12-30-paired-frontend-trace-implementation.md) supersede the initial recommendations below. The results retain their original assumptions.

**Recommendation.** Prototype consecutive checkpoint saves in Rename first. Use Nova's planned banked Fetch as the comparison for a trace cache. For a trace experiment, build a small cache of **two complete fetch targets in execution order, up to eight decoded instructions, crossing a taken direct branch**. A hit can replace two ordinary assembly walks and static decode. On a miss the existing Fetch and Decode pipeline keeps running. Both paths use the same prediction, recovery and Rename machinery. The trace is a delivery unit. Each instruction still allocates its own ROB entry and can fault or recover individually.

This is a design study against `87f1b26`. The [model](trace_delivery.py), [directed tests](test_trace_delivery.py) and [results](trace_delivery.csv) accompany it. The Rust processor and normative specifications are unchanged. The target is 8–10 FO4 per stage including registers.

## Why the order matters

A trace can deliver eight lanes while Rename accepts only three. For example, take this RV64 stream with no straddles. A is at 0x1000, 0x1004 and 0x1008. The third instruction is a taken BEQ to 0x1060. B runs from 0x1060 through 0x1070 and ends in another taken branch. Both targets fit their respective 32-byte windows. A trace stores the three A templates then the five B templates in one row. The dynamic branch predictions and BB rows come from this execution.

| Rename policy, initially idle save port | First cycle | Second cycle | Third cycle |
|---|---|---|---|
| Current checkpoint stop and pending interlock | A1–A3 | B1–B4 | B5 |
| Allow consecutive saves, retain bundle stop | A1–A3 | B1–B5 | — |
| One checkpoint anywhere in a bundle | A1–A3 and B1–B4 | B5 | — |
| Two checkpoint positions | All eight | — | — |

Assume queued instructions, sufficient resources and both branches triggering checkpoints. Consecutive saves and one prefix snapshot each require at most one save per cycle. The middle-of-bundle option also admits useful instructions after a branch, especially when the next branch is far away.

[Decode](../../src/cl/decode.rs) derives conditional and jump classes in `populate_d_fields`. [The DR template](../../src/cl/types.rs) defaults `branch_confidence_high` to false and the current producer leaves it there. [Rename](../../src/cl/rename.rs#L945) stops on the first checkpoint trigger. The local name `is_ind_br` tests `OPCLASS_DIRECT_BRANCH`, which includes direct jumps and indirect jumps. The following cycle can accept ordinary instructions up to the next trigger while a save is pending. [RenameMap](../../src/cl/rename_map.rs#L794) applies the bundle before snapshotting. Removing the stop alone would save younger mappings in the older branch's checkpoint. [The existing test](../../tests/rename.rs#L204) explicitly expects this stop.

## Results from nine Spike commit streams

I replayed 583,277 instructions from the same benchmark binaries and region definition as the [BAC study](bac-fetch-correction.md#trace-experiment). Values below are **modeled instructions admitted to Dispatch per cycle**, ending at IQ insertion. They exclude execution dependencies, incorrect predictions, real cache latency and retirement. They cannot predict Nova IPC or frequency. Rows use the same correct-path prediction groups. Scalar and banked refer to instruction service width.

| Kernel | Current rules, scalar | Consecutive saves, scalar | One prefix, scalar | Two prefixes, scalar | Two prefixes + trace | Two prefixes + banked | Two prefixes + banked + trace |
|---|---:|---:|---:|---:|---:|---:|---:|
| Dhrystone | 3.04 | 4.14 | 4.22 | 4.22 | 4.53 | 4.68 | 4.68 |
| median | 1.44 | 2.88 | 2.88 | 3.20 | 3.65 | 3.65 | 3.65 |
| memcpy | 3.66 | 3.66 | 3.66 | 3.67 | 3.67 | 3.67 | 3.67 |
| multiply | 3.83 | 4.66 | 4.66 | 4.66 | 4.66 | 4.66 | 4.66 |
| qsort | 1.57 | 3.08 | 3.12 | 4.04 | 4.22 | 4.22 | 4.22 |
| rsort | 4.77 | 4.91 | 4.91 | 4.91 | 4.93 | 4.92 | 4.93 |
| spmv | 3.95 | 4.72 | 4.80 | 4.80 | 4.80 | 5.00 | 5.00 |
| towers | 3.89 | 4.50 | 4.66 | 4.70 | 4.74 | 4.74 | 4.74 |
| vvadd | 3.97 | 7.85 | 7.88 | 7.88 | 7.88 | 7.88 | 7.88 |
| Total instructions / total cycles | **2.84** | **4.07** | **4.12** | **4.40** | **4.58** | **4.64** | **4.64** |

- **Where gains disappear.** Without downstream limits the modeled trace path cuts scalar service from 130,338 to 125,157 cycles. With current checkpoint rules the four source configurations all take 205,659 cycles through Dispatch, identical per kernel. One pipelined save per cycle with the existing bundle stop takes 143,293 scalar cycles. That large difference is a reason to measure the interlock in Nova. It assumes unlimited free checkpoints, which can substantially overstate the benefit.
- **Coverage matters more than capacity here.** The 64-entry cache supplies 5,181 traces covering 29,332 instructions (5.03%) in the frontend-only run. Sixteen and 256 entries give the same hit count. Median reaches 18.81% instruction coverage. Three kernels see zero. Without paired prediction, 4,609 hits remain because long windows can build a backlog. A steady stream of short FTs still requires two predictions per cycle to sustain one two-FT hit per cycle.
- **Keep both paths active.** The zero-switch-cost run has 9,734 transitions. Charging one cycle per change and rescheduling the queue increases frontend service to 134,710 cycles, worse than scalar. Dhrystone alternates almost every hit. A serial lookup before starting Fetch is a poor starting point.
- **Compare against the stronger design.** With two prefixes, trace plus scalar saves 5,056 of 132,464 Dispatch cycles. Adding traces to banked service saves only 41 of 125,676, all in rsort. With one prefix, greedy trace selection actually costs 498 cycles versus banked on Dhrystone. Changing packet boundaries changes downstream grouping. Prefer an ordinary ready pair on a tie when optimizing throughput. Re-evaluate on larger programs with real misses before funding a separate hit path.

## How the paths fit together

[Today's parameters](../../src/cl/params.rs) provide one FT per cycle, eight FTQ slots, eight PDB slots, two assembly stages, and eight instruction lanes. [FE-1 through FE-5](../queue.md#two-taken-frontend) describe a wider configuration still open for implementation. The [frontend spec](../spec/block/Frontend_Block_Spec.md#2-parameters-and-configuration) separates two-FT prediction from dual Fetch. Five-stage paired prediction needs at least 16 FTQ entries. The trace path needs two ordered FT identities per accepted hit even with one ordinary I-cache request port. It can consume adjacent FTs from different prediction groups.

```text
             BACv2 / BPU → FTQ (sole prediction and BB owner)
                                │ ordered tokens A, B
                  ┌─────────────┴──────────────────────┐
                  │                                    │
       normal Fetch requests                   trace tag + data read
       ICache / ITLB → PDB                     path and access checks
                  │                                    │
                  └── oldest-ready source selection ───┘
                                │
                 ordinary AB walk  OR  packed trace lanes
                                │ one ordered enqueue
                     Fetch queue → registered FD → PB
                                │
              static decode OR expand cached template per lane
                                │
               shared continuity, corrections, split, NOP logic
                                │
                     DR → Rename → Dispatch → IQ / LSQ
```

**One producer owns each FT.** Add the selector inside Fetch. Keep the [existing wiring](../../src/cl/frontend.rs#L655), queue order, registered FD boundary and single Decode caller to Rename. The selector replaces assembly work on a hit. The queue carries an optional template per lane. Decode bypasses `populate_d_fields` for those lanes and still runs the common dynamic logic. This keeps a slow older vector split ahead of a young hit. It also permits a drain containing the end of a trace followed by ordinary instructions. A second direct writer into DR would need separate age arbitration against FQ, the registered request, PB and the split FSM. The first design preserves those queue delays. Its bandwidth gains come from packing two FTs together. Any latency reduction from skipping queues would require a separately measured bypass.

### Implement in two steps

1. **Validate using returned bytes.** On the current scalar implementation, probe ahead by FT start PC. Use the normal PDB, pop and AB0/AB1 fill rules. At the walk boundary require two untouched, consecutive stages, both fault-free, with valid final stamps. Compare every covered instruction byte with the cached words, including compressed lengths. Precompute comparisons before the selection edge. If the result is absent, late or mismatched, allow the normal AB0 walk immediately. On a hit consume both stages atomically in a new two-stage retirement case, subject to FQ credits. This exercises real cross-branch delivery and static decode bypass. It still reads the I-cache and is limited to one FT fill per cycle on average. Do not wait for AB1 solely for a possible hit.
2. **Bypass instruction data on qualified hits.** Add a new I-side validation response, a two-token FTQ consume operation, and a trace result destination alongside ordinary AB fills. Match the oldest unconsumed pair before releasing either to AB. The existing [FTQ contract](../spec/block/FTQ_Block_Spec.md#33a-confirmation-and-pop-width) requires data or fault and an assembly slot. Explicitly extend it to accept a validated trace and reserved delivery space as an alternative. Current Rust [FTQ](../../src/cl/ftq.rs) has a single pending pop. Two calls in one tick cannot implement this. Keep one pop transaction with count two and per-lane identities, or stay with step 1.

For step 2, launch tag lookup from the request cursor in parallel with normal requests. Carry the FT token (thread, slot, generation) and front-end epoch with every result. Reserve a descriptor in program order for each FT, reusing the PDB ledger. Provisional entries may start lookups. Only confirmed entries with real rows may transfer. An earlier candidate can record a tentative pair but cannot consume either FT. A late confirmation can change the path and invalidate that candidate. Use a registered view of the confirmed heads and match its tokens again on acceptance.

A trace can enter the ordered delivery queue only after all older AB work has entered it. To avoid an empty-stage cycle, permit an older AB walk to finish while a validated pair transfers into a registered holding slot behind it. The slot replaces the two AB destinations for those FTs. No younger AB work may overtake it. Use two elastic result slots to permit simultaneous consume and refill. Slow fills may continue behind a held trace with explicit age order. Simpler first hardware can serialize the transition and measure the penalty above. No grant depends on waiting for the trace lookup. On a tie with an ordinary ready pair, favor ordinary delivery unless targeting decode energy.

| Event | Action on the acceptance edge |
|---|---|
| Complete hit and resources | Reserve all lanes or one entire result slot. Atomically consume A and B once. Copy the final stamps and immutable templates. Use the two ledger reservations. |
| Miss, path mismatch, missing B, access check unavailable, or trace resource refusal | Let ordinary Fetch own the oldest eligible FT. Cancel the overlapping trace candidate. Keep B for normal processing or a new lookup with its successor. Never wait for an optional fill. |
| Accepted request loses to trace | Retain its transaction ID as Discarded until the reply drains. Free unsent reservations, consume already buffered results exactly once. If the ordinary response contains a fault, force the ordinary path. |
| Blocked output | Hold owner, ordered payload and mask stable. Advance only on acceptance. Reserve the full trace on enqueue. A subsequent queue drain may consume a prefix. |
| Redirect, fence, interrupt or trap | Apply the existing priorities before publication. Kill affected reservations, stale candidates and held beats. Preserve an older surviving prefix. Drain old replies before reusing tags. |

Avoid turning two live I-side requests into two discarded transactions on every hit. In the first racing version count discarded slots and requests. A later version may suppress the data array after an early tag indication while continuing translation and physical tag checks. Keep a reserved demand slot and resume the same request on validation failure. Measure this miss cost separately. A single validation port servicing one FT per cycle remains a throughput limit.

### Implementation boundaries in Rust

| Site | Proposed change |
|---|---|
| [types.rs](../../src/cl/types.rs) and [frontend.rs](../../src/cl/frontend.rs) | Add a parameter defaulting off. Define a static lane template and a per-lane valid bit on the FQ/FD/PB record. Bind a separate trace store and fill controller. With the parameter off, preserve the original schedule. |
| [fetch.rs](../../src/cl/fetch.rs#L823) | Probe alongside request issue. Resolve step 1 before ordinary candidate walking. Add explicit consumption of two stages, then refill in order. Use the existing held drain and sequence stamping. Refuse a trace if the previous FT already consumed the first halfword in AB0. |
| [decode.rs](../../src/cl/decode.rs#L1580) | Implement a pure template expansion returning the same instruction and optional branch flags as static decode. For shadow runs compare both outputs field by field. Use the current instruction as the source of every dynamic field. Hold the template through PB retries. |
| [rob.rs](../../src/cl/rob.rs#L76) and [commit.rs](../../src/cl/commit.rs) | Tap the successfully retired prefix, including both halves of any eight-wide beat. Reject split-uop groups. Attach the original fetch generation, carry code provenance for step 2, and discard the candidate on any missing record. |
| [ftq.rs](../../src/cl/ftq.rs) and [icache_v2.rs](../../src/cl/icache_v2.rs) | Step 2 adds a confirmed prefix view, atomic pair consumption, ordered cursor accounting and fresh validation. The ordinary response and validation must share the same transaction lifecycle. |

For step 2, use the request cursor to allocate one ledger entry for each observed token. It advances exactly once per reservation. A pair grant requires both entries to exist. It removes them from the ordered ledger without advancing the cursor again. Outstanding discarded replies retain their transaction storage outside the ordered list. This distinction prevents skipping the FT immediately after B.

### Trace format and fill

Use two ways indexed by `((A.pc >> 1) XOR (A.pc >> 6)) & (sets-1)`. Both ways may hold different paths from the same start. Sweep 8, 32 and 128 sets. Keep exact tags. A hash is only an index. For a first implementation use one read per cycle, read priority, a small best-effort fill buffer and invalid-first then LRU replacement. Probe the head of a possible pair. Sustaining an overlapping candidate for every FT in dual mode would require two reads or banking. Drop the younger lookup on conflict and count missed opportunities.

| Storage | Contents |
|---|---|
| Directory | Valid, full A start and B start, context/code generation, both exclusive ends or offsets, per-FT control member masks, terminal slots/kinds, target-valid bits and direct targets, A count, total count, replacement and integrity metadata |
| Payload | Up to eight packed scalar templates in execution order. Each has A/B selection, halfword offset, length, original word, op class, architectural integer source/destination indices and enables, static memory and control flags. Retain enough information to reconstruct Decode branch flags. |
| Transient lookup | Both live tokens, speculation generation, access evidence for each window, candidate way/version, reserved output slot. Copy data before releasing the way or check its version again. |
| Recreated per execution | PC, thread, current BB index, prediction and target validity, fetch timing and debug sequence. Rename and the ROB allocate all physical destinations, dependencies, checkpoint IDs, ROB tags and allocation positions afresh. |

A sizing allowance of 96 bits per scalar lane plus 384 bits per directory row gives 1,152 bits per trace. This is **2.25 KiB at 16 entries or 9 KiB at 64**, excluding ECC, ports, fill storage, pipeline registers, queue sidebands and access-validation metadata. A packed page offset can replace B's full PC under the same-page rule. Layout and SRAM timing need implementation. Store a 4-bit slot plus window base to reconstruct a PC by concatenation. Keep target sums from fill and compare them to current predictions. Do not put a new 64-bit adder in front of the queue.

**First admission policy.** A ends in a direct taken transfer to a nonsequential B. B ends at a direct taken exit or a complete sequential window end. Allow at most one conditional per FT and one direct call per pair when normal RAS handling is active. Require one 4 KiB virtual page, no split and two complete FTs. Admit decoded scalar integer, direct control and ordinary integer load/store instructions only. Reject faults, absorbed NOPs, hints, illegal encodings, serialization, system and fence operations, atomics, floating point, vector and indirect control. Rejection is an ordinary miss. Preserve exact start, last-halfword membership, lengths and terminal position. Validate every participating predicted control, including not-taken members, against decoded facts. A stale exit in the middle of a 32-bit instruction must reach [boundary replay](../adr/ADR-0004-frontend-boundary-replay.md). Target zero is valid when the valid bit is set.

**Build off the critical path.** Use a small circular FIFO of committed instruction records. [ROBEntry](../../src/cl/rob.rs#L76) already stores PC, word, length, branch type, generation and micro-op information. Capture retired records before ROB release, in order, only for successful architectural completions. Add a compact FT-start/end marker or reconstruct windows from retired PCs, length and actual control outcomes. Carry explicit resolved taken/target information for conditional branches to the same sequential address. A next-PC comparison alone is ambiguous. Break formation on gaps, interrupts, traps, redirects across a discontinuity, excluded operations, generation changes or FIFO overflow. Never bridge a dropped record. A flush may discard incomplete work freely.

Build the most recent two complete adjacent FTs and slide by one FT after each attempt. Decode the retained words with shared pure logic off the demand path. An alternative is a small Decode candidate buffer qualified at Commit with bounded ROB tags. The retirement version avoids carrying speculative templates but needs a decode resource. Budget an eight-record input latch, two candidate windows and one template lane per idle cycle for a low-cost trial. Drop excess candidates, measure fill lag and lost coverage. The model below has no fill-port contention. Avoid recurrent fills for a resident path by coalescing duplicates. Install atomically with valid last. A redirect never supplies predictor training from a trace hit.

### Access, speculation and exceptions

[ICache](../spec/block/ICache_Block_Spec.md) requires fresh execution permission. A virtual tag or a page-generation comparison alone cannot authorize a hit. For the data-bypass version, make the trace inclusive of the backing I-cache lines. Return both physical line identities, execute and access-protection results, residency and line versions from the I-side. Check each window independently, even for a shared translation. Restrict hits to ordinary cacheable executable memory. Each fill needs the original line identities and versions captured with instruction bytes and carried to the builder. Reject changed versions and aliases to different physical lines. These fields and ports are proposed additions. Until available, retain the byte-validated version.

Increment line versions on invalidation, eviction, replacement or relevant coherent write. Revalidate or cancel racing hits and fills before reuse. On reset, FENCE.I, relevant I-side flushes, translation fences, privilege, guest, mapping, protection or ISA-context changes, close admission, clear valid bits, kill stale candidates and prevent pre-change fills from installing. Include trace cleanup in flush completion. Drain live references before wrapping generations. Respect the platform's instruction synchronization and remote-hart protocol per [RISC-V Zifencei](https://docs.riscv.org/reference/isa/unpriv/zifencei.html). A cache entry cannot manufacture a fault or mask a required translation side effect. On uncertainty use normal requests.

For every hit, use A's current stamp for A lanes and B's for B lanes. Keep normal BPU history, row reuse, RAS and resolve-time update behavior. A and B need valid rows but row IDs need not differ. The trace has no authority to predict B early. A provisional override may annul B alone. A confirmed pair can still be wrong at execution. Normal recovery restores the branch checkpoint and squashes the younger suffix including any trace data in flight. Preserve Fetch resteer handling on the slow path and Decode's continuity check before its early corrections on both. [ADR-0009](../adr/ADR-0009-frontend-early-confirmation.md) governs confirmation. Use bounded tags for hardware ordering per [ADR-0005](../adr/ADR-0005-hw-ordering-tag-and-debug-seqnum.md). Keep the debug sequence counter at accepted FQ drain and preserve Decode's split offset.

### Timing at 8–10 FO4

The [Nova timing study](../records/analysis_2026-12-27-timing-findings-fo4.md) leaves roughly 5–8 FO4 of logic. A serialized small RAM read (~5), 64-bit equality (~7), way mux (~2) and source mux (~2) already cost ~16 before routing or setup. Use independent registered stages, ideally overlapping early FTQ lookup with translation and final prediction.

| Stage | Work between registers | Main concern |
|---|---|---|
| T0 | Hash two PC slices and launch directory access | Keep FTQ pointer traversal out of this path |
| T1 | Read both small tag ways and optionally both data ways in parallel | ~5 FO4 for a small RAM is a heuristic. A wide macro can dominate. |
| T2 | Compare exact tag and path fields in parallel with access checks | ~7 FO4 for full equality. At the tighter target use partial equality trees with a registered reduction. |
| T3 | Reduce match bits, select way and register the packed result | Split reduction from selection if necessary. Reading only the winning way saves energy at extra latency. |
| T4 | Recheck ownership, epochs and reserved credits, then select the ready source | Precompute comparisons and grants. Keep only a final kill gate and 2:1 select on the payload. |

This is a lookup schedule, not a guaranteed five-cycle hit. Byte comparison in step 1 may need another registered reduction after data arrival. Missing the ordinary walk deadline forfeits that lookup. Model the fraction of ready hits, extra redirect-to-first-DR cycles, dual-way energy and fill conflicts. At 8 FO4, synthesis may require more cuts. A multi-cycle read can maintain throughput only with sufficient pipelining or banks.

## Other changes to improve Dispatch

1. **Consecutive saves.** Keep the C5 stop. Replace the blanket pending-save conflict with an explicit save acceptance and reservation protocol. [RenameMap](../../src/cl/rename_map.rs#L525) and [ROB](../../src/cl/rob.rs#L939) already have one pending save each. Require both plus a non-boot free slot before accepting the triggering lane. Save only for an accepted ROB and Dispatch prefix. Mask reserved slots until visible, pair map and allocation metadata atomically and handle a redirect to a still-pending save by forwarding it or stalling restore. Preserve interval, forced and serialize triggers. Check whether the current one-edge save already completes before the next Rename call. Avoid a new queue if that is sufficient. Test back-to-back branches, zero free slots, simultaneous retire/reallocate, squash and ROB wrap.
2. **One prefix snapshot.** Compute the first trigger and cap acceptance before the second. Apply all accepted destinations to the live map. For each checkpointed register take the youngest write at or before the trigger, else the old value. An implementation can snapshot the pre-bundle map plus a masked list of up to 16 destination updates and apply that list at restore. Preserve the branch's own link register. Record the precise triggering ROB tag and allocation number. Track the interval since that lane, including younger accepted instructions. Price restore latency against duplicating map write networks. Two prefixes need two reserved IDs, two ROB marks and two recoverable states. Explore sharing a base plus two cut positions with separate lifetimes. Avoid saving two full maps before measuring pressure on the existing 47 slots including boot.
3. **Selective checkpointing.** Distinguish direct JAL/C.J from indirect JALR/C.JR in the trigger policy. The isolated model falls from 200,473 to 174,955 cycles when suppressing only direct jump/call triggers. A high-confidence conditional policy also needs live confidence from the predictor. First prove the [restore search](../../src/cl/rename_map.rs#L542) and ROB replay can reconstruct any uncheckpointed recovery point, including boot fallback, within the desired penalty. Keep required interval, forced, indirect and serialization cases. [Akkary et al.](https://pages.cs.wisc.edu/~rajwar/papers/micro03.pdf) motivate selective checkpoints. Nova retains its ROB and existing recovery protocol.
4. **Dispatch admission.** [Dispatch](../../src/cl/dispatch.rs#L289) currently demands eight free FIFO entries even for a small Rename result, then stops at the first blocked IQ or LSQ operation. Advertise registered free capacity after counting all reservations, and cap Rename to that credit before allocating registers. Keep in-order prefix acceptance. Do not credit a speculative same-cycle pop. Retain the existing batch bypass for short packets. With banked service, partial credits save 40 total cycles under C5 and 1,020 under one prefix, mostly Dhrystone. The effect depends on configuration. A circular head and count avoid [shifting the FIFO](../../src/cl/dispatch.rs#L859) on every pop. Flush younger allocation positions and retain the surviving prefix.
5. **Resource-aware dispatch.** [O3Control](../../src/cl/o3_control.rs#L60) forwards total IQ space and initializes LQ/SQ counts to 32. [The LSQ adapter](../../src/cl/lsq_v2/core_adapter.rs#L908) has actual counts, port and recovery guards. Measure false readiness before wiring registered credits. Form parallel per-lane cumulative demand by cluster and LD/ST port, select the oldest fitting prefix, then batch inserts. Charge stores two MemIQ slots, account for AMOs and barrier placeholders separately, and preserve store-before-load allocation, readiness refresh and same-batch RAW dependencies. Split classification and prefix selection across registers if needed. Keep authoritative readiness at the allocation edge. Avoid out-of-order bypass around a blocked store. For multiply, two-prefix scalar Rename alone takes 3,703 cycles but modeled Dispatch takes 5,750. Investigate integer issue pressure before widening the frontend further.
6. **Reuse decoded facts.** [Rename](../../src/cl/rename.rs#L121) calls ISA decode again to derive category and special class. Pass verified static metadata from either source to remove repeated classification. A decoded-block cache or loop buffer can lower repeated decode work on straight-line loops, with the same dynamic checks. Evaluate predictor-directed prefetch only when I-side misses cause starvation. Nova already issues ahead through the PDB. Count useful lead distance and late demand merges before extending it. Neither cache capacity nor deeper queues increase sustained prediction or checkpoint bandwidth.

## Validation and decision gates

- Instrument actual accepted FD, DR, ROB, Dispatch-to-IQ and retirement counts separately. Count idle lanes by first limiter, especially pending checkpoint, C5 stop, no free checkpoint, PRF, ROB, Dispatch FIFO, target IQ, store-pair space, LSQ port and recovery. Track demand-starved cycles only when downstream is ready. Count recovered wrong-path work separately.
- First run a shadow trace lookup with no functional ownership. Compare hit fields and predictions to ordinary execution. Count candidate, exact match, timely match, issued trace lanes, useful retired lanes, lost fills, alternate paths, switches, wrong-path waste and extra PDB occupancy. Compare consecutive saves, prefix saves, paired prediction and banked Fetch independently on the same workloads.
- Test every source transition with varying credits, stalled drains, mixed beats, older split uops, stale generations, repeated same-PC loops and a correction in each lane. Include 16/32-bit boundaries, page-tail faults, zero target, A-only confirmation, cancellation of B, same-line synonyms, FENCE.I after code modification and old replies after slot reuse. Assert one owner per token, no duplicate lane, no dropped surviving lane and no provisional publication. Differentially compare architectural retire and trap traces with Sail.
- Proceed to the data bypass only if timely trace coverage buys throughput, recovery latency or energy beyond banked Fetch on larger branch-heavy code. Include physical timing, area and energy per retired instruction. The nine kernels cannot resolve those questions.

## Model assumptions and reproduction

[Rotenberg, Bennett and Smith](https://ericrotenberg.wordpress.ncsu.edu/files/2025/06/paper_MICRO-29_rbs.pdf) motivate storage in execution order alongside conventional fetch. [Intel's Pentium 4 account](https://www.intel.com/content/dam/www/public/us/en/documents/research/2001-vol05-iss-1-intel-technology-journal.pdf#page=20) describes decoded trace delivery. [Patel, Friendly and Patt](https://courses.grainger.illinois.edu/ece511/Fa2003/papers/Patel.1999.IEEETC.pdf) examine path associativity and partial hits. The design here starts with whole paths to avoid partial FT ownership. The cache geometry and measurements are specific to this study.

The [script](trace_delivery.py) uses Nova's Spike one-hart region parser and [D-strict model](bac_fetch_direction.py). It feeds one correctly paired group or one scalar FT per cycle into a 16-entry ready queue as space allows. Even the scalar service baseline uses these prediction groups. The single_pred_hits column alone disables pairing. None of these timing configurations is a calibrated simulation of the checked-in scalar core. It omits real S1–S5 latency, validation latency, misses, wrong paths, RAS waits and actual branch resolution. Banked service combines two complete same-page, opposite-bank FTs when both fit eight lanes. This simplification omits partial B consumption, same-bank coalescing and banking conflicts between outstanding requests. A split is charged by instruction counts. Results differ from the older scheduler. A lookup observes all eligible adjacent retired pairs, even overlapping ones, with fills delayed by 16 FTs, two ways, exact path and LRU. Perfect timeliness and no port loss favor traces. The encoding filter approximates eligibility. Faults, context, code changes, absorbed hints and vector expansion are outside the model.

CSV columns before `c5` cover the source-only experiment. Counts of hits are **used** traces. The switch run recomputes queue occupancy. Isolated Rename tests use unlimited input. The next groups couple service to Rename through a 16-instruction FIFO. The `disp_` columns additionally model a 16-entry bypassing Dispatch FIFO, prefix blocking, four load and four store inserts, and pre-edge IQ space. Integer, branch and FP queues drain up to 4, 2 and 2 entries per cycle. Memory drains three loads and two paired stores. There is no dependence tracking, real FU selection, writeback, LSQ lifetime, serialization, finite ROB/PRF/checkpoint occupancy or block/unblock FSM timing. Class assignment is approximate. The simulated stream counts each retired instruction once. The model ends on final admission. Totals weight long kernels heavily.

Use Python 3.10+, Spike (run used 1.1.1-dev), dtc on PATH and the [same binary hash prefixes](bac-fetch-correction.md#reproduce). Set BENCH to the directory of built riscv-tests benchmarks. From the Nova root run

```sh
out=$(mktemp -d)
for name in dhrystone median memcpy multiply qsort rsort spmv towers vvadd; do
    spike --instructions=900000 --log-commits --log="$out/$name.log" \
        -m128 "$BENCH/$name.riscv" > "$out/$name.out"
done
python3 -B docs/plans/trace_delivery.py "$out"/*.log > "$out/results.csv"
cmp docs/plans/trace_delivery.csv "$out/results.csv"
python3 -B -m unittest discover -s docs/plans -p 'test_*.py'
```
