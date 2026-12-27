# RAS — Return Address Stack Sub-Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces. 4. Mechanisms.
5. Timing. 6. Prohibitions.

RAS predicts return target addresses. A call pushes one return
address. A return pops one return address. Each operation allocates
one checkpoint. Squash restores checkpoint state.

BPredUnitv2 §3 gives the decomposition. BPredUnitv2 §6.1 gives
terminal activation. BPredUnitv2 §6.4 gives corrective correction.

## 0. Concepts and Invariants (normative)

The dictionary defines checkpoint, terminal, and BB row. This section
states the RAS invariants for those concepts. This section does not
restate the dictionary definitions.

RAS state is speculative at all times. No gate delays a push. No gate
delays a pop. Later return predictions read speculative state.
Checkpoint restore repairs wrong-path state.

One row holds at most one RAS checkpoint index. The value -1 means no
allocation. BPredUnitv2 §5.1 states that row field. The row owns the
checkpoint it names.

Return address computation is fixed notation.

```
return_addr = key + 2
key = last2byte_key(pc, inst_size)
```

The predict leg and corrective leg share that formula. No second
formula exists for one address. BACv2 §0.1 states key addressing.

## 1. Scope and Role

RAS is a sub-block of BPredUnitv2 (BPredUnitv2 §3). RAS owns stack
state for each thread. RAS owns its checkpoint list. RAS serves the
first target provider position. BPredUnitv2 §3 states provider order.

BPredUnitv2 owns activation timing. A call terminal pushes. A return
terminal pops. A corrective re-applies one event. BTBv2 holds return
record metadata only. BTBv2 §0 states slot consumption. No BTB target
slot serves a return.

## 2. Parameters and Configuration

Frontend §2 gives the shared frontend parameters. Each default below
is the source default. Each range below is the configuration space.

| Parameter | Default | Meaning |
|---|---|---|
| `RASDepth` | 32 | Stack entries for each thread |
| `RasHistDepth` | `BBRowDepth` | Checkpoint list depth |
| `MaxThreads` | 1 | Maximum hardware threads, a power of 2 |
| `AddrWidth` | 64 | Return address width |

Checkpoint depth pairs with BB rows. Allocation and release run in
lockstep with rows. BPredUnitv2 §5.2 states list mechanism rules.

## 3. Interfaces

| Port | Payload | Meaning |
|---|---|---|
| `push` | `tid`, `return_addr` to checkpoint index | Push one return address |
| `pop` | `tid` to target, empty, checkpoint index | Pop one return address |
| `commit` | `tid`, checkpoint index | Release one checkpoint |
| `squash_to` | `tid`, checkpoint index | Restore and truncate state |
| Queries | empty and head state | Drain and debug checks |

Push returns the allocated checkpoint index. Pop returns the target
address. Pop returns an empty flag. Pop returns the allocated
checkpoint index. An empty pop gives no target. BPredUnitv2 then
demotes or falls through (BPredUnitv2 §3).

Commit releases one checkpoint. Squash restores checkpoint state.
Squash truncates strictly younger checkpoints. Queries report list
emptiness and head state.

## 4. Mechanisms

### 4.1 Push and pop

A call terminal pushes its return address. The address is `key + 2`
(§0). Push allocates one checkpoint. The row records that index.
BPredUnitv2 §6.1 states the predict sequence.

A return terminal pops the stack top. A nonempty stack gives the
target. Pop allocates one checkpoint. The row records that index.
An empty stack gives the empty flag. No target comes from an empty
stack.

Activation needs a BTB record. `requiresBTBHit` is true
(BPredUnitv2 §2). A branch-less FT activates no RAS operation. An
all-not-taken BB end allocates no checkpoint. BPredUnitv2 §3 states
class activation.

### 4.2 Checkpoint state

One checkpoint holds stack position state. Fields are `tos`, `used`,
`pushed`, and `poped`. One field holds `saved_addr`. The list
mechanism matches the history list. BPredUnitv2 §5.2 states that
mechanism.

Allocation follows each push or pop. Release follows row release.
Truncation follows squash anchor state. Each checkpoint frees once.
Row release and checkpoint release pair together.

### 4.3 Corrective correction

A corrective restores anchor state first. Correction then re-applies
the branch event. Correction runs for a taken branch only. A call
pushes `key + 2`. A return pops the stack. Other classes do nothing.

A not-taken branch needs no correction. Restore already gives
pre-prediction state. Correction allocates a fresh checkpoint. That
checkpoint lands after the anchor. The row records the new index.
BPredUnitv2 §6.4 states the full sequence. A BTB-miss call takes this
path. A BTB-miss return takes this path.

### 4.4 Reset

Reset zeroes stack state. Reset clears the checkpoint list. Reset
clears top position state. The first predict sees an empty stack.

## 5. Timing

Push and pop answer in the call cycle. Checkpoint index returns in
that cycle. State applies in the update pass. Restore tail update is
one cycle. Restored state is visible next cycle. Background entry
free is multi-cycle. Background free never blocks prediction.

Speculative update runs at predict time. No commit gate delays that
update. Checkpoint restore repairs each squash.

## 6. Prohibitions

No `bacResteer` interface exists. Fetch does not resteer BACv2. No
`branchPlaceholder` operation exists. No placeholder row exists. No
`seqnum` comparison finds a RAS entry. The checkpoint index names
each entry. No `ftq_branch_taken` field exists. The FT end kind
names how an FT ends.

No BTB target slot serves a return. No second return address formula
exists. No commit gate delays speculative state. No row holds two
RAS checkpoint indices.
