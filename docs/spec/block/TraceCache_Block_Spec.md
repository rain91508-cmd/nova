# TraceCache — Unified Decoded Trace Cache Block Specification

All statements in this file are requirements. The project dictionary defines the terms.

## 1. Scope

TraceCache stores decoded traces in execution order.
One trace can cross taken branches and sequential boundaries.

Fetch owns access checks, final stamps and FTQ pop.
TraceCache supplies one ordered source to Decode §2.
Frontend §2.1 defines the enable and the reference configuration.

## 2. Configuration and storage

| Parameter | Reference value | Constraint |
|---|---|---|
| `traceEntries` | 128 | Total entries across all banks |
| `traceWays` | 4 | Ways per set |
| `traceNumTagBanks` | 4 | Positive power of two |
| `traceMaxVariantsPerPC` | 2 | From one to `traceWays` |
| `traceMaxFTsPerBank` | 2 | From one to four |
| `traceBufferSize` | 32 | Positions per thread, a multiple of `renameWidth` |
| `captureSize` | 32 | Original instructions per thread |
| `overlapCount` | 1 | Additional active candidates per thread |
| `traceVectorEnable` | true | Vector instruction templates |

Each entry has two trace banks of `renameWidth` positions each.
An entry holds a nonempty prefix of up to 16 instructions at the reference width.
Each trace bank has its own valid count.
The second bank starts after a full first bank.
The trace buffer and capture storage each hold at least one complete entry.

```
rowsPerBank = traceEntries / (traceNumTagBanks * traceWays)
window = floor(startPC / fetchTargetWidth)
bank = window mod traceNumTagBanks
granule = (startPC mod fetchTargetWidth) / 2
row = (floor(window / traceNumTagBanks) XOR granule) mod rowsPerBank
maxTraceFTs = 2 * traceMaxFTsPerBank
ordinalBits = ceil(log2(maxTraceFTs))
```

Construction requires an exact division and a positive power of two for `rowsPerBank`.
At the reference values, each tag bank has eight sets.
Bits [6:5] select the bank for a 32-byte window.
A hash never proves identity.

### 2.1 Directory

| Field | Content |
|---|---|
| Identity | Valid bit, exact virtual start PC, thread, translation context and entry version |
| Translation context | Privilege, virtualization state, translation roots, address space and permission context |
| Shape | Bank counts, ordered FT count and first and last lane of each covered span |
| FT facts | Window base, first covered granule, exclusive end of coverage, instruction boundaries and ordered control members |
| Path | Member kinds, absolute last-halfword slots, outcomes, direct target validity and target, and each internal successor |
| Code | Source line references from ICache §4.8b for every contributing window |
| Continuation | Validity and resume granule for an internal cut |
| Selection | Validated use order per set and a full scalar first-bank indication |

An FT contributes to each bank that contains any part of its instructions.
A split instruction consumes one position and both FT references.
The count of distinct FTs per bank cannot exceed `traceMaxFTsPerBank`.

The same FT across two banks keeps one ordinal.
A terminal at the end of a trace needs no cached successor.
The final live prediction supplies its successor.

### 2.2 Template

Decode §1 supplies the static instruction template.
The table lists fields from low to high.
All positions have the same width within one configuration.

| Field | Bits | Encoding |
|---|---|---|
| Instruction | 32 | Original instruction with zero extension for a compressed instruction |
| Sources and destinations | `7 * (MaxSrcRegs + MaxDestRegs)` | Sources first, then destinations, in architectural operand order |
| Classification | 5 + 6 + 4 | Operation class, category, special class |
| Location | `ordinalBits + 4 + 1` | First halfword FT ordinal, absolute halfword offset, length bit for four bytes |
| Counts | 3 + 2 | Source count, destination count |
| Controls | 11 | Category selects the interpretation below |

At the reference values the width is 112 bits.
The payload has `traceEntries * 2 * renameWidth * templateWidth` bits.
This gives 28 KiB at the reference values.
The directory and integrity fields have separate storage.

Each operand has two class bits and five index bits.
Classes 0, 1 and 2 name integer, floating-point and vector registers.

Class 3 index 0 means absent. Class 3 index 1 means `fflags`.
An integer x0 source has class 0 and index 0.
Unused operands have the absent code.

| Category | Controls in low-to-high order |
|---|---|
| Control transfer | Branch type (3), branch, conditional, unconditional, direct, indirect, call, return |
| Scalar memory | Size in bytes (4), signed, load, store |
| Vector compute | Static split rule (5), whole-register move, no split |
| Vector memory | Family (4), field count minus one (3), log2 element bytes (2) |
| Other eligible instructions | Zero |

Vector memory families distinguish unit stride, strided, ordered and unordered indexed, whole register, mask and fault-only-first operations.
The category distinguishes loads and stores.
Unused bits are zero. Decode and TraceCache use the same classification codes.

An unsupported combination ends the candidate before that instruction.
No field loses significant bits.
No template holds a live prediction, BB row, physical mapping, ROB identity or vector expansion result.

## 3. Lookup and selection

Fetch presents up to `fetchFTWidth` starts per cycle with live FT tokens.
These can name unrelated windows. Each tag bank serves one lookup per cycle.
The oldest required start wins a conflict.

A conflict defers the other required lookup. It creates no trace demand miss.
A younger speculative probe never delays ordinary access.
A lookup at the second FT becomes redundant if the first trace covers it.

Each lookup compares all ways of its set.
The registered result names the start, token, way, version and covered spans.
The result also states whether all ways exclude the start.
A pending path check cannot establish a miss.
A correction cancels affected selections before use.

