# IndirectPred — Indirect Predictor Sub-Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces. 4. Mechanisms.
5. Timing. 6. Prohibitions.

IndirectPred predicts indirect branch targets. One lookup serves one
indirect terminal. A hit gives the predicted target. Each lookup
allocates one checkpoint. Squash restores checkpoint state.

BPredUnitv2 §3 gives the decomposition. BPredUnitv2 §6.1 gives
terminal activation. BPredUnitv2 §6.4 gives corrective correction.

## 0. Concepts and Invariants (normative)

The dictionary defines checkpoint, terminal, and BB row. The
dictionary defines GHR and history image. This section states the
IndirectPred invariants for those concepts. This section does not
restate the dictionary definitions.

Indirect state is speculative at all times. No commit gate delays a
speculative update. Later indirect predictions read speculative path
history. Checkpoint restore repairs wrong-path state.

One row holds at most one IndirectPred checkpoint index. The value
-1 means no allocation. BPredUnitv2 §5.1 states that row field. The
row owns the checkpoint it names.

Indirect indexing is independent. No slot fold applies here. CPredv2
§4.1 `cfg_inst_shift` states the counter index rule. That rule
excludes this block.
One FT has at most one terminal. Indirect targets are not per-slot
counters.

## 1. Scope and Role

IndirectPred is a sub-block of BPredUnitv2 (BPredUnitv2 §3). The block
is optional in composition. IndirectPred owns indirect target state.
IndirectPred owns its checkpoint list. IndirectPred serves the second
target provider position. BPredUnitv2 §3 states provider order.

BPredUnitv2 owns activation timing. An indirect terminal looks up a
target. A call-indirect terminal also pushes RAS. BTBv2 holds
indirect record metadata only. BTBv2 §0 states slot consumption. No
BTB target slot serves an indirect branch.

## 2. Parameters and Configuration

Frontend §2 gives the shared frontend parameters. Each default below
is the parity default. Each range below is the configuration space.

| Parameter | Default | Meaning |
|---|---|---|
| `GHRWidth` | — | Shared parameter (Frontend §2 `GHRWidth`) |
| `IndHistDepth` | `BBRowDepth` | Checkpoint list depth |
| `MaxThreads` | — | Shared parameter (Frontend §2 `MaxThreads`) |
| `AddrWidth` | — | Shared parameter (Frontend §2 `AddrWidth`) |
| `instShiftAmt` | — | Shared parameter (Frontend §2 `instShiftAmt`) |
| `ipred_enabled` | — | Shared parameter (BPredUnitv2 §2 `ipred_enabled`) |
| `IndNumEntries` | 256 | Target cache entries in total |
| `IndAssoc` | 4 | Target cache ways in one set |
| `IndTagBits` | 12 | Target cache tag width in bits |
| `IndPathHistWidth` | 12 | Path history width in bits |

The geometry rows apply when `ipred_enabled` is true.
The set count is derived. The set count equals
`IndNumEntries / IndAssoc`. The parity set count is 64.
The division is exact. The set count is a power of two.
Each geometry parameter is parameterizable. The defaults
above are the parity defaults.

Checkpoint depth pairs with BB rows. Allocation and release run in
lockstep with rows. BPredUnitv2 §5.2 states list mechanism rules.

## 3. Interfaces

| Port | Payload | Meaning |
|---|---|---|
| `probe` | `tid`, `pc` to hit and target | Read without allocation |
| `lookup` | `tid`, `pc` to hit, target, checkpoint index | Predict one indirect target |
| `spec_update` | Direction, target, class, checkpoint index | Speculative history update |
| `correct` | `tid`, checkpoint index, `pc`, taken, target | Install a corrected target |
| `commit` | `tid`, checkpoint index | Release one checkpoint |
| `squash_to` | `tid`, checkpoint index | Restore and truncate state |
| Queries | empty and head state | Drain and debug checks |

In one-cycle mode lookup returns a hit flag. A hit returns the target
address. Lookup returns the allocated checkpoint index. A miss gives
no target. The producer demotes that terminal (BACv2 §6.1 `demote`).

Speculative update carries predicted direction. The update carries
predicted target and branch class. Correct carries actual direction.
Correct carries actual target. Commit releases one checkpoint.
Squash restores checkpoint state. Squash truncates strictly younger
checkpoints.

## 4. Mechanisms

### 4.1 Lookup and speculative update

Multi-cycle mode probes a scalar indirect target without allocation.
Hold the probe behind an older pending indirect update. The probe
does not block the older finalize.

A surviving operation allocates its checkpoint and applies its effect
once at finalize. A cancelled probe has no effect. The following
lookup sequence applies to one-cycle mode.

An indirect terminal looks up its target. A hit gives that target. A
miss gives no target. Lookup allocates one checkpoint. The row
records that index. BPredUnitv2 §6.1 states the predict sequence.

Speculative update runs at predict time. Path history takes the
predicted outcome. Later lookups read that history. No commit gate
delays that update.

Activation needs a BTB record. No configuration removes that need.
(BPredUnitv2 §2). A branch-less FT activates no lookup. An
all-not-taken BB end allocates no checkpoint. BPredUnitv2 §3 states
class activation.

### 4.2 Index rule

Indexing shifts the branch address. The formula is notation.

```
index = pc >> cfg_inst_shift
```

No slot fold applies. No GHR fold applies in that formula. History
state enters through checkpointed path history. Counter index rules
never govern this table.

### 4.3 Checkpoint state and correction

One checkpoint holds history state. Fields are `ghr` and `path_hist`.
The list mechanism matches the history list. BPredUnitv2 §5.2 states
that mechanism.

Allocation follows each lookup. Release follows row release.
Truncation follows squash anchor state. Each checkpoint frees once.
Row release and checkpoint release pair together.

A corrective installs the actual target. Correction runs for an
indirect branch. The install uses actual direction and target.
BPredUnitv2 §6.4 states the full sequence. A BTB-miss indirect branch
takes this path.

### 4.4 Reset

Reset clears indirect tables. Reset clears the checkpoint list.
Reset clears history state. The first lookup sees empty tables.

## 5. Timing

In one-cycle mode lookup answers in the call cycle. Hit, target, and
index return in that cycle. State applies in the update pass.

Restore tail update is one cycle. Restored state is visible next
cycle. Background entry free is multi-cycle. Background free never
blocks prediction.

Multi-cycle mode applies §4.1 at finalize. No commit gate delays the
update. Checkpoint restore repairs each squash.

## 6. Prohibitions

Frontend §5 states the frontend prohibitions. The checkpoint index names each entry.

No BTB target slot serves an indirect branch. No slot fold applies
to indirect indexing. No commit gate delays speculative state. No
row holds two IndirectPred checkpoint indices.
