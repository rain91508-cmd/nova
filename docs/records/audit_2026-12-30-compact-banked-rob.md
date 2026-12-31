---
kind: audit
date: 2026-12-30
topic: compact-banked-rob
---

# Nova compact banked ROB — independent design audit

## Executive verdict — **Needs revision**

The eight-bank organization is a reasonable implementation experiment. The proposed **50-bit entry is not yet a complete functional contract** for Nova.

I would retain the banking geometry, per-uop allocation, compact destination representation, derived slot identity and separation of completion status from allocation payload. I would withhold approval of the compact implementation until the recovery, exception, vector and frontend lifetime contracts are revised.

The most consequential findings are:

- The operative LSQ specification requires two ROB-resident recovery frontiers missing from the 50-bit budget.
- The current ROB accepts writebacks without checking their generation.
- Field-major vector decomposition makes ROB age insufficient to determine which vector effects survive a fault.
- The implemented vector completion path loses first-fault truncation and destination-alias information.
- Commit does not maintain an exact architectural successor PC after an ordinary taken branch.
- Forced BB splitting introduces a potential frontend deadlock on long streams of absorbed instructions.
- The current recovery interfaces can acknowledge physical-register reclamation before the receiving structure accepts it.
- The proposed single-thread banking bandwidth does not cover the actual query, recovery and status update workload.

My conservative starting point for the experiment would be **70 logical bits per entry, plus explicitly budgeted shared structures**, with several opportunities to reduce that figure after proving stronger invariants. This is an engineering baseline, not a physical implementation recommendation.

---

## 1. Review baseline and source provenance

