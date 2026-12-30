# Trace cache design session

Confirmed and [landed in the specs](../records/landing_2026-12-30-decoded-trace-delivery.md). The session below preserves the original decisions, study assumptions and alternatives. The [block specs](../spec/block/Frontend_Block_Spec.md) define the contract.

## Session

The owner selected semi-auto mode with hardware diagrams. At TC-18 the owner reiterated that routine choices should be made by engineering judgment. Keep material architectural trade-offs open for explicit rulings. The timing target is 8–10 FO4 per stage. Use the [accepted paired frontend](../records/landing_2026-12-29-fe-1-fe-5-frontend.md) as the comparison. The owner proposed reducing conventional Decode to four lanes. Keep eight lanes to Rename as the working assumption. The [earlier study](trace-delivery.md) used eight-wide conventional Decode.

## Confirmed design

The session resolved TC-1 through TC-34. The proposed reference build uses four lanes of conventional Decode with eight-wide Rename and Dispatch. Make Decode width independently configurable and retain the paired, trace-disabled frontend as the control. No change to the integrated ROB size or execution widths is implied.

```text
BAC / BPred + leader TCT
    |  provisional FT pair at S1     final row and path per surviving FT
    v                                |
FTQ with per-FT confirmation <-------+
    | up to two arbitrary windows
    +---> ITLB + L1I tags and line versions -------> access and freshness checks
    |         | data on entry or fallback                     |
    |         v                                               v
    |    Fetch and Decode x4                   trace directory and validation
    |         |                                               ^
    +---------|-----------------------------------------------+
              |                          one entry, two banks of 8
              |                                         |
              |                              trace buffer (32 positions)
              |                                         |
              +---------> one ordered source <----------+
                                   |
                         shared vector expansion
                                   |
                      delivery queue (24 micro-ops) ----> TCT feedback
                                   |
                             Rename x8 -----------------> private trace capture
                                   |                             |
                      Dispatch FIFO (16 micro-ops)         retirement check
                                   |                             |
                          five issue queues                publish on success
```

| Area | Agreed behavior and reference sizing |
|---|---|
| Prediction and Fetch | Start lookup from provisional FTQ tokens, revalidate corrections, and require the final BB row before each pop. Gate only L1I data after trace entry. Keep translation, protection and freshness checks. Resume ordinary service at the first unserved instruction. |
| Trace storage | 128 entries, four ways, four tag banks, up to two variants per PC. Each entry holds 1–16 static 112-bit instructions, with up to two FTs per eight-instruction bank by default. Payload alone is 28 KiB. |
| Formation and use | Allow FT-prefix hits, same-page straddles, in-FT continuation and a demand-miss overlap. Capture accepted Rename lanes, require successful retirement to publish and invalidate on L1I line incarnation change. |
| Switching | A BAC-side TCT advises entry. A fully validated eight-scalar prefix can override low confidence. Use periodic retries. Train at delivery with no TCT marker in the ROB. |
| Recovery | One precise snapshot through the first selected trigger. Skip verified unconditional direct transfers. When the pool is full, mandatory saves still stop Rename. Replay from a surviving base. Keep per-micro-op retirement. See the [Rename ADR](../adr/ADR-0012-rename-checkpoint-sharing.md). |
| Dispatch | Accept registered partial credits and preserve order. Peak local inserts are 6 integer, 3 branch, 4 FP, 4 vector and 6 memory slots, subject to eight total input micro-ops. |

### Scope at confirmation

1. Update Frontend, BACv2, BPredUnitv2, FTQ, Fetch, ICache and the trace cache mechanism together. Reconcile the pair-slot and pop text with FE-1/FE-2. Specify TCT key, update ordering, retry and fallback under TC-33/34.
2. Specify the two-source Decode interface, shared vector expansion, delivery credits, Rename and Dispatch controls. Publish the numbered Rename ADR with the proposed banked ROB and corrected integrated sizes. Keep physical timing proposals separate from functional guarantees.
3. Check static template equivalence, source handoffs, in-flight invalidations, fault ordering, generation wrap, recovery, retained suffixes and no loss or duplication under stalls. Preserve trace-disabled operation.
4. Compare the paired frontend at four and eight Decode lanes with the trace path at four. Separate trace gains from Rename and Dispatch changes. Measure useful admission, retired IPC, recovery, handoff latency, gated reads and dropped fills in a cycle model including wrong paths and vector workloads. Verify SRAM ports, routing and the 8–10 FO4 target. The correct-path diagnostics below do not establish those results.

## TC-1 — Cache contents

**Human-ruled.** The owner replied “B” to the choice of a unified decoded trace cache. Share the decoded storage between sequential paths and paths that cross taken branches. Cache misses use ordinary Fetch and Decode. The choice leaves entry boundaries, prediction ownership, physical banking and switching open.

## TC-2 — Entry boundaries

**Human-ruled.** The owner replied “B” for a variable length of 1–16 instructions under one tag, with two separately readable eight-instruction banks. A trace may end on an instruction boundary inside an FT. The remaining FT position and prediction identity must survive that cut.

Across the nine Spike regions, 21,785 of 108,544 FTs contained more than eight instructions. These FTs accounted for 232,754 of 583,277 instructions. Even excluding both fragments of window straddles, 8,825 long FTs contained 98,505 instructions. Counts use the FT partition from `bac_fetch_pairs.targets` before opcode or path filtering.

## TC-3 — FT and taken-branch limits

**Human-ruled.** The owner replied “B and make it a parameter to tune in the future”. Each eight-instruction bank may span up to two FTs by default. Each FT has at most one taken terminal. A terminal at the final instruction of an entry has no successor in that entry. A sequential window boundary can consume a new FT without a taken branch.

**Semi-auto-ruled under the parameter and bandwidth rules.** Use a construction-time parameter `traceMaxFTsPerBank` with default 2. The two-bank entry has an upper bound of twice this value on distinct FTs, subject to instruction capacity. An FT contributing instructions to both banks counts against both limits but keeps the same prediction identity. Never pop or finalize it twice. A bank stops before it would exceed the configured span. Sweep 1, 2, 3 and 4 in studies. Keep BAC issue width, FTQ transfer width and Fetch request width independent. A value above the current transfer width requires buffering across transfers or a separately priced interface change. These are design parameters pending implementation.

Packing diagnostic on the same nine regions, independently from each region start. Assign each instruction the ordinal of the FT containing its last halfword. Start a new entry before the next instruction would exceed 16 instructions or the selected FT span. The span is last ordinal minus first ordinal plus one. For B restart the span count at instruction 9. Count one read for 1–8 lanes and two for 9–16. No path eligibility, lookup, timing, permission, or miss model. Results measure packing only.

| Limit | Entries | Bank reads | Instructions per entry | Instructions per read |
|---|---:|---:|---:|---:|
| A. Two FTs per entry | 58,381 | 94,176 | 9.99 | 6.19 |
| B. Two FTs per bank | 51,271 | 84,570 | 11.38 | 6.90 |
| C. Four FTs per entry with unrestricted placement | 39,743 | 78,913 | 14.68 | 7.39 |

## TC-4 — Trace lookup timing

**Human-ruled.** The owner selected B and requested that the BAC and FTQ changes be part of the spec update. Start the trace lookup on the provisional FTQ path in parallel with ordinary Fetch. BAC and BPU own prediction. Keep the late BB row index in the FTQ confirmation sidecar and forward successful confirmations to consumers. The trace cache stores static FT membership only.

### Planned cross-block spec update

