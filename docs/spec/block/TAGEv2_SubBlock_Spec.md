# TAGEv2 — Tagged Conditional Predictor Sub-Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces. 4. Mechanisms.
5. Timing. 6. Prohibitions.

TAGEv2 is the tagged L2 direction stage. Eight tagged tables read in
parallel. One base table reads in parallel. The longest matching
table provides the counter. Path history indexes each table.

BPredUnitv2 §3 gives the decomposition. BPredUnitv2 §6.6 gives the
transport. CPredv2 §4.1 gives the shared slot fold.

## 0. Concepts and Invariants (normative)

The dictionary defines GHR, history image, and checkpoint. The
dictionary defines resolve training and member. This section states
the TAGEv2 invariants for those concepts. This section does not
restate the dictionary definitions.

The path is the only TAGE history. Raw path state is authoritative.
Folded images derive from raw path state. A fold never substitutes
for raw state. A fold cannot advance by itself. Slices leaving a
history window are absent from a fold.

The provider is the longest matching tagged table. The alternate is
the next matching tagged table. The base is the alternate without a
next match. The base is the provider without any match. The final
counter is the provider counter.

Resolve mutates no history. Finalize advances front history. A
corrective restores and re-applies path keys. Training reads the
checkpoint image only.

## 1. Scope and Role

TAGEv2 is a sub-block of BPredUnitv2 (BPredUnitv2 §3). TAGEv2 owns
the tagged tables. TAGEv2 owns the base table. TAGEv2 owns path
registers. TAGEv2 owns per-bank write buffers.

CPredv2 owns the checkpoint list. CPredv2 §4.4 states that ownership.
BPredUnitv2 owns the L2 transport. BPredUnitv2 §6.6 states finalize
and retry. The L1 engine stays gshare or bimodal. TAGEv2 final
counters feed L1 refill. TAGEv2 final counters feed the L2 triple.

Per-member vetting covers each BTB-resident member. Vetting is never
terminal-only. BPredUnitv2 §6.6 states that comparison.

## 2. Parameters and Configuration

Frontend §2 gives the shared frontend parameters. Each default below
is the source default. Each range below is the configuration space.

| Parameter | Default | Meaning |
|---|---|---|
| `cfg_cpred_l2_type` | `gshare` | `TAGE` selects this engine |
| `L2Enable` | false | Transport enable, true for TAGE |
| `predict_latency` | 2 | 4 for TAGE, no other value |
| `TAGENumTables` | 8 | Tagged table count |
| `TAGEHistLengths` | `[4, 8, 16, 32, 64, 128, 256, 400]` | History length for each table |
| `TAGETaggedTableSize` | 1024 | Entries in each tagged table |
| `TAGEBanks` | 32 | Banks in each array |
| `TAGEPathBits` | 400 | Raw path width in bits |
| `TAGETagBits` | 12 | Tag width |
| `TAGEUsefulBits` | 2 | Useful field width |

Selection needs the multi-cycle transport. Construction rejects TAGE
without that transport. Construction rejects another TAGE latency.
No one-cycle TAGE configuration exists. No silent gshare substitution
exists.

One thread path state exists in this configuration. Construction
refuses a thread count above 1. Per-thread path split is absent.
That refusal is a configuration bound.

## 3. Interfaces

| Port | Payload | Meaning |
|---|---|---|
| `window_at` | keys, count, image, path mode | Stage-1 window read |
| `window_result` | identifier, slots, image | Stage-3 window answer |
| `finalize_path` | final keys | Advance front path state |
| `retry_path` | none | Restore lookahead from front |
| `squash_path` | checkpoint, leading keys, branch key | Corrective path restore |
| `flush_pipeline` | none | Void unfinalized windows |
| `train_req` | `key`, `taken`, `ckpt_idx` | One training event |
| `counter_at` | key to value | Single-cell debug read |
| Snapshot query | checkpoint, slot | Terminal snapshot read |
| Checkpoint readers | index to image | GHR and path image reads |

`window_at` issues at stage 1. Final counters exist at stage 3. The
terminal snapshot exists at stage 3. Finalize consumes the result at
stage 4. Consumption happens exactly once. The carried image is the
pre-advance image. That image enters the checkpoint.

