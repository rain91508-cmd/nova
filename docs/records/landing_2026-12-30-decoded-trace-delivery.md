---
kind: landing
date: 2026-12-30
topic: decoded-trace-delivery
queue-id: none
blocks: [Frontend, BACv2, BPredUnitv2, FTQ, Fetch, ICache, TraceCache, Decode, Rename, Dispatch]
supersedes: [landing_2026-12-29-fe-1-fe-5-frontend.md, landing_2026-12-26-hw-friendly-ckpt-alloc-guard.md]
---

# Decoded trace delivery with four-wide conventional Decode and eight-wide Rename

## Ruling and scope

The owner answered “yes” to “Shall I land the complete design into Nova's specs and ADRs, using four-wide conventional Decode and eight-wide Rename as the reference configuration?” and then said “continue”. The owner also requested “in the adr, also propose the rob banked physical organization. carry on to next grill” and authorized routine decisions with “B. And for obvious or easy choice, you can decide on your best judgement.”

The [session](../plans/trace-cache-grill.md) preserves each question, option meaning, rationale and diagnostic. The selections in order are TC-1–10 **B B B B B A B D C A**, TC-11–20 **D C B B B A B B B A**, TC-21–30 **B B B D B B C B C B** and TC-31–34 **B B B A**. This is a specification landing against Nova `88a2ddc`. It leaves FE-1 through FE-5 open and adds [FE-6 through FE-10](../queue.md#decoded-trace-delivery) for implementation and verification.

The [paired frontend](landing_2026-12-29-fe-1-fe-5-frontend.md) retains early insertion, final confirmation and arbitrary paired windows. This landing corrects the physical slot accounting and extends the set of legal fill destinations. [The earlier checkpoint guard](landing_2026-12-26-hw-friendly-ckpt-alloc-guard.md) remains a description of the earlier implementation. Mandatory saves still require capacity. The ordinary branch case changes under [ADR-0012](../adr/ADR-0012-rename-checkpoint-sharing.md).

The [implementation plan](../plans/2026-12-30-paired-frontend-trace-implementation.md) uses the integrated baseline at `3bb978a`. [ADR-0011](../adr/ADR-0011-per-uop-rob.md) owns ROB identity. ADR-0012 adds checkpoint sharing and a proposed physical layout. ADR-0013 owns decoded delivery.

## Contract and site review

| Rulings | Mechanism and dependents |
|---|---|
| TC-1–5, 11–15, 30–31 | [Frontend §§2–4](../spec/block/Frontend_Block_Spec.md) selects independent widths. [TraceCache §§2–3](../spec/block/TraceCache_Block_Spec.md) defines exact path variants, banked lookup, two payload banks, validated FT prefixes and the trace buffer. |
| TC-4, 16–18 | [BACv2 §6.2a](../spec/block/BACv2_Block_Spec.md), [BPredUnitv2 §6.6a](../spec/block/BPredUnitv2_Block_Spec.md) and [FTQ §§3–4](../spec/block/FTQ_Block_Spec.md) separate early identity from final row and prediction. [Fetch §§3–5](../spec/block/Fetch_Block_Spec.md) arbitrates complete FT pops and retains partial coverage. |
| TC-6–10, 33–34 | [BACv2 §6.2b](../spec/block/BACv2_Block_Spec.md) owns the TCT. [Decode §§2–4](../spec/block/Decode_Block_Spec.md) owns ordered append and delivery observation. [ADR-0013](../adr/ADR-0013-decoded-trace-delivery.md) explains destination choice, gating and independent training and publication events. |
| TC-19–23 | [ICache §§3–4](../spec/block/ICache_Block_Spec.md) defines checks, line references, mask and PL2 invalidation. TraceCache §§3–5 handles splits, overlapping candidates and publication. Decode §§1–2 uses live vector state. Rename §4 supplies accepted instructions. |
| TC-24–26 | [Rename §§1–3](../spec/block/Rename_Block_Spec.md) defines shared snapshots, exhaustion, mapping replay and independent reclamation. ADR-0012 includes the proposed physical ROB and port trade-offs. |
| TC-27–29, 32 | Decode §3 defines delivery credit conservation. [Dispatch §§1–2](../spec/block/Dispatch_Block_Spec.md) defines the registered FIFO, five queue limits, store reservations and dependencies. |

The [registry](../spec/REQUIREMENTS.md), [dictionary](../spec/PROJECT_DICTIONARY.md) and [gate list](../../tools/run_gates.sh) include the four new blocks. No prior landing record was rewritten.

### Restatement checks

Search the ten block files above after folding whitespace to one space, ignoring case, with word boundaries around each alternative. The counts are textual occurrences, including tables and identifiers that match the boundaries.

| Expressions | Count | Disposition |
|---|---:|---|
| `pair entry / pair slot / provisional / confirmations? / confirmed head` | 85 | One slot per group, stable offset per FT. Pair presentation and finalization have independent widths. Ordinary final insertion can still carry a row. |
| `pop / pops / popped / assemble.stage fill / reissue / trace fill` | 138 | Only a complete fill frees an FT. The ordinary assembly cases and example cycles describe one destination. Reissue adds no FT. Predictor stack pops keep their original meaning. |
| `TCT / trace preference / trace hint / retry count / trace mode` | 26 | Entry policy only. Pair confidence and direction training keep separate ownership. A late hint cannot delay service. |
| `line references? / generation / invalidation / check.only / trace start mask` | 90 | Keep line, FT and ROB generations separate. Preserve flush and PL2 physical invalidation. An accepted instruction follows the existing synchronization rules. |
| `delivery queue / snapshots? / issue queues? / retirement / credits?` | 52 | Count micro-ops for queue space and completed original instructions for TCT training. Predictor snapshots and response credits remain local. |

## Engineering choices and corrected assumptions

- One slot holding A and B needs two confirmation records. With 16 slots and 64 BB rows the logical sidecar is 224 bits including provisional state. The S1 grant allocates no BB row. The S5 transfer can supply the final stamp directly. A surviving lane retains its original offset.
- Use four tag banks and two variants per start. The earlier 96-bit estimate gives way to 112 bits with four source and two destination fields. At 128 entries of 16 positions, 28 KiB covers the payload alone. Directory, line metadata, integrity bits, buffers and ports require separate budgets.
- The directory hash and use order in TraceCache §§2–4 give reproducible placement and victim choice. Start with 32 capture positions and one extra overlapping candidate to bound speculative work. Eight generation bits in ICache §4.8b are a sizing choice. Draining old references protects wrap regardless of width.
- Fetch §4.4a gives ready conventional service priority over a late optional lookup on entry. Use ordinary assembly for a split when only one final FT view is available per cycle. This avoids waiting for two simultaneous stamps in scalar mode. Dual Fetch can cover the same-page split with both windows.
- BACv2 §6.2b uses 512 leader entries per thread, two confidence bits and four retry bits per entry, a trial every 16 eligible refusals, an eight-scalar override and four feedback records. The optional second read uses the same hash. A missing hint permits normal eligibility. Measure conflict and feedback losses.
- Decode §3 uses 24 positions in eight banks with two-cycle credit return. Dispatch §1 uses 16 positions. A vector store can reserve two memory slots and consume one. Release surplus capacity without creating a second operation.
- The integrated single-thread core has 32 ROB entries and eight checkpoint slots including boot. The 192/47 standalone case is a separate study. Eight ROB banks with four or 24 rows are a proposal. The functional design keeps one identity per micro-op and imposes no group retirement barrier.

## Validation and implementation exit criteria

1. Compare trace-disabled scalar and paired configurations with ordinary Fetch. Exercise two unrelated targets, same-bank retries, reversed responses, early S1 admission, S3 and S4 changes, B-only replay, full-queue and same-edge confirmation, stale generations and stalled B after A pops. Check one row effect per finalized BB and one pop per consumed FT.
2. Compare each trace instruction with ordinary decode and the architectural stream. Vary successor, partial hit, split, alias, page boundary, fault, false terminal, held data, mask collision, eviction, PL2 invalidation, generation wrap and `fence.i`. Inject each event before capture, before publication, on transfer and after pop. Check exact restart at the first unserved halfword.
3. Exercise both handoff directions with queued older work and backpressure. Check one writer, mixed reads across appends, bounded reissue, no lost credits and no duplicate instruction. Change vector state between uses of one template. Squash mid-expansion. Exercise overlap, capture overflow, faults and stalls before retirement. Check that only delivery trains preference and only a retired, live candidate publishes.
4. Compare maps and free lists with a sequential oracle for every accepted prefix, two writers to one register, a direct call, a second-branch redirect, mandatory stops, exhaustion, anchor retirement, concurrent walks and a second redirect. Sweep ROB head offsets, ring wrap, same-bank completions and same-slot reuse. Test partial Dispatch groups, all five queues, dependent operands, stores, barriers and squash.
5. At equal predictor, cache, Rename, ROB and Dispatch settings compare paired Fetch with four- and eight-wide conventional Decode, each with traces disabled and enabled. Then isolate checkpoint sharing and queue changes. Include cold and warm scalar, vector, branch-heavy and wrong-path workloads. Report useful Rename admissions, retired IPC, switch bubbles, recovery cycles, occupancy, conflicts, dropped captures, data reads and energy per retired instruction.
6. Check the 8–10 FO4 target with actual SRAM and routing estimates. Budget directory and payload separately, register continuation, account for late confirmation and both line checks, and time the queue rotations, checkpoint prefix, issue queue steering and ROB status paths. Do not credit an extra stage with unchanged redirect latency.

## Verification performed

The 38 Python study tests passed with `python3 -B -m unittest discover` from `docs/plans`. Replaying the nine scalar Spike regions with [trace_capacity.py](../plans/trace_capacity.py) gave 45,613/51,273 greedy exact matches and 101,231/120,301 all-start matches for 128 entries, four ways and two variants. [tct_pair.py](../plans/tct_pair.py) counted 482,511 versus 482,507 trace instructions for leader versus dual reads. [delivery_depth.py](../plans/delivery_depth.py) gave 91,612 modeled cycles at both 24 and 32 positions with two-cycle credit return. See the [session](../plans/trace-cache-grill.md) for modeling assumptions.

The local record, generated-code lint and mechanical spec gates and the checker self-test passed. The 18-file scan reported zero errors and 134 warnings. The 14-file baseline had 150 warnings. The new blocks had no warnings. These checks cover documentation and the study models. Rust implementation, composed simulation, RTL, timing and energy validation remain open.
