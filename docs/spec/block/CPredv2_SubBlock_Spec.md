# CPredv2 — Conditional Predictor Sub-Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces. 4. Mechanisms.
5. Timing. 6. Prohibitions.

CPredv2 predicts conditional branch direction. CPredv2 owns the GHR.
Two engines share one port surface. The engines are gshare and
bimodal. One engine serves L1. One engine can serve L2.

BPredUnitv2 §3 gives the decomposition. BPredUnitv2 §0
`history image` gives the history image invariants. BACv2 §0.1
`l2b` gives last-2-byte addressing.

## 0. Concepts and Invariants (normative)

The dictionary defines GHR and history image. The dictionary defines
checkpoint and resolve training. This section states the CPredv2
invariants for those concepts. This section does not restate the
dictionary definitions.

One counter is 2 bits. Values 2 and 3 predict taken. Values 0 and 1
predict not taken. Value 3 is saturated taken. Value 0 is saturated
not taken. Values 2 and 1 are weak states.

The GHR holds recent conditional directions. Only BTB-resident
conditional members push bits (BPredUnitv2 §0). Lookup reads the live
GHR image. Training reads the checkpoint image. Both images are the
BB history image.

A counter read merges the bank train buffer. The array value alone is not
the read value. A buffered occurrence composes into the read. A
prediction can depend on an unlanded write.

## 1. Scope and Role

CPredv2 is a sub-block of BPredUnitv2 (BPredUnitv2 §3). CPredv2 owns
direction counters. CPredv2 owns the GHR registers. CPredv2 owns the
conditional checkpoint list. CPredv2 owns bank train buffer state.

BPredUnitv2 owns training admission. BPredUnitv2 §6.5 states the
training predicate. BPredUnitv2 owns the saturation filter decision.
TAGEv2 owns tagged direction prediction. TAGEv2 reads the checkpoint
payload (TAGEv2 §4.3). No second checkpoint list exists for TAGE.

The L1 engine is gshare or bimodal. The L2 engine is gshare, bimodal,
or TAGE. Selection parameters stand in BPredUnitv2 §2. Both engines
conform to one port surface. No training mode configuration exists.

## 2. Parameters and Configuration

Frontend §2 gives the shared frontend parameters. Each default below
is the parity default. Each range below is the configuration space.

| Parameter | Default | Meaning |
|---|---|---|
| `GHRWidth` | — | Shared parameter (Frontend §2 `GHRWidth`) |
| `cfg_cpred_type` | — | Shared parameter (BPredUnitv2 §2 `cfg_cpred_type`) |
| `cfg_cpred_l2_type` | — | Shared parameter (BPredUnitv2 §2 `cfg_cpred_l2_type`) |
| `instShiftAmt` | — | Shared parameter (Frontend §2 `instShiftAmt`) |
| `SLOT_FOLD_MASK` | `0x01000193` | Odd slot fold constant, fixed |
| `cpred_num_counters` | 4096 | L1 counters, gshare or bimodal engine |
| `cpred_l2_num_counters` | 8192 | L2 counters, gshare engine, multi-cycle only |
| `cpred_table_ports` | `2R1W` L1, `1RW` L2 | Port class for each bank |
| `cpred_num_banks` | 16 | L1 bank count |
| `cpred_l2_num_banks` | 32 | L2 bank count |
| `cpred_train_buf_depth` | 2 L1, 4 L2 | Bank train buffer entries for each bank |
| `CkDepth` | — | Shared parameter (BPredUnitv2 §2 `CkDepth`) |

The fold constant is not a knob. Oddness is the required property.
Reduction modulo a power-of-2 table size is never zero. The constant
spreads bits across the index. Adjacent entries take no pair alias.

Counter counts are parameters. Each count is a power of two.
The L1 count serves the gshare engine and the bimodal engine.
`cfg_cpred_type` selects that engine. The L2 count serves the
gshare L2 engine. `cfg_cpred_l2_type` selects that engine. The
L2 table exists only in the multi-cycle configuration.
`L2Enable` true selects that configuration (BPredUnitv2 §2).
The TAGE L2 alternative takes TAGEv2 §2 geometry. No L2 counter
table exists in the TAGE configuration. The index width of one
table is `log2` of its counter count.
The bank count of one table does not exceed its counter count. The table above gives the parity defaults. A sweep can raise
the L2 count without a spec change.

Bank counts size against a window read. L2 banks number twice the
window slots. A 16-slot window peaks at two L1 banks. A 16-slot
window peaks at one L2 bank. The bank field is the low index bits.
Raising bank count spends index bits. Re-aliasing changes
predictions and cycle counts.

TAGEv2 §4.3 states the checkpoint payload map.

## 3. Interfaces

### 3.1 Batch lookup

`batch_lookup_req` reads member counters in one batch. The request
holds `keys[16]` and `count`. The request also holds `window_keys[16]`
and `window_count`. The response holds `taken_mask[16]` and
`sat_mask[16]`.