Path mode advances lookahead state. Resident keys advance that state
in order. Each response value is a final counter. `counter_at` is a
debug read only. That read is never a refill source. That read is
never a triple source.

A squash flushes the pipeline at the kill. A retry flushes the
pipeline too. A retry drops the younger window accept. Generation can
precede retry knowledge. Flush clears stages 1 to 3. Flush clears a
pending accept.

Accept capture runs at the predict call. The window read issues after
finalize in that pass. The stage-1 register enters in the accepted
cycle. Admission needs a free stage now. Admission also accepts a
consuming finalize. That finalize must be due and unstalled. A due
but stalled finalize refuses accept. A refused window readiness is a
construction error. That refusal is never backpressure.

## 4. Mechanisms

### 4.1 Geometry and path state

| Component | Geometry |
|---|---|
| Tagged tables | 8 tables, 1024 entries each |
| Table banks | 32 banks, 32 entries each |
| Entry | valid, tag 12, counter 2, useful 2 |
| Entry width | 17 bits |
| Write buffer | 4 entries for each bank |
| Base table | 1024 counters, 2 bits each |
| Base banks | 32 banks, 32 entries each |
| Path | Raw 400-bit branch key path |
| Window read | 16 keys across 9 arrays |

Tables are direct-mapped. Ports are `1RW` for each bank. Buffers are
read-first. Reads bypass the newest buffered write. One training
event is atomic (§4.4).

The path holds 10 bits for each branch. Front and lookahead
registers hold raw path state. Eight folds derive from raw state.
Each fold is 10 bits. Rotation derives the tag fold. The checkpoint
carries raw path and folds.

Path advance is exact notation.

```
P = ((P << 10) | (key & 0x3FF)) & ((1 << 400) - 1)
H_i = xor-fold of 10-bit slices of recent L_i bits of P
G_i = rotl10(H_i, i)
```

The newest slice sits at the low end. A partial slice zero-extends.
Table index `i` runs 0 to 7. Short lengths sit below one branch key.
Tables 0 and 1 are near-address tables. Overlap with the base is
construction, not error.

A window read issues 144 reads. Sixteen banks activate in each
table. Sixteen banks stay idle in each table. Idle banks accept
writes. A member bank is an active bank.

### 4.2 Index and tag

Index and tag formulas are notation.

```
group = key >> 2
slot_bit = (key >> 1) & 1
slot_fold = SLOT_FOLD_MASK % 32 if slot_bit else 0
bank = bank_field(key, 32, 2)
within_i = (group ^ slot_fold ^ H_i) % 32
index_i = (within_i << 5) | bank
tag_i = (group ^ G_i) & 0xFFF
within_b = (group ^ slot_fold) % 32
index_b = (within_b << 5) | bank
```

The bank field holds raw address bits. CPredv2 §4.2 states that
field. The path fold applies above the bank field. The base carries
no tag. The base carries no useful field. The base is 1024 counters.

### 4.3 Snapshot and checkpoint payload

Stage-3 select produces one snapshot for each slot. Each snapshot
holds provider and alternate identity. Identity holds tagged flag,
table, index, tag, and useful. Each snapshot holds the saturation
bit. Each snapshot holds base prediction and index.

A zero tagged flag means the base. Tagged fields are then
do-not-care. Base fields are authoritative. The terminal snapshot
reaches the checkpoint. Other slot counters feed L1 refill. Those
counters ride pipeline registers to stage 4. Other snapshots never
enter the checkpoint. Only the terminal snapshot is stored.

| Payload field | Width | Meaning |
|---|---|---|
| `path` | 400 | Pre-window raw path |
| `H_i` | 80 | Eight path folds |
| `ghr` | 20 | L1 history image |
| `provider` | 28 | Terminal provider identity |
| `alternate` | 28 | Terminal alternate identity |
| `sat` | 1 | Saturation sample |
| `base` | 11 | Base prediction and index |
| `valid` and spare | remainder | Validity and padding |

