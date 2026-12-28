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
`ftq_peek_peek`). Decode gives instructions to
Rename in program order.

A squash cancels an FT range and all younger work. A redirect
steers fetch to a corrected PC. A correction comes from Decode or
from Commit. One correction comes from Fetch. That correction is
the control-miss resteer (Fetch §4.7). Fetch corrects no other
prediction.

## 1. Scope and Role

The frontend owns branch prediction. The frontend owns fetch target
generation. The frontend owns instruction fetch and pre-decode. The
frontend owns full decode and early mispredict detection.

The boundary to Control is the `decode_to_rename` interface.
Instructions at the boundary have architectural metadata only. The
ICache is not a frontend child. Fetch sends instruction
requests to ICache (ICache §3.1).

Decoupled mode is the frontend contract. BACv2 runs ahead of Fetch.
Prediction stays off the Fetch critical path. The FTQ decouples BACv2
from Fetch.

## 2. Parameters and Configuration

The parameters below are the shared frontend parameters. Each
default is the parity default. Each range is the configuration
space. A child spec owns its local parameters.

| Parameter | Default | Meaning |
|---|---|---|
| `FTQEntries` | 8 | Total FTQ entries, shared across threads, a power of two |
| `AddrWidth` | 64 | PC, target, and return address width, fixed |
| `MaxBPUHistoryDepth` | 64 | History depth of the BB rows and checkpoints |
| `MaxThreads` | 1 | Maximum hardware threads, a power of 2 |
| `MaxWidth` | 8 | Maximum dispatch width, instructions in one cycle |
| `fetchTargetWidth` | 32 | Maximum bytes in one FT, equal to `FT_SIZE` (BACv2 §2 `FT_SIZE`) |
| `minInstSize` | 2 | Smallest instruction size in bytes, 2 or 4 by `misa.C` |
| `instShiftAmt` | 2 | Address and key shift for predictor index rules |
| `maxFTPerCycle` | 1 | Maximum FTs made in one cycle, whole frontend |
| `maxTakenPredPerCycle` | 1 | Maximum taken predictions in one cycle |
| `commitWidth` | 8 | Maximum branches committed in one cycle |
| `renameWidth` | 8 | Maximum instructions sent to Rename in one cycle |
| `BTBEntries` | 4096 | Total BTB window entries, derived (BTBv2 §2 `BTBEntries`) |
| `RASDepth` | 32 | RAS entries for each thread |
| `GHRWidth` | 20 | Shared GHR width in bits, parameterizable |

One `maxFTPerCycle` value serves all frontend configurations.
The value is 1. The scope is the whole frontend.
The scope is not one thread. No configuration makes more
than one FT in a cycle in total. Frontend structures are
single instances. Thread partition governs list capacity
accounting and status. Partition does not multiply FT
throughput. FTQ storage has one write port (FTQ §4.2).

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
| Decode | Full decode and early mispredict detection |

BTBv2, CPredv2, and TAGEv2 are sub-blocks of BPredUnitv2. RAS and
IndirectPred are sub-blocks of BPredUnitv2. Decode is a neighbour
spec. ICache is a neighbour spec (ICache §1).

## 4. Shared Flows

### 4.1 Prediction and fetch

BACv2 asks BPredUnitv2 for a prediction. BACv2 makes one FT from the
prediction. BACv2 writes the FT to the FTQ. Fetch peeks at the FTQ head entry.
Fetch fetches the bytes of the FT. Fetch gives instructions to
Decode.

Fetch does not ask the predictor. Fetch reads the prediction from
the FT. The FT carries the terminal and its predicted target. A
taken terminal always carries a valid target. The FT carries
`pred_target_valid` for that target. BACv2 §6.1 `demote` states
the demote rule.

### 4.2 Squash and redirect

Fetch detects a control miss at pre-decode. Fetch resteers BACv2
in the next cycle (Fetch §4.7). Decode detects an early
mispredict. Decode squashes Fetch directly. Commit detects a late
mispredict. Commit squashes the frontend on the backward control
bus. Each squash and resteer names its BB row. The squash frees
younger BB rows and checkpoints together.

A redirect steers BACv2 to the corrected PC. BACv2 makes new FTs from
the corrected PC. The FTQ drops the squashed FTs. Fetch drops the
squashed instructions.

### 4.3 Commit and release

Commit names the BB row of each committed branch. The frontend
releases head BB rows up to the named row. The named row stays live
under commit. A BB row frees at the commit of its BB end.

Resolve training trains the predictor at resolve time. Training
uses the history image of the branch BB. The commit walk does not
train the predictor.

### 4.4 Fetch to Decode

Fetch gives decoded instruction data to Decode. Decode selects one
thread in each cycle. Decode gives instructions to Rename. The
selection rule is a Decode mechanism. The transfer form is a Fetch
and Decode mechanism.

## 5. Prohibitions

No `bacResteer` interface exists. The Fetch resteer bundle of
Fetch §3.5 is the only Fetch resteer form.
No `branchPlaceholder` operation exists. No placeholder row exists.
No `seqnum` comparison finds a frontend entry. The BB row index
names each entry. No `ftq_branch_taken` field exists. The FT end
kind names how an FT ends.
