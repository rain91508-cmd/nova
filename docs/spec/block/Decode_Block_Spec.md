# Decode — Decode and delivery block specification

All statements in this file are requirements. The project dictionary defines the terms.

## 1. Instruction sources

Fetch §3.2 supplies ordinary instructions through the registered interface.
Decode selects one thread per cycle.

Ordinary Decode accepts up to `decodeWidth` instructions.
Frontend §2.1 defines the independent widths.
TraceCache §3.3 supplies the other source.

Decode forms one static instruction template per eligible instruction.
The template has the fields in TraceCache §2.2.
`MaxSrcRegs` and `MaxDestRegs` are the operand limits, four and two at reference values.

Both sources supply the category and special class to Rename.
A cache hit requires no second full instruction decode.
The original instruction supplies immediate fields and constant operands.

Eligible instructions include ordinary integer and compressed instructions, control transfers, scalar floating-point operations and scalar loads and stores.
TraceCache §2 controls vector eligibility.
Faults, fences, serializing instructions, vector configuration changes and unsupported encodings require ordinary service.
An unsupported static or dynamic form returns to Fetch before transfer.
An absorbed instruction without a complete representation breaks trace capture.

Decode discards an integer x0 destination before it adds implicit operands.
An operation that raises floating-point flags reads and writes `fflags`.
These operands count against the limits.
The call and return flags can both hold for one indirect jump.
Classification retains both flags.

### 1.1 Dynamic facts

Each use binds the current thread, PC, instruction length, final BB row and prediction.
The PC uses the start window and the offset in TraceCache §2.2.

The final halfword selects the prediction stamp.
Decode checks current instruction legality and architectural enables.
It preserves fault ordering and the ordinary rules for a true no-op.

The stream continuity check precedes any early branch correction.
Check the next PC against the last accepted instruction of the same thread across both sources.
A discontinuity cancels the inconsistent suffix before any younger correction.

A direct unconditional transfer has a verified target only if the delivered successor equals the decoded target.
A stored trace address alone cannot establish this fact.
Pass the verification result to Rename §2.
An incorrect target uses the ordinary early correction path.

## 2. Source order and expansion

The oldest unserved instruction selects the source.
Only one source appends to the delivery queue in a cycle.
An older ordinary instruction blocks a younger trace append and conversely.

A change of source requires no empty queue.
An instruction already assigned to ordinary Decode cannot transfer again through TraceCache.
A stalled source retains its unaccepted suffix.

Entry from ordinary Decode requires a known instruction start at an eligible FT boundary.
A redirect or a sequential boundary can supply that start.
A trailing halfword cannot start a trace.

BACv2 §6.2b supplies the trace preference and the override rule.
Fetch decides ownership before the transfer under Fetch §4.4a.
An active trace run can continue across entries without another preference check.

### 2.1 Vector instructions

Both sources feed one shared expander.
A pending update holds dependent expansion until the correct state is available.
A vector instruction template occupies one trace position.
Use the current `vtype`, `vl` and `vstart` for each new expansion.

The expander derives legality, register groups, mask operands, old destination dependencies and the micro-op count.
For vector memory it also derives field and chunk positions and index widths.
The expander preserves the original word, PC and prediction identity through all micro-ops.

A vector boundary ends the preceding scalar prefix.
Retain younger instructions until the final micro-op transfers.
One expansion can remain active per thread.

Only accepted micro-ops advance the index.
A partial expansion retains its original state across stalls.
A squash cancels affected expansion state and reservations.
A fault cannot produce a successful trace candidate.

## 3. Delivery queue

| Parameter | Reference value | Meaning |
|---|---|---|
| `deliveryQueueDepth` | 24 | Expanded micro-op positions per thread |
| `deliveryCreditDelay` | 2 | Cycles from a dequeue to available append credit |

One packed FIFO per thread holds accepted output, blocked input and any retained suffix for Rename.
Its registered head counts against capacity.
A position holds one expanded micro-op and its dynamic facts.

The depth is a positive multiple of `renameWidth`.
Each of `renameWidth` interleaved banks supports one read and one write per cycle.
The bank is the position modulo the bank count.
Advance the position modulo the queue depth.

The writer reserves positions before it launches an append.
Free, reserved, occupied and pending return counts sum to the depth.
A reservation cannot consume a pending credit.

At cycle t a dequeue returns credit at `t + deliveryCreditDelay`.
A new append first reaches the head view in the next cycle.
A cancelled reservation returns its credit exactly once.

### 3.1 Rename transfer

The `decode_to_rename` interface presents up to `renameWidth` consecutive valid micro-ops.
The presentation can cross prior appends and sources.
Rename returns the accepted prefix count for that thread.

Only this prefix leaves the queue.
A serializing instruction keeps its head position until Rename accepts it.
A per-head state bit records completion of its precondition.
No retry repeats that action.

A squash removes the affected suffix before an append or acceptance.
The queue cancels affected credits in flight without a duplicate return.
A surviving prefix retains its order and identity.
No source can use space that the other source has reserved.

## 4. Delivery observation

An accepted trace append starts trace mode if the thread was outside trace mode.
The first append retains the index of the original trace start.
Each accepted last micro-op counts one original instruction.

A stall, an unused lane or an intermediate micro-op adds zero.
A genuine return to ordinary delivery ends the run at the first accepted ordinary successor.
A cancellation ends the affected run without a negative observation.
BACv2 §6.2b defines the confidence update.