I reviewed the clean checkout at [`fb765e5d7e6d4348b9e5d96fe1698cceb83da061`](https://github.com/rain91508-cmd/nova/commit/fb765e5d7e6d4348b9e5d96fe1698cceb83da061), the commit introducing ADR-0014. The prompt did not independently specify a SHA.

I followed `AGENTS.md`, the hw-dev `hw-design-guidelines` and `spec-review` skills, and examined the requested ADRs, landing record, implementation plan, relevant consolidated block specifications, Ratchet CL implementation and existing tests.

### Source-version discrepancy

The [landing record](docs/records/landing_2026-12-30-compact-banked-rob-adr.md#L46-L59) says the original field audit used paired-frontend revisions `05d55bf` through `e978709`, while the ADR was written against `3597dac`.

- Neither paired-frontend revision resolves in the local repository or through GitHub's commit API.
- I verified that `git diff 3597dac HEAD -- src/cl` is empty.
- The ADR commit is documentation-only.
- ADR-0011 lines 43–46 describe sibling range identity as outstanding work. The reviewed implementation already uses range identity in `src/cl/lsq_v2/parent.rs:4038–4048` and `vector_lsq.rs:316–344`.

Consequently, the implementation findings below apply to `fb765e5`. I cannot certify an unavailable paired-frontend branch.

**Evidence convention:** Source paths below are relative to `src/cl/` unless otherwise specified. `Spec/` denotes `docs/spec/block/`. Findings explicitly distinguish implemented behavior, specification conflicts and proposed-design risks.

---

# 2. Findings ordered by severity

## Blocker

### B1. Two required LSQ recovery frontiers are missing from the entry budget

**Evidence**

- `Spec/LSQv2_LSQParentCL_SubBlock_Spec.md:187–193` explicitly requires each ROB entry to store the exclusive post-dispatch `vsq_snap` and `lq_snap` frontiers.
- `Spec/LSQv2_Block_Spec.md:145–149,378` defines the corresponding age spaces and squash interface.
- `lsq_v2/core_adapter.rs:1847–1901` currently reconstructs cancellation frontiers by scanning the queues.
- `docs/adr/ADR-0014-compact-banked-rob.md:35–61` budgets neither frontier.

**Failing scenario**

A branch is followed by an AMO, a vector load and a store. The load completes early, the store is partially dispatched and a redirect arrives. Cancellation must identify the exact starting position in both memory queues. An inclusive replay additionally needs the boundary instruction's pre-dispatch frontiers.

A ROB tag alone does not encode either queue's allocation history.

**Impact**

The compact proposal either violates the operative LSQ contract or silently preserves a large associative search and priority-reduction network outside the ROB. An incorrect boundary can retain wrong-path memory work or cancel surviving work.

**Correction**

Choose and specify one of these mechanisms before freezing the entry layout.

1. Store the two bounded frontiers per ROB entry.
2. Store them in a coherent, indexed sidecar updated by Dispatch.
3. Prove a different ordered queue-frontier mechanism and revise the LSQ specification accordingly.

At the integrated parity depths of 120 VLQ and 128 VSQ entries, the specified age widths are nine bits each. The direct implementation therefore costs **18 additional bits per ROB entry**, subject to proving the age bound.

The frontier is a Dispatch-time result. A sidecar written only at Rename cannot satisfy the contract without an additional update path.

---

### B2. Generation-qualified completion is absent at the operative ROB write site

**Evidence**

- `write_back.rs:774–781` transmits `rob_idx`, `rob_gen` and `tid`.
- `rob.rs:1502–1539` searches by index and checks squash state, but never compares `wb.rob_gen[i]`.
- `rob.rs:1538–1555` obtains the fault candidate's generation from the resident entry.
- `rob.rs:776–802` implements an indexed peek. Commit checks the returned generation separately at `commit.rs:850,922,1339`.
- `write_back.rs:699–752` performs register and CSR writes before sending the ROB update.

**Failing scenario**

A delayed response for `(T0, index 5, generation 0)` arrives after that slot has been recycled as `(T0, index 5, generation 1)`.

The current ROB can mark the replacement complete, overwrite its fault information and attribute an old fault to the new generation.

A bank-local equality check at the ROB alone would still leave a stale PRF write or scoreboard wakeup possible upstream.

**Impact**

Silent register corruption, premature retirement, false exceptions and incorrect control recovery.

**Correction**

Require a common completion-acceptance predicate before any irreversible consumer acts:

```text
thread matches
AND index is in partition
AND slot is occupied
AND incoming generation matches
AND owner survives all effective squash ranges
AND execution attempt is current
AND the destination still belongs to this producer
```

Apply equivalent ownership protection to PRF writes, fflags writes, scoreboard readiness, bypass, branch reporting, exceptional records and completion status.

The existing position-based WB squash filters are useful. They do not establish this entire invariant.

---

### B3. Vector trap survival is not necessarily a contiguous ROB prefix

**Evidence**

- ADR-0011 lines 22–37 permits uop-granular squash and preserves below-fault siblings.
- `decode.rs:1267–1269,2113–2146` uses field-major vector decomposition and can repeat destinations.
- `Spec/LSQv2_Block_Spec.md:461,718–720` classifies surviving segment siblings by chunk.
- `Spec/LSQv2_VirtualStoreQueue_SubBlock_Spec.md:157–158` specifies the trap-time grant and cancellation by chunk.
- `commit.rs:1131–1193` implements a simple contiguous ready prefix.

**Failing scenario**

Consider a segment operation with two fields and two chunks per field.

| ROB order | Field | Chunk | Required action on fault in field 1, chunk 1 |
|---:|---:|---:|---|
| 0 | 0 | 0 | Preserve |
| 1 | 0 | 1 | Cancel or redo |
| 2 | 1 | 0 | Preserve |
| 3 | 1 | 1 | Fault |

The required survival set is `{0,2}`. ROB prefix retirement cannot produce that set.

More seriously, uop 1 might already have committed a register mapping or obtained permission to drain store data before uop 3 reports its fault.

**Impact**

Incorrect vector restart state, irreversible memory writes above the restart boundary, or lost below-fault results. A precise exception record cannot repair an already published effect.

**Correction**

Define a vector-specific retirement protocol. Viable choices include:

- Chunk-major decomposition with explicitly proved destination dependencies.
- Field-major execution with delayed architectural publication and per-instruction chunk eligibility.
- A bounded vector retirement structure that records partial mappings, store grants and restart state.

Preserve independent uop completion. Add a separately defined rule for when effects become architecturally irrevocable.

This requires an owner decision because it affects ADR-0011, Decode, Rename, Commit and LSQv2 together.

---

### B4. Fault-only-first and `vstart` state are already lost in the functional reference

**Evidence**

- `lsq_v2/parent.rs:2666–2675` constructs a vector fault with `fault_elem: 0`.
- `lsq_v2/merge_buffer.rs:1070–1089,1132–1153` computes partial success, `vl_new` and truncation squash.
- `lsq_v2/core_adapter.rs:1700–1725` forwards the accumulated value and fault information, omitting `vl_new`, `dest_alias_old`, truncation and resume-specific information.
- `csr_file.rs:69–101,149–151,530–556,700–737` provides `vl`, `vtype` and `vcsr`, with no corresponding architectural `vstart` storage and write path.
- `decode.rs:1737–1759` nevertheless reads CSR `0x008`.

**Failing scenario**

A fault-only-first load successfully reads elements 0–4 and faults on element 5.

The parent can report element 0. Even if MergeBuffer receives the correct element, its resulting `vl_new=5` and truncation control disappear at the core adapter.

On a subsequent vector trap, Decode reads a `vstart` value that the current CSRFile cannot maintain.

**Impact**

Incorrect trap versus success classification, incorrect vector length, re-execution of completed elements and lost architectural state.

**Additional specification discrepancy**

`Spec/LSQv2_MergeBuffer_SubBlock_Spec.md:161–165` distinguishes faults using the first active element. The vendored Sail implementation, `sail/model/extensions/V/vext_mem_insts.sail:145–166`, tests whether the architectural element index equals zero.

With element zero masked and element one faulting, these rules differ. The independent upstream Sail executable must settle the golden comparison. The vendored codegen model is not the golden simulator, as `AGENTS.md:41–43` explicitly states.

**Correction**

Complete the entire functional path:

```text
faulting element and field
→ instruction-wide fault selection
→ definitive trap or partial success
→ surviving destination decisions
→ ordered VL / VSTART / VS update
→ precise restart and frontend action
```

The existing isolated MergeBuffer test at `tests/lsqv2_store_vec.rs:439–481,547–549` exercises local truncation. It does not verify this end-to-end path.

---

### B5. The destination allocation qualifier cannot represent all required reclamation states

**Evidence**

- `rename.rs:1175–1180` computes `allocated_new` by comparing physical IDs.
- `commit.rs:320–332` updates mappings only for `allocated_new`.
- `rename.rs:780–804` uses that same qualifier for replay and reclamation.
- `Spec/LSQv2_Block_Spec.md:494` requires `dest_alias_old` to free the newly allocated register and retain the previous mapping.
- `lsq_v2/merge_buffer.rs:1018–1053,1209–1212` produces that result.

**Failing scenario**

A vector tail uop allocates P72 to replace P31. First-fault truncation subsequently declares the whole destination unchanged.

- Leaving `allocated_new=1` installs P72 and frees P31.
- Clearing `allocated_new` prevents the map update but also prevents reclamation of P72 through the existing qualifier.

Neither interpretation suffices.

**Impact**

A live mapping can point to an unwritten physical register, or P72 leaks. Younger consumers may already depend on P72.

**Correction**

Represent at least three distinct outcomes:

| Outcome | Install new mapping | Release at normal retirement |
|---|---|---|
| No allocation | No | Nothing |
| Ordinary allocation | Yes | Previous mapping |
| Allocated but alias-old | No | New mapping |

Use an additional normal-destination disposition bit, or a tagged vector record with equivalent semantics. Redirect or repair dependent younger work before releasing the abandoned register.

A normal successful commit does not require an old-physical field in every ROB entry. The committed map can supply it with ordered forwarding.

---

### B6. The architectural successor PC is not maintained correctly

**Evidence**

- `commit.rs:1254–1259` calculates the normal retirement PC as `last_inst.pc + inst_size` for every final uop.
- `commit.rs:1005–1009` takes the saved PC for an interrupt with an empty ROB.
- `commit.rs:738–779` uses the saved PC for TLBI restart.
- `lsq_v2/core_adapter.rs:2599–2606` calculates an exclusive violation restart with `l.pc + 4`.
- `Spec/TraceCache_Block_Spec.md:165,228–232` requires resolved branch outcomes, including taken branches to their sequential address.

**Failing scenarios**

1. A correctly predicted taken JAL retires at `0x1000`, targeting `0x8000`. The ROB becomes empty before an interrupt. The saved PC is `0x1004`.
2. A compressed load at `0x2000` receives an exclusive RAR restart. Its successor is `0x2002`, while the adapter supplies `0x2004`.
3. A conditional branch is taken to its own fall-through address. An address comparison cannot recover the actual direction.

**Impact**

Incorrect EPC or restart PC and incorrect trace publication or predictor training.

**Correction**

Define an exact committed-successor mechanism:

- Final nonbranch uop uses the reconstructed fall-through.
- Nonfinal sibling retains the original instruction PC and explicit restart state.
- Taken control transfers use the resolved target.
- Actual branch direction survives independently through retirement and trace capture.
- Inclusive and exclusive LSQ restarts use the correct instruction boundary.

A branch outcome bit can be dense. Targets need a surviving functional source, such as a reserved tagged branch-result structure or a proven dynamic successor record with an exact fallback.

Reconstructing the original PC alone does not solve this problem.

---

### B7. Recovery can consume a reclaim beat without completing the physical free

**Evidence**

- `rob.rs:1109–1118,1217–1226` records pending reclamation when it emits a walk result.
- `rob.rs:1288–1302` sets `reclaimed`.
- `o3_control.rs:303–323` supplies `cmt_fip_full: false`.
- `rename.rs:765–820` conditionally processes the walk and FIP request.
- `commit.rs:532–539` can refuse a FIP write because the queue is full.
- `commit.rs:1308–1318` drains the FIP only through remaining free-list bandwidth.

**Failing scenario**

A backward walk offers eight two-destination uops. The FIP cannot accept another 16-register beat. The ROB has already scheduled their reclaimed marks, while Commit rejects the free request.

If the walk advances, ownership is lost. Backpressure can also leave Rename waiting without a mechanism to replay that beat.

**Impact**

Physical-register leaks, recovery stalls or accidental duplicate reclamation after a nested redirect.

**Correction**

Make reclamation a transactional handshake. Set `reclaimed` only when an ownership-bearing queue accepts every corresponding free, or retain the unaccepted beat and retry.

Give replay and reclaim separate acceptance and completion state. Verify progress under sustained normal retirement, FIP pressure and repeated redirects.

---

## High severity

### H1. The oldest-fault optimization needs stronger finality and priority rules

**Evidence**

`rob.rs:322–345,415–429,1534–1557` combines an existing per-entry fault with a shared oldest-fault slot. `read_operand.rs:154–167` also propagates decode faults. `fu_pool.rs:1588–1616` can replace fault information with a hardware trigger. `write_back.rs:783–799` creates return and fault reports.

**Failing scenario**

A younger illegal instruction reports a definitive fault. An older memory operation subsequently reports a provisional fault and replaces it. A replay or FOF resolution converts the older event into success. The younger fault has disappeared.

A second counterexample is two reports for the same owner with different fault priorities. An older-than comparator alone cannot resolve that tie.

**Impact**

Lost precise exceptions or incorrect causes and trap values.

**Correction**

A single oldest record is sufficient under the following proof obligations:

1. Only definitive, irrevocable faults enter it.
2. A superseding event guarantees the discarded owner's eventual squash.
3. Same-owner reports merge according to explicit architectural priority.
4. Current squash decisions exclude killed candidates before arbitration.
5. Decode faults, old buffered reports and new completion reports participate in one consistent reduction.
6. Completion cannot become retire-eligible before the matching fault decision is visible.
7. An interrupt, xRET or FOF success cannot accidentally consume a fault record as ordinary retirement.

Keep provisional fault arbitration in the LSU or vector machinery until these properties hold. A separate fault-present bit is a reasonable experiment if definitiveness cannot be established early.

### H2. A single serialized-result record is unsafe with the current producer classification

**Evidence**

- `decode.rs:559–585,863–883,1001–1008,1998–2004`
- `fu_pool.rs:739–745,793–805,1041–1047,1097–1103,1274–1276`
- `write_back.rs:741–752`
- `csr_file.rs:1180–1208,1257–1270`

**Failing scenario**

An older ordinary vector instruction produces an MSTATUS update. A younger serializing result occupies the sole shared record first. If the older update also requires the record, retirement waits for the older instruction while the younger owner cannot retire.

Additionally, an ordinary CSR write can be applied directly at WB. An interrupt taken before that instruction's retirement can observe state from an unretired instruction unless the implementation proves that execution is irrevocable.

MRET and SRET also use a fault-code-zero convention and are not explicitly covered by the current `serialize_after` expression.

**Impact**

Deadlock, speculative CSR visibility or lost privilege and vector effects.

**Correction**

Classify every producer by effect type and reserve capacity before admission. Separate:

- Ordinary sticky dirty/set effects.
- Explicit CSR replacements and clears.
- Serialized configuration and fence actions.
- xRET privilege and target updates.
- Vector partial-success and restart records.
- Commit-generated trap/interrupt updates.

Use one serialized record only after proving that all other producers have independent paths. Move architectural CSR writes to retirement or establish an explicit irrevocable execution condition.

### H3. Serialization needs an end-to-end ownership protocol

**Evidence**

`rename.rs:849–873,973–1040` implements serialize-before waiting and stops a bundle at a checkpoint trigger. `commit.rs:692–737` squashes younger work after retirement. `fetch.rs:707–723,1454–1457` holds a flush request until acceptance. `icache_v2.rs:1939–1959` has a further MMU fence wait.

**Failing scenario**

A Fence.I or translation fence is accepted. Rename stops the current bundle but allows younger allocation on the following cycle. Alternatively, a proposed admission gate releases as soon as the ROB owner retires while invalidation is still pending.

**Impact**

Younger work can use stale instructions, translations or vector configuration. A second action can be lost behind an occupied flush request.

**Correction**

Use an explicit per-thread serialization lifecycle:

```text
Idle → Admitted → Executing → Retired/action pending
     → Acknowledged → Idle
```

Include cancellation, fault, reset and nested redirect transitions. Keep the action alive after the ROB entry disappears. Preserve access scope, translation context and precise resume PC.

Gate both conventional and trace delivery where required. Preserve ordinary memory-fence ordering independently of frontend serialization.

### H4. Forced BB splits introduce a progress failure on absorbed instruction streams

**Evidence**

- `decode.rs:1030–1039,2149–2156,2269–2278` classifies true NOPs and suppresses their Rename-valid bits.
- `rename.rs:713–719` processes only valid instructions.
- `bpred_unit_v2.rs:970–1039` releases rows only on progress toward a committed row.
- `bpred_unit_v2.rs:1215–1237,1736–1754` requires free rows and checkpoint resources.
- `Spec/BPredUnitv2_Block_Spec.md:575–590` retains the commit target itself.

**Failing scenario**

Execute a sufficiently long branchless stream of `addi x0,x0,0` instructions. Forced BB splits allocate a new history row every 512 bytes. No instruction enters the ROB, so no normal commit advances the BPU release target.

With 64 initially available rows, approximately 32 KiB of such instructions can exhaust the entire pool, potentially earlier with existing occupancy.

**Impact**

Frontend deadlock with an empty ROB.

**Correction**

Provide ordered progress for empty or fully absorbed BBs. Options include a lightweight retirement marker, a proved safe release watermark for absorbed coverage, or special handling of artificial boundaries that preserves outstanding references.

The same mechanism must handle NOP-only trace cuts, cancellation and interrupt boundaries. Simply releasing an apparently unused row at Decode is unsafe.

### H5. Absent BB anchors and delayed BB reuse are insufficiently specified

**Evidence**

`docs/adr/ADR-0014-compact-banked-rob.md:119–127` permits an exceptional absent anchor. `Spec/BACv2_Block_Spec.md:639–651` prohibits one. `bac_v2.rs:620–626` panics on this condition. `bpred_unit_v2.rs:1157–1185` immediately truncates younger rows on squash.

**Failing scenario**

A fetch fault with no anchor reaches Commit. The exceptional record supplies the correct PC, but the BAC squash still requires a valid row. Alternatively, a pipelined resolve or PC lookup returns after its BB row has been freed and reassigned to a different path.

**Impact**

Failed recovery or reconstruction from the wrong dynamic BB. A valid row index and matching thread alone cannot distinguish two successive owners of the same row.

**Correction**

Guarantee an anchor for every admitted uop, including fault placeholders, or define a distinct anchorless predictor reset and recovery transaction.

Include head-window buffers, delayed lookup replies, outstanding branch resolves, training companions and surviving trace coverage in the BB lifetime proof. Use a generation or a drain-before-reuse handshake where needed.

### H6. Static SMT partitioning requires broader changes than ROB address decoding

**Evidence**

- `o3_control.rs:396–407` constructs the ROB with `ROB_POLICY_DYNAMIC`.
- `rob.rs:259–264,558–568` defines physical indexing and capacity.
- `rename.rs:657–673` uses total `ROB_SZ` when calculating live occupancy.
- `rename_map.rs:257–287,545–590` seeds the sole boot checkpoint for thread zero.
- `iew.rs:298–324` uses the global `ROB_PARTITION_SIZE`.
- `params.rs:37–38,228–232` defaults to one thread and 192 standalone entries.

**Failing scenario**

Enable two threads without changing the integrated construction. Both dynamic thread rings can start at physical slot zero. Even after selecting partitioned operation, a 16-slot thread's restore calculation can use a 32-slot modulus and thread one can lack a qualifying boot snapshot.

**Impact**

Cross-thread overwrite, incorrect recovery age or checkpoint CAM failure.

**Correction**

Define one partition descriptor shared by every consumer. Require equal division or explicitly configured nonoverlapping regions, eight-entry alignment, consistent modulus, thread-qualified tags and a valid committed fallback for each thread.

Include initial physical-register ownership and shared checkpoint resource fairness. Static ROB partitions alone do not provide SMT correctness.

### H7. Head release still has a stale-identity and irrevocability problem

**Evidence**

- `commit.rs:1057–1058` releases a not-ready head using only `rob_idx`.
- `lsq_v2/core_adapter.rs:1398–1428` searches SQ before LQ by index alone.
- `lsq_v2/core_adapter.rs:2728–2743` retains stores until drain.
- `lsq_v2/load_unit.rs:1342–1346,2023–2057` retains and compares a head authorization.
- `Spec/LSQv2_Block_Spec.md:68–70` specifies committed, exactly-once device access.

**Failing scenario**

An old store remains in the SQ after retiring. A new head load reuses its ROB index on the next wrap. The SQ-first search can identify the old store, preventing authorization of the actual head. SMT creates a similar collision.

A retained authorization can also become stale after cancellation and eventual reuse of the adapter's bounded identity.

**Impact**

Head-of-ROB deadlock or unauthorized side-effecting access.

**Correction**

Use a thread- and generation-qualified head token, translated to the exact LSQ allocation identity. Define when it is consumed, cleared, retried or revoked.

Distinguish readiness to execute at head from irrevocable authorization to issue a device access. Keep SC data readiness and LR/AMO ordering in the LSU.

The proposed `head_release` bit is a valid compression of the classification. It does not establish authorization safety.

### H8. Checkpoint release and recovery ordering remain incomplete

**Evidence**

`Spec/Rename_Block_Spec.md:47–72,76–111` requires precise prefix capture, exclusion of retiring owners and checkpoint-relative replay.

The current implementation:

- Stops at the first checkpoint trigger, `rename.rs:992–1040`.
- Captures the speculative map at save application, `rename_map.rs:830–838`.
- Selects restore candidates using the existing valid table, `rename_map.rs:545–590`.
- Applies retirement and releases before restore, `rename_map.rs:664–695,750–781`.
- Starts replay at the ROB head, `rob.rs:1021–1023`.

**Failing scenario**

A bundle contains an x5 write, checkpointed branch, another x5 write and a second branch. Capturing the map after the whole bundle incorporates the younger x5 mapping into the first snapshot.

On a later redirect, a simultaneously retiring snapshot can also be selected from the old validity state.

**Impact**

Recovery can restore a younger mapping or reference an already reclaimed register.

**Correction**

Implement the phase 1P/2G/2H checkpoint and recovery contracts before using the banked ROB as the comparison target. Select only surviving owners after retirement and squash exclusions. Replay from immediately after the selected snapshot, or from the current committed map.

Removing `has_ckpt` and `ckpt_id` is sound once the checkpoint table owns the complete lifecycle.

### H9. Partial acceptance must be atomic across all Rename resources

**Evidence**

`rename.rs:1092–1125,1128–1145,1191–1215,1284–1301` reserves resources and modifies scoreboard state before the ROB acceptance count is known. Full rollback is explicit for zero acceptance. A shorter nonzero acceptance blocks subsequent Rename without an equivalent visible suffix rollback.

**Failing scenario**

Rename proposes eight uops. A newly added bank, serialization-record or checkpoint constraint accepts only five. Physical allocations and speculative map changes for the other three remain pending.

**Impact**

Leaked physical registers, phantom speculative mappings, or incorrect scoreboard dependencies.

**Correction**

Compute one common accepted-prefix mask before publication, or implement suffix cancellation for every reservation. Include the checkpoint force, interval counter, observation tap and vector expansion progress.

This is a conditional integration hazard. Introducing additional rejection points makes it particularly important.

### H10. Banking adds backpressure to interfaces that currently assume acceptance

**Evidence**

`write_back.rs:831–843` marks completion-buffer entries processed and uses `try_call` for the ROB update. `commit.rs:1195–1245` performs multiple side effects with separate readiness checks. `rob.rs:882–918` reports `count_actual`.

**Failing scenario**

Four completions hit different rows of one single-write-port bank. The arbiter accepts one. WB retires the other three from its internal buffer after an unsuccessful update call.

Similarly, Commit can compute a prefix and publish some effects while another destination refuses them.

**Impact**

Lost completions or disagreement between ROB, committed map, LSQ, CSRFile and retirement counters.

**Correction**

Define lossless acceptance or guaranteed capacity at every added pipeline boundary. Commit must publish a single accepted retirement transaction. Partial WB grants need explicit masks and retained unaccepted payloads.

---

## Medium severity

### M1. Branch type compression has a dual-role JALR corner case

`decode.rs:442–449` can set both call and return for a JALR exchanging link registers. `decode.rs:896–912` prioritizes `Return` in the three-bit type. `bpred_unit_v2.rs:1084–1093,1128–1137` performs mutually exclusive push or pop.

`Spec/Decode_Block_Spec.md:28–32` requires both flags to be retained.

**Scenario and impact:** `jalr x5,0(x1)` requires the design to define both link-register actions. The current type loses the call component, affecting RAS repair.

**Correction:** Prove the existing encoding covers the approved predictor behavior or retain a dual-role qualifier in an execution or branch side record. Do not discard it merely because all eight branch-type codes fit.

### M2. The vector expansion limit differs between Decode and LSQ

`decode.rs:1090–1120` permits up to 64 indexed segment uops. `lsq_v2/config.rs:8–11` specifies eight. `Spec/LSQv2_Block_Spec.md:190,461` also assumes an eight-uop ceiling and a simpler destination progression.

**Scenario and impact:** Eight fields with eight index chunks can produce 64 uops, exceeding a 32-entry ROB. Any protocol requiring all siblings to be simultaneously resident can deadlock. The three-bit ordinal assumption also fails.

**Correction:** Establish the actual legal expansion envelope. Support streaming retirement and bounded ownership across partial expansion, or revise decomposition and reject unsupported forms consistently. Audit ordinal, sibling count, checkpoint and first-fault context widths separately.

### M3. The observation path can mask functional defects

`src/tb/sail-cosim.rs:398–523` directly reads ROB fields and the fflags SRAM. Lines 2356–2377 accumulate vector writes until `is_last_uop`. Lines 2452–2515 reconstruct retirement and traps from sequence transitions and snapshots.

**Scenario and impact:** A trap on a nonfinal vector uop, or successful FOF truncation that cancels the original last sibling, can leave the checker without the expected architectural completion. A debug PC copied from Decode could also agree with Sail while the reconstructed hardware PC is wrong.

**Correction:** Introduce an explicit retirement observation transaction. Compare the actual reconstructed functional PC against an independent original-PC probe. Define partial-vector trap, successful truncation and interrupt observations explicitly.

### M4. The reference contains expensive sequential-model operations

`rob.rs:1086–1126,1196–1234,1288–1305,1502–1566` scans entries for reclamation or WB. `rename_map.rs:664–685` examines checkpoint contents on committed mapping updates.

**Scenario and impact:** Translating these loops literally into a 192-entry implementation creates large comparator arrays, selection trees and broadcast wiring. Banking does not remove those costs automatically.

**Correction:** Replace ordinary indexed scans with direct addressing and bounded local updates. Use explicit cursors and bounded recovery intervals. Price associative checkpoint operations separately.

---

## Low severity

### L1. Documentation and executable configuration need reconciliation

`types.rs:136–143` describes a 14-slot update structure but defines 15 slots. ADR-0005 lines 60–63 describes a 10-bit packed IQ tag while `types.rs:17–27` packs 12 bits. ADR-0011's implementation-status text is stale.

**Scenario and impact:** An RTL designer takes these comments as authoritative and truncates a valid tag or omits an update slot.

**Correction:** Generate width checks from the actual configuration, including cross-block static assertions. Update the documentation during the eventual specification revision.

---

# 3. Complete ROB field disposition

This is the consumer audit of the current `ROBEntry` declaration at `rob.rs:76–113` and the head transport at `rob.rs:298–364`.

| Current field(s) | Actual consumer and evidence | Recommended disposition |
|---|---|---|
| `seqnum` | ProbeVal, checker and co-simulation, `sail-cosim.rs:418–424,2454–2481` | Probe only |
| `rob_idx`, `tid` | Completion, head, indexed lookup, recovery, `rob.rs:658–802,1502–1527` | Derive from occupied physical slot and partition |
| `rob_gen` | Redirect validation, fault selection, checkpoint owner, `commit.rs:850,922,1339`, `rename.rs:1252–1263` | Derive resident generation, retain incoming external tag |
| `pc` | Interrupt EPC, exception EPC, restart, resolve and retirement, `commit.rs:953–959,1005–1009,1095–1099,1254–1259,1370–1379` | Functional reconstruction plus independent probe |
| `bb_idx` | Predictor release, correction and training, `commit.rs:1262–1269,1366–1379` | Retain live anchor |
| `inst_size` | PC formation, branch key, resume and checker | Retain one bit for supported 16/32-bit instructions |
| `is_squashed` | Retirement exclusion, WB and recovery | Retain or prove equivalent kill-range representation |
| `is_executed` | Copied to head, `rob.rs:316,1527–1529`, with no Commit decision reading it | Probe or delete |
| `can_commit` | Ready prefix, fault handling, head release, reclaim | Functional status |
| `reclaimed` | Avoid repeated free and permit killed-entry drain, `rob.rs:899,1098,1208` | Retain until accepted-free protocol is proved |
| `fault` | Decode and WB fault attribution, Commit and branch filtering | Shared definitive record plus provisional-source retention |
| `num_dests`, `flat_dest_reg`, `phys_dest_reg` | Commit, RenameMap, recovery, co-sim | Compact normal and independent fflags descriptors |
| `allocated_new` | Commit, replay and reclaim, `commit.rs:320–332`, `rename.rs:788–804` | Preserve ownership semantics and add alias-old handling |
| `is_load` | Normal load boundary and head release, `commit.rs:1057,1173–1179` | Remove after migrating both functions |
| `is_store`, `is_lr` | Retirement counters and checker, `commit.rs:1173–1185` | ROB probe. Retain execution and LSU classification |
| `is_atomic` | Head transport and checker | ROB probe |
| `is_sc` | Head release and counters | Fold into head release, retain functional SC state in LSU |
| `inst_word` | LR fallback at insertion, `rob.rs:399–401`, and checker | Compute classification before storage, retain probe |
| `strictly_ordered` | Head authorization | Fold into `head_release` |
| `serialize_after` | Retirement stop and post-retirement action | Shared tagged owner with persistent admission gate |
| `mmu_fence` | Commit → Fetch → ICache → MMU, `commit.rs:712,1281` | Shared functional action payload |
| `num_misc_dests`, `dest_misc_reg_idx`, `dest_misc_reg_val` | Head transport and checker, `sail-cosim.rs:451–458` | Probe observation only. Actual CSR effects remain functional |
| `dest_fflags_val` | Checker fallback, `sail-cosim.rs:425–434` | Remove duplicate, observe physical composite |
| `trap_updates` | Normal vector effects, explicit CSR, xRET and trap updates, `commit.rs:192–210,1147–1172` | Split by effect class |
| `branch_type` | Branch resolution, predictor repair | Retain three bits with dual-role review |
| `is_uncond` | Branch correction and training | Derive for ordinary types, separate privileged action |
| `uop_idx` | Head transport. Functional vector identity also travels independently through Rename/Dispatch, `rename.rs:342–345` | Remove ROB duplicate only after vector restart interface is complete |
| `is_last_uop` | Instruction counting, PC, trace and checker | Retain, with explicit early-success handling |
| `has_ckpt`, `ckpt_id` | Retirement mask and squash, `rob.rs:902–904,1479,1637–1644` | Move association to RenameMap owner table |

The previous physical mapping is already carried to execution for vector old-destination dependencies at `rename.rs:384–390`, `dispatch.rs:757–771` and `read_operand.rs:906–930`. Removing its duplicate from retirement storage must preserve that execution path.

**Probe rule:** A field is eligible for `ProbeVal` only after its final functional reader has migrated. Instruction bits and PCs remain functional elsewhere in the processor.

---

# 4. Independent bit budget

## 4.1 Reference arithmetic

The ADR's arithmetic is correct for its listed fields.

| Group | Calculation | Bits |
|---|---|---:|
| Completion and recovery | Ready + squashed + reclaimed | 3 |
| PC | BB index 6 + valid 1 + offset 8 + size 1 | 16 |
| Other control | Final uop 1 + branch type 3 + head release 1 | 5 |
| Normal destination | Kind 2 + architectural 5 + physical 8 + allocated 1 | 16 |
| fflags destination | Valid 1 + physical 6 + allocated 1 | 8 |
| Vector effects | VS dirty + VXSAT set | 2 |
| **Total** | | **50** |

### Encoding validation

| Quantity | Configured value | Required width | Assessment |
|---|---:|---:|---|
| BB rows | 64 | 6 | Fits |
| BB span | 512 bytes | 8 halfword bits | Fits with mandatory split |
| Architectural INT/FP/VEC class | 32 each | 5 | Fits |
| Physical INT/FP/VEC class | 256 each | 8 | Fits |
| Physical fflags | 64 | 6 | Fits |
| Branch types | 8 | 3 | Fits exactly |
| ROB index | 32 / 192 | 5 / 8 | Fits |
| Occupancy | 0–32 / 0–192 | 6 / 8 | Must represent full |
| Bank row | 4 / 24 | 2 / 5 | Explicit modulo-24 wrap required |
| Checkpoint slots | 8 / 47 | 3 / 6 | Fits current 64-bit free mask |
| Vector element count | 0–128 | 8 | Required for VL and restart records |

Sources: `params.rs:15–16,37–71,113–130,224–232`, `types.rs:230–240`, `lsq_v2/config.rs:6–14`, `src/isa/gen/isa_config.rs:7–8`.

The physical flat bases are INT 0, FP 256, VEC 512 and fflags **834**. The last value includes the configured vector-element, vector-predicate and matrix physical ranges. Reconstruction must use configured bases rather than a simple two-bit class concatenation.

## 4.2 Revised experimental baseline

| Addition | Bits | Reason |
|---|---:|---|
| ADR reference | 50 | Listed common fields |
| `lq_snap` | 9 | Required load cancellation frontier |
| `vsq_snap` | 9 | Required store cancellation frontier |
| Normal destination disposition | 1 | Allocated but retain previous mapping |
| Resolved branch direction | 1 | Actual retirement outcome |
| **Conservative dense baseline** | **70** | Excludes branch targets and exceptional structures |

| Layout | 32 entries | 192 entries |
|---|---:|---:|
| 50 bits | 1,600 bits | 9,600 bits |
| 68 bits, including frontiers | 2,176 bits | 13,056 bits |
| 70 bits | 2,240 bits | 13,440 bits |

The 70-bit choice assumes vector-specific metadata and resolved targets remain externally available. An extra branch qualifier, fault bit or replay-attempt field may be needed depending on the final contracts.

It is possible to retain a 50-bit common payload by moving these functions into side structures. Those structures still count toward implementation cost.

## 4.3 Shared and replicated storage

These are illustrative logical storage requirements, excluding SRAM overhead, wiring and arbitration.

| Structure | 32-entry study | 192-entry study | Qualification |
|---|---:|---:|---|
| Head, tail, count, two-bit tail generation | 18 bits/thread | 26 bits/thread | Head or tail can be redundant |
| Stable BB bases, 64 × 59 | 3,776 bits | 3,776 bits | 64-bit addresses, 32-byte alignment |
| Eight-lane registered 45-bit payload window, valid and tag | 424 bits | 448 bits | Plus status and additional fields |
| One additional mapping copy, 24 bits/entry | 768 bits | 4,608 bits | Two copies for two independent extra reads |
| Existing `FaultInfo` plus tag | 264 bits | 267 bits | Includes validity, excludes optional precise PC and vector metadata |
| Optional full exceptional PC | 64 bits | 64 bits | Per relevant record |
| Current `TrapUpdateSet` | 975 bits | 975 bits | One shared instance if reused in full |
| Current MMU fence payload | 107 bits | 107 bits | Before outer validity and owner |
| Free-in-progress queue, 32 × 10-bit physical ID | 320 bits/thread | 320 bits/thread | Plus pointers and occupancy |
| Raw checkpoint owner tags and valid | 64 bits | 517 bits | Eight or 47 slots, excludes map contents and thread/boot metadata |

Relevant implementation evidence includes `types.rs:120–144,3995–4005`, `rob.rs:447–471`, `rename_map.rs:181–202`, `o3_control.rs:365–367`.

The per-thread checkpoint count at 192 entries must be explicitly selected. `o3_core.rs:131–135` still instantiates eight checkpoints when only ROB size is changed. The standalone parameter formula generates 47.

### A significant area opportunity

A straightforward immutable BB-base array alone costs **2.36 times the entire 32-entry, 50-bit ROB payload**.

Because the BB starts on a 32-byte window and its proposed span is at most 16 windows, investigate retaining the existing mutable end-window base plus a four-bit window-distance field:

```text
stable_start = ending_window_base − (window_distance × 32)
```

This could reduce incremental base storage to 256 bits across 64 rows. It requires a coherent update proof, exact handling of corrections and a priced reconstruction path. Keeping a distinct immutable base remains simpler and safer.

Other potential savings:

- Eliminate `bb_valid` if every admitted entry must have a valid BB anchor.
- Eliminate a mapping allocation qualifier only after proving the class always allocates when present. `rename_map.rs:376–384` currently permits pinned mappings.
- Derive occupancy from one pointer, count and generation if doing so meets timing.
- Remove replicated per-checkpoint absolute positions once bounded owner tags and lifecycle ordering replace their consumers.

Do not remove `reclaimed` until an equivalent accepted-free invariant exists.

---

# 5. Derived identity and generation proof

## 5.1 The mathematical derivation is sound under restricted conditions

Let:

- \(M\) be partition capacity.
- \(A\) be the absolute next allocation position.
- \(N\) be allocated occupancy.
- \(T=A\bmod M\).
- \(G=\lfloor A/M\rfloor\bmod4\).

An occupied slot corresponds to a unique position in:

\[
[A-N,\ A)
\]

For index \(i\), its age relative to the next allocation is:

\[
d=(T-i)\bmod M
\]

When the ring is full and \(d=0\), substitute \(M\). The allocation position is \(A-d\).

Therefore:

\[
generation(i)=\left(G-[i\ge T]\right)\bmod4
\]

This is valid for every occupied slot, including a full ring. The occupancy predicate must precede generation interpretation.

| Situation | Required treatment |
|---|---|
| Empty | No position is live |
| Full | Head equals tail. Count distinguishes full from empty |
| Partial wrap | Entries at or above tail belong to the preceding generation |
| Squash | Keep allocated positions until draining |
| Replay in place | Preserve owner and distinguish execution attempts |
| Simultaneous retirement and insertion | Old state supplies retirement. New state publishes replacements |
| Non-power-of-two capacity | Compare and wrap at actual capacity |

I independently checked the transition arithmetic in memory over partition sizes 8, 16, 32, 96 and 192, including legal simultaneous retirement and insertion counts up to eight. The checks included **71,328 transitions for 32 entries and 2,916,288 for 192 entries**, together with separate generation checks across wrap.

These checks establish arithmetic consistency only.

## 5.2 The required hardware invariant is stronger

`rob.rs:815–824,1573–1633,1680–1726` currently evaluates insertion capacity before retirement. A full ROB therefore cannot simply reuse all newly retired slots on the same edge.

The proposed same-edge reuse would change admission semantics and requires:

1. Old-generation reads and retirement effects.
2. A definitive accepted retirement count.
3. Suppression of killed or stale completion updates.
4. New payload and status initialization.
5. Publication of new generation and occupancy.

A RAM with write-first read-during-write behavior needs explicit old-data handling.

## 5.3 Two generation bits cannot prove stale-response safety

A tag repeats after \(4M\) allocations.

| Capacity | Allocations until an old tag repeats | Minimum allocation cycles at eight per cycle |
|---:|---:|---:|
| 16 | 64 | 8 |
| 32 | 128 | 16 |
| 96 | 384 | 48 |
| 192 | 768 | 96 |

A wrong-path transaction can remain externally outstanding while new instructions allocate and retire.

Generation filtering alone also cannot distinguish two execution attempts belonging to the same live uop.

The required invariant is that **no outstanding reference can survive until its identity becomes ambiguous**. This includes replay responses, translation returns, WB buffers, FIP beats, checkpoints, wakeups, delayed branch results and trace capture.

The implementation additionally carries 64-bit allocation positions and maps them to a 16-bit LSQ identity at `lsq_v2/core_adapter.rs:1076,1112,2054,2092`. Those domains require independent distance and lifetime proofs.

A wider generation reduces practical pressure. Without a bound or cancellation protocol it does not establish correctness.

---

# 6. PC reconstruction and frontend integration

The proposed last-halfword representation is appropriate.

\[
last2=base+2\times offset
\]

\[
pc=last2-(is32?2:0)
\]

\[
fallthrough=last2+2
\]

`fetch.rs:287–314,1005–1021` already implements the important successor-stamp rule for straddling instructions.

### Required corner cases

| Case | Required behavior |
|---|---|
| Compressed instruction | Its PC equals the last-halfword key |
| Ordinary 32-bit instruction | Subtract two from the key |
| 32-bit straddle | Use the successor FT's BB stamp |
| Straddle at forced split | Permit offset zero and PC equal to new base minus two |
| Last compressed instruction in span | Offset 255 remains legal |
| Next sequential FT outside span | Allocate a new BB before confirmation |
| BTB miss hiding a branch | Retain the actual decoded classification |
| Multiple branches in one FT | Each uop retains its own type, offset and outcome |
| Actual taken versus not-taken | Use resolved direction and target |
| Trace entering another BB | Bind the current confirmed dynamic stamp |
| Fault on second halfword | EPC is the instruction start. Trap value is the faulting parcel address |
| Interrupt at empty ROB | Use exact architectural successor state |

`fetch.rs:412–432` currently creates fault placeholders with size four. Applying ordinary last-halfword arithmetic to an unknown first-parcel fetch fault at offset 510 can generate an unrepresentable key at offset 512. Fault placeholders need an explicit encoding or precise-PC escape.

`bpred_unit_v2.rs:1293–1303,1468–1475,1792–1809` overwrites the ending FT base. This confirms the need for stable start information. Preserve the ending-window metadata because current training and history repair consume it at `bpred_unit_v2.rs:333–345,1103–1123`.

Artificial boundaries must not introduce synthetic direction history. They must allocate and retire predictor checkpoints coherently, including when provisional paired predictions are corrected.

Trace capture must use the independent acceptance and retirement tap required by `Spec/TraceCache_Block_Spec.md:209–235`. A trace's cached template cannot supply dynamic ROB or BB identity.

---

# 7. Destination mappings, CSR effects and load retirement

## 7.1 Repeated mapping updates

The existing RenameMap commitment logic does an important thing correctly. It forwards the latest earlier update within the commit group, `rename_map.rs:469–489`.

For three writes to x5:

```text
Initial architectural mapping    P10
First result                     P20
Second result                    P21
Third result                     P22
```

The correct frees are P10, P20 and P21. The surviving map is P22.

The same rule applies to independent fflags mappings. For a squash after the first writer, reclaim P21 and P22 while preserving P20.

Checkpointed and recovered mappings must never refer to any published free-list entry.

## 7.2 fflags

The proposed specialized descriptor is justified.

- `decode.rs:814–852` discards x0 first and injects fflags independently.
- `fu_pool.rs:1552–1568` produces the composite result.
- `write_back.rs:732–735` writes the physical fflags file.
- `rename_map.rs:509–519` identifies the committed physical mapping.
- `csr_file.rs:854–913` reads the committed composite.

The physical value is an eight-bit fcsr composite. The six-bit ROB field indexes that physical register.

A flags-only instruction must work with normal destination kind `none`. A vector FP instruction can require both mappings. Neither path may assume that the second descriptor always occupies conventional destination position one.

## 7.3 Sticky effects

The ordinary vector and FP reduction can be compact if its ordering is explicit.

- VS dirty and VXSAT set are monotonic ordinary effects.
- Explicit VCSR writes and clears replace selected state.
- FRM and fflags changes preserve their composite-register semantics.
- xRET and traps can replace privilege and MSTATUS state.

`commit.rs:1147–1171` currently aggregates normal effects. `csr_file.rs:1180–1197` recognizes explicit VCSR replacement separately from sticky saturation.

A sequence `saturate → clear → saturate` must end with VXSAT set. A sequence `saturate → clear` must end clear. A single OR reduction across a replacing write violates the second case.

The design should also enumerate destination-less state changes. Ordinary destination-based FP dirty inference is acceptable only for a proved instruction classification.

## 7.4 Removing `is_load`

The proposed retirement-bound replacement is **conditionally sound**.

For a normally retired prefix ending at allocation position \(P\), every load in the same thread at or before \(P\) has retired, provided that killed entries have already been removed from the relevant LSQ eligibility set.

`lsq_v2/core_adapter.rs:1730–1763,2685–2704` already selects actual load entries by the supplied bound and ignores an empty interval. Stores have an analogous bound at `2706–2725`.

The remaining obligations are:

- Never advance the normal retirement watermark for killed-entry drain.
- Keep inclusive replay, exclusive replay and partial-vector grants distinct.
- Translate to the parent's actual functional queue and ROB keys.
- Guarantee receipt or retain a pending watermark.
- Handle AMO halves and SC outcomes exactly once.
- Preserve the separately qualified head-release mechanism.

The optimization removes a ROB bit and the maximum-load-position reduction. It can increase LSQ activity on nonmemory retirement cycles. Measure that energy cost.

---

# 8. RTL and physical feasibility

## 8.1 Bank geometry

For a partition of capacity \(M\) divisible by eight:

\[
bank=(partitionBase+i)\bmod8
\]

\[
row=\lfloor(partitionBase+i)/8\rfloor
\]

Every contiguous group of eight accesses one slot per bank, including wraparound. This property is sound.

It applies to a single ordered window. It provides no guarantee for arbitrary writeback or indexed access.

### Port demand

| Consumer | Maximum logical demand | Conflict concern |
|---|---:|---|
| Rename allocation | 8 writes | One per bank with aligned partition |
| Commit head window | 8 reads | One per bank |
| WB status | Up to 8 updates | Multiple rows of one bank |
| Decode fault reports | Up to the accepted insertion width | Simultaneous with WB faults |
| Branch resolution | 2 indexed reads | Both can hit one bank |
| Redirect arbitration | 1 selected indexed query | Can overlap resolve queries |
| Forward mapping walk | 8 reads | Conflicts with head and reclaim |
| Backward mapping walk | 8 reads | Conflicts with head and replay |
| Dispatch frontier updates | Up to accepted Dispatch width | Additional write plane |
| BB metadata reads | Last retirement, head exception and branch queries as applicable | Arbitrary BB rows |

Source evidence: `params.rs:6–16,136–148,199–201,224`, `commit.rs:801–850,1327–1393`, `rob.rs:1042–1128`, `types.rs:2013–2014`.

The selected redirect and two normal resolves may permit sharing when they name the same owner. The implementation must prove that overlap before reducing port counts.

### Same-bank completion pressure

Eight uniformly distributed WB requests across eight banks would touch an expected:

\[
8\left(1-(7/8)^8\right)\approx5.25
\]

distinct banks. A simple one-write-per-bank status structure accepts approximately 5.25 of those eight requests immediately under that illustrative distribution.

Real completion traffic is correlated. A bank can receive four distinct resident updates at 32 entries and eight at 192 entries.

I recommend evaluating a dense, flop-based completion plane with independently decoded masks first. Exceptional payload selection should be separate from the per-slot status update.

## 8.2 Recommended physical alternatives

| Organization | Advantages | Costs |
|---|---|---|
| Flop status, 1R1W payload, time-shared mapping reads | Small initial experiment | Recovery stalls and indexed-query arbitration |
| Flop status, 1R1W payload, replicated mapping planes | Independent replay and reclaim bandwidth | Additional 1,536 / 9,216 mapping bits for two replicas |
| Separate branch metadata structure | Removes random reads from wide payload | Allocation, lifetime and target storage |
| Aligned-row head read | Simpler steering | Can strand seven retirement positions at offset seven |
| Registered rotating window | Supports arbitrary head alignment | Window tags, retention, refill, bypass and kill logic |

For 32 entries, four rows per bank are sufficiently shallow that a flop implementation may outperform a small synthesized memory. The 24-row study should be evaluated independently.

## 8.3 FO4 assessment

The hw-dev high-frequency target allows 8–10 FO4 per stage, with roughly 5–8 FO4 available for logic after register overhead.

| Operation | First-order delay estimate |
|---|---:|
| Small array read | ~5 FO4 |
| Eight-way rotation | ~6 FO4 |
| Eight-lane reduction | ≥3 FO4 before selection |
| Eight- to ten-bit equality | ~4–4.3 FO4 |
| Eight-bit magnitude comparison | ~6 FO4 |
| General 64-bit prefix addition | ~12 FO4 |
| 64-row metadata memory | ~8 FO4 |

These are guideline estimates. They do not include routing, fanout or a characterized memory macro.

A path combining the payload read, rotation and prefix already exceeds the available logic budget. Adding BB lookup, trap selection, mapping forwarding and free-list routing is untenable in one stage.

### Suggested cuts to evaluate

| Stage | Work |
|---|---|
| H0 | Registered head descriptors, row selects and occupancy masks |
| H1 | Bank-order payload and mapping reads |
| H2 | Rotation, retained suffix merge and live-tag validation |
| H3 | Narrow eligibility prefix and exception/serialization bounds |
| H4 | Selected retirement effects, ordered map publication and watermark enqueue |

Run the PC-base lookup separately and prefetch it for the likely retirement endpoint or trap head. The 512-byte alignment geometry may simplify address arithmetic using low-bit composition and carry handling.

For WB, separate owner validation, status decoding and accepted update publication. For recovery, retain progress independently at each walk.

**Important performance qualification:** after a one-uop retirement the registered window must retain seven positions and refill exactly one. A design that rereads the entire window through several stages after every partial retirement will not sustain eight-wide commit.

Additional risks include:

- A sixteen-destination Commit group needs two map updates per lane and same-register forwarding. The implemented 16-wide path matches that logical maximum.
- Two eight-uop recovery walks imply up to 16 survivor updates and 16 reclaimed register IDs concurrently, although the current ROB shares one walk response width.
- Normal retirement can consume all 16 free-list inputs and starve the FIP.
- The current store bridge commits at most four qualifying store records per pass at `lsq_v2/core_adapter.rs:1812–1819`.
- Eight branch retirements can consume BB rows faster than the current one-row-per-cycle release walk, `bpred_unit_v2.rs:970–1036`.
- At 192 entries, a pathological branch-dense stream can exhaust the 64-row predictor pool before reaching ROB capacity.

Require bounded progress for older retirement, redirect lookup, both walks and each active thread. Pure commit priority is insufficient if recovery resources can indefinitely starve.

---

# 9. Open architectural decisions for the owner

These choices affect functionality or architectural cost sufficiently to require explicit rulings.

| Decision | Recommended starting choice | Alternative and tradeoff |
|---|---|---|
| LSQ recovery frontiers | Coherent 18-bit indexed sidecar | Reconstruct from ordered queue state with a new proof and revised spec |
| Vector partial retirement | Explicit instruction/chunk retirement state | Change decomposition order and prove equivalent dependencies |
| FOF and alias-old | Tagged vector disposition records | Dense extra disposition bit with replay repair |
| Fault records | One definitive fault plus retained provisional producer state | Small ordered fault queue with admission credits |
| Branch outcomes and targets | Tagged branch-result storage with exact retirement access | Successor-derived target with guaranteed fallback |
| Generation lifetime | Two-bit generation plus enforced outstanding-reference drain | Wider generation and a separately established latency bound |
| BB-anchor absence | Require a valid anchor for every admission | Define an anchorless predictor recovery transaction |
| Absorbed instruction progress | Ordered empty-BB progress indication | Lightweight ROB marker consuming occasional bandwidth |
| Recovery bandwidth | Time-share mapping ports with bounded stalls initially | Replicate mapping reads to sustain concurrent walks |
| Same-cycle full reuse | Preserve conservative admission initially | Implement retirement-credit forwarding and old-data bypass |
| SMT | Explicit partition descriptors and one selected retirement thread per cycle | Multiple simultaneous heads with additional ports |

The existing owner decisions on static partitioning, branch-type retention and forced splitting can remain in force. Their supporting protocols need completion.

---

# 10. Verification matrix

The current reference must first be qualified against the architectural and block contracts. Differential equivalence to an incorrect baseline would reproduce its defects.

| Area | Directed tests | Required assertion or oracle |
|---|---|---|
| Ring identity | Every head, tail and occupancy, full/empty, wrap, simultaneous pop/push | Unique live identity, correct generation, no holes |
| Stale responses | Old completion after one and four wraps, stale replay attempt, delayed translation | No PRF write, wakeup, fault, bypass or ready update for dead owner |
| SMT | Two aligned partitions, coincident same-index traffic, independent redirects | No cross-thread ownership or release |
| Bank conflicts | All WB lanes target one bank, overlapping head/tail and recovery | Every accepted event applied once, every refused event retained |
| Partial retirement | Prefix lengths 0–8 at every offset | Retained suffix remains ordered and live |
| BB reconstruction | Offset 0/255, 510-byte start, cross-FT and cross-BB straddle | Functional reconstructed PC equals independent original-PC probe |
| BB lifetime | 64-row exhaustion, NOP-only streams, delayed returns, row reuse | No live reference to a freed or rebound base. Eventual progress |
| Branches | BTB miss, multiple branches, correct taken, misprediction, sequential-address taken, dual-link JALR | Correct target, direction, RAS and committed successor |
| Trace | Dual-source boundaries, correction, stale capture, partial split | Each accepted template published only after successful retirement |
| Exceptions | Decode fault plus WB faults, equal-owner reports, trigger priority, replay revocation | Oldest definitive eligible fault wins with exact cause and data |
| Interrupts | Empty/full ROB, pending fault, partial vector, side-effecting load, xRET | Exact architectural EPC and restart state |
| FP and CSR | Flags-only, two destinations, repeated fflags writers, explicit clear, CSR followed by IRQ | Committed FCSR/FRM/fflags, FS and privilege match golden state |
| Vector | Segment fields, repeated destinations, indexed expansion above eight, FOF masked element zero, truncation, `vstart` | Compare VL, VSTART, VXSAT, VS, vector bytes and individual store visibility |
| Memory | Inclusive/exclusive replay, compressed RAR, AMO/LR/SC, old SQ index reuse | No premature release or duplicate side effect |
| Checkpoints | Seven usable slots, mandatory boundary, retiring owner, pending save, nested redirect | Exact committed fallback and surviving prefix |
| Free list | Full FIP, stopped walks, second redirect, same-register chains | Conservation and uniqueness of every physical allocation |
| Serialization | Fence.I, SFENCE, HFENCE, CSR, VSET, xRET, cancellation and acknowledgment stalls | No younger original instruction admitted before authorized completion |

### Randomized differential testing

Use three independent views:

1. A sequential architectural and mapping oracle.
2. The corrected unbanked Ratchet CL implementation.
3. The compact banked implementation.

Randomize allocation width, retirement readiness, completion order, nested redirects, memory latency, queue pressure, record exhaustion, replay and generation wrap.

Compare accepted-event order, architecture-visible retirement, speculative and committed maps, live physical ownership, BB references, memory effects and checkpoint contents. Compare transaction order across permitted latency differences.

Useful starting tests include `tests/rob.rs:125–225,227–325`, `tests/commit.rs:281–375,480–512`, `tests/decode.rs:372–403` and `tests/lsqv2_store_vec.rs:391–549`.

### Sail co-simulation

Use the upstream golden simulator specified in `AGENTS.md`. Run targeted bare-metal cases first, followed by the repository's existing full ISA and randomized CI infrastructure.

Explicitly observe the actual hardware-derived PC, trap values, privileged state, vector restart state, store addresses and committed physical results. Require a sensitivity test that intentionally corrupting a reconstructed field causes the comparison to fail.

### Timing and area studies

For both configurations, measure:

- Synthesized sequential and combinational area by plane.
- Actual macro availability and read-during-write semantics.
- Status fanout and multiwriter decode.
- Rotation, checkpoint lookup, map forwarding and BB lookup timing.
- Registered-window occupancy, refill bubbles and first-head latency.
- Same-bank conflict distributions.
- Recovery cycles and free-list pressure.
- BB allocation stalls and artificial-boundary frequency.
- Sustained retirement throughput, redirects and application IPC.
- Dynamic energy attributable to replicated mappings and metadata lookup.

Compare against an equally optimized unbanked implementation with equivalent functionality.

---

# 11. Implementation dependencies

The current phase 5E dependency on phase 3E is insufficient for a complete compact-ROB qualification.

I recommend the following dependency sequence.

1. **Correct the functional oracle.** Establish stale-response rejection, exact successor PC, precise vector delivery and reliable reclamation.
2. **Freeze interfaces.** Define checkpoint owners, execution-attempt identity, LSQ frontiers, exception finality and serialization acknowledgment.
3. **Complete frontend lifetime support.** Implement immutable BB-start information, artificial-boundary allocation, empty-BB progress and delayed-reference protection.
4. **Complete checkpoint sharing and backend admission.** Qualify the phase 1P, 2G, 2H and 3E functionality.
5. **Complete vector and CSR retirement.** Prove partial effects, alias handling, committed fflags and restart semantics.
6. **Introduce banked storage as a separate experiment.** Initially preserve conservative latency and admission semantics.
7. **Evaluate timing-driven alternatives.** Introduce pipelining, forwarding and replication individually, with measured performance effects.
8. **Run Ratchet compiler checks, differential verification, Sail and physical qualification.**

The plan already identifies backend and measurement tasks at `docs/plans/2026-12-30-paired-frontend-trace-implementation.md:88,105–106,121,172–176`. Extend the qualification dependencies to include the frontend and LSU contracts above.

---

# 12. Sound aspects worth retaining

- **One ROB slot per uop.** This provides a straightforward independent completion and recovery identity.
- **Eight interleaved banks.** The sequential-window geometry is valid for aligned, divisible partitions.
- **Derived resident identity.** Slot index, thread and generation are mathematically recoverable under the stated contiguous-ring invariant.
- **Separate status and payload planes.** Frequent completion writes should avoid wide payload rewrites.
- **Last-halfword PC offset.** The representation handles compressed and straddling instruction addresses naturally.
- **Actual branch classification and instruction size.** Both remain necessary despite BB metadata.
- **Specialized fflags mapping.** The current decoded destination shapes justify it.
- **Shared exceptional state.** Wide generic CSR envelopes are inappropriate for every ordinary ROB entry.
- **Checkpoint ownership in RenameMap.** This can eliminate duplicated ROB association storage once the lifecycle is authoritative.
- **Common LSQ retirement watermark.** The simplification is valid when coupled to the corrected release and cancellation protocol.
- **Separate experimental qualification.** Retaining the unbanked reference and requiring measured approval is the correct project policy.

## Final recommendation

**Revise ADR-0014 before treating the 50-bit layout as implementation-ready.** The major risk is the transfer of functional obligations into loosely specified shared structures. Several of those obligations are already missing from the current CL integration.

The banked experiment remains worthwhile. Its acceptance criterion should be exact architectural behavior, bounded progress and measured implementation cost. The 50-bit figure should remain a compression target.

This was a read-only review. I made no repository changes, commits, pushes or merges. The working tree remained clean. I performed source inspection and independent arithmetic checks, without running the Rust build, Ratchet compiler driver, Sail co-simulation, synthesis or physical timing analysis.