The read is a pure counter read. The read touches no list state. The
read writes no next state. Occupancy is unchanged by a lookup.

The hardware read covers the whole window. BTB and counter reads run
in parallel. Member slots are unknown at read issue. Each granule key
in the window reads one counter. The consumer selects member results
afterwards. One read covers each member of the FT. A straddling
member needs no wider read.

A zero `window_count` selects member-counted access. Window fields
change no answer. Masks key by batch position over `keys`. A slot
with no BTB record influences no prediction. The requester supplies
keys. The last-2-byte rule sits outside the array.

Bit
`i` marks strict saturation. Saturation direction equals predicted
direction. Taken saturation is value 3. Not-taken saturation is
value 0. Weak values never mark saturation. The decode reuses the
direction read word. Saturation costs no extra access.

In paired mode the normal batch serves A. BPredUnitv2 §6.6b
defines the independent direction and confidence reads for B.

### 3.2 History and training ports

| Port | Payload | Meaning |
|---|---|---|
| `update_hist_req` | `taken_bit` | One ordered history push |
| `train_req` | `key`, `taken`, `ckpt_idx` | One counter training write |
| `set_ghr_req` | `g` | Overwrite the next GHR value |
| `squash_to_req` | `ckpt_idx` | Truncate younger checkpoints |
| `chkpt_alloc` | `ghr` to index | Allocate one checkpoint |

History pushes buffer in a pending array. The update pass applies
pushes in issue order. Each push shifts one bit. Program order is
record order.

A train request is a counter write only. No mode routing exists. No
squash flag rides the request. No corrective arm exists. The image
comes from the named checkpoint. The key comes from the caller. A
start-address event converts once at its edge. A key input never
takes a second conversion.

`set_ghr_req` overwrites the next GHR value. Two writers touch the
register. The history drain is one writer. The set request is the
other writer. `squash_to_req` truncates younger checkpoints only.
That request writes no GHR value. The corrective image survives
truncation (BPredUnitv2 §6.4).

`chkpt_alloc` serves allocation entry only. BPredUnitv2 §6.1 and
BPredUnitv2 §6.6a define allocation. Queries are `curr_ghr` and
`chkpt_ghr_at`. Queries are `counter_at` and checkpoint head state.
Queries serve debug and drain checks.

### 3.3 Window read port

`window_at` reads counters for one window. The request holds keys,
count, and history image. Each response value is one final counter.
The multi-cycle transport consumes those values. TAGEv2 §3 states
the TAGE form of that port. `counter_at` reads one cell for debug.
That read is never a refill source. That read is never a triple
source.

## 4. Mechanisms

### 4.1 Counter index rule

One index rule serves each engine. The formulas are notation.

```
key_i = window_base + 2*offset_i
key_i = last2byte_key(pc_i, inst_size_i)
group_i = key_i >> cfg_inst_shift
slot_i = (key_i >> 1) & 1
fold_i = SLOT_FOLD_MASK % N if slot_i else 0
index_i = (group_i ^ fold_i ^ ghr) % N
index_i = (group_i ^ fold_i) % N
```

The first key line serves predict. The second key line serves
start-address events. The two producers never chain. A second
conversion double-rounds a key. That error hits each 32-bit branch.
Everything below the key is producer-blind.

The gshare index folds the GHR. The bimodal index folds no history.
Table size `N` is the counter count of the serving table (§2). One shared helper computes the fold. One shared
helper computes the bank field. TAGE folds the same slot term
(TAGEv2 §4.2).

The shift is mandatory. A 4-byte branch key is 2 modulo 4. An
unshifted key reaches one quarter of the table. Three quarters of
counters become unaddressable. The shift gives two branches per
4 bytes.

The slot fold restores granule resolution. The shift alone groups
4 bytes. Two 2-byte branches in one group would share one counter.
Those branches can hold different predictions. A younger resolve
would overwrite older state. The fold separates the pair. The fold
is an odd constant XOR. The fold is not a shift reduction.

Index properties are exact. Distinct 4-byte keys reach distinct
indices. In-group 2-byte slots never share an index. Weakening one
term moves accuracy silently. Counters still read and write.

IndirectPred sits outside this rule. IndirectPred §4.2 states its
own index. Indirect targets are not per-slot counters.

### 4.2 Banked form

A bank count above 1 splits the index expression. The split changes
no index value. The formulas are notation.

```
slot_i = key_i >> 1
group_i = key_i >> cfg_inst_shift
bank_i = (group_i ^ ((slot_i & 1) << (b - 1))) & (num_banks - 1)
index_i = ((group_i ^ fold_i ^ ghr) % (N >> b) << b) | bank_i
```

Bank count is `2^b`. The bank field holds raw address bits. Fold and
history reduce above the bank field. No GHR value moves a member
between banks. One bank owns each address at each history. A count
of 1 reduces to the unbanked rule. That instance is bit-identical to
an unbanked instance.

