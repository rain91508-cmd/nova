# ADR-0012 — Share a Rename checkpoint across younger branches in the same bundle

Accepted on 2026-12-30 for the wide delivery design. The [session](../plans/trace-cache-grill.md) records TC-24 through TC-26. For ordinary branch requests this decision replaces the full-pool stall in the [allocation guard](../records/landing_2026-12-26-hw-friendly-ckpt-alloc-guard.md). Mandatory saves retain their capacity guard.

Nova needs to accept several control transfers in a wide Rename bundle. We chose one precise mapping snapshot through the first checkpoint trigger in the accepted prefix. Later ordinary branches in the same bundle can use that snapshot and replay surviving destination updates. This removes a branch-driven width limit without requiring a second full snapshot write path.

## Which branches request a snapshot

TC-25 B selects conditional branches and all indirect control transfers, including indirect calls and returns. Skip the branch request for a direct unconditional jump or direct call only when the frontend has verified that the delivered successor matches the decoded target. Apply this rule to both Decode and trace delivery. A static target stored in a trace alone cannot establish the dynamic match. When verification is absent, request a snapshot. Preserve periodic, forced and serialization requirements independently.

Use the [decoded branch type](../../src/cl/decode.rs#L896) and produce the verified result before Rename. Keep target arithmetic off the first-trigger selector. A skipped direct call still writes its link register. A subsequent snapshot includes that write unless overwritten before the snapshot. A recovery boundary before the snapshot needs an older base. Branch confidence, pair confidence and trace profitability do not gate these requests.

In the nine-region diagnostic, assuming every unconditional direct target verified, this saves 2,323 writes and places 4,229 more snapshots exactly at conditional or indirect transfers. Both policies take 91,476 modeled cycles. Validate actual verification coverage and redirect-weighted recovery before estimating an IPC effect.

## When all usable slots are occupied

TC-26 B preserves the configured pool size. [O3Core](../../src/cl/o3_core.rs#L33) defaults to 32 ROB slots and [instantiates eight checkpoint slots](../../src/cl/o3_core.rs#L131) throughout [O3Control](../../src/cl/o3_control.rs#L364). [Slot zero](../../src/cl/rename_map.rs#L287) is reserved for boot, leaving seven usable. The [standalone defaults](../../src/cl/params.rs#L220) give 192 ROB slots and 47 total checkpoints, 46 usable. Use that pair as a separate scale study. Increasing only the core ROB parameter still leaves eight total checkpoints. Preserve the integrated sizes under [ADR-0003](ADR-0003-configuration-parity.md) and test both sizes explicitly.

A full checkpoint pool suppresses an ordinary branch save. Rename may accept that branch and younger lanes up to the first mandatory stop. Consult registered availability net of outstanding reservations. A busy save path with free capacity remains a separate structural hazard.

Advance the interval by the positions actually accepted. With 15 elapsed positions and no slot, accept an ordinary branch at lane zero and stop before lane one, where 16 positions have elapsed. A skipped request consumes no slot, records no ROB association and resets no counter. Stall before an unsatisfied periodic, forced or serialization save, even when that lane is also an ordinary branch. Preserve existing serialization stops. Clear a force only on acceptance of the required save. After a save, count the accepted suffix from that boundary.

On a redirect restore the nearest surviving same-thread snapshot at or before the boundary and replay only surviving younger mappings. If no such snapshot survives, start from the up-to-date committed map and walk surviving uncommitted entries. Resolve retirement, pending saves, squash and slot reuse consistently. The periodic threshold limits accepted positions between saves. It does not guarantee a fixed recovery latency.

## Considered options

- Keep ending the bundle at the first trigger. Consecutive saves remove the pending-save bubble but still strand the younger lanes.
- Take one precise snapshot and stop before the second trigger. This improves utilization but limits throughput on branch-dense paths.
- Save two precise prefixes. This reduces repair work for a second branch at the cost of another checkpoint allocation, another recoverable map state and additional ROB bookkeeping.
- Request on every control transfer. A verified direct call may take the only snapshot before a subsequent conditional branch.
- Suppress high-confidence conditional requests. This requires final confidence for each dynamic branch, including any prediction correction. Revisit after measuring recovery costs.
- Stall every requesting branch on exhaustion. This can block Rename behind an older retirement stall even when an older recovery base is available.

## Consequences

[ADR-0011](ADR-0011-per-uop-rob.md) fixes the unit of allocation, retirement bandwidth and squash at one micro-op. A shared snapshot changes only the recovery base. The ROB keeps consecutive slots for sibling micro-ops and permits a squash between them. A later branch needs the mappings of instructions that survive through its recovery boundary. Starting the forward walk at the ROB head would waste the distance already covered by the snapshot. The recovery design must use the selected checkpoint boundary, handle unavailable or retired anchors with a valid older base, and preserve separate physical register reclamation.

A model of the nine scalar regions with ideal supply and approximate Dispatch admits 6.38 instructions per cycle with sharing and 6.31 with two precise prefixes. This supports evaluating one save path. The model excludes recovery latency, finite checkpoint capacity and true execution dependencies. The decision does not assume an IPC advantage.

## Proposed physical ROB organization

The owner requested a banked implementation proposal. The physical layout and timing remain open for validation. TC-24 settles checkpoint sharing independently. [ADR-0014](ADR-0014-compact-banked-rob.md) refines this proposal with derived identity, compact payload, and shared fault/serialization/checkpoint state; the experiment uses that entry layout rather than duplicating the owner and fault metadata in each entry.

Use eight interleaved banks with four slots each at the 32-entry integrated reference. The revised experiment uses power-of-two, eight-aligned equal static thread partitions. Scale to 128 and/or 256 entries rather than the existing non-power-of-two 192-entry study. The executable baseline is unchanged. Bank is the low three bits of the physical slot and row is the remaining bits. Wrap each thread at its partition capacity. Keep one generation-qualified ROB identity per micro-op, derived from the live ring. Each slot retains independent completion, fault attribution and recovery state. Reconstruct exact instruction PC under ADR-0014, including discontinuous trace paths.

```text
Rename accepted prefix   -> rotate by tail offset -> B0 B1 B2 B3 B4 B5 B6 B7
Commit window, head = 3  <- order by head offset  <-  1  1  1  0  0  0  0  0   row
Oldest to youngest          B3 B4 B5 B6 B7 B0 B1 B2
```

For a head at row r, bank b, banks below b read the next row modulo the rows per bank. The rest read r. Mask unavailable slots. Any eight consecutive slots use each bank once, including across 31 to 0 or 255 to 0 at those reference capacities. Apply inverse steering to tail writes. Each aligned partition has power-of-two capacity at least eight for this experiment. Other partition sizes or simultaneous thread windows require separate arbitration or a different layout.

- **Payload.** Budget one read and one write per bank per cycle for a single head window and tail bundle. On same-slot retire and reuse, consume the old payload before publishing the new generation. Keep the [ordered ready prefix](../../src/cl/commit.rs#L1132) across rows, Rename groups and trace boundaries. Count an architectural instruction at its last micro-op. A blocked lane holds back only itself and younger lanes.
- **Status.** Use a separate per-slot array for completion and commit eligibility. Decode generation-checked writeback masks there so independent updates to one bank can coexist. Price the multiwriter logic separately. Keep wide fault details in the shared definitive fault record. The checkpoint table owns the qualified association and lifetime, not the ROB entry. Invalidate stale associations on squash and reuse. Buffer WB events per lane and accept updates losslessly under ADR-0014.
- **Recovery and queries.** Forward mapping replay and backward register reclamation may hit the same bank while older instructions retire. Provision a separate narrow read view of the mapping and reclamation fields if both walks must sustain eight slots per cycle alongside Commit. That case needs two extra reads per bank for the two walks, with coherent writes. Compare against time-sharing the ports with explicit stalls, bounded progress and measured recovery cycles. Arbitrary indexed lookups also need arbitration or replicated fields. The head and tail bandwidth guarantee covers neither case.
- **Timing.** At 8–10 FO4 per stage, allow roughly 5–8 FO4 of logic. A small array read (~5 FO4) followed by eight-way rotation (~6 FO4) exceeds that before prefix selection. Evaluate a registered head window in bank order with a separate narrow readiness path. Precompute row selects and steer tail data separately. After partial retirement retain the valid suffix, refill vacancies and merge live status by tag. Kill invalid window entries on redirect. Measure first-head latency, refill bubbles and sustained retirement before accepting an added stage.

Compare with an aligned single-row head read, which avoids cross-row steering but can strand seven retirement lanes at offset seven. Validate all offsets, partial prefixes, ring wrap, same-bank writebacks, head and tail overlap, trap boundaries, anchor retirement, simultaneous walks, and stale completions against the unbanked model.

## Homes and dependents

[Decode §1.1](../spec/block/Decode_Block_Spec.md) produces target verification. [Rename §§1–3](../spec/block/Rename_Block_Spec.md) defines admission, snapshots, replay and precise retirement. [Dispatch §1](../spec/block/Dispatch_Block_Spec.md) supplies credits. [TraceCache §4](../spec/block/TraceCache_Block_Spec.md) relies on distinct accepted and retired identities. [ADR-0009](ADR-0009-frontend-early-confirmation.md) governs independent predictor state.

- Rename and RenameMap own trigger selection, prefix capture, restore lookup, lifetime and simultaneous retirement. Keep predictor checkpoints independent.
- ROB and Commit own bounded identities, checkpoint-relative replay and precise retirement. Preserve [ADR-0005](../adr/ADR-0005-hw-ordering-tag-and-debug-seqnum.md).
- Check same-register writers on both sides of the trigger, a link destination, a second-branch redirect, partial acceptance, anchor retirement, tag wrap, pending saves, mandatory serialization, checkpoint exhaustion, trap fallback and back-to-back redirects.
