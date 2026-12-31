# Two-taken BAC, decoded traces and wide delivery implementation plan

**Baseline** · Nova `3bb978a`, 2026-12-30. **Status** · Complete — Cutovers 1–6 and closure slices `C7`–`C14` (`FE-1`–`FE-10`) landed live in `O3Core` on `main`. The revised compact physical ROB experiment (`ROB-1`, 5E) remains open; earlier 5E geometry tests are baseline evidence only. **Branch** · `main`.

Deliver a working two-taken conventional frontend first. Bring up trace delivery with the ordinary path available on every miss. Measure four-wide conventional Decode with eight-wide Rename and Dispatch against the same paired frontend with traces disabled. Keep the current parity build available throughout.

**Scope ends at the existing memory issue queue interface.** Preserve its ready, credit and ordering contract. LSQ implementation, integration changes and tests are outside this plan. No phase depends on a separate LSQ project. Execution widths, composed SMT policy and a production ROB resize also stay unchanged.

## How to schedule the work

| Phase | Parallel work within the phase | Deliverable |
|---|---|---|
| 0 · Contracts | 0A–0D | Frozen types, legal builds, baseline and independent oracles |
| 1 · Block implementation | 1A–1Q | Individually tested hardware blocks with driven neighbors |
| 2 · Dependent block work | 2A–2I | Standalone protocol tests, no core wiring |
| 3 · Subsystem integration | 3A–3F | Six independently runnable subsystem harnesses |
| 4 · Core integration | 4A–4C together, then 4D–4F together, then 4G–4I together | Conventional, functional trace and optimized trace checkpoints |
| 5 · Qualification | 5A–5E | Auditable results and a default configuration recommendation |

**First assignments.** Start 0A–0D together. When 0A and 0C pass, launch 1A–1L. When 0A and 0D pass, launch 1M–1Q and 2G. If staffing is limited, prioritize the BAC chain 1B–1G → 2A → 3A alongside 1H–1J → 3B and 1M–1O → 2F → 3D. Include 1A for the scheduler. These three paths meet at 4A. Trace construction and checkpoint work can continue independently.

The **Needs** column gives the earliest start. A later phase may start once its own dependencies pass. A phase number alone creates no global barrier. Within each wave every row can run in parallel in its own worktree with its own tests. Keep the order within a row. Assign one writer to each named file. A harness owns its test file only. The block owner takes any fix and reruns the failing case before the dependent merge.

