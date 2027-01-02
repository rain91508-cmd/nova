# Dispatch — Ordered insertion block specification

All statements in this file are requirements. The project dictionary defines the terms.

## 1. Input

Each thread has a registered FIFO of renamed micro-ops.
The reference depth `dispatchDepth` is twice `renameWidth`, or 16 positions.
Each cycle the FIFO advertises the lesser of the free positions and `renameWidth`.

Subtract all outstanding reservations before the comparison.
The count uses `ceil(log2(renameWidth + 1))` bits.
The backward block indication agrees with a zero credit count.

Rename §1 consumes only credits for its accepted prefix.
The FIFO accepts a partial bundle.
An arriving record becomes eligible in the next cycle, even at an empty FIFO.

No insertion uses a same-cycle dequeue credit.
A cancellation releases each affected reservation once.
A squash removes younger queued and arriving records before issue queue allocation.

## 2. Issue queue admission

The sum of accepted input records across threads cannot exceed `MaxWidth` per cycle.
Select eligible threads in round-robin order.
Each thread supplies its oldest eligible prefix.
A blocked lane stops younger lanes of that thread.
The following limits count slot writes per cycle across all threads.

| Parameter | Reference limit | Queue and traffic |
|---|---:|---|
| `intInsertWidth` | 6 | Integer arithmetic and other integer operations |
| `branchInsertWidth` | 3 | Control transfers and privileged branch operations |
| `fpInsertWidth` | 4 | Scalar floating-point arithmetic, compare and conversion |
| `vectorInsertWidth` | 4 | Vector arithmetic and extraction after expansion |
| `memInsertWidth` | 6 | Scalar, floating-point and vector memory operations |

Each limit is positive and cannot exceed its queue capacity.
The memory limit accommodates at least one scalar store pair.
Insertion limits do not change execution widths.
A scalar store takes one input record and two memory slots for address and data.

Reserve both slots atomically.
A vector store reserves the same capacity at admission.
Return the unused reservation if the memory queue uses a single slot.
A memory batch requires at least two free slots at its start.

### 2.1 Resource checks

Check local free slots, write limits and prior reservations in the current batch.
Recognize prior Rename §1 ROB and physical-register reservations and do not charge them a second time.
Check issue-queue slots, load and store ports, vector resources, `vstd_credits`, barrier positions and store credits atomically for the accepted prefix.
A fence or acquire operation retains its required memory order.
An unaccepted lane allocates no issue or memory resource.
Commit all allocations and the input dequeue for an accepted lane together.

### 2.2 Dependencies

Refresh source readiness at insertion.
Select the latest older producer within the batch before the scoreboard producer.
Use the physical register and bounded producer identity.

A completed producer cannot leave a new consumer waiting for a lost result.
Preserve separate address and data dependencies for a split store.
Include the vector mask and old destination when the operation requires them.
A cancelled producer cannot wake a different generation.
