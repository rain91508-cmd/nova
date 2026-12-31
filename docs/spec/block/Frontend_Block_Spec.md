# Frontend — Frontend Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Decomposition. 4. Shared Flows.
5. Prohibitions.

The frontend makes fetch targets. The frontend fetches instruction
bytes. The frontend gives decoded instructions to Rename. All
frontend work uses architectural names only. No frontend block holds
a physical register mapping.

## 0. Concepts and Invariants (normative)

A fetch target is one FT. An ending FT ends one BB. One BB has one
BB row. One BB row has one conditional checkpoint. RAS and
IndirectPred hold separate checkpoint lists. All branches of one BB
share one history image (BPredUnitv2 §0 `history image`).

BACv2 makes FTs ahead of Fetch. The FTQ holds FTs in program order.

Fetch takes FTs by FTQ peek presentation (FTQ §3.2
`ftq_peek_peek`). Decode §3.1 supplies Rename in program order.

A squash cancels an FT range and all younger work. A redirect steers
fetch to a corrected PC. Decode or Commit can request a squash. An
override acts only on provisional FTs (§4.2). Fetch sends a resteer
for a false terminal or a control miss (Fetch §3.5).

## 1. Scope and Role

The frontend owns branch prediction. The frontend owns fetch target
generation. The frontend owns instruction fetch and pre-decode. The
frontend owns full decode and early mispredict detection.

The boundary to Control is the `decode_to_rename` interface.
Operands at the boundary have architectural names.
Dynamic stamps and source references accompany them.

ICache is a neighbour. Fetch sends instruction
requests to ICache (ICache §3.1).

Decoupled mode is the frontend contract. BACv2 runs ahead of Fetch.
Prediction stays off the Fetch critical path. The FTQ decouples BACv2
from Fetch.

## 2. Parameters and Configuration

The parameters below are the shared frontend parameters. The defaults in the table apply to parity. Each range is the configuration
space. A child spec owns its local parameters.

| Parameter | Default | Meaning |
|---|---|---|
| `earlyFTQ` | false | Early mode enable |
| `pairEnable` | false | Paired mode enable |
| `dualFetch` | false | Dual Fetch and banked ICache enable |
| `FTQEntries` | 8 | Total FTQ entries, shared across threads, a power of two. One entry holds up to `maxFTPerCycle` FTs |
| `AddrWidth` | 64 | PC, target, and return address width, fixed |
| `MaxBPUHistoryDepth` | 64 | History depth of the BB rows and checkpoints |
| `MaxThreads` | 1 | Maximum hardware threads, a power of 2 |
| `MaxWidth` | 8 | Maximum dispatch width, instructions in one cycle |
| `fetchTargetWidth` | 32 | Maximum bytes in one FT, equal to `FT_SIZE` (BACv2 §2 `FT_SIZE`) |
| `minInstSize` | 2 | Smallest instruction size in bytes, 2 or 4 by `misa.C` |
| `instShiftAmt` | 2 | Address and key shift for predictor index rules |
| `maxFTPerCycle` | 1 | Maximum FTs made in one cycle, whole frontend |
| `maxFetchReqPerCycle` | 1 | Maximum fetch requests in one cycle, whole frontend. The value is 1 or 2 |
| `maxTakenPredPerCycle` | 1 | Maximum taken predictions in one cycle |
| `commitWidth` | 8 | Maximum micro-ops at retirement in one cycle |
| `renameWidth` | 8 | Maximum micro-ops sent to Rename in one cycle |
| `BTBEntries` | 4096 | Total BTB window entries, derived (BTBv2 §2 `BTBEntries`) |
| `RASDepth` | 32 | RAS entries for each thread |
| `GHRWidth` | 20 | Shared GHR width in bits, parameterizable |

The parity configuration uses one prediction lane. The shipped composed default selects paired prediction and dual Fetch with trace off. The table defaults remain the parity defaults. Early mode
requires `L2Enable`. Paired mode requires early mode and the TAGE
engine.

`earlyFTQ`, `pairEnable`, and `dualFetch` are independent
enables. `earlyFTQ` selects provisional FTQ entries.
`pairEnable` selects paired prediction. `dualFetch` selects
dual fetch service.

A provisional entry is an entry state.
A pair entry is the entry storage form (FTQ §0). The two
forms are orthogonal. Either form stands without the other.

`dualFetch` selects Fetch width independently of prediction width. A
single thread supplies each prediction group. Scalar operation uses
lane A. Lane B is the optional younger FT. `dualFetch` true selects
the dual-request form. `maxFetchReqPerCycle` is 2 in that form and
1 otherwise. `fetchFTWidth` equals `maxFetchReqPerCycle`.

| Quantity | Value |
|---|---|
| `maxFTPerCycle` | 2 if `pairEnable`, else 1 |
| `maxTakenPredPerCycle` | `maxFTPerCycle` |
| `fetchFTWidth` | 2 if `dualFetch`, else 1 |
| Minimum `FTQEntries` | Next power of two at or above `predict_latency * maxFTPerCycle` for multi-cycle operation |