The integration owner alone edits shared declarations, module exports and build registration after phase 0. Predeclare new module shells there. Queue additional shared changes as small prerequisite commits. Merge passing slices one at a time into the implementation branch and rerun the affected tests on the merged tip. Rebase dependent work onto the tested tip. Record slice IDs, actual build, blockers and closing record under [FE-1–5](../queue.md#two-taken-frontend) and [FE-6–10](../queue.md#decoded-trace-delivery). Keep phase results here and update the queue at each landing. A merge by itself closes no item.

```text
             BAC / BPU / FTQ ────────────── 3A ──┐
             dual Fetch / ICache ────────── 3B ──┼── 4A paired conventional ────┐
             Decode / delivery ──────────── 3D ──┘                             │
             Rename / Dispatch ──────────── 3E ───── 4B wide backend ───────────┼── 4D combined
             trace / access / builder ───── 3C ───── 4C trace replay ───────────┘      │
             BAC preference / feedback ──── 3F ───────────────────────────────────── 4G optimized
```

The diagram shows functional dependencies. The tables include the verification dependencies as well.

## Starting point and configurations

- Reuse the [scalar multi-cycle predictor work](bac-fetch-spec-implementation.md) and [three dual-service slices](../records/landing_2026-12-29-fe-1-slice3-dual-ft.md). Recheck them on current main. FTQ, Fetch, banked ICache and ITLB have dual-service support. A composed second request and two independent taken predictions require distinct proof.
- [params.rs](../../src/cl/params.rs) currently selects one FT, one taken prediction, one Fetch lane and eight FTQ entries. [frontend.rs](../../src/cl/frontend.rs) passes Fetch lanes into FTQ. Separate insertion width from cursor and pop width. [BPredConfig](../../src/cl/bpred_unit_v2.rs) currently requires four stages for TAGE. Preserve that build and add the five-stage SC form. Check effective BTB, TAGE, checkpoint and history geometry at construction.
- Use [Frontend §2](../spec/block/Frontend_Block_Spec.md), [the paired decisions](../records/landing_2026-12-29-fe-1-fe-5-frontend.md), [the trace landing](../records/landing_2026-12-30-decoded-trace-delivery.md) and [ADR-0013](../adr/ADR-0013-decoded-trace-delivery.md). The [grill studies](trace-cache-grill.md) motivate sizing. Architectural checks come from the specs and Sail.

| Build | Prediction | FT issue / Fetch | Trace | Ordinary Decode | Purpose |
|---|---|---|---|---|---|
| P | Current final insertion | 1 / 1 | Off | 8 | Parity anchor |
| D | Same as P | 1 / 2 | Off | 8 | Drain an FT backlog, exercise both service lanes |
| E | Early scalar TAGE, four stages then five with SC | 1 / 1 | Off | 8 | Isolate late correction and confirmation |
| S | Early paired TAGE-SC | 2 / 1 | Off | 8 | Exercise B retention and scalar consumption |
| W8, W4 | Early paired TAGE-SC | 2 / 2 | Off | 8, 4 | Paired conventional controls |
| T8, T4 | Same as W8, W4 | 2 / 2 | On | 8, 4 | Measure trace benefit at each width |

For the five-stage paired builds use at least 16 FTQ pair slots, five transport groups and ten skid windows. Dual Fetch uses four ICache banks, eight translation wait entries, 40 response positions and two ITLB lanes. Keep eight-wide Rename, the integrated 32-entry ROB and eight total checkpoint slots including boot. Report the effective settings, including SC, branch engine, issue limits, queue depths and feature enables. Reproduce the paired case with SC off and the trace case with scalar Fetch as directed compatibility tests.

## Phase 0 · Freeze contracts and capture controls

All four tasks start immediately. Use the [block registry](../spec/REQUIREMENTS.md) for section names throughout. Source paths below are relative to [src/cl](../../src/cl) unless stated otherwise. New file names are proposed.

| ID | Needs | Owner and work | Required evidence |
|---|---|---|---|
| 0A | Base | Shared types and configuration. Own `params.rs`, `types.rs`, `mod.rs` and any test registration. Define independent widths, bounded token and generation types, confirmation, check-only, line reference, template, credit and capture bundles. Publish port directions and reset values. | Compile unchanged P using the new declarations. Test legal widths in the configuration fixture. Reject impossible depths, paired mode without early TAGE, SC without early TAGE and short FTQs. |
| 0B | Base | Baseline runner. Record current binary, effective config and test counts for `fe1_slice1–3`, `frontend_l2`, `fetch`, `ftq`, `icache_uvm`, `itlb` and predictor tests. Save cycle and retired-PC traces for representative scalar, compressed and vector programs. | Report existing failures separately and retain command lines, ELF hashes, seed, cosim setting and tool revisions. |
| 0C | Base | Independent predictor and fetch oracles. Build expected path, pop and access events from spec examples for arbitrary windows, shared BBs, stale replies, redirects and same-edge confirmation. | Include negative fixtures for B passing A, duplicate pop, missing conditional evidence, stale generation and early fault delivery. |
| 0D | Base | Independent delivery and backend oracles. Track original instruction boundaries, expanded micro-op order, map snapshots, per-thread credits and queue writes. Define event counters for each handoff. | Detect a lost suffix, duplicate append, skipped map update, stale wakeup and an erroneous partial store reservation. |

**Exit.** Review the types and fixtures together. Freeze an event log keyed by thread and bounded hardware identity. Debug sequence numbers are for observation only. Preserve the parity run before changing production wiring.

## Phase 1 · Independent block implementation

Drive every input from a local test. Start with one failing interface case and add a regression per discovered defect. These rows share no production writer. A proposed new module stays disconnected from the main composition until phase 3 or 4.

| ID | Needs | Block, specification and task | Standalone acceptance test |
|---|---|---|---|
| 1A | 0A, 0C | **BAC scheduler**, `bac_v2.rs`, BACv2 §§3, 6.2a, 7. Grant the longest legal A/B prefix at S1, update lookahead from the last admitted FT, retain rejected work and arbitrate override, retry, external squash and replay suppression. | Accept two taken targets in one cycle, refuse B, block all, then correct A. No skipped PC, orphan B, zero-target redirect or repeated effect. |
| 1B | 0A, 0C | **Lookahead paired BTB**, `btb_v2.rs`, `btb_bank_v2.rs`, BTBv2 §§2, 4.2a–4.4. Register a descriptor from the prior leader. Match both starts and the entire predicted A prefix. Learn complete resolved prefixes, alternatives and ownership. Support one L1 leader and two full L2 reads, repairs and refill contention. | Hit consecutive pairs. Hold a candidate through stalls. Reject stale owner, code change, alias, split, wrong prefix and same-bank B. Backpressure both refills without loss. |
| 1C | 0A, 0C | **Pair decisions**, new `pair_predict.rs`, BPredUnitv2 §6.6b. Check full A, use pre-A history for pair confidence and post-A history for B direction. Check valid targets, complete non-taken tails, instruction count and call eligibility. | Require pair score 3 and conditional B counter 0 or 3. Train from resolved evidence including suppressed attempts. Reject weak answers, incomplete tails and stale feedback. |
| 1D | 0A, 0C | **TAGE and SC**, `tage_v2.rs`, TAGEv2 §§2, 4.4, CPredv2 §4.2. Preserve four stages. Add SC partial sums and S4 selection, full A and sparse B with explicit valid bits, bypass and training arbitration. | Check all 16 absolute A slots, zero or one B conditional, bank separation, missing B evidence, S3 override reversed at S4 and forward training progress. |
| 1E | 0A, 0C | **Predictor transport**, `bpred_unit_v2/transport.rs`, BPredUnitv2 §§2, 4.6a, 6.6a. Retain pre-FT GHR, path folds, lane snapshots and result validity. Count groups and windows separately. | Stall a full pipe, drain A alone, keep B and recycle only after its release. Cancel a suffix with a late producer still active. |
| 1F | 0A, 0C | **RAS**, `ras.rs`, RAS §4.1a. Track pending effects in token order. Allow one direct x1 or x5 call in either lane. Forward the youngest known return address. | A call, B call, same-cycle finalize and return, two calls serialized, unresolved top, squash and wrap. Exactly one push per surviving call. |
| 1G | 0A, 0C | **History and scalar targets**, `gshare_v2.rs`, `bimodal_v2.rs`, `indirect_pred.rs`, CPredv2 §§4.2–4.4 and IndirectPred §4.1. Add required prefix operations and rollback for the scalar engines and target path. | Two new BBs versus an open row, one remaining checkpoint, history replay and a newly exposed indirect with no target. Verify parity engines. |
| 1H | 0A, 0C | **FTQ**, `ftq.rs`, FTQ §§3–4. One pair slot per group. Store the lane sidecar and original offset. Separate insertion, confirmed head and request cursor. Apply ordered cuts, same-edge bypass and full-queue confirmation. | 2/1 and 1/2 widths, B as head, cross-slot peek, confirmed A with provisional B, dropped late row, two confirmations and concurrent append. |
| 1I | 0A, 0C | **Ordinary Fetch**, `fetch.rs`, Fetch §§3–5. Extend the existing ledger for provisional access and final stamp binding. Preserve arbitrary dual service, registered drain at four or eight, fault and straddle precedence. | Reversed replies, first lane accepted alone, changed prediction with reusable bytes, stale fault, false terminal at a split and no assembly before confirmation. |
| 1J | 0A, 0C | **ICache**, `icache_v2.rs`, ICache §§3, 4.8a–b. Add check-only results, line generations, mask set before publication and revocation through the existing physical invalidation port. Keep translation, permission and response credits. | No data read or miss allocation on check-only. Exercise unrelated pages, aliases, stale installation, invalidation during a held hit, mask collision, wrap and acknowledgement. |
| 1K | 0A, 0C | **TCT**, new `trace_confidence.rs`, BACv2 §6.2b. Implement the 512-entry leader table, optional B read, retry, override and ordered feedback FIFO. | Check alias, bank conflict, missing hint, 16th trial, eight validated scalar instructions, saturation, queue overflow, context change and no training on a stall. |
| 1L | 0A, 0C | **Trace directory**, new `trace_directory.rs`, TraceCache §§2–3. Select up to two arbitrary starts over four tag banks. Compare context, paths and versions. Bound variants and select the longest supported prefix. | Conflict defers the younger request. Test two variants, changed successor, intra-FT mismatch, duplicate install, invalidation and a cancelled continuation. |
| 1M | 0A, 0D | **Payload and buffer**, new `trace_buffer.rs`, TraceCache §§2.2, 3.1, 3.3. Store two independently readable 896-bit banks per entry. Reserve rows in the four-row buffer. | Round-trip every template class. Read both banks of one entry, delay the second, drain two partial rows, block a third, stall and cancel without credit loss. |
| 1N | 0A, 0D | **Decode**, `decode.rs`, Decode §§1–2. Separate static template generation from dynamic checks. Preserve continuity before early correction, last-halfword keys, true no-ops, target verification and live vector expansion. | Compare both sources for compressed, FP, direct and indirect control, memory and vector cases. Change vector state, interrupt expansion and route unsupported forms through ordinary service. |
| 1O | 0A, 0D | **Delivery FIFO**, new `delivery_queue.rs`, Decode §§3–4. Interleave 24 positions over eight banks, reserve credits and register the head. Track accepted original instructions. | One append source per cycle, next-cycle head, two-cycle credit return, mixed-source read, partial acceptance, squash and threshold reached exactly once. |
| 1P | 0A, 0D | **Recovery map**, `rename_map.rs`, Rename §§2–3.1 and [ADR-0012](../adr/ADR-0012-rename-checkpoint-sharing.md). Capture the selected prefix and support pending saves, committed fallback and independent walk state. | Two writes to one name on opposite sides of a link destination, owner retirement, stale pending save, empty replay and a second redirect. |
| 1Q | 0A, 0D | **Issue admission**, `iq.rs`, `int_iq.rs`, `mem_iq.rs`, Dispatch §2. Enforce configurable integer/branch/FP/vector/memory limits 6/3/4/4/6, eight total input records, atomic store reservations and readiness refresh. | Saturate each queue separately, then combine destinations. Check same-batch producer order, stale wakeup, scalar store pair, vector store surplus return and a blocked oldest lane. |

**Exit.** Each block has reset, stall, cancellation and bounded reuse coverage at its own ports. For the paired predictor distinguish two different restrictions. A legal pair must meet the BTB bit-5 rule. The two ICache requests can still name arbitrary windows from different groups. Test both cases independently.

## Phase 2 · Dependent block implementation

Each row still runs against driven ports. The dependencies identify the local contracts that the block consumes. Continue the same writer on files touched during phase 1.

| ID | Needs | Block, specification and task | Standalone acceptance test |
|---|---|---|---|
| 2A | 1B–1G | **BPU control**, `bpred_unit_v2.rs`, BPredUnitv2 §§4.6a, 6.6a–b. Add early and paired config validation. Sequence candidate checks, transport and history rollback. Re-select each terminal at S3 and S4. At S5 allocate rows and checkpoints only for new BBs and reuse open rows. | Feed a stream of two taken branches per group. Cover A-only finalize, full FTQ, a correction that adds a second call, incomplete B replay, A overriding a B retry, two distinct rows and one shared row. SC reversal never revives killed tokens. |
| 2B | 1A, 1K | **BAC preference port**, `bac_v2.rs`, BACv2 §6.2b. Register leader hint on the original FT token, carry the index, optionally read B and accept ordered observations. Keep pair confidence and TCT state independent. Carry resolved pair feedback separately from accepted delivery observations. | Late, refused, conflicting and overridden hints leave prediction progress unchanged. Correcting a branch cannot silently redirect feedback to another start. |
| 2C | 1H, 1I, 1J | **Fetch trace arbitration**, `fetch.rs`, Fetch §§4.2a, 4.4a, 4.6. Join final facts and access results. Pick one owner per instruction, retain partial coverage, gate new data reads only after entry and retry missing bytes on the existing owner. | A check miss can request bytes before S5. Reissue with a parked cursor and full ledger. Fault, grant refusal, stale reply and squash each leave exactly one legal outcome. Preserve both halves until safe. |
| 2D | 1L, 1M | **Trace selection**, new `trace_cache.rs`, TraceCache §§3, 5. Sequence the registered directory, payload, prefix validation, staged suffix and internal-cut continuation. Retain all stalled reservations. | Deliver a valid A and reject B. Restart inside an FT, delay bank two, cross a line, reject a page split, change path and revoke a dependency on the transfer edge. |
| 2E | 1N, 0D | **Trace builder**, new `trace_builder.rs`, TraceCache §4 and Rename §4. Capture original templates at accepted Rename from either source. Use 32 capture positions and one overlapping demand-miss candidate. Require all represented micro-ops to retire and all line references to remain live before publication. | A repeated PC cannot substitute for identity. Check overflow drop, lost observation, overlap release, partial vector retirement, replacement, mask failure and invalidate during installation. No mandatory pipeline stall. |
| 2F | 1N, 1O | **Decode arbitration**, `decode.rs`, Decode §§2–4. Select the oldest source, apply active-run and entry rules, preserve expansion across stalls and emit observations on accepted appends. | Older ordinary work beats a younger ready trace. Accept a trace then an ordinary append without draining the queue. Count completed originals once. A later squash preserves an already earned update. |
| 2G | 0A, 0D | **ROB and Commit**, `rob.rs` and `commit.rs`, Rename §§3–4, [ADR-0011](../adr/ADR-0011-per-uop-rob.md). Provide bounded identities, precise retirement and replay information, completion of original instructions and retirement observations for capture. Keep the functional unbanked reference. | Count per-micro-op bandwidth, including consecutive siblings and a cut between them. Test wrap, retired owners, stale completion, trap, resolved outcome and last micro-op success. |
| 2H | 1P, 0D | **Rename control**, `rename.rs`, Rename §§1–4. Accept the common credit-limited prefix. Select one precise checkpoint, skip verified unconditional direct jumps and calls, share the snapshot with later branches, and expose accepted capture and replay ports. | Cover a busy save path, seven used slots, 15 elapsed positions, force after recovery, serialization, second-branch redirect and same-cycle retirement. A skipped ordinary save never consumes a slot. |
| 2I | 1Q, 0D | **Dispatch**, `dispatch.rs`, Dispatch §§1–2. Add a registered 16-position FIFO with partial credits, ordered issue insertion and all-or-nothing per-lane allocation. | Grant 0–8 input credits, retain a blocked suffix, reject same-cycle returned space, check distinct FP and vector pressure, and squash before writes. |

**Exit.** Every block must pass its oracle without the top-level simulation supplying missing behavior. The ROB and Commit task can start in phase 1 as soon as 0A and 0D pass. Keep a separate experiment for the banked ROB in phase 5.

## Phase 3 · Subsystem integration

Use the real blocks on the named path. Drive all other ports. Each row owns a separate test harness under `tests/`. Use shared production interface types. The system-level wiring in phase 4 has a different owner.

| ID | Needs | Real path and remaining test doubles | Exit evidence |
|---|---|---|---|
| 3A | 1A, 1H, 2A | **Two-taken producer**. Connect BTB, conditional predictors, RAS, indirect predictor, BPU, BAC and FTQ. Drive the consumer and resolution events. Tie trace preference off. Drive suppressed attempts through resolution. Check that training uses the surviving next scalar successor and drops stale descriptors. | Run E then S then two-wide pop. Show simultaneous taken A and taken B, both successors correct, the next group starting at B's target, and consecutive accepted pairs under no stalls. Repeat with a single free row, a cancelled B, a forwarded return and training contention. |
| 3B | 1H–1J | **Ordinary consumer**. Drive FTQ tokens and use real Fetch, ICache, ITLB and MMU ports. Drive translation misses and refill timing. | Present arbitrary non-adjacent windows including same-bank and different-page pairs. Check coalescing, independent faults, reversed replies, full queue, scalar consumption of pairs and one pop per complete FT. |
| 3C | 2C–2E | **Trace service**. Connect Fetch, FTQ, ICache, directory, buffer and builder. Drive final stamps, Rename acceptance, retirement and invalidation. Use the normal permission path. | Construct a trace, publish it, hit it, partially reuse it and invalidate it. Race physical invalidation against publication, a held response and use. Exercise first-unserved fallback, stale generation, continuation conflict and a cold start with no entries. |
| 3D | 2F, 1M | **Delivery**. Connect the trace buffer and registered ordinary feed to Decode, expansion and delivery FIFO. Drive Rename credits. | Compare emitted micro-ops with ordinary decode on the identical path. Test switch in both directions, live vector changes, no-op filtering, faults and consecutive blocked cycles. Check FIFO conservation every cycle. |
| 3E | 2G–2I | **Backend admission**. Connect Rename, map, ROB, Commit, Dispatch and all five IQs. Drive decoded traffic, completion, redirects and existing resource availability inputs. | Compare accepted prefixes, retirement and map/free state against the sequential oracle. Sweep queue bottlenecks, link writes, partial-group recovery, anchor loss, physical exhaustion, backward reclamation and nested redirects. |
| 3F | 2B, 2F | **Preference and feedback**. Connect the BAC table, token hints and Decode observations. Drive hit and accepted-prefix histories independently of predictor resolution. | Confirm the first accepted append changes mode, the eighth completed original earns one reward, an early return earns one penalty and a cancelled short run earns neither. Check unhinted B, periodic trial, validated scalar override and conflicting updates. |

**Two-taken trace to retain for 3A.** Seed a valid earlier leader and strong confidence. Use a direct A at `0x1000` targeting B at `0x20a0`, then a direct B targeting `0x3400`. The A and B window bases differ in bit 5. Give each lane a complete single-instruction prefix and all required L2 evidence.

| Stage | Observable |
|---|---|
| S1 | One grant for A and B, one pair slot, distinct offsets, next lookahead `0x3400` and zero new history rows. |
| S2 | Check both full L2 windows from the S1 requests. A uses its complete direction window. An unconditional B consumes no conditional key. |
| S3, S4 | Raw and corrected paths agree. Repeat with a conditional B and an uncovered second key. The repeat must retain A and replay B alone. |
| S5 | With both BB resources available, finalize two rows and confirm both tokens. With only one available, transfer A once and hold B. |
| Consumer | In S, drain the two FTs in order over separate cycles. In W8, permit two complete fills in one cycle once both are ready. Check the successor and row of each independently. |

**Exit.** Archive one passing event trace for each row and retain the failing seeds as regressions. For shared source files such as `fetch.rs` and `bac_v2.rs`, each harness pins a tested merge tip. Rerun earlier harnesses after the next production change to the same file.

## Phase 4 · Core integration

Only the named production owner edits a top-level file in each wave. Run the rows of a wave together. Merge through the integration branch before the next wave. Keep the first conventional and first trace-capable revisions separately runnable.

### Wave 4.1 · Parallel first connections

| ID | Needs | Owner and work | Gate |
|---|---|---|---|
| 4A | 0B, 3A, 3B, 3D | **Frontend owner**, `frontend.rs` and the front-side bridge in `o3_cpu.rs`. Connect the early predictor, real confirmation path, independent dual Fetch and registered ordinary Decode. Route instruction boundaries and resolved path evidence back to the descriptor and pair tables. Keep trace off and use the existing downstream interface. | Bring up P → D → E → S → W8 → W4. Gate each transition with a directed program and Sail. Prove that the real paired path was exercised before assigning bandwidth credit. |
| 4B | 0B, 3E | **Control owner**, `o3_control.rs` and `o3_core.rs`. Connect the new backend with a driven Decode port first. Wire registered credits and backward squash. Preserve the existing resolve path for predictor training. Use the existing issue resource inputs. | Demonstrate an eight-wide accepted group, a stalled partial group, a second-branch redirect and recovery to the exact committed and speculative maps. |
| 4C | 3C, 3D | **Trace replay owner**, separate integration harness. Replay the same fetch and downstream events through conventional and trace delivery. Hold all data reads on and permit every eligible switch. | Compare ordered instruction PC, word, length, dynamic operands, exception, final prediction and acceptance. Hit a path that crosses two taken terminals. Reject a trace across a prohibited page split. |

### Wave 4.2 · Parallel combined bring-up and checks

| ID | Needs | Owner and work | Gate |
|---|---|---|---|
| 4D | 4A–4C | **Single composition owner**, `frontend.rs`, `o3_control.rs`, `o3_core.rs`, `o3_cpu.rs`. First connect 4A to 4B with traces off. Tag this comparison point. Then wire trace requests, final transfer, capture and retirement. Enable T8 and T4 with data always on and TCT disabled for diagnosis. | Run the same workload twice from cold reset. The first eligible trace must be built through real acceptance and retirement. Verify later hits, a clean miss to ordinary service and architectural equivalence across W8, W4, T8 and T4. |
| 4E | 4A–4C | **Recovery test owner**, new directed programs and test files only. Cross predictor correction, split replay, faults, line revocation, queue stalls and older redirects. | Run against the three first connections. Retain exact expected first unserved PC, the surviving FT prefix and final map. Run the same fixtures on 4D after merge. |
| 4F | 4A–4C, 3F | **Measurement owner**, runner and report scripts only. Consume the phase 0 event log. Separate predictor opportunities, bank conflicts, TCT refusal, trace misses, stalls, useful appends and retired work. | Reconcile per-thread counts against event logs. No aggregate can claim two-taken delivery from a pair of ordinary sequential requests. Report gated reads separately from hits. |

### Wave 4.3 · Parallel optimized bring-up and independent controls

| ID | Needs | Owner and work | Gate |
|---|---|---|---|
| 4G | 4D–4F | **Composition owner**. Enable TCT with ordinary data still on. Then enable check-only access in established trace mode. Use the existing invalidation bridge. Keep independent diagnostic controls. | Compare always-on, preference only and preference plus gating. Verify cold entry reads data, a definite miss retries at the earliest legal grant, permission faults remain precise and feedback never stalls BAC. |
| 4H | 4D–4F | **Compatibility owner**, regression harness only. Run P, D, E, S, W4 and W8 on the combined trace-disabled tip. | Archive Sail results, config dumps and access logs. No trace lookup, capture or gating affects a disabled run. Retest after 4G merges. |
| 4I | 4D–4F | **Stress owner**, adversarial replay harness only. Sweep randomized stalls, repeated PCs, eviction, generation wrap, full ledger, overlapping candidates, short runs, pending vectors and squash. | Compare against 4D with fixed seeds. Reuse the same seeds on 4G after merge. Check liveness when downstream resources resume. |

**Exit.** Run 4E, 4H and 4I again on the combined optimized tip. Require zero unexplained architectural mismatches, lost or duplicated instructions, stale transfers, double frees or hangs. Preserve explicit failure reports for any unrelated baseline issue.

## Phase 5 · Parallel qualification and decision

Start 5A–5C on the same merged 4G–4I revision after the phase 4 exit checks. The physical studies can begin earlier against the stated blocks. Refresh their assumptions against the merged configuration.

| ID | Needs | Work and evidence | Decision supported |
|---|---|---|---|
| 5A | Phase 4 exit | **Correctness**. Recheck each feature combination. Run bare-metal and cache-hierarchy Sail cases for compressed control flow, direct calls and returns, indirect target correction, privilege and translation faults, code synchronization, FP and vectors. Send broad ACT4, riscv-tests, random and benchmark coverage to CI. | Which modes have architectural and recovery evidence? Publish executed counts, skips and first divergences. |
| 5B | Phase 4 exit | **Bandwidth**. Use identical inputs, warmup, measurement windows and backend settings. Compare P/D, early scalar versus paired at fixed service width, S/W8, W8/W4, T8/W8 and T4/W4. Compare T4/W8 for the proposed width reduction. Hold the same FTQ capacity and prediction latency for causal comparisons. | Report useful FT pairs, both-taken rate, accepted versus retired rates, Rename utilization, retired IPC, empty and blocked cycles, recovery distance and queue occupancy. Separate the effect of checkpoint sharing and Dispatch limits with controlled builds. |
| 5C | Phase 4 exit | **Trace behavior and power inputs**. Sweep leader and dual TCT, preference off, gating off, scalar-only templates, variant limit, FT span and buffer depth. Include cold start, warm loops, path churn and code footprint pressure. | Report hits weighted by delivered instructions, switch bubbles, opportunities refused, retries, wrong-path work, useful versus redundant reads, mask collisions and dropped captures. Report energy only with calibrated costs. |
| 5D | 3A–3F | **Timing and ports**. Check the 8–10 FO4 budget per stage for S1 pairing, history folds, TAGE and SC, S5 allocation and forwarding, directory and payload, line checks, row alignment, credit return, map prefix and issue steering. Price reads, writes, bypasses, fanout and wire delay. | Publish critical paths and required pipeline cuts. Feed any extra cycle back into 5B. Label estimates and missing library data explicitly. |
| 5E (ROB-1, revised) | 3E, 1P, 2G–2H | **Banked ROB experiment**, separate model or test branch per [ADR-0014](../adr/ADR-0014-compact-banked-rob.md). Compare the functional reference with the 49-bit-plus-PC-base-selector entry, independent base buffer and row-compressed LSQ frontiers. Use eight banks at 32 entries; scale to 128 and/or 256 entries, with power-of-two equal static thread partitions. | Sweep head offsets, partial atomic admission and retirement, wrap/shadow, stale WB events, per-lane buffers and per-class FIPs, concurrent walks, exact PC/base exhaustion, dual RAS role, qualified LSQ head matching, precise fault/serialization, vector partial retire and observe actual retirement. Resolve LSQ-10 and LSQ-11 before claiming full vector coverage. Measure shared structures, ports, capacity stalls, timing and IPC. Keep the current layout unless a measured replacement is approved. |

**Exit.** Publish the comparison against W8 even if T4 loses. Include workload-level results and uncertainties. The earlier correct-path Python studies establish a sizing baseline only. Keep the parity default until a separate decision on deployment.

## Live datapath folding & cutover sequence (single source of truth)

Phase 1 and Phase 2 produced standalone CL prototypes and subsystem harnesses (`phase2_*`, `phase3a_*`–`phase3f_*`, `phase4_*`, `phase5e_*`) alongside legacy production blocks. Cutovers 1–6 brought up live `O3Core` execution under `sail-0.16` cosim and promoted `T8` (`l2-tage-sc-trace`) to default in `nova_run` (`main` @ `9c47e84`), while leaving several spec features simplified or disconnected in standalone structs.

### Landed live cutovers (`main` @ `9c47e84`)

- **Cutover 1 (`E4` — FE-2, Full):** Always-on Early FTQ in multi-cycle `BACV2`, `FTQ` (`early_insert_pair`, `confirm_ft`, `override_ft`, `retry_ft`, `get_removed_tokens`), `FetchCL` (provisional PDB token tracking, `peek_confirmed_head`, `removed_tokens` discard), and `FrontendV2`.
- **Cutover 2 (`D` — FE-1, Full):** Live 2-lane `FetchCL`, 4-bank `ICacheV2CL` (8-entry TWB, 40-entry response ring), and 2-lane `ITLB`/`MMUCL` wired across `O3Core`, `O3Cpu`, testbenches, and `nova_run`.
- **Cutover 3 (`E5` — FE-5, Full):** Live 5-stage TAGE-SC (`SC_ENABLE=true`, S4 weak-only threshold-12 flip, SC training) folded directly into `TageV2CL` and `BPredUnitV2CL`.
- **Cutover 4 (`S` / `S5` — FE-4 partial):** Live two-taken paired frontend (`PAIR_ENABLE=true`) wired across `BACV2`, `BPredUnitV2CL`, `WindowTransport`, `TageV2CL`, `BTBBankV2`, `GshareV2CL`, and `BimodalV2CL`. *Deferred to C7/C8:* live S1 double-probes `BTBBankV2` instead of using `LookaheadPairedBtbCL` + `PairPredictCL`, and `RAS` remains finalize-only.
- **Cutover 5 (`W8` — FE-10 partial):** Live `FTQ_N=16` for paired presets and FE-10 per-cluster `DispatchCL` insert caps (Int 6, FP 4, Branch 3, Vector 4, Mem 6). *Deferred to C9:* `RecoveryMapCL`, `RenameWideCtrlCL`, `RobPerUopCommitCL`, `DispatchWideFifoCL`, and `IssueAdmissionCL` remain unwired.
- **Cutover 6 (`T8` window cache — FE-6/7/8 simplified):** Live 128-entry/4-way `LiveTraceCacheCL<32, 4>` with internal 512-entry 4-bit TCT counter, `VMContext` signature keying, 0-cycle ICache bypass in `FetchCL`, and whole-cache local/PL2 invalidation. *Deferred to C10/C11:* caches raw 512-bit instruction bytes before `DecodeCL` rather than decoded templates; `TraceConfidenceCL`, `BacPreferencePortCL`, `ICacheTraceMetaCL`, `FetchTraceArbCL`, `TraceDirectoryCL`, `TraceBufferCL`, `TraceCacheCL`, `TraceBuilderCL`, `DecodeTemplateSplitCL`, `DecodeArbCL`, `DeliveryQueueCL`, and `W4`/`T4` presets remain unwired.

### Landed closure slices (`C7`–`C12`)

| Slice | Commit | Queue | What Landed Live in `O3Core` / `O3Cpu` |
| :--- | :--- | :--- | :--- |
| **C7** | `0a48fd2` | FE-3 (Full) | Early-mode `RAS` (RAS §4.1a): token-ordered pending effects, one direct `x1`/`x5` call in lane A or B, youngest-return forwarding, same-cycle finalize, and void/retry cancel in `src/cl/ras.rs` + `BPredUnitV2CL`. |
| **C8** | `90356fc` | FE-4 (Full) | Live `LookaheadPairedBtbCL<64, 2>` + `PairPredictCL<NT>` wired into `FrontendV2` and `BPredUnitV2CL` (registered leader descriptor, full-prefix match, bit-5 bank check, score 3 + post-A B counter 0/3), replacing the S1 `BTBBankV2` double-probe. |
| **C9** | `2b6ab42` | FE-9, FE-10 (partial) | Live ADR-0012 prefix-snapshot checkpoint sharing in `RenameCL` + `RenameMapCL` + `O3Control`, and registered partial Dispatch FIFO credits (`free_disp_entries` with 3-cycle in-flight accounting) in `DispatchCL`/`RenameCL`. |
| **C10 + FE-7 wiring** | `4490bd7`, `fef7937` | FE-6, FE-7 (live) | Live `TraceConfidenceCL<512, NT, 2, 16, 4>` wired to `BACV2::tct_read`, `FTQEarlyInsertReq::hints`, and `FetchCL` feedback/retry; live `ICacheV2CL` `check_only` (`CheckHit`/`CheckMiss`), `state_line_gen`/`state_trace_mask` (`set_trace_mask`, `trace_revoke_out`), and live `FetchCL` `check_only` issue, `CheckHit` promotion, and `CheckMiss`/`line_ref`-mismatch revoke + `PDB_REISSUE_DATA` reissue. |
| **C11** | `4dcebd6` | FE-8 (stand-in), FE-10 (`W4`/`T4`) | Live `DecodedTraceCacheCL<64, 4>` per-instruction `(pc, mach)` decoded-template cache inside `DecodeCL` (`ORD_DECODE_W`, `TRACE_ENABLE`, `DR_CAP=24`), `W4`/`T4` CLI modes in `nova_run`, 32/32 Sail cosim Green, and Phase 5B/5C `W8`/`W4`/`T8`/`T4` sweep (`T4` matches `T8` cycle-for-cycle). |
| **C12** | `landing_2026-12-31-paired-frontend-trace-c12-tct-checkonly.md` | FE-6 (Full), FE-7 (Full) | Removed legacy `LiveTraceCacheCL.tct_cnt` (`TraceConfidenceCL` sole TCT authority); preserved original `token`/`index` on `FTQ::override_ft` while clearing `valid`/`prefer_trace`; added `FetchCL::state_in_trace_mode` cold-entry `check_only` gating and overridden-hint ordinary-only handling (104/104 frontend/ICache tests, 0 Ratchet errors). |

### Final closure slices (`C13`–`C14` landed) closing all remaining spec gaps

| Slice | Queue | Remaining Live-Core Gap to Close | Target Production Blocks | Standalone Blocks to Fold / Retire | Exit Gate |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **C13** (landed) | FE-8, FE-9 | Replace the simplified `LiveTraceCacheCL` + per-instruction `DecodedTraceCacheCL` stand-in with the full spec multi-FT decoded trace pipeline: wire `TraceDirectoryCL` (4 tag banks), `TraceBufferCL` (2-bank 896-bit payload, 4-row reservation), `TraceCacheCL`, `TraceBuilderCL` (32-entry capture at accepted `RenameCL` + publication on `ROBCL`/`CommitCL` retirement per ADR-0011), `DecodeTemplateSplitCL` + `DecodeArbCL` (oldest-source arbitration, live vector expansion), and 24-entry 8-bank `DeliveryQueueCL` bypassing `DecodeCL`. | `src/cl/trace_directory.rs`, `src/cl/trace_buffer.rs`, `src/cl/trace_cache.rs`, `src/cl/trace_builder.rs`, `src/cl/decode.rs`, `src/cl/delivery_queue.rs`, `src/cl/rename.rs`, `src/cl/rob.rs`, `src/cl/commit.rs`, `src/cl/frontend.rs`, `src/cl/o3_control.rs`, `src/cl/o3_core.rs`, `src/cl/o3_cpu.rs` | Wire full multi-FT trace blocks live; fold ADR-0011 ROB retirement capture hooks (`RobPerUopCommitCL`); retire `LiveTraceCacheCL` and `DecodedTraceCacheCL`. | `decode`, `trace_cache`, `trace_builder`, `delivery_queue`, `rob`, `phase3c`, `phase3d`, `phase4_trace_replay_and_recovery`, `W8`/`W4`/`T8`/`T4` Sail cosim + Phase 5B/5C sweeps. |
| **C14** (landed) | FE-10 | Fold `IssueAdmissionCL` (`src/cl/iq.rs`, atomic store-pair reservation + readiness refresh) into live `IQCL`/`IEW`; migrate remaining standalone unit tests to live production blocks and delete the 12 superseded Phase 1–2 sidecar structs (`BacPairedSchedCL`, `BacPreferencePortCL`, `BpuEarlyPairedCtrlCL`, `PairedTransportCL`, `TageScUnitCL`, `HistoryScalarTargetCL`, `FetchProvisionalLedgerCL`, `FetchTraceArbCL`, `ICacheTraceMetaCL`, `RecoveryMapCL`, `RenameWideCtrlCL`, `DispatchWideFifoCL`). | `src/cl/iq.rs`, `src/cl/iew.rs`, `src/cl/bac_v2.rs`, `src/cl/bpred_unit_v2.rs`, `src/cl/bpred_unit_v2/transport.rs`, `src/cl/tage_v2.rs`, `src/cl/gshare_v2.rs`, `src/cl/fetch.rs`, `src/cl/rename_map.rs`, `src/cl/rename.rs`, `src/cl/dispatch.rs` | Fold `IssueAdmissionCL`; delete all superseded Phase 1–2 sidecar CL structs. | `iq`, `dispatch`, `phase2_*`, `phase3a`–`phase3f`, `phase4_*`, Ratchet check, full Sail cosim. |

### Companion baseline debt (tracked outside `C7`–`C14`)

- **Ratchet driver check (`../ratchet/compiler/check.sh --manifest-path Cargo.toml`):** 0 new errors across Cutovers 1–6, `C7`–`C11`, and `fef7937`; pre-existing errors remain in legacy files (`mmu.rs`, `itlb.rs`, `pl2_flit.rs`, `pl2_cache.rs`, `chi_home.rs`, `o3_cpu.rs`, `icache_v2.rs`).
- **Baseline Sail cosim mismatches:** `towers.riscv` and `qsort.riscv` fail identically under untouched `1c-gshare` as well as `l2-tage` and `l2-tage-sc-trace`.
- **Upstream LSQv2 cosim blocker (`ec3a073`):** Upstream `ec3a073` (`LSQv2 census slice1`) introduced a store-retire stall (`LOST store` on `multiply.riscv`, hang at `pc=0x80002612` on `vvadd.riscv`) across all BPU modes including `1c-gshare`; tracked outside the frontend plan.

## Merge gates and queue reconciliation

For every slice, capture its isolated failing case, green regression, configuration, test count and the corresponding merged run. Run a standards review and a separate comparison against the named spec sections. Classify divergences before changing a model or spec. Assign an owner and regression for any remaining finding.

Run the following from the Nova root. Use the equivalent checkout path for the Ratchet driver. The sample is for the current baseline. Add each new block and harness test target as it lands, and use a binary built for the selected configuration.

```sh
# Set ELF_DIR to the extracted nova-isa-elfs-latest directory.
# Set PYO3_SAIL_SIM to the executable from pyo3-ci release sail-riscv-0.16.
export PYO3_SAIL_SIM
export PYO3_SAIL_CONFIG="$PWD/config/nova_rv64.sail.json"
sh tools/run_gates.sh
(cd docs/plans && python3 -B -m unittest discover)
cargo build --release --locked --bin nova_run
cargo test --release --locked --test fe1_slice1 --test fe1_slice2 --test fe1_slice3 \
  --test bac_v2 --test bac_l2 --test bpred_transport --test bpred_unit_v2_l2 \
  --test ftq --test fetch --test icache_v2 --test icache_uvm --test itlb \
  --test frontend --test frontend_l2 --test decode --test rename --test rob --test dispatch
target/release/nova_run --tb bare_metal --elf "$ELF_DIR/rv64ui-p-bne" --cosim --max-cycles 200000
target/release/nova_run --tb cachehier --elf "$ELF_DIR/rv64ui-p-jal" --cosim --max-cycles 200000
../ratchet/compiler/check.sh --manifest-path Cargo.toml
```

| Queue | Implementation evidence | Integration evidence |
|---|---|---|
| FE-1 · dual service | 1H–1J, existing dual-service tests | 3B, 4A D and W8, 4H |
| FE-2 · early FTQ | 1A, 1E, 1G–1I, 2A | 3A–3B, 4A E and S, 4E |
| FE-3 · direct calls | 1C, 1F–1G, 2A | 3A, 4A, 5A |
| FE-4 · two-taken production | 1A–1C, 1E, 2A | 3A, 4A S and W8, 5B |
| FE-5 · sparse validation | 1B, 1D–1E, 2A | 3A, 4E, 5D |
| FE-6 · hint and feedback | 1H, 1K, 2B, 2F | 3F, 4G, 5C |
| FE-7 · access and ownership | 1I–1J, 2C | 3B–3C, 4G, 4I |
| FE-8 · traces and delivery | 1L–1O, 2D–2F | 3C–3D, 4C–4E, 4I |
| FE-9 · checkpoint sharing | 1P, 2G–2H | 3E, 4B, 4D, 5E |
| FE-10 · Dispatch and system measurements | 1Q, 2I | 3E, 4B, 4D, 4F, 5A–5D |

The integration owner maps each slice to a closing record or an explicit scope change. Record the exact model and Ratchet revision, cosim setting, input program, seed, failing and passing configurations, and remaining work. Regenerate the record index and run the repository gates. Keep unverified modes open.