Total payload is 568 bits plus valid. Rounded store width is 576
bits. One entry serves one row. Depth equals `BBRowDepth`. Default
depth is 32 for each thread. CPredv2 §2 states the store contract.

Allocation writes path, folds, and GHR. Raw path is committed front
state. That state precedes the finalize advance. Folds are the
carried in-flight image. Stage 4 writes terminal fields only. Stage
4 never rewrites path state.

Interior members store no snapshot. Resolve recomputes provider
identity. Recomputation uses checkpoint folds and member key. An
older allocation can replace that provider entry. Recomputation then
selects the current match. Training applies at that selection.
Damage bounds to one training event. No prediction changes from that
risk. No architectural state changes from that risk.

Provider counters read from tables at resolve. Alternate counters
read from tables at resolve. Useful values read from tables at
resolve. Allocation candidates read from tables at resolve. The base
counter reads from its table at resolve. The checkpoint stores none
of those values.

Checkpoint allocation carries GHR, path, and folds. The index is the
row checkpoint index. Resolve reads the payload at that index.
Gshare and bimodal read the GHR field. TAGE reads folds for index
and tag. A terminal resolve reads terminal fields. Raw path reads
serve corrective restore only.

The list owner truncates and releases entries. TAGE fields travel
with each entry. TAGE never removes a list entry. The in-flight image
holds GHR and folds. Stage-1 read issues with that image. The slot
snapshot stays stage-3 internal. Only the terminal slot reaches the
checkpoint.

### 4.4 Prediction stages and training

| Stage | Work |
|---|---|
| 1 | Accept, index, L1 read, window read |
| 2 | Array read, buffer compare, bypass |
| 3 | Tag compare, provider select, snapshot |
| 4 | Finalize, refill, checkpoint write, emit |

Stage 1 forms bank and within-index values. Stage 1 derives folds
for the window. Stage 1 carries GHR and fold image. Stage 2 reads 9
arrays. Stage 2 registers 144 tag and data outputs. Stage 3 compares
144 tags. Stage 3 runs 16 longest-match selections. Stage 3 forms 16
final counters. Stage 3 registers counters and terminal snapshot.
Stage 4 vets each member. Stage 4 forms the L2 triple. Stage 4 runs
retry and refill. Stage 4 writes terminal checkpoint fields. Stage
4 emits the finalized record.

Latency is 4 cycles. In-flight bound is 4 windows. Skid depth is 4.
Readiness falls at the bound. BPredUnitv2 §6.6 states stall law.

The provider is the longest match. The alternate is the next match.
The base fills each absent side. Useful update needs a tagged
provider. A base provider uses the base counter. Saturation sampling
uses the provider counter. Window values feed refill and triple.
Terminal snapshot feeds the checkpoint.

Bank law applies for each table. One read merges the newest buffered
write. That merge is write-to-read bypass. The base array follows the
same law.

Training arrives as one `train_req`. BPredUnitv2 §6.5 states event
admission. The message shape never widens. TAGE reads checkpoint and
table state.

Provider and base counters update each resolve. A taken outcome adds
1. A not-taken outcome subtracts 1. Steps saturate at 0 and 3.

Useful update needs provider disagreement. A correct provider sets
useful upward. A wrong provider clears useful downward. Agreement
changes no useful value. Useful width is 2 bits. Steps saturate.

Allocation runs on a mispredict only. Candidates are two longest
tables. The provider table is excluded. Candidate entries are not
useful. Candidate count is `uroom`, 0 to 2. Each candidate takes an
allocation. Tag takes the computed tag. Counter takes weak actual
direction. Taken weak value is 2. Not-taken weak value is 1. Useful
takes 0. A correct resolve allocates nothing. Direct-mapped entries
replace under this rule only.

The base updates at each resolve. The base index is address-derived.
The base is provider without a tagged match. The base is alternate
without a next match.

The saturation bit conjoins two reads. One term is the L1 accept read.
One term is the provider counter read. Both terms test row direction.
A set bit withholds the provider write only. Tag and useful reads
still run. Provider selection still runs. Useful update still runs.
Allocations still run. The base counter still updates. The filter
saves a buffer slot here. The filter saves no entry read.