The bounds apply to the whole frontend. Thread count does not
multiply a bound. The five-stage paired configuration uses 16 FTQ
entries at minimum. The instruction width stays at `MaxWidth`.
Construction rejects a smaller queue or an incompatible mode.
Construction refuses a `maxFetchReqPerCycle` value outside 1 and 2.

Child specs state the conditional defaults for the dual-request
form. Both request lanes belong to the granted thread. No lane
split across threads exists. The grant arbitration selects the
thread. FTQ storage has one write port (FTQ §4.2). The write
bundle carries up to `maxFTPerCycle` FTs.

The `minInstSize` parity default is 2. The configuration value
is 2 or 4 by `misa.C`. Fetch §4.7 `misa.C` states the dynamic
selection. BACv2 §2 states the structural granule count
and member cap. The dynamic selection does not change
that cap.

`instShiftAmt` is one shared value. The value is 2. CPredv2 and
IndirectPred read that one value for address and key shifts.

One GHR serves all predictors. `GHRWidth` is its width.
Each predictor reads a view or a fold of the GHR.
No predictor owns a separate GHR width. Path history
is a separate register. IndirectPred §2 states its width.

### 2.1 Trace configuration

| Parameter | Trace reference | Meaning |
|---|---|---|
| `traceEnable` | true | Enable TraceCache, trace preference and ICache metadata |
| `decodeWidth` | 4 | Ordinary Decode instructions per cycle, from one to `MaxWidth` |
| `renameWidth` | 8 | Delivery and Rename width in micro-ops, equal to `MaxWidth` |

The trace reference enables early admission, paired prediction and dual Fetch.
It uses five prediction stages and the minimum FTQ capacity of §2.
The parity configuration disables TraceCache and uses `MaxWidth` for ordinary Decode.

The trace enable is independent of ordinary Decode width.
With traces disabled, Fetch requests ordinary data for every window.
No trace preference, capture, lookup or transfer changes ordinary operation.
The queue and downstream widths remain independent of the selected source.

## 3. Decomposition

This file is the parent spec. Each child spec owns its mechanism.
This file does not restate a child mechanism.

| Child | Role |
|---|---|
| BACv2 | FT generation and terminal selection |
| BPredUnitv2 | Prediction, BB rows, checkpoints, resolve training |
| BTBv2 | Branch target storage in windows |
| CPredv2 | Conditional direction prediction and the GHR |
| TAGEv2 | Tagged conditional direction prediction |
| RAS | Return address prediction |
| IndirectPred | Indirect target prediction |
| FTQ | FT queue between BACv2 and Fetch |
| Fetch | Instruction fetch, pre-decode, fetch queue |
| TraceCache | Decoded traces, validation, trace buffer and trace builder |
| Decode | Ordinary decode, early correction, expansion and delivery queue |

BTBv2, CPredv2, and TAGEv2 are sub-blocks of BPredUnitv2. RAS and
IndirectPred are sub-blocks of BPredUnitv2. Rename §1 and Dispatch §1 define the downstream interfaces.
ICache is a neighbour spec (ICache §1).

## 4. Shared Flows

### 4.1 Prediction and fetch

BACv2 requests one prediction group. BACv2 §6.2a defines early
insertion. Fetch can request a provisional FT.

FTQ §3.3a defines confirmation. Fetch §4.4 and Fetch §4.4a define the two fill destinations.

Fetch presents the cursor prefix to ordinary access and TraceCache §3.

One ordered transfer assigns each instruction to its source.
Decode §2 controls source changes.

Fetch does not ask the predictor. Fetch reads the prediction from
the FT. The FT carries the terminal and its predicted target. A
taken terminal always carries a valid target. The FT carries
`pred_target_valid` for that target. BACv2 §6.1 `demote` states
the demote rule.

### 4.2 Squash and redirect

In early mode BPredUnitv2 §6.6a defines prediction changes.
BACv2 §6.2a applies the oldest surviving change. A predictor
override does not require a BB row. The external squash rules
below take priority.

Fetch §3.5 defines the registered resteer to BACv2. Decode detects an early
mispredict. Decode squashes Fetch directly. Commit detects a late
mispredict. Commit squashes the frontend on the backward control
bus. Each squash and resteer names its BB row. The squash frees
younger BB rows and checkpoints together.

A redirect steers BACv2 to the corrected PC. BACv2 makes new FTs from
the corrected PC. The FTQ drops the squashed FTs. Fetch, TraceCache and Decode cancel all affected work.

### 4.3 Commit and release

Commit names the row of each retiring instruction.
BPredUnitv2 §6.3 defines the release boundary.

Resolve training trains the predictor at resolve time. Training
uses the history image of the branch BB. The commit walk does not
train the predictor.

### 4.4 Fetch to Decode

Fetch §3.2 supplies ordinary instructions. TraceCache §3.3 supplies decoded traces.

Decode §3.1 defines the delivery boundary.

## 5. Prohibitions

No `bacResteer` interface exists. The Fetch resteer bundle of
Fetch §3.5 is the only Fetch resteer form.
No `branchPlaceholder` operation exists. No placeholder row exists.
No `seqnum` comparison finds a frontend entry.

An FT token identifies an allocated FT through confirmation. A BB row names predictor
history. No `ftq_branch_taken` field exists. The FT end kind
names how an FT ends.