For each variant, compare the known ordered FT prefix against the directory.
An unknown successor leaves the suffix pending.
Select the longest compatible prefix with current evidence.

Break ties by most recent use, then lowest way.
Do not wait for a longer variant when the oldest transfer can proceed.
Recheck the selected version and the live path before each transfer.
Version reuse waits for old references to drain or cancel.

### 3.1 Payload and continuation

One cycle reads up to two trace banks of one selected entry.
The two payload arrays supply one bank each at the same entry index.
A single read can supply either bank.
A delayed second read needs the same live entry version and the next uncovered position.
An invalid version restarts lookup at that position.
A read alone changes no FT ownership.

On directory selection, issue a trace continuation for an internal cut.
Use the last FT window base and the resume granule.
Register the request before its lookup. It shares the tag ports of §3.
Each thread retains one pending continuation with the predecessor version, FT token and required progress.

A conflict retains the oldest required lookup.
The result cannot advance progress before the predecessor transfers.
A partial hit that excludes the cut cancels the continuation.
A continuation miss uses Fetch §4.4a at the first unserved instruction.

### 3.2 Validation and transfer

A transfer needs a live token for every contributing FT.
Fetch supplies the final stamp and access result for each window.
The context, line incarnation, physical identity and execute checks must match.

TraceCache checks every covered instruction boundary and control member against the final facts.
The member key names the last halfword of the instruction.
The transfer checks all internal successors, including a taken branch to its sequential address.

A path mismatch preserves the longest validated prefix of complete FTs.
The last retained FT can use a different live successor when all facts through its terminal agree.
A mismatch within an FT excludes that FT from the new transfer.

The first unserved instruction returns to ordinary Fetch.
A pending confirmation holds the affected span. It never implies a mismatch.
Earlier accepted coverage stays with its owner.

A trace can contain a split instruction within one 4 KiB page.
A cross-page instruction ends the trace before its first halfword.
Fetch §4.6 takes priority for a false terminal.

An instruction across two windows requires both access results and the final stamp of the second FT.
No transfer exposes only one half.
If the checks fail, ordinary Fetch resumes at the first halfword.

Validation can span multiple cycles.
Only a prefix of up to `fetchFTWidth` complete FTs can pop in one cycle.

A staged suffix waits for its own confirmation and transfer.
An internal cut preserves the active FT and its progress under Fetch §4.4a.
The cache releases an FT only through that rule.

### 3.3 Trace buffer

The trace buffer has `traceBufferSize / renameWidth` rows per thread.
Each row holds one trace bank, its count, validated prefix, stamps and drain offset.

Reserve one free row per requested bank before access.
Charge all pending reads. Returned credits become available on a later cycle.
A cancelled read releases its reservation once.

A dual read writes consecutive rows in order.
The head and its successor provide at most `renameWidth` instructions together.
The first unvalidated instruction stops the transfer. A third row waits.
A partial acceptance advances only the accepted positions.

A row stays live through its last required position or cancellation.
An invalid suffix releases only the affected positions.
An accepted prefix never returns to Fetch.
Decode §2 controls source order and backpressure.

## 4. Construction and publication

A registered tap takes only original instructions whose first micro-op Rename accepts into the ROB.
The tap accepts both sources. It retains the original template before expansion.

It records source lines, context, FT boundaries and the thread and ROB tag of each accepted micro-op.
The last micro-op closes the original instruction.
Before tag reuse, resolve or discard every capture that still needs that tag.
Each active candidate references a contiguous range in the shared capture storage.

Start the primary candidate at the oldest eligible start.
Extend it in program order until the next instruction violates §2 or Decode §1.
A capacity cut can start a continuation inside an FT.

A trace demand miss can start an additional candidate at its exact uncovered start.
A redundant probe, bank conflict or TCT refusal creates no demand miss.
Merge identical starts. Each candidate has its own limits and dependencies.
When no descriptor is free, retain older work and count the missed opportunity.

Retirement supplies the resolved outcomes and successful final micro-op of each original instruction.
An address alone cannot establish the direction of a branch.
A candidate needs successful retirement of every represented micro-op in order.

A fault, squash, capture gap or stale reference cancels affected candidates.
A candidate cannot span an instruction absent from capture.
Release shared storage after the last user releases it.
An overflow drops work without a stall at Fetch, Rename or retirement.

### 4.1 Installation

Revalidate the original line references and context before publication.
Demand reads have priority. A fill can wait or drop without a demand stall.

An installation invalidates the victim before any payload change.
Publish one complete version after both payload and directory writes and the ICache mask update.
Invalidation wins on the publication edge. A partial entry cannot hit.

An identical path replaces the duplicate.
At the variant limit, replace the least recently used variant of that start and context.
Otherwise prefer an invalid way, then the least recently used way of the set.

No alternate path has a reserved way.
Only successful use and publication change use order.
Concurrent updates follow program order, then publication order.

## 5. Cancellation and progress

Reset, context invalidation and squash cancel affected work before any grant.
A stale transaction cannot update a new owner.
ICache §4.8b controls source invalidation.

A lost dependency cancels private fills, unread payload and any untransferred suffix.
Fetch retains the first unserved position.
Already transferred instructions obey the ordinary instruction synchronization and squash rules.

All optional work yields to the oldest required request.
A shortage of cache resources permits ordinary service before ownership transfer.
A held result remains stable until acceptance or cancellation.
No trace operation delays a required predictor correction.