An interior recompute can select another provider. The saturation bit
samples the predict-time provider. Withholding follows that sample.
Risk bounds to one training event.

One event writes four arrays. Provider counter and useful share one
entry. Two allocation entries write two arrays. The base writes its
array. Each write targets the member bank. Readiness needs room in
four buffers. Acceptance enqueues four writes atomically. The event
counts once in `cpred_l2_train_writes`.

A refused event waits in the caller slot. The caller re-offers that
event. Refusal never drops training. `cpred_l2_train_skid_full` is
should-never-fire. A nonzero value is a sizing defect. A nonzero
value is also a liveness defect. Table reads at resolve merge buffer
values. Writes complete at a free bank port. Port order is
read-first.

Resolve reads each inspected entry. Worst case reads eight tagged
entries. Worst case also reads the base. Provider counter is one of
those entries. No extra read-modify-write access exists. Four writes
form the atomic event. Each access is per-bank `1RW`. Arbitration
shares the window read ports.

Idle banks accept writes. A member bank is active in its window. A
repeated window can read each cycle. Arbitration bounds write delay.
A buffered write takes its bank after one deferral. The affected
window read defers one cycle. A same-cell read takes buffer bypass.
A different-cell read re-issues. A repeated window alternates read
and write. The pipeline takes one bubble. Excess arrival refuses the
event. The outcome is a stall. No update is lost.

No global useful reset exists. A correct provider can hold useful
bits. Candidate count can reach zero. Allocation can starve under
that state. `uroom` zero counts on mispredicts. No adaptive reset
exists in this design.

### 4.5 Path lifecycle

Front and lookahead registers hold raw path. Folds derive at stage 1.
Folds travel as the window image. Folds are never path state.

Stage 1 advances lookahead path. Predicted branch keys advance that
state. The in-flight record carries folds and GHR. The window read
hashes the prediction path. Raw path never rides the record. The
checkpoint path is committed front state. In-order finalize makes
that value the pre-image. Retry kills younger windows instead.

Stage 4 writes pre-window raw path. Stage 4 writes carried folds and
GHR. Stage 4 writes the terminal snapshot. Front path then advances.
Final branch keys advance front path. Final direction bits advance
front GHR. Checkpoint path never takes the post-advance value.

Resolve shifts no path state. Training indexes from checkpoint folds.
A corrective restores front path. Restore reads the anchor raw path.
Leading member keys re-apply in order. The branch key re-applies
last. Repetition count is `k_cnt + 1`. GHR repair carries direction.
Path repair carries addresses only. BPredUnitv2 §6.4 states GHR
repair.

Retry restores lookahead from front. Squash repair uses the
corrective rule. Retry never uses discarded path state. Raw path
makes each restore exact.

L1 engines ignore path fields. Shared history surfaces carry path and
GHR. One surface change moves both images for TAGE. GHR-only engines
keep prior behavior. History image is GHR, path, and folds together.

## 5. Timing

Four stages give latency 4. Window read issues at stage 1. Values
exist at stage 3. Finalize and checkpoint write run at stage 4. One
cycle of slack sits before stage 4. Transport latency owns that
slack.

Array ports are `1RW` for each bank. Sixteen banks activate for one
window. Sixteen banks stay idle. Reads number 144 for one window.
Write buffers hold 4 entries for each bank. Bypass merges the newest
matching write.

Composition counters name each refusal. `cpred_l2_train_writes`
counts atomic events once. `cpred_l2_train_law_skipped` keeps its
resolve meaning. BPredUnitv2 §6.5 states that meaning.

## 6. Prohibitions

No `bacResteer` interface exists. Fetch does not resteer BACv2. No
`branchPlaceholder` operation exists. No placeholder row exists. No
`seqnum` comparison finds a TAGE entry. Index and tag name each
entry. No `ftq_branch_taken` field exists. The FT end kind names how
an FT ends.

No one-cycle TAGE configuration exists. No second checkpoint list
exists. No global useful reset exists. No interior snapshot storage
exists. No training event drops silently. No fold-only path state
exists.