Preserve [FE-2](../queue.md#two-taken-frontend) and [ADR-0009](../adr/ADR-0009-frontend-early-confirmation.md). They already define early insertion, late row assignment and the head bypass. The additional work covers the split payload, trace lookup and the new consumer. Retain the finalized-only mode. FE-2 must remain independently usable with the trace cache disabled.

| Mechanism home | Planned edit and integration check |
|---|---|
| [BACv2](../spec/block/BACv2_Block_Spec.md) §§3.1–3.2, 6.2a | Separate S1 admission from late confirmation in the interface tables. S1 reserves the accepted FT prefix and appends it over the registered interface without a valid row. Forward the granted tokens to predictor transport. S3 TAGE and S4 SC changes update the surviving token or retry it and cancel affected younger work. Neither trace lookup readiness nor ICache acceptance gates BAC admission. |
| [BPredUnitv2](../spec/block/BPredUnitv2_Block_Spec.md) §§4.6a, 6.6a | At successful S5 finalize in five-stage mode, allocate or reuse the row and allocate required checkpoints exactly once. Return the live token, final prediction facts and row for each accepted lane. A blocked B can confirm later without repeating A. No provisional checkpoint allocation. |
| [FTQ](../spec/block/FTQ_Block_Spec.md) §§3.1–3.3a, 4.1–4.2, 4.5a–4.6 | Expose separate request-cursor and confirmed-head views over one allocation. Index the confirmation sidecar by pair slot and FT offset. Qualify writes with thread, slot, original offset, generation and liveness. Clear confirmation on provisional allocation. Use existing provisional state to encode validity. Support two ordered confirmations and two head reads in paired dual mode, including simultaneous append. Bypass the complete final stamp on successful matching confirmation. Store it if the consumer stalls. A full FTQ can confirm. Invalidate stale state on cut, squash, reset and reuse. Covering reads and squash anchors use only confirmed rows. |
| [Fetch](../spec/block/Fetch_Block_Spec.md) §§4.2–4.4, 4.6, 4.10 | Start eligible requests from the registered cursor, nominally S2. Carry tokens, request identities and context in the PDB. Replace the early stamp snapshot with final metadata at fill. An override can retain compatible bytes but requires path revalidation. Discard cancelled replies by transaction ID. Preserve fault, straddle and boundary-replay priority. |
| [Frontend](../spec/block/Frontend_Block_Spec.md) §§2–4 and planned trace-cache block | Route the provisional tokens and confirmed head view to trace validation. Bind every lane to its completing FT. Validate each bank with live path and access facts. Preserve the confirmed stamp across a bank or entry cut inside an FT. Specify one ordered owner and one pop per FT. Reconcile FTQ §3.3's assembly-only pop rule with the selected trace transfer point before landing. |

**Semi-auto-ruled under storage reuse and bandwidth coherence.** Keep a single FTQ allocator and a single order. Use one logical confirmation bit and one row index per FT. At 16 pair slots and 64 BB rows this is 224 logical bits in dual mode, including the provisional state. The 112-bit figure covers only 16 individual FTs. The sidecar does not require a second FIFO. Keep correctable path fields in the main entry and join them with the final row atomically. A token match alone cannot validate an overridden path.

**Verification planned.** Test S1 insertion without a row, S3 override reversed by S4, B-only retry, A-only confirmation, full-queue confirmation, same-edge confirmation and consumption, stalled head, shared BB row across distinct FTs, a single FT spanning both banks, a stale reply after slot reuse, and a simultaneous older redirect. Check both trace-enabled and ordinary paths for identical architectural order and no double pop or predictor update.

## TC-5 — Partial trace hits

**Human-ruled.** The owner selected B, partial matching at FT boundaries. Keep the longest validated prefix of complete FTs before the first mismatch. Drop only the cached suffix. Resume from the first unserved instruction on the current path. The last retained branch uses the live prediction and row. A changed successor is compatible with retaining the branch only when the instructions through its terminal, access checks and control facts remain valid.

**Semi-auto-ruled under the existing confirmation and ordering rules.** A disagreement inside an FT cannot introduce an instruction-level cut. If the first FT mismatches, serve it normally. If a previous bank delivered part of that FT, preserve that earlier delivery and use the saved position and stamp for the remaining instructions. A pending confirmation alone is not a mismatch. An invalid trace candidate cannot cancel a live FTQ entry or pop a token. Test a changed successor, mismatch in the first FT, stalled acceptance, a bank-spanning FT, and a concurrent older redirect.

## TC-6 — Delivery queue admission

**Human-ruled.** The owner selected A. Each cycle, at most one source appends to the shared packed delivery queue. Rename can take one ordered prefix across previously accepted appends from both sources. Source changes do not require the delivery queue to drain.

**Semi-auto-ruled under the ordering rules.** A younger ready trace must wait for all older Decode work to enter the queue or be cancelled. Apply the same rule in reverse. Preserve unaccepted work across stalls. Test consecutive writes from different sources, a read across their boundary, a younger hit arriving first, backpressure and a redirect during a handoff.

**Timing clarification.** The original three-plus-four example assumes two already buffered, consecutive results. [Fetch §5](../spec/block/Fetch_Block_Spec.md) permits S5 fill at N+4, walk at N+5, drain at N+6 and registered Decode receipt at N+7 on an unstalled hit. An S5-qualified trace bank could be available earlier. A changed successor can delay the slow path further. Never wait just to pack a beat. Distinguish mixed writes in one cycle from draining a queue across two earlier appends. Measure simultaneous readiness with real age, remaining credits and downstream demand before pricing the incremental value of mixed writes.

**Industry evidence.** AMD's [Zen 4 guide §2.9.1](https://www.numberworld.org/blogs/2024_8_7_zen5_avx512_teardown/57647_zen4_sog.pdf#page=27) and [Zen 5 guide §2.9.1](https://www.scribd.com/document/830344700/58455-1-00) describe modal delivery. Entry into op-cache mode occurs at a taken branch. A miss ends that mode. The guides describe sequential op-cache entries and power savings from bypassing repeated decode. [AMD's operation-cache patent, Figures 4–5](https://patentimages.storage.googleapis.com/b9/51/43/f74803a0fa969f/US10606599.pdf#page=15) illustrates micro-tag steering, full-tag verification, draining older Decode work before op-cache writes and a shared op queue. The patent is an example implementation. The guides do not establish a trained source predictor, the exact queue write circuit or complete power gating on these products.

For Nova, separate three decisions. TC-6 selects the number of writers per cycle. A subsequent policy can choose when to change source and whether to gate expensive reads. Keep TC-4's early lookup and parallel I-side access until explicitly changed. Measure handoff bubbles and queue occupancy on the four-wide Decode design before adopting a particular switching rule.

## TC-7 — Entry from Decode into trace delivery

**Human-ruled.** The owner selected B. After a miss, allow re-entry at any eligible FT boundary, including a sequential window edge, a taken target or a redirect. Require a known instruction start, a matching validated trace head and no prior commitment of that instruction to Decode. [BACv2 §0](../spec/block/BACv2_Block_Spec.md) permits a fall-through window boundary to divide an instruction. In that case the ordinary path retains the split instruction and that boundary cannot start trace delivery.

**Semi-auto-ruled under TC-4 and TC-6.** Preserve the parallel lookup and ordered single writer. A trace hit cannot displace older Decode work or steal a held Fetch beat. Test a sequential hit after a miss, a straddle at the same address, a stale hit after a redirect and a held Decode beat. Eligibility leaves profitability and ICache read gating open.

## TC-8 — When to take an eligible hit

**Human-ruled.** The owner selected D, a dedicated Trace Confidence Table (TCT) alongside BAC, and requested detailed data structure and training rules in the related spec updates. The TCT predicts the benefit of switching from Decode to trace delivery at an eligible FT. Branch and pair predictions keep independent training. The ruling leaves physical sizing, training constants and read gating open.

### Planned TCT spec work

The values below are study candidates. Specify a reproducible reference configuration and test cases before landing.

| Mechanism home | Detail to specify |
|---|---|
| BACv2 and TCT | Define entry format, PC indexing including halfword alignment, optional path history, aliasing, thread and context treatment, counter reset and saturation, thresholds, enable and fallback modes. Price S1 read ports, A and B coverage, same-index collisions, read during update, buffering and update loss. Keep next-PC selection and FTQ admission independent of hint readiness. |
| BPredUnitv2 and FTQ | Carry the registered preference and validity per FT separately from branch confidence and the late BB row. Define the training key retained from lookup, overrides, retries, squashes and slot reuse. A missing hint must allow ordinary service. |
| Frontend, Fetch and trace cache | Define the handoff event, sample policy for suppressed candidates, and one run record per active thread. Save the start key beyond FTQ pop. Specify exactly which accepted lanes count, end conditions, resolution of redirects and partial hits, and how to distinguish downstream stalls from a short run. Specify when feedback is final and how to discard stale or duplicate updates. A preference cannot authorize an unvalidated trace. |
| Tests and counters | Check cold start, repeated short hits, isolated short hits, long runs spanning banks and entries, evictions, aliasing, A/B contention, backpressure, simultaneous feedback and flush, and retraining after suppression. Compare against always switching. Count instructions per cycle, switches, empty queue cycles with Rename ready, fallback delay, redundant reads and dropped training. |

**Training candidate.** On an actual Decode-to-trace transition, save the original index. Accumulate accepted trace instructions across banks and entries. Reward once at a tunable threshold (initial study value eight). Penalize once on an earlier genuine return to Decode. Avoid penalizing stalls and cancelled trials. Periodically sample suppressed candidates so phase changes can recover. Compare this proxy against measured delivery and read costs. A long run conditional on a hit does not establish residency on a subsequent lookup.

**BAC integration rationale.** [BPredUnitv2 §6.6b](../spec/block/BPredUnitv2_Block_Spec.md) predicts whether A and B form a correct pair. A trace may be evicted even when the pair is correct. Keep those counters and their training independent. [BTBv2 §4.2a](../spec/block/BTBv2_SubBlock_Spec.md) reads only A in L1. A field there alone misses B starts and sequential starts with no resident branch record.

For D, read an independent table alongside BAC. An illustrative 512 × 2-bit table indexed by the leader FT start PC costs 128 bytes of counters plus feedback and port logic. Use one prediction read per group, a registered hint for A, and ordinary eligibility on an unhinted B. Independent B hints require a second read or banking with fallback. Keep the hint off BAC admission, next-PC selection and confirmation. Drop it on override. Save the original index at handoff for a delayed counter update. Do not rely on the FTQ slot remaining live throughout a run. Train from observed useful delivery after a switch, sample suppressed entries and discard cancelled observations. Count table conflicts and stale hints. TC-4 still launches parallel requests. Early ICache suppression would need a separate decision and recovery protocol.

## TC-9 — ICache data access on trace predictions

**Human-ruled.** The owner selected C, mode-based ICache data gating. Launch both paths on entry. Once trace delivery is established, suppress ICache data reads for subsequent windows until a trace miss or other exit. TC-8 preference alone cannot suppress the entry read. TC-4 still initiates trace lookup and I-side access together.

**Semi-auto-ruled under TC-4 to TC-7 and ADR-0009.** Track mode per thread. Use a first accepted trace append as the reference transition. Sample the gate on new requests and drain previously accepted transactions exactly once. Preserve the access checks and precise fault handling for each window, including paired requests with shared translation. A stall alone does not exit trace mode. On a live miss or uncovered suffix, enable ordinary service at the first unserved position. Recheck the disposition of younger requests already issued with gating. On a redirect discard invalid work and restart with parallel access. Test entry under backpressure, a short run ending before gating saves a read, an in-FT exit, one missed lane of a pair, and a flush racing a deferred read.

## TC-10 — Data recovery after a gated trace miss

**Human-ruled.** The owner chose A with early miss detection. On a definitive miss, request ordinary Fetch at the earliest legal opportunity without waiting for final prediction. Do not retain translated addresses for fallback.

**Semi-auto-ruled under TC-4, TC-5 and ADR-0009.** Carry a pending data request bit in the existing Fetch ledger entry. A registered all-way tag miss for an uncovered start can set it before S5. An unresolved path or pending confirmation alone is not a miss. If the probe is still outstanding, wait for its reply. On a successful live check, reissue once through the ordinary port with the existing ledger owner. Hold through backpressure. A check fault follows normal ordered fault handling. Reuse already requested ordinary bytes when available. Never advance the cursor or allocate another FT for reissue. Apply correction and cancellation first, drain obsolete transactions and revalidate a surviving token. A late path failure restarts at the first unserved instruction. Test miss before, with and after the check response, a correction racing fallback, a held reissue, dual-lane ordering, and a younger lookup covered by an older trace.

[ICache §§4.1–4.3 and 4.8a](../spec/block/ICache_Block_Spec.md) specify a fresh set read when translation returns and exactly one response per accepted window. [Fetch §4.2](../spec/block/Fetch_Block_Spec.md) binds each outstanding transaction to one ledger slot. Define a gated check result distinct from valid instruction bytes. Preserve one outstanding transaction per FT, independent lane faults, epoch invalidation, and a fresh tag check at actual data access. A gated hit must not launch an unnecessary line fill. The miss detector cannot depend on reading ordinary instruction bytes.

**Timing clarification.** Assume a completed successful check, a live FT, no conflicts and a registered fallback request accepted at R. [MMU §5](../spec/block/MMU_Block_Spec.md#L833) gives one cycle for an ITLB or last-page hit. [ICache §5](../spec/block/ICache_Block_Spec.md#L690) includes translation in the nominal one-cycle hit. Reissue A can return bytes at R+1. A registered B continuation that reads the set at R+1 ties A. B saves a cycle only if the saved translation lets the set read and response complete at R, and that gain can disappear behind confirmation or an older FT. B can save a translation port use, contention or a second translation miss. It also needs retained state and arbitration. Do not assume a net energy win. Measure early and late fallbacks, ITLB contention and added cycles at the delivery queue.

## TC-11 — Multiple paths at one trace start

**Human-ruled.** The owner selected D. Parameterize the maximum number of resident trace variants per start PC, default two. Allow unrelated starts to use available ways. No way is reserved for an alternate path.

**Semi-auto-ruled under the parameter and timing rules.** Use a construction-time parameter `traceMaxVariantsPerPC`. Compare 1, 2 and 4 at equal total capacity. For a single-set placement, the configured cap cannot exceed the number of ways. Keep the cap independent of the number of distinct starts probed per cycle and of data bandwidth. A definitive early absence requires eliminating every valid candidate for that start. A provisional path disagreement can still leave a valid prefix. Test shared prefixes, duplicate fills and replacement at the cap.

**Diagnostic.** For each of the nine Spike regions independently, use `bac_fetch_pairs.region` and `targets`. Assign each instruction the ordinal of its completing FT. Start at each nonempty unsplit FT with at least 16 instructions left in the region. Stop before a split FT, before exceeding two FT ordinals in either eight-instruction bank, or after 16 instructions. Compare the resulting tuple of instruction PCs against the most recent 1, 2 or 4 distinct tuples for that start, then move it to the front. Among 90,607 overlapping observations, 63,085 (69.62%), 73,121 (80.70%) and 84,123 (92.84%) respectively repeated exactly. The model has unlimited distinct starts, immediate updates, correct paths and no partial credit. It measures path diversity, not hardware hit rate, useful delivery, or a fixed-capacity comparison. Short workloads have little weight.

## TC-12 — Trace tag lookup bandwidth

**Human-ruled.** The owner selected C. Use up to two independent trace tag lookups per cycle. Parameterize `traceNumTagBanks` with default 4 and use the ICache window mapping, virtual address bits [6:5] at the dual default. The physical tag bank count is independent of path associativity and data read bandwidth.

**Semi-auto-ruled under ordering and bandwidth rules.** Give the older start priority on a bank conflict. A single trace may cover both FTs. A second tag lookup starting at B can help when A misses or ends before B. Discard a redundant B result if A covers B. A conflict is not a trace miss. Do not stall BAC or Fetch to obtain a speculative B lookup. Keep tag banking separate from decoded data banks and TC-6 queue admission.

**Current baseline.** [FE-1](../queue.md#two-taken-frontend) and [ICache §4.8a](../spec/block/ICache_Block_Spec.md#L593) define four ICache banks by default with address bits [6:5], independent translation lanes, optional same-page sharing and an eight-slot translation-wait buffer in dual mode. The earlier study used a two-bank approximation. [Fetch §4.3](../spec/block/Fetch_Block_Spec.md#L620) permits regrouping. [BTBv2 §4.2a](../spec/block/BTBv2_SubBlock_Spec.md#L277) separately requires opposite bit 5 for predicted pairs.

**Bank conflict diagnostic.** At each of the nine region starts, assume a full FTQ. Greedily consume the next two `bac_fetch_pairs.targets` if their start PCs differ in [6:5], otherwise consume only the older FT. Of 108,544 FTs, 43,237 pairs issue together. 42,122 pairs (97.42%) differ in bit 5. A two-bank tag array using that bit conflicts on 1,115 pairs. Separately, the D-strict prediction replay yields 2,150 correct pairs in 106,394 groups, all with opposite bit 5. Both counts include pairs with no useful second trace. Neither replay models actual queue occupancy or IPC.

**Non-sequential targets.** Checked main at `88a2ddc`. [FE-1 ruling 2](../records/adjudication_2026-12-29-fe-1-dual-ft-architecture.md#L26) explicitly prices non-sequential targets. Fetch offers the next two FTs in predicted program order with independent window addresses. [ICache request acceptance](../../src/cl/icache_v2.rs#L880) accepts only the older lane on a bank conflict. [The directed test](../../tests/icache_uvm.rs#L2376) checks that behavior. The BTB bit-5 restriction applies only to issuing a paired prediction. A regrouped Fetch pair need not meet it.

In the same greedy replay, restrict the 43,237 distinct-bank pairs to those where the older FT is taken and its end differs from the younger start. 10,862 remain. A bit-5-only trace directory would conflict on 1,115 of them (10.27%). Restrict further to two direct taken terminals (conditional, jump or call). 546 of 4,121 conflict (13.25%). These are Fetch opportunities before BAC pair eligibility and trace coverage filters. They are not observed dual issues or lost cycles. Two tag banks remain a useful cost comparison. Record conflicts for arbitrary FTQ presentations separately from accepted ICache pairs.

## TC-13 — Decoded trace data read bandwidth

**Human-ruled.** The owner selected B. Read up to two eight-lane banks of a single trace entry together under one tag. Stage up to 16 instructions in the trace buffer. Transfer up to eight per cycle to the shared delivery queue. TC-6 still allows only one producer to append per cycle. Two tag lookups do not select two payload entries for the same cycle.

**Semi-auto-ruled under TC-2 to TC-6.** Allow a single-bank read when only one bank is useful or fits. Retain the continuation and verify its identity on a delayed second read. Validate each bank against its own live FT coverage. A data read alone cannot pop an FT or release provisional instructions to Rename. Test a delayed or cancelled second bank, an FT spanning both banks, a partial hit and a redirect with buffered data.

**Comparison definitions.** A reads one eight-lane bank. B allows both banks of one entry. C also allows two consecutive reads from distinct entries when the directory banks differ, with the data partitioned to match.

**Diagnostic.** Run `python3 -B docs/plans/trace_bank_packing.py <logs...>` with the nine Spike logs. Same greedy TC-3 packing, including straddles, independent runs, 583,277 instructions, 84,570 reads, 26,352 short reads. Assume all tags hit and all paths and FTs are ready. Account for startup and drain. At each cycle start reserve free positions in an ideal staging buffer, accept whole reads in order, and drain up to eight previously buffered instructions. Give the first read priority when only one fits. No combinational credit for the current drain. C uses the first PC of the packed entry to select the directory bank. The results measure packing and staging only. They exclude lookup latency, actual issue and confirmation bandwidth, data routing, invalidations, source switches, misses, and downstream stalls. Buffer sizes are sweep points, not rulings.

| Staging positions | A, one read | B, same entry | C, independent entries |
|---|---:|---:|---:|
| 16 | 6.896 | 6.896 | 6.944 |
| 24 | 6.896 | 7.695 | 7.796 |
| 32 | 6.896 | 7.944 | 7.948 |

## TC-14 — Trace buffer capacity

**Human-ruled.** The owner selected B, a parameterized `traceBufferSize` with default 32 instruction positions ahead of the shared delivery queue. This choice leaves the shared queue depth open.

**Semi-auto-ruled under the timing rules.** Reserve space for outstanding reads. Use registered credits. A drain cannot supply combinational credit to the same cycle's read request. Compare 24, 32 and 40 positions. Using the earlier [96-bit scalar template allowance](trace-delivery.md) gives 288, 384 or 480 bytes of payload, excluding path and validation metadata, steering, and ports. A depth of 32 permits a full 16-lane read when 16 positions already hold data. The reported rates assume packed capacity. A row organization can lose usable positions to partial reads.

The same TC-13 idealized study in same-entry mode gives 75,795 cycles at 24 positions, 73,423 at 32, and 73,274 at 40. The additional eight positions beyond 32 save 149 cycles across these nine regions. Extrapolation to real throughput requires modeling read reservations in flight, validation, backpressure and recovery.

## TC-15 — Physical trace buffer organization

**Human-ruled.** The owner chose B. Organize the default 32 positions as four eight-lane trace buffer rows. Write up to two rows from one trace entry. Read at most the two oldest rows and transfer up to eight instructions in order.

**Semi-auto-ruled under TC-13 and TC-14.** Use `traceBufferSize / 8` rows and require a multiple of eight with room for a dual-bank read. Each row stores one trace bank, a valid count and associated metadata. A partial head keeps its offset until drained. Up to two consecutive free rows accept the two banks of one entry. Stop at the first unvalidated instruction. A third row waits even when the first two supply fewer than eight lanes. Preserve the offered prefix under stalls. Each row remains allocated until its last lane drains.

Under the TC-13 assumptions, `row_cycles` in [the packing model](trace_bank_packing.py) compares cycle-entry row credits and whole-row allocation. Results for one, two, three and four readable head rows were 6.896, 7.703, 7.883 and 7.883 instructions/cycle. The ideal packed reference reaches 7.944. The model excludes any extra select and alignment pipeline latency. The [timing heuristics](../records/analysis_2026-12-27-timing-findings-fo4.md) give about 8 FO4 for a 16-position rotation alone. Separate row selection, alignment and credit control. Price the third readable row against its extra payload mux and variable-length merge.

## TC-16 — Trace ownership and FTQ pop

**Integration correction under FE-1 and TC-4.** [FTQ §0](../spec/block/FTQ_Block_Spec.md#L23), [§4.3](../spec/block/FTQ_Block_Spec.md#L433) and [the queue implementation](../../src/cl/ftq.rs#L622) use one pair entry with individual popped lanes. [§3.1a](../spec/block/FTQ_Block_Spec.md#L136) still assigns distinct slots to two grants. For the planned spec update, reserve one physical slot per accepted pair. Qualify the shared slot generation with the original FT offset (one bit in dual mode). A re-presented B keeps offset 1 even in output lane 0. Confirm per FT and release the slot only when no live FT remains. Never recycle a cancelled lane within a surviving pair generation. Reflect this in BAC, BPU, FTQ, Fetch and the trace path. Check A-only confirmation, B-only cancellation, slot wrap and a two-FT pop crossing pair slots.

**Human-ruled.** The owner chose A. Transfer ownership and pop at validated trace buffer fill for each complete FT. The trace buffer captures the final prediction stamp and owns all undelivered instructions of that FT. Delivery queue admission causes no further pop.

**Semi-auto-ruled under TC-4, TC-5 and TC-16.** [FE-2](../records/adjudication_2026-12-29-fe-2-pop-confirmation.md) requires confirmation and a valid BB row before pop. [FTQ §3.3](../spec/block/FTQ_Block_Spec.md#L208) and [Fetch §4.4](../spec/block/Fetch_Block_Spec.md#L753) currently allow only ordinary assembly fill to pop. Extend both specs to make validated transfer to trace storage a second fill destination. Use one ordered arbiter. Transfer only after access and path checks, token match, successful confirmation with final row, and destination reservation. Release the matching live ledger ownership atomically with the pop. Retain the original FT and progress for partial coverage until its remainder has a guaranteed owner. Keep a shared in-order pop width of two FTs in dual mode. An SRAM read or provisional staging alone never pops.

## TC-17 — Continuation after a trace ends inside an FT

**Human-ruled.** The owner selected B. When a trace ends inside an FT, continue with a trace lookup at the first unserved instruction PC. Permit the trace builder to install entries at those instruction starts. On a miss, use TC-10 ordinary service for the remaining instructions. TC-7 still governs re-entry from Decode. A cut between two banks of the same entry needs no additional lookup.

**Semi-auto-ruled under TC-2, TC-4, TC-5 and TC-16.** Retain the original FT token, stamp, ledger ownership and progress until coverage is complete. One FT has one pop and no second prediction or checkpoint. A four-bit resume granule identifies the first unserved instruction in a 32-byte window. Advance only on accepted coverage. Require forward progress and exact path and access checks. Cancel stale candidates on a redirect or invalidation. Test a compressed instruction, a 32-bit instruction, a suffix miss, a repeated stall and a continuation with a changed successor.

**Planned integration.** [Fetch §4.1](../spec/block/Fetch_Block_Spec.md#L497) and [the current fill](../../src/cl/fetch.rs#L1376) normally start at the stamped first granule. Fallback needs the resume granule without rewriting the original start, window or absolute member slots. Observe [boundary replay](../adr/ADR-0004-frontend-boundary-replay.md).

**Diagnostic.** In the TC-13 packing stream, count an entry cut when the completing FT ordinal of the last lane matches that of the next instruction. Of 51,271 entries, 20,654 ended inside an FT, including 14,868 in FTs without a split. The remaining portions totaled 73,534 instructions, with 5,347 suffixes longer than four. This uses greedy all-hit construction. Changing the formation policy changes these figures. These counts are opportunities, not observed misses.

## TC-18 — Timing of the continuation lookup

**Human-ruled.** The owner selected B. Issue the continuation tag lookup as soon as the current directory entry is selected. Overlap it with payload read and validation. Store a continuation-valid bit and four-bit resume granule per entry if equivalent fields are unavailable.

**Semi-auto-ruled under TC-4, TC-10, TC-12 and TC-17.** Form the PC from the final FT window base and the granule. Reuse the two lookup lanes and four tag banks. A provisional candidate must not change the FT progress or source mode. A handoff needs the predecessor's accepted prefix, matching live FT and resume position. Keep a pending continuation on conflict. The oldest required lookup has priority over younger speculation.

**Address diagnostic.** Repeat TC-17 with the instruction PCs from `region`. Every observed internal cut followed 16 instructions. The resume PC differed in bits [6:5] from the original trace start in 13,839 of 20,654 cases. It shared those bits with the next FT start in 2,686 cases. Bank selection must use the resume PC. Address overlap alone does not measure simultaneous requests or stall cycles.

**Scheduling and recovery.** Compute the resume PC by concatenating the final FT window base above bit 4, the four-bit granule and a zero low bit. Select the bank from that PC. Register the request before accessing the directory again. No serial second tag read on the current selection path. Start with one pending continuation per thread. Tie it to the final FT token, expected progress and candidate version. Retain the oldest request through conflicts. A late or cancelled response never changes delivery state. Drop a younger speculative lookup if capacity is unavailable. A required lookup can retry. Do not block BAC admission. Count useful continuations, late results, bank conflicts, invalidated probes and ordinary fallbacks.

## TC-19 — Trace construction and publication

**Human-ruled.** The owner selected B. Capture static templates from both delivery sources on accepted Rename lanes. Keep candidates private until every represented instruction has retired successfully on the resolved path. Only then may the builder publish a complete entry. The actual write can occur later.

**Planned integration.** [Decode](../../src/cl/decode.rs#L1605) produces decoded fields. [Rename](../../src/cl/rename.rs#L1191) sees the accepted ROB prefix. [ROBEntry](../../src/cl/rob.rs#L76) contains the instruction word but [the head export](../../src/cl/rob.rs#L298) omits it. [Commit](../../src/cl/commit.rs#L1246) distinguishes final micro-ops. Preserve explicit FT boundaries, resolved branch outcomes and code identity. A builder cannot infer all control outcomes from successor PCs alone. For an in-flight candidate use bounded tags per [ADR-0005](../adr/ADR-0005-hw-ordering-tag-and-debug-seqnum.md) and invalidate before ambiguous reuse.

**Semi-auto-ruled under bandwidth and ordering rules.** Trace construction is best effort. Never stall Fetch, Rename or retirement for a fill. Register the tap and break the candidate on any dropped interval, unrepresented instruction, context change, fault or invalidation. Keep templates static. Rebind dynamic state at use. Install complete entries atomically. Demand reads take priority over installation conflicts. Reject stale fills, including fills racing a code invalidation. Verify cancellation, overflow, duplicate suppression, a continuation start, a branch taken to its sequential successor and a redirect during assembly.

**Semi-auto-ruled under TC-2, TC-17, TC-19 and ADR-0005.** Capture only the prefix acknowledged by ROB insertion. Keep the thread, ROB slot and generation for matching, FT boundaries, original code identity and static fields. Never cache physical register mappings, speculative BB rows or prior direction predictions as live state. Match retirement in order after successful commit. Reject wrong-path suffixes and gaps, including eliminated instructions unless their exact representation is retained. Start a new candidate at a legal continuation. Restore no candidate from debug sequence numbers. Separate the registered capture from Rename acceptance and the publication path from Commit. Treat 32 candidate positions as a measurement point, independent of the 32-position delivery-side trace buffer. Account for lost coverage under long ROB residence, multi-lane retirement and fill contention before fixing depth.

## TC-20 — Trace lifetime across ICache replacement

**Human-ruled.** The owner selected A with the inline metadata extension. A usable trace depends on its source lines remaining resident in L1I. Use line generations and a configurable four-bit hashed trace start mask per 32-byte window. Preserve TC-8 BAC-side profitability training. No independent PL2 presence directory for trace data.

**Semi-auto-ruled under TC-5, TC-9 and TC-19.** Require current per-window translation and protection checks, physical identity and code freshness. An invalidation can occur after instruction fetch, before Rename capture, during candidate qualification or between tag selection and use. Carry freshness evidence from the original fetch through publication. Block stale publication, including after a physical line is evicted and then refilled at the same address. Retire old references before version reuse.

**Integration finding.** [ADR-0007](../adr/ADR-0007-pl2-inclusive-rnf.md) and [PL2 §2.4](../spec/block/PL2_Block_Spec.md#L229) require conservative presence and an acknowledgment covering synonyms and pending publications. [ICacheV2CL](../../src/cl/icache_v2.rs#L1014) blocks back-invalidated lines separately from its translation flush epoch. [The bridge](../../src/cl/o3_cpu.rs#L1953) connects the request and acknowledgment. Reconcile [ICache §6](../spec/block/ICache_Block_Spec.md#L759) with this physical invalidation interface during the spec update. A flush epoch alone cannot detect a PL2 back-invalidation. Preserve the ordinary instruction synchronization contract for already accepted instructions.

**L1I validation.** Fetch checks the live ICache tag and line incarnation at trace use with data reads gated. Save a slot and generation per dependency, invalidate that incarnation on replacement or invalidation, and revalidate before publication and use. Prevent stale trace use and pending publication before ICache acknowledges a PL2 invalidation. Preserve valid earlier FTs where TC-5 allows and fall back at the first affected FT.

**Inline metadata.** Track a version for the complete 64-byte line and associate it with both 32-byte tag halves. Qualify each source line with current translation, a physical hit and the captured incarnation. Reject stale copies lazily. Protect an in-flight result against replacement and back-invalidation before transfer. No reverse lookup across all traces is required on a normal L1I eviction. A trace can span several lines, so a hint in its starting window proves nothing about its other dependencies.

The per-window start mask accompanies the bank tag in [ICacheV2CL](../../src/cl/icache_v2.rs#L476). An exact halfword-position mask costs 16 bits per 32-byte window. Four hashed bits cost 1.56% of the data bits. Set a bit on trace publication against a matching line version and clear the mask on line replacement or invalidation. Avoid clearing shared bits on individual trace eviction. A zero can suppress work only when the mask is complete and visible before publication. Otherwise treat it as advisory and allow a normal lookup on uncertainty. A hint must never authorize delivery. No target timing benefit is assumed. [ICache §5](../spec/block/ICache_Block_Spec.md#L690) and [Fetch §5](../spec/block/Fetch_Block_Spec.md#L1299) place a nominal S2 request's tag result at S3. A hint could gate a later payload read if ready. It cannot steer S1 or prevent the parallel S2 directory read.

In the nine regions, group nonempty unsplit FTs from `bac_fetch_pairs.targets` by benchmark and 32-byte virtual window. 45 of 104 windows have multiple FT starts. They account for 58,308 of 90,629 dynamic starts (64.3%). This measures address sharing only. Keep TC-8 profitability training per start in the BAC-side TCT. Test the incremental value of inline hints separately since TC-12 already probes tags in parallel.

**Planned implementation and checks.** For the four-bit mask, choose bit `PC[2:1] XOR PC[4:3]` within the starting window. Use the continuation PC for a continuation entry. OR colliding sets together. Serialize a lost write or drop the optional trace fill. Expose the hint no later than the corresponding valid trace. Replacement, invalidation or a generation mismatch defeats an older update. A late hint must not delay demand service. Keep a single logical line generation across both bank halves and independent masks per half. Suppress payload reads only with conclusive evidence. Test two starts hashing to one bit, eviction of one variant, a synonym invalidation, same-address refill, a held response, a concurrent install and invalidation, a stale candidate reaching Commit and a generation wrap. Price generation width, duplicate storage and validation ports in the ICache and trace specs. Preserve TC-10 fallback and the ICache flush completion contract.

## TC-21 — Split instructions within a running trace

**Human-ruled.** The owner selected B. An active trace can include a 32-bit instruction spanning two 32-byte windows within the same 4 KiB page, including a 64-byte line crossing. Stop before a cross-page instruction and route it through ordinary Fetch. TC-7 prohibits switching from Decode into a trace at the trailing half of an instruction.

**Semi-auto-ruled under the existing split and replay contract.** [Fetch §4.6](../spec/block/Fetch_Block_Spec.md#L845) and [ADR-0004](../adr/ADR-0004-frontend-boundary-replay.md) require false-terminal replay first. For a legal crossing verify both halves and use the successor's stamp at completion. Keep the predecessor available for fallback until the crossing is safe. Never deliver a half instruction. Charge both dependent windows against the bank span if the bank contains the split instruction. Respect TC-16 pop order and TC-20 line generations.

**Diagnostic.** In the nine Spike regions count `(word & 3) == 3` and `pc % 32 == 30` in `bac_fetch_pairs.region`. Of 583,277 instructions, 11,427 crossed a window, including 4,364 across lines and zero across 4 KiB pages. Summing `n` over both sides flagged by `targets` gives 144,033 instructions. This is the impact of excluding whole split FTs. Stopping immediately before a crossing has a different cost. The observations do not establish the frequency of page crossings in larger workloads.

**Integration and verification.** Count one payload lane. Associate the lane with both windows for access validation and with the completing FT for prediction and BB row identity. A same-line crossing shares a line generation. A cross-line crossing checks both line identities and generations. Ensure a live reference to the first half until the second is validated. If coverage fails, resume at the first half in ordinary Fetch. Do not chain a trace across a forbidden page crossing. Cover window offsets 30 and 62, page offset 4094 with a successful and faulting next page, false terminals, a missing second window, stalled acceptance, one half invalidated and an intervening redirect.

## TC-22 — Overlapping trace construction

**Human-ruled.** The owner selected B. Continue greedy construction and open an overlapping candidate at an uncovered start on a genuine demand miss. Keep TC-17 continuation starts.

**Semi-auto-ruled under TC-10, TC-19 and TC-20.** A demand miss must name the oldest unserved start, excluding redundant probes covered by an earlier hit, tag bank conflicts and deliberate TCT suppression. A speculative build request still needs successful retirement and fresh dependencies before installation.

**Diagnostic.** Run `python3 -B docs/plans/trace_start_study.py <logs...>` on the nine Spike regions. [The study](trace_start_study.py) charges a straddle against both FT ordinals in its bank under TC-21, unlike the earlier packing approximation. The greedy baseline places each instruction in one candidate. The all-start policy adds every actual FT start aligned with an instruction start to the greedy set. It does not recursively add further continuation candidates for the extra starts. Distinct counts sum unique ordered (PC, word) sequences per benchmark. No opcode eligibility, miss traffic, finite builder capacity, delayed publication or resident duplicate filtering is modeled. Results describe work before deduplication, not hardware writes or coverage gains.

| Candidate starts | Attempts | Instruction positions considered | Distinct sequences |
|---|---:|---:|---:|
| Greedy | 51,273 | 583,277 | 445 |
| Greedy plus all FT starts | 120,301 | 1,387,035 | 590 |

**Implementation starting point.** Share the captured instruction stream between a primary candidate and one overlapping candidate. Each descriptor keeps its own start position, length, bank boundaries and dependencies. Carry a demand-start marker to the accepted Rename tap. Merge identical starts. At a full descriptor set, preserve older work and count the dropped opportunity. Retain a captured instruction until all consumers release it. A capture gap terminates affected candidates. Do not publish a trace spanning a missing interval. Keep the number of candidate descriptors separate from the per-PC resident variant limit. Verify two candidates sharing a suffix, older-only retirement, a squash affecting both, a missed continuation and two simultaneous eligible starts.

## TC-23 — Vector instruction coverage

**Semi-auto-ruled under existing decode semantics.** Use one static template per eligible scalar instruction. Cover ordinary integer, compressed, branch and scalar floating-point operations including scalar memory operations. Preserve [Decode's implicit floating-point flag operands](../../src/cl/decode.rs#L835), x0 handling, and [stream continuity before early correction](../../src/cl/decode.rs#L1607) across both sources. Refresh dynamic checks and prediction metadata. Exclude faults, unsupported templates, serializing instructions, fences and vector configuration changes from the initial fast path. Never skip an unrepresented instruction.

**Human-ruled.** The owner selected B. Cache a single static vector instruction template. Feed both sources through a shared expander that uses live vector state. Retain a scalar-only configuration for comparison. Vector configuration instructions remain on the conventional path.

**Planned integration.** [Vector memory decode](../../src/cl/decode.rs#L1737) reads vtype, vl and vstart. [Vector compute decode](../../src/cl/decode.rs#L1940) uses current vtype. [Rename capture](../../src/cl/rename.rs#L1191) sees the stream after split. Capturing a static vector template requires preserving the original macro-instruction and qualifying its full retirement. A cached past expansion cannot replace live expansion. An ordered shared splitter must prevent younger instructions from passing a partial expansion. TC-6 allows only one writer each cycle.

The nine regions contain no standard RVV arithmetic, configuration or vector memory encodings in an opcode scan. These workloads cannot price vector benefits. Use RVV-specific tests for changed vtype, vl, vstart, one-to-many expansion, a fault during expansion and a redirect with younger buffered lanes.

**Semi-auto-ruled under TC-6, TC-13 and TC-19.** Select a single ordered macro-instruction stream before shared expansion. A vector template occupies one trace position. A vector expansion consumes one delivery queue position per emitted micro-op. Stop the scalar prefix at a vector boundary and retain the younger suffix. Keep a single active split per thread and advance only on accepted micro-ops. Take the original macro template from the first accepted Rename micro-op with the required pre-split identity carried alongside. Qualify publication only after all its micro-ops retire successfully. Cancel incomplete captures and split state on a relevant squash. Verify that scalar instructions on either side remain ordered through stalls. Separate ordinary four-wide decode from the eight-wide queue interface. [DecodeCL](../../src/cl/decode.rs#L1583) currently shares its width with [queue drain](../../src/cl/decode.rs#L2264). Do not narrow the latter when the slow path shrinks.

## TC-24 — Rename checkpoint throughput

**Human-ruled.** The owner chose D and requested a dedicated Rename checkpoint ADR when the grill lands. Publish the [Rename decision](../adr/ADR-0012-rename-checkpoint-sharing.md) at landing with the next available number, final spec links and landing record. Capture at most one precise map through the first checkpoint trigger in an accepted Rename group. Later ordinary branches can share it. Replay surviving mappings from the selected checkpoint to the recovery boundary. Do not couple ROB retirement to the checkpoint group. This is a companion Rename design choice. Keep the trace frontend usable with the existing Rename implementation. [Rename](../../src/cl/rename.rs#L992) stops at a checkpoint trigger and interlocks a subsequent trigger during a pending save. [RenameMap](../../src/cl/rename_map.rs#L794) updates the speculative map for the bundle before saving. A checkpoint in the middle needs an exact snapshot through its own lane, including its destinations and excluding younger writers. Keep serialization, restore precedence, bounded ROB identities, free-slot checks and accepted-prefix semantics.

**Diagnostic.** For each of the nine regions, run `trace_delivery.rename([bool(control(word)) for _, word in region(path)], mode)`. Sum cycles before dividing 583,277 instructions. Current C5, consecutive end-of-bundle saves, one prefix and two prefixes take 200,473, 132,109, 109,444 and 79,380 cycles respectively (2.910, 4.415, 5.329 and 7.348 instructions per cycle). This isolates checkpoint bandwidth with an always-ready eight-wide input, approximate branch and interval triggers and unlimited free slots. It excludes actual frontend timing, serialization, vectors, register availability, recovery and Dispatch. These are modeled Rename rates, not processor IPC.

Compare sustained one-save-per-cycle with a bundle stop, one in-bundle checkpoint boundary, and up to two. Price per-lane map selection, free slots, ROB association and recovery before choosing the physical implementation. A double boundary does not itself require duplicating the full map array.

### TC-24 checkpoint selection evidence

**Current Nova.** [Rename](../../src/cl/rename.rs#L975) consumes serialize-before in a separate stall path. The subsequent trigger test takes conditional branches unless high confidence, all members of the direct-branch op class, interval expiry, remaining serialization flags and forced saves after recovery. [Decode](../../src/cl/decode.rs#L409) groups JAL and JALR in that class. [The confidence field](../../src/cl/types.rs#L3704) defaults false and has no current producer. The interval tests the number of preceding positions against 16 before the lane. With no other triggers it first fires at position 17. The [standalone parameters](../../src/cl/params.rs#L221) give 47 slots including boot with 192 ROB entries and one thread. See TC-26 for the integrated configuration. [Commit frees and restore](../../src/cl/rename_map.rs#L664) maintain the live set. [Restore selection](../../src/cl/rename_map.rs#L545) chooses the nearest valid same-thread checkpoint at or before the squash boundary. [ROB](../../src/cl/rob.rs#L1332) computes a restored slot, but [the replay walk](../../src/cl/rob.rs#L1021) starts at the ROB head. Demonstrate a checkpoint-relative walk and precise physical register recovery before assigning a bounded redirect benefit to new checkpoints.

**Public evidence.** AMD's [Zen 4 §2.9.8](https://www.numberworld.org/blogs/2024_8_7_zen5_avx512_teardown/57647_zen4_sog.pdf#page=31) and [Zen 5 §2.9.7](https://www.scribd.com/document/830344700/58455-1-00) discuss dispatch mixes, including two branches and two taken branches respectively. The number of rename snapshots taken for those branches is unspecified. [AMD US7069411](https://patents.justia.com/patent/7069411) illustrates a dispatch-group checkpoint with repair inside the group. [Arm US10977038B2 Fig. 5](https://patents.google.com/patent/US10977038B2/en) considers elapsed work and branch confidence. Neither patent establishes a shipping core's allocation rules. [BOOM](https://docs.boom-core.org/en/latest/sections/rename-stage.html) describes conditional branch and JALR snapshots. [XiangShan Kunminghu](https://docs.xiangshan.cc/projects/design/en/kunminghu-v2r2a/backend/CtrlBlock/) describes grouping snapshot requests and a periodic fallback.

**Selected D.** Save one exact prefix through the first trigger in an accepted bundle. Let subsequent ordinary branches share recovery via replay. Preserve serialization and other mandatory stops. The checkpoint must include the first branch's own writes. A younger redirect needs all surviving mappings after that checkpoint through its recovery boundary. Handle checkpoint retirement or invalidation before the redirect, partial issue, multiple writes to the same logical register, checkpoint exhaustion, a pending save, and tag wrap. Keep an independent count of elapsed instructions after the saved prefix.

Run [rename_selection.py](rename_selection.py) on the nine logs. Unlike the isolated Rename-only run, this uses a full input stream and the earlier idealized Dispatch model. Instructions admitted per cycle are 2.909 for C5, 4.341 for consecutive saves, 4.828 for one exact prefix stopping before a second trigger, 5.293 for that policy skipping direct jumps and direct calls, 6.305 for two exact prefixes, and 6.376 for D. D models 57,128 saves and 38,261 shared younger control transfers, at mean distance 3.79 instructions from the first trigger. D may admit a third control where two exact prefixes stop. No mispredictions, finite checkpoint pressure, serialization, actual frontend, data dependencies or recovery costs. This is a throughput opportunity, not evidence that D wins on IPC.

### ROB grouping and retirement comparison

**Current logical baseline.** [ROB insertion](../../src/cl/rob.rs#L845) allocates a distinct slot and generation-qualified identity for each accepted micro-op. [ROB head read](../../src/cl/rob.rs#L715) presents up to eight consecutive entries starting at the current head, across Rename groups and ring wrap. [Commit](../../src/cl/commit.rs#L1132) retires a ready ordered prefix and [counts architectural instructions at the last micro-op](../../src/cl/commit.rs#L1246). TC-24 changes recovery sharing. A branch inside a group can redirect without losing its older siblings. A blocked younger instruction need not hold back an otherwise eligible older prefix.

[Zen 4](https://www.numberworld.org/blogs/2024_8_7_zen5_avx512_teardown/57647_zen4_sog.pdf#page=32) and [Zen 5](https://www.scribd.com/document/830344700/58455-1-00) §2.10.3 document selective two-macro-op packing from adjacent instructions and in-order retirement up to eight retire queue entries per cycle. [BOOM](https://docs.boom-core.org/en/latest/sections/reorder-buffer.html) shares metadata within a row and commits ready members of the head row. [XiangShan Kunminghu V3](https://docs.xiangshan.cc/projects/design/en/kunminghu-v3/backend/CtrlBlock/Rob/) supports compression and tracks commit progress in an eight-entry line. [IBM POWER8](https://studylib.net/doc/28432025/ibm-power8-processor-core-microarchitecture) uses group completion with individual finish bits. These are different choices from checkpoint allocation.

**Owner-requested proposal.** Include the [banked physical organization](../adr/ADR-0012-rename-checkpoint-sharing.md#proposed-physical-rob-organization) in the Rename ADR at landing. The eight banks of four or 24 slots, port sharing and head staging are implementation proposals subject to validation.

## TC-25 — Which branches request the shared Rename checkpoint?

**Human-ruled.** The owner chose B. Request on conditional branches and all indirect control transfers, including indirect calls and returns. Suppress only the ordinary branch trigger for a direct unconditional jump or direct call whose successor has been verified. Preserve forced, periodic and serialization requirements. Any recovery before the saved lane must use an older valid base. [Decode](../../src/cl/decode.rs#L896) distinguishes direct and indirect calls and [checks direct targets](../../src/cl/decode.rs#L1675). B needs equivalent verification on trace hits and requests a checkpoint when verification is absent. The deferred confidence policy requires a live confidence indication for the corresponding dynamic branch after prediction corrections, defaulting to low if missing. [BAC pair confidence](../spec/block/BPredUnitv2_Block_Spec.md#L950) and TC-8 trace profitability cannot supply that signal.

**Diagnostic.** Run [rename_selection.py](rename_selection.py) on the same nine regions. Compare `grouped` and `grouped_skip_direct` with TC-24 sharing in both. Assuming all direct unconditional targets are verified, saves drop from 57,128 to 54,805 and exact snapshots at conditional or indirect branches rise from 41,218 to 45,447. Both take 91,476 modeled cycles. The logs have no verification or confidence bits. These results measure placement and demand only. Measure checkpoint occupancy, redirect-weighted replay distance, stall cycles and recovery latency with finite resources before claiming performance gains.

## TC-26 — Checkpoint exhaustion

**Human-ruled.** The owner chose B, opportunistic ordinary branch saves on exhaustion. Keep the existing pool size initially. [Rename](../../src/cl/rename.rs#L1003) stops before the first requesting lane when the registered free mask is empty. [RenameMap](../../src/cl/rename_map.rs#L688) releases the corresponding slots at retirement and invalidates younger snapshots on restore. The initial diagnostic used [standalone block defaults](../../src/cl/params.rs#L220). TC-24 permits replay for branches after a snapshot in the same bundle. Extending this across bundles on exhaustion changes when Rename may proceed.

**Baseline correction during TC-32.** [O3Core](../../src/cl/o3_core.rs#L33) and [O3Cpu](../../src/cl/o3_cpu.rs#L1482) default to 32 ROB slots. The [control instantiation](../../src/cl/o3_core.rs#L131) passes eight total checkpoint slots to [Rename, ROB and RenameMap](../../src/cl/o3_control.rs#L364), including boot. The [bare-metal](../../src/tb/bare_metal_tb.rs#L287) and [cache hierarchy](../../src/tb/cachehier_tb.rs#L173) testbenches both use 32 ROB slots. Keep 192/47 as a scaling study. No resizing was requested.

**Diagnostic.** [rename_selection.py](rename_selection.py) uses TC-25 B with verified direct transfers, the periodic rule and one scalar position per ROB slot. After each fixed-size accepted group, count snapshots whose owner is within the latest 32 or 192 positions in that region. Include a final partial group. Model unlimited save slots. No actual retirement schedule, outstanding reservations, same-cycle free bypass, squashes or serialization. Accepted group size can vary independently of source width.

| Accepted group width | 32 ROB peak | Samples over 7 | 192 ROB peak | Samples over 46 |
|---|---:|---:|---:|---:|
| 8 | 5 | 0 / 72,914 | 25 | 0 / 72,914 |
| 4 | 8 | 12,172 / 145,822 | 48 | 1,426 / 145,822 |
| 2 | 13 | 51,443 / 291,642 | 71 | 44,338 / 291,642 |

**Implementation.** B admits ordinary branches without a new snapshot on exhaustion. Continue counting accepted positions from the last real save. Stop before any mandatory trigger without a slot, including the interval trigger after 16 preceding positions. Never allocate a phantom association or clear a pending force on a failed save. Use the closest older live snapshot or the committed map and surviving ROB prefix. Test full-mask recovery, anchor retirement, a periodic stop inside a bundle and partial acceptance.


## TC-27 — Rename to Dispatch timing

**Human-ruled.** The owner selected C. Keep the 16-entry per-thread Dispatch FIFO. Accept a partial prefix from Rename using registered credits. Only records in the FIFO at cycle entry are eligible for Dispatch that cycle. An arriving record first becomes eligible in the following cycle, including when the FIFO was empty. Keep the issue queues and LSQ in program-order admission and count a scalar store as two MemIQ positions.

**Current implementation.** [Dispatch](../../src/cl/dispatch.rs#L293) requires space for a full bundle and [forms the current dispatch window](../../src/cl/dispatch.rs#L355) from queued and arriving instructions. The [backward block signal](../../src/cl/dispatch.rs#L873) uses the same threshold. [Rename](../../src/cl/rename.rs#L902) checks ready before collecting the bundle. [IEW](../../src/cl/iew.rs#L623) instantiates 16 entries per thread. The scalar store rule has a [vector store exception at MemIQ allocation](../../src/cl/mem_iq.rs#L354). Preserve the current conservative reservation until the two interfaces agree.

**Semi-auto-ruled under TC-27 and the timing rules.** Advertise 0–8 available positions per thread in four bits, after subtracting outstanding reservations. Limit the Rename prefix before resource allocation. Charge each accepted lane once, reconcile the backward block and unblock logic, and return unused reservations exactly once on partial acceptance or squash. Never borrow same-cycle pops. Retain resource and recovery checks. Test queued and arriving lanes against the same squash boundary. Refresh waiting operands using the [scoreboard and intra-batch shadow](../../src/cl/dispatch.rs#L598).

**Timing.** B retains a variable offset merge of new records into the older partial window. An eight-position rotation alone costs roughly 6 FO4 of the 5–8 usable, before the source mux or Dispatch admission. C reads only previously enqueued records and can prepare the head independently of the new bundle. It adds one cycle to an uncontended new arrival. Check head steering, IQ prefix selection, dependency wiring and LSQ allocation separately before claiming closure.

**Diagnostic.** Run [dispatch_admission.py](dispatch_admission.py) on the nine Spike logs. Count cycles through last IQ insertion per region and sum. All cases use the same approximate queues and independent issue as the earlier model. Supply a fixed maximum of four or eight scalar instructions every cycle with no other Rename limits. No finite checkpoint pool, actual backward bus latency, dependencies, redirects, cache misses, or LSQ capacity stalls. These figures isolate FIFO service.

| Maximum supply | A | B | C | Full eight-slot admission, registered |
|---|---:|---:|---:|---:|
| 4 | 145,823 | 145,822 | 145,831 | 145,835 |
| 8 | 91,476 | 91,476 | 91,485 | 92,496 |

Increasing C from 16 to 24 or 32 entries saved zero cycles in this workload model. Real redirects and intermittent arrivals may expose the extra cycle repeatedly. The diagnostic does not establish total IPC.

## TC-28 — Integer, branch and memory issue queue insertion limits

**Human-ruled.** The owner accepted B and requested explicit FP and vector queues. Use parameterized peak insertion limits of six integer slots, three branch slots and six memory slots per cycle. Retain TC-27 C and the oldest eligible prefix up to eight records total across all five queues. Keep existing capacities and issue widths. The FP and vector insertion limits are separate choices in TC-29. The earlier comparison counted only the three queues under consideration.

[Cluster configuration](../../src/cl/iq.rs#L40) gives four integer and two branch issue lanes. [Integer and branch insertion](../../src/cl/int_iq.rs#L299) can allocate up to eight slots in one batch each, subject to free space. [MemIQ](../../src/cl/mem_iq.rs#L340) needs two slots free to start a batch. Four scalar stores plus four loads can require 12 slots when the queue is empty and LSQ ports are available. Count both store slots atomically. Preserve [Dispatch resource checks](../../src/cl/dispatch.rs#L424), dependency handling, memory order and barrier semantics. A cap must stop the prefix before any LSQ or IQ side effect for an unaccepted lane.

**Diagnostic.** Run [dispatch_ports.py](dispatch_ports.py) on the nine logs. Use TC-27 C and the earlier optimistic scalar drain rates. Include the MemIQ batch readiness guard. Count the first limiter per cycle. With eight-wide supply and A, integer queue space stopped the prefix 34,014 times, branch space 13,347, memory space 8,312 and modeled LSQ insertion ports 1,863. A stop can follow successful inserts. The model omits dependencies, actual completion latency, redirects, bank conflicts, detailed LSQ pressure and backchannel delays.

| Choice | Integer / branch / memory slot writes | Cycles at eight-wide supply | Inserts per cycle |
|---|---|---:|---:|
| A. Current logical maxima | 8 / 8 / 12 | 91,485 | 6.376 |
| B. Allow bursts above issue width | 6 / 3 / 6 | 91,603 | 6.367 |
| C. Match integer and branch issue widths | 4 / 2 / 6 | 98,097 | 5.946 |

All three took 145,831 cycles at four-wide supply. B adds 81 cycles in qsort, 25 in spmv and 12 in towers, its largest relative increase at 1.74%. Test branch-dense traces, memory bursts, same-batch dependencies and store splits before extrapolating. At 8–10 FO4 use parallel counts and preselected free indices. Serial free-slot searches cannot be assumed to fit. These are logical write limits, with physical banking, routing and timing still to validate.

## TC-29 — FP and vector insertion bandwidth

**Human-ruled.** The owner chose C. Allow four FP and four vector insertions per cycle, with configurable limits. With TC-28 B this sets local maxima of 6 integer, 3 branch, 4 FP, 4 vector and 6 memory slot writes. The combined Dispatch prefix remains at most eight micro-ops. Keep all five [existing issue queues](../../src/cl/iq.rs#L40). [Dispatch routing](../../src/cl/dispatch.rs#L61) sends scalar FP arithmetic, FMA, comparisons and conversions to the FP queue. Vector compute and scalar extraction use the vector queue. FP and vector loads and stores use MemIQ. Preserve the [implicit vector dependencies](../../src/cl/dispatch.rs#L757) on mask and old destination registers. Count each accepted micro-op after [live vector expansion](../../src/cl/decode.rs#L1987). Keep scalar store pairs atomic, and retain TC-27's conservative vector store reservation pending interface reconciliation.

```text
                         Registered Dispatch FIFO (16)
                                      |
                         Oldest eligible prefix <= 8
                +-----------+---------+----------+----------+
                |           |         |          |          |
               IntIQ       BrIQ      FpIQ       VecIQ      MemIQ
Capacity        24          8        12          8         12
Insert           6          3         4          4          6 slots
Issue            4          2         2          1          3 load / 2 store pairs
```

**Diagnostic.** [dispatch_ports.py](dispatch_ports.py) fixes TC-28 B. Cycle counts stop at final insertion. The approximate classifier identifies 5,271 FP compute records and no vector compute in the nine regions. For vector sensitivity, use synthetic post-expansion bursts with four or eight vector compute micro-ops followed by seven mixed records per vector micro-op. Each synthetic stream has 16,384 records at eight-wide supply. Count one vector departure per cycle when available, with no true dependencies, execution latency, frontend expansion delay or bank conflicts. These patterns deliberately expose head-of-line blocking. They are not RVV performance measurements.

| FP / vector peak inserts | Nine regions | Four-vector bursts | Eight-vector bursts | All vector |
|---|---:|---:|---:|---:|
| A. 2 / 1 | 91,827 | 3,074 | 3,586 | 16,385 |
| B. 3 / 2 | 91,644 | 2,050 | 2,562 | 16,379 |
| C. 4 / 4 | 91,603 | 2,049 | 2,050 | 16,379 |
| Reference 8 / 8 | 91,603 | 2,049 | 2,050 | 16,379 |

C needs one extra FP and two extra vector allocation and write lanes over B. It can accept an eight-micro-op expansion in two cycles when space permits. B needs four cycles. Additional lanes also require producer/dependency handling and routing. Validate physical timing and realistic mixed RVV demand before final sizing. Preserve the global limit of eight Dispatch records and independent local slot limits.

## TC-30 — Trace cache capacity

**Human-ruled.** The owner chose B. Default to 128 entries with four ways per set, TC-11's two variants per start and TC-12's four tag banks. Each bank has eight sets. The 2,048 template positions describe peak capacity. The 96-bit payload estimate was for comparison only.

**Semi-auto-ruled under TC-2, TC-12, TC-13 and the parameter rules.** Provision two eight-position payload banks per entry per TC-13. Keep the 32-position trace buffer separate. Expose capacity and associativity as independent build parameters. The proposed placement uses PC[6:5] for the bank. Within the bank, XOR the window number above bit 6 with the halfword offset PC[4:1] and mask to the row count. Always compare full start identity and context. Keep alternative indexing and replacement policies open for validation.

**Diagnostic.** Run [trace_capacity.py](trace_capacity.py) on the same nine logs, cold at each region boundary. Reuse [TC-22 formation](trace_start_study.py) and count exact matches of the candidate's PC and instruction-word sequence. Insert immediately on a miss, touch on a hit, and replace the least recently used variant of that start at its cap, otherwise the least recently used way of a full set. The greedy run covers 51,273 candidates. The stress run adds every eligible FT start, giving 120,301 overlapping observations. Neither implements the TC-22 demand-only overlap policy. These are placement sensitivity tests. They omit publication delay, final successor validation, ICache eviction, TCT gating, partial hits, actual issue timing and misprediction.

| Option | Entries | Sets per tag bank | Template positions | Payload at 96 bits | Greedy exact reuse | All starts exact reuse |
|---|---:|---:|---:|---:|---:|---:|
| A | 64 | 4 | 1,024 | 12 KiB | 88.16% | 73.71% |
| B | 128 | 8 | 2,048 | 24 KiB | 88.96% | 84.15% |
| C | 256 | 16 | 4,096 | 48 KiB | 89.21% | 84.45% |

**Selected B.** Each lookup reads four candidates, up to eight tag comparisons for two nonconflicting lookups. At 128 entries, two, four and eight ways yielded 78.06%, 84.15% and 84.34% exact reuse in the stress run. At four ways, increasing the per-start cap from two to four yielded 89.88%. Keep the owner's two-variant default and validate the alternative with useful deliveries and realistic fills. Keep the array read separate from wide match and payload selection at the 8–10 FO4 target. Check physical access delay and wiring for the 1,536-bit peak payload read at the 96-bit allowance. At 128 bits per template B would need 32 KiB of payload. Both figures exclude tags, dependencies, path metadata, replacement, ECC, builder and buffers. Verify the actual scalar and vector template format before freezing dimensions.

## TC-31 — Decoded instruction template width

**Human-ruled.** The owner chose B. Use a 112-bit decoded template at the default FT limits. This gives 28 KiB of payload for TC-30 B. Preserve the instruction word for [ROB insertion](../../src/cl/rename.rs#L299) and downstream use. [Rename](../../src/cl/rename.rs#L331) calls [two classification helpers](../../src/cl/rename.rs#L121) that each invoke ISA decode. Compute both values at ordinary decode, then carry them from either source. A trace hit must not rerun full scalar decode to obtain them. Reconstruct live fields of [DynInstDecodeRename](../../src/cl/types.rs#L3626) on each use. Keep [continuity checks](../../src/cl/decode.rs#L1607), dynamic legality checks, predictor correction and TC-25 target verification.

| Option | Bits per position | Payload at 128 entries | Two-bank read | Hit-path work |
|---|---:|---:|---:|---|
| A | 96 | 24 KiB | 1,536 bits | Derive counts from packed operand markers and recover extra control and vector details from the word and category |
| B | 112 | 28 KiB | 1,792 bits | Carry counts and category-specific facts, expand operand codes locally |
| C | 128 | 32 KiB | 2,048 bits | Spend six extra bits on explicit three-bit operand classes and ten on dedicated controls or expansion hints |

**Selected B at TC-3 defaults.** Use a fixed lane layout with a category-dependent final field. No per-instruction length packing. An entry holds two 896-bit payload rows. The directory, FT descriptions, ECC, replacement, access validation and transient storage are separate. A 32-position buffer with the same encoding adds 448 bytes before sidebands.

| Bits | Static field | Encoding |
|---|---|---|
| 32 | Instruction | Original word, retaining compressed encoding |
| 42 | Architectural operands | [Four sources and two destinations](../../src/cl/params.rs#L48) in order, seven bits each. Two class bits for integer, FP, vector or escape and five index bits. Escape 0 means absent and escape 1 means fflags. Integer x0 and absent are distinct. |
| 15 | Classification | Five op-class bits, six category bits and four special-class bits. [Vector configuration](../../src/cl/types.rs#L3527) stays on Decode. Reject any unsupported value before packing. |
| 7 | Location | Two-bit ordinal of the FT containing the first halfword, four-bit halfword offset and one length bit. Combine with the live FT window. A 32-bit instruction at offset 15 also needs the next FT per TC-21. Resize the ordinal for a larger configured FT limit. |
| 5 | Operand counts | Three source and two destination count bits, including implicit operands |
| 11 | Category-specific controls | Select interpretation by the stored category. Require a lossless encoding for every admitted combination. |

For control transfers retain the [three-bit branch type](../../src/cl/types.rs#L230) and independent flags for branch, conditional, unconditional, direct, indirect, call and return. [JALR can set both call and return](../../src/cl/decode.rs#L440). For scalar memory carry size, sign and load/store flags. For vector compute encode the static expansion rule, including special whole-register and no-split cases. For [vector memory](../../src/cl/decode.rs#L1043) budget four bits for operation family, three for field count minus one and two for log2 element bytes. Use the category for load versus store. Keep dynamic vector state, actual split count, masks and physical register assignments out of the template. Check current state in the shared expander.

At 8–10 FO4 per stage, avoid feeding a full decode or serial priority scan from the array output. B and C allow direct count reads. Unpack the selected positions in parallel with live metadata binding. Verify actual read timing, including the effect of macro width and routing. Test bit-for-bit equivalence of static outputs against ordinary Decode before enabling fills, especially FP flag operands, compressed jumps, dual call/return, straddles, vector indexing and changing vector state. Break a candidate at any unrepresentable instruction. Never truncate an enum or drop an operand.

## TC-32 — Shared delivery queue ahead of Rename

**Human-ruled.** The owner selected B. Consolidate the three decoded instruction buffers into one 24-position packed delivery queue per thread. Count expanded micro-ops. Keep the 32-position trace buffer and the 16-position Dispatch FIFO separate.

**Current integration.** [O3Core](../../src/cl/o3_core.rs#L41) configures a 16-position decoded output ring. [Decode](../../src/cl/decode.rs#L2247) drains up to W, including newly produced positions. [Rename](../../src/cl/rename.rs#L553) can see the incoming bundle in the same cycle and [routes it](../../src/cl/rename.rs#L712) to one of two [16-position rings](../../src/cl/o3_control.rs#L364). The [registered ready test](../../src/cl/rename.rs#L1336) requires space for a full width in both. These 48 allocated records do not behave like a 48-entry FIFO.

**Selected organization.** Consolidate the decoded output, Rename input and skid storage into one per-thread packed FIFO with a registered head. Retain the Fetch-to-Decode buffer, TC-14 trace buffer and TC-27 Dispatch FIFO. Charge each expanded micro-op one position. TC-6 permits one source append, with up to eight micro-ops read from earlier appends in order. Reserve space before launching an append. Count in-flight writes and held records once. On backpressure hold the unaccepted suffix and retire only accepted credits. A serializing instruction stays at the head until it can proceed, with a separate handled bit to avoid repeated serialization. Preserve [existing ordering](../../src/cl/rename.rs#L850) through a squash, returning cancelled reservations exactly once. No combinational reuse of a same-cycle pop. A new append becomes eligible the next cycle, which may add one cycle versus the current bypass. Account for any registered head storage inside the selected capacity.

**Diagnostic.** Run [delivery_depth.py](delivery_depth.py) on the nine logs. Supply up to eight independent scalar records per cycle. A credit for a dequeue at cycle t becomes usable at t + D. The first read after an append takes one cycle, so continuous eight-wide transfers need at least 8 × (1 + D) positions under this protocol. The study uses TC-27 C and TC-28/29 insertion limits, ends at final IQ insertion and excludes actual frontend gaps, dependencies, ROB and checkpoint limits, recovery, and vector expansion. It compares consolidated FIFO depths only.

| Credit return delay | A. 16 positions | B. 24 positions | C. 32 positions |
|---|---:|---:|---:|
| 1 cycle | 91,612 | 91,612 | 91,612 |
| 2 cycles | 110,748 | 91,612 | 91,612 |
| 3 cycles | 145,832 | 100,325 | 91,612 |

**Semi-auto-ruled under TC-32 and the timing rules.** Use a configurable depth with default 24 for a two-cycle return budget. Use eight interleaved banks with three positions per bank at the default. Each needs one head read and one tail write per cycle. Rotate by registered pointers separately from Rename selection at 8–10 FO4. An eight-way rotate alone is approximately 6 FO4. Price the actual expanded record and sidebands separately from the 112-bit cache template. Check empty startup, partial return, bank wrap, alternating sources, expansion retries, traps, serialization, delayed credits and redirect with in-flight appends. If extra staging changes first-read latency, repeat the depth sweep.

## TC-33 — Returning to trace delivery after a low TCT prediction

**Human-ruled.** The owner selected B. Allow a validated eight-instruction scalar prefix to override a low TCT score and keep periodic trials for shorter starts. TC-8 selects a dedicated TCT. TC-9 keeps the entry ICache data read active and TC-7 permits switching only at a live, uncommitted FT start. Several adjacent short hits can form a useful run. A low preference only affects entry. Never interrupt an ongoing trace run because a subsequent FT has a low score.

**Study configuration.** Index 512 two-bit saturating counters with `((FT_start_PC >> 1) XOR (FT_start_PC >> 10)) & 511`. Use the FT start for TCT alone. Keep [branch prediction keys](../spec/block/BACv2_Block_Spec.md#L81) unchanged. Initialize at 2 and prefer trace at 2 or 3. Keep one four-bit retry count per index. On the sixteenth otherwise suppressed eligible start, try the trace and clear the count. Count one decision per FT regardless of stall length. This costs 128 bytes of confidence and 256 bytes of retry state before ports and transient state. The study assumes all starts get a hint. Price the hint read ports, retry updates, aliasing and collisions separately in the TCT spec.

**B qualification.** Allow the override only if eight contiguous, validated scalar instructions from the current candidate are already available when deciding ownership. Never wait for a second bank, future FT or pending check to reach the threshold. A stored length, predicted path or a vector expansion count cannot authorize the override. At the default threshold, precompute a full scalar first-bank bit and qualify it with the final valid prefix. Budget an eight-bit reduction (about 3 FO4) in parallel with validation and a final preference OR. Do not extend the BAC next-PC path. If the fact is late, use the ordinary preference. Keep the trial stable through backpressure.

**Feedback for comparison.** Save the original index when the first append is accepted. Increment once when the run reaches eight accepted original instructions, clearing the retry count. Decrement once on an earlier genuine return to Decode. Preserve the run through stalls and discard an unresolved trial on cancellation. Keep the measured count separate from expanded queue micro-ops. A suppressed hit is neither a new demand miss nor a negative training example.

**Diagnostic.** [tct_reentry.py](tct_reentry.py) uses the nine TC-30 greedy streams with exact candidate reuse, a cold 128-entry four-way store per region, immediate fills, two variants per PC and fixed lookup observations independent of policy. Start only at eligible FT boundaries. Approximate each exact hit as fully and immediately available. Model a suppressed candidate as conventional delivery for its entire length. Omit partial matches, earlier re-entry within skipped candidates, timing, squashes, power, gating and wrong-path updates. These counts do not predict IPC.

| Policy | Trace instructions | Switches into trace | Runs below eight |
|---|---:|---:|---:|
| Always switch when eligible | 485,049 | 2,450 | 583 |
| A. Periodic retry | 473,537 | 1,679 | 208 |
| B. Validated override and periodic retry | 482,507 | 2,155 | 338 |

B delivers 8,970 additional instructions from trace for 476 additional entries versus A. There are 98 direct overrides. Subsequent training changes later decisions. Count real handoff bubbles, gated reads and delivery stalls before deciding whether the extra switches pay for themselves.

### TC-33 — Paired hint bandwidth

**Semi-auto-ruled under TC-8, TC-12, TC-33 and the bandwidth rule.** Start with one confidence lookup per BAC group for the leader. Keep a configurable dual-read experiment. A late or absent hint uses ordinary trace eligibility. Preserve a valid preference per original FT token through Fetch regrouping and invalidate it on override. A missing B hint never inherits A's score. An unhinted transition can still train by its actual entry PC. Maintain two independent trace-directory probes under TC-12. The TCT neither gates next-PC selection nor delays FTQ insertion.

Use the TC-33 study hash with index bit 4 replaced by the original PC bit 5 for both configurations. Preserve the other eight hash bits. In the dual experiment bank 512 counters as two 256-entry halves by that bit. The [registered pair descriptor](../spec/block/BTBv2_SubBlock_Spec.md#L250) gives B's provisional start and [BAC pairs](../spec/block/BTBv2_SubBlock_Spec.md#L277) require opposite bit 5. This rule applies at BAC lookup, independently of any subsequent Fetch regrouping. A same-bank or late B defaults to no hint. Dual reads add another address and result path and may activate both halves. Keep the retry count local to the eligibility decision. A thread's held candidate must not count twice. Recompute the nine-bit key from the unchanged FT start or preserve the original key if the address will be discarded. Snapshot it before FTQ pop. A registered read may finish after S1. Qualify any late response with the live token. Never serialize the table read and next-PC logic in the 8–10 FO4 stage.

**Diagnostic.** Run [tct_pair.py](tct_pair.py) on the nine logs. Combine the correctly predicted D-strict pairs with TC-33 greedy observations. Of 2,150 pairs, 804 B starts coincide with eligible greedy candidates. In an always-switch walk only 41 can independently start a run, of which 30 begin with fewer than eight positions. In the TC-33 B replay with the bank-preserving index, leader-only produces 482,511 trace instructions and 2,157 entries. Both hints produce 482,507 and 2,155. Both have 338 short runs. Revisit when measured dual-prediction coverage or workload diversity rises. These results exclude mispredictions, Fetch scheduling and counter update latency.

## TC-34 — When TCT confidence updates become permanent

**Human-ruled.** The owner chose A. Train TCT confidence at delivery. A trace run may reach eight accepted instructions and then be squashed by an older branch. A later redirect keeps the completed observation. TC-19 always requires successful retirement for publication. Here the choice affects only the advisory TCT confidence. In either case suppressions and retries are counted once at the actual source decision. A retry counter measures opportunities, independently of confidence training.

- **A. Train at delivery.** On the final micro-op of the eighth original instruction accepted into the delivery queue, queue one increment. On an earlier genuine return, queue one decrement when the first conventional successor is accepted. Keep a nine-bit key, saturated progress and active state per thread. Cancel an unfinished trial on redirect. Give simultaneous cancellation priority. Retain completed updates on a later squash. No TCT state in the ROB.
- **B. Train at retirement.** Use the same events to mark the corresponding final micro-op. For a short run mark the final micro-op of the first conventional successor. Apply the update only on its [successful retirement](../../src/cl/commit.rs#L1246). If the marker cannot be carried, drop the sample. A squash or fault discards the marker. A dense side array needs a valid bit, sign and nine-bit index per position, 11 × (24 + 32) = 616 bits per thread at the integrated sizes, plus transient state. The 192-entry study requires 2,376 bits. Preserve each marker through partial acceptance and ROB reuse. Do not depend on a best-effort builder capture surviving. One eight-wide retirement can return several markers.

Both choices need ordered, bounded feedback with same-index updates applied to the current counter, cancellation on context reset, loss counters on overflow and no stalls on delivery or retirement. Register updates away from the critical path. A correctly predicted commit log cannot measure wrong-path pollution. Compare update age, discarded trials, aliasing, useful validated delivery, handoff bubbles and read activity under redirects. Keep TC-9 data gating and TC-19 publication independent.

**Semi-auto-ruled under TC-8, TC-33, TC-34 and the timing rule.** Use the 512-entry leader configuration with two confidence bits and four retry bits per index as the initial parameterized reference. Keep a nine-bit index, a four-bit count saturating at eight and an active bit per thread. A stall, a mere probe or an incomplete vector instruction cannot earn a reward. Count original instructions once on their accepted final micro-op. Prefer a live cancellation over a simultaneous new update. A later ordinary squash retains a completed observation, including one already queued. Invalidate pending records on a context reset and restore the cold table state before re-enabling hints.

Start with a four-record ordered feedback FIFO per thread. Each record holds the original index and increment or decrement. Receive at most one record per single-source append and drain one update per cycle when the table accepts it. On overflow drop the newest feedback and count it. Use the current saturating counter at update time. Forward pending same-index writes to the next update. A concurrent prediction may read the prior registered value. Keep the prediction read independent of feedback with a separate update read and write or a coherent counter replica. The 384-byte logical table figure excludes replicas and ports. Serialize conflicting retry resets and increments in event order, with a reward clearing the count before a younger opportunity. Do not use a stale FTQ slot as the key.

[DeliveryRun](tct_reentry.py) models the acceptance and cancellation events. [Directed tests](test_tct_reentry.py) cover delayed completion, a split instruction, duplicate feedback, short runs, a coincident cancellation and a later squash. The replay applies feedback immediately. Verify queue contention, update latency, context reset, and speculative pollution separately in the integrated model.