Slot parity sits in the top bank bit. A low parity bit wastes banks
on 4-byte code. Half the banks become unreachable in that form. The
fold field is conflict-free for one window. Conflict freedom holds
at twice the window slots. Each alignment keeps that property. The
field still spreads 4-byte traffic across banks.

Both engines share the bank field. The field needs no history. A
bimodal engine banks under the same law. Two engines never disagree
on bank ownership.

### 4.3 Training write and bank train buffer

A training write is a read-modify-write. The write occupies a read
port and a write port. A shared-port bank serves prediction first.
Read-first gives both port cycles to prediction. The occurrence
waits in the bank train buffer. Service can take buffer-depth cycles.
Reads merge the buffered value meanwhile (§0).

Yield rules name the writer and port class. A `1RW` bank yields to
prediction. A `1RW` bank also yields to refill. A `2R1W` bank yields
to refill only. Two read ports prevent prediction starvation. One
write port serves refill and training. Refill owns that port first.

A same-cell refill composes with training. The pair forms one write.
The refill value is the base. The training step folds onto that base.
Neither writer loses its effect. A different-cell refill defers
training. The occurrence waits for the write port.

Buffered occurrences compose in arrival order. Occurrences never
overwrite each other. The merged value feeds each read. A refill on a
queued cell re-bases the occurrence. The queued value came from an
older cell state. Writing that value would undo the refill.

A full buffer refuses the occurrence. Refusal never drops training.
A lost counter update has no recovery. The caller holds the event.
The caller re-offers the event. BPredUnitv2 §6.5 states event
holding.

The saturation filter withholds writes upstream. BPredUnitv2 §6.5
states that decision. No filter field rides the train request. A
field would imply a table read already ran. The table takes no
address for a filtered event.

Counter update steps saturate at 0 and 3. A taken outcome adds 1. A
not-taken outcome subtracts 1. Training mutates no checkpoint list.
Training mutates no history register.

Intra-pass order is fixed notation.

```
update_hist -> set_ghr -> squash_to -> train
```

History update runs first. GHR set runs second. Checkpoint
truncation runs third. Training runs last. Truncation writes no
register state. BPredUnitv2 §7.2 states the full edge list.

A counter refill is a write only. The refill charges no read port.
The refill needs no deferral buffer. Refill and training are
distinct writers. Refusal counts name each writer fate.
`fill_train_composed` counts same-cell composition.
`fill_train_deferred` counts different-cell deferral. The sum equals
the collision count.

One retry can name one bank many times. Each member writes one cell.
Same-bank members are different rows. No merged write models that
case. No arbitration rule covers that burst. Bank geometry bounds
the burst at shipped counts. `fill_burst_peak` reports the burst
size.

### 4.4 Checkpoint list

The checkpoint list pairs with BB rows. Allocation stores the GHR
image. Truncation frees strictly younger entries. Release frees the
head entry. List mechanism rules stand in BPredUnitv2 §5.2.

The payload widens under TAGE selection. TAGEv2 §4.3 states the
payload fields. This block stores that payload. TAGE reads the
payload through the checkpoint reader. Gshare and bimodal read the
GHR field. No TAGE checkpoint list exists apart from this list.

Paired mode permits two ordered checkpoint allocations and two
ordered member batches per cycle. Each new checkpoint takes the
pre-BB image for its lane. A later FT of an open BB preserves that
image. BPredUnitv2 §6.6a defines partial transfer.

### 4.5 Reset

Reset clears the GHR in both registers. Reset clears the checkpoint
list. Counters reset to a weak state. The weak value follows table
convention. Weak not-taken is value 1. Weak taken is value 2. Train
buffers clear at reset.

## 5. Timing

Ports are per bank and per array. L1 counter ports are `2R1W`. L2
counter ports are `1RW`. Each class is read-first. A same-cycle read
takes the old array value. The merged buffer value overrides that
value for its cell.

A batch read serves one counter for each bank. Members land in
distinct banks by construction. A second training write conflicts
only in one shared bank. Presentation width never bounds write
width. Consumption bounds writes for each thread. Cross-thread
writes contend through bank count.

A filtered event claims no write port. A filtered event claims no
read port. The decision precedes bank naming. That placement saves
the read-modify-write read.

Refusal counts separate resource kinds. A port refusal arbitrates
same-cycle requesters. A queue refusal reports no arrival room. A
buffer refusal asserts. A filtered event belongs to no refusal
class. That event was never issued.

Count laws are exact notation.

```
writes + law_skipped + skid_full == resolve_train - filtered
```

The law holds for each counter table. Refill writes sit outside that
law. A refill has no resolve behind it.

## 6. Prohibitions

Frontend §5 states the frontend prohibitions. The counter index names each entry.

No training mode knob exists. No squash flag rides a train request.
No filter field rides a train request. No second key conversion
exists. No training write drops silently. No checkpoint truncation
writes the GHR.
