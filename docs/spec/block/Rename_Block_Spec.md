# Rename — Admission and recovery block specification

All statements in this file are requirements. The project dictionary defines the terms.

## 1. Ordered acceptance

Decode §3.1 presents a single ordered prefix.
Rename accepts at most `renameWidth` micro-ops from one thread per cycle.

Frontend §2.1 defines the width.
Admission requires ROB space, physical destinations, map capacity and Dispatch §1 credits.
All applicable memory, serialization and recovery guards also hold.

The oldest ineligible lane stops the prefix.
Each accepted data micro-op consumes one ROB slot, its physical destinations, and one Dispatch §1 FIFO credit once (never re-charged at Dispatch).
The same accepted prefix updates the speculative map, the ROB and the Dispatch FIFO.

Release unused reservations once. A rejected suffix changes no map or checkpoint.
A same-group operand uses the latest older writer of its architectural register.
Each destination retains the previous physical mapping for reclamation.

## 2. Checkpoint selection

| Parameter | Reference value | Meaning |
|---|---|---|
| `checkpointInterval` | 16 | Maximum elapsed positions before the periodic request |
| `checkpointSlots` | 8 | Total shared slots in the integrated single-thread configuration, including boot |
| `robEntries` | 32 | Integrated single-thread ROB positions |
| `recoveryWidth` | 8 | Maximum ROB positions in one recovery step per walk |

A configuration has a committed recovery base and at least one usable snapshot slot.
Each thread counts accepted micro-ops since its last saved prefix.
The count saturates at `checkpointInterval`.
The request at a lane uses the count before that lane.

Conditional branches and all indirect transfers request a snapshot.
This includes returns and indirect calls.
An unconditional direct jump or direct call requests a snapshot unless Decode §1.1 verifies its target.
Branch confidence and trace preference do not suppress these requests.

An elapsed count at the limit requests a mandatory save.
The first accepted lane after recovery also requires a save.
An instruction with a serialization save requirement needs its own boundary.
A serialize-before instruction waits at the head for older work to retire.
A serialize-after instruction stops younger admission.

### 2.1 Prefix snapshot

Rename selects at most one snapshot per accepted group.
The first request with available capacity selects its exact prefix.
It includes all destinations through that lane, including a link destination.

It excludes every younger write, even to the same register.
Later ordinary branches in the group share this recovery base.
A later independent mandatory boundary starts another group.

Use registered free slots after all outstanding reservations.
An empty pool suppresses ordinary saves. Rename continues until a mandatory boundary.
A mandatory save without capacity stops admission before that lane.

With free capacity, a busy save path stops admission before the selected lane.
A held request keeps its position until acceptance or cancellation.
The save path supports one distinct accepted snapshot per cycle on consecutive cycles.
A pending save cannot expose an incomplete map to recovery.

Attach the slot to the accepted owner in the ROB.
Reset the interval only for that accepted save.
Count the accepted suffix after the saved lane.

A skipped or refused save has no owner and clears no force.
A full slot remains unavailable until retirement or invalidation releases it.
A pending write requires a live matching owner and generation.

## 3. Recovery

The oldest redirect wins before younger acceptance and save publication.
A fault recovery uses the precise committed map.
For a branch recovery select the nearest valid snapshot of that thread at or before the last surviving micro-op.

Exclude any owner that retires or loses validity on the same edge.
A saved prefix before the current committed boundary cannot serve as the base.
If no snapshot qualifies, use the committed map after retirement.

The forward walk starts immediately after the selected owner.
For the committed base it starts at the oldest surviving uncommitted position.
It applies all surviving destination updates in program order through the recovery boundary.
An empty interval completes without a replay step.
The recovery boundary includes the retained branch's own destinations.

The backward walk releases only physical allocations of discarded micro-ops.
The two walks have independent progress and completion state.
A resource conflict holds the affected walk at its first unprocessed position.

Each eligible walk eventually advances under resource progress.
A new older redirect cancels obsolete work without a second free.
Rename resumes only after both walks complete and the restored map is visible.

### 3.1 Lifetime and retirement

The ROB retains separate completion, fault and generation state for each micro-op.
Each cycle Commit selects the oldest eligible prefix up to `commitWidth` across group boundaries and ring wrap.
An architectural instruction retires at its successful final micro-op.
An exception preserves precise architectural state.
A checkpoint group cannot impose simultaneous retirement.

Retirement updates the committed map before restore selection.
Keep every surviving snapshot consistent with the new committed base.
No live mapping can reference a reclaimed physical register.

Release each retired or discarded snapshot once.
Before a tag repeats, drain or invalidate every old reference.
No debug sequence number selects a recovery boundary.

## 4. Trace capture

TraceCache §4 consumes the accepted prefix and the retirement observations.
Capture preserves original instruction identity through a split.
A missing observation can cancel a candidate. It cannot block Rename or Commit.
