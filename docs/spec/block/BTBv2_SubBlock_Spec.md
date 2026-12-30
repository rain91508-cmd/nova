# BTBv2 — Branch Target Buffer Sub-Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces. 4. Mechanisms.
5. Timing. 6. Prohibitions.

BTBv2 stores branch records in windows. One window read returns one
window of records. The one-cycle read returns eligible slots for
one FT. Resolve installs records through BPredUnitv2 admission.

BPredUnitv2 §3 gives the decomposition. Frontend §3 gives the shared
decomposition. BACv2 §0.1 `l2b` gives last-2-byte addressing.

## 0. Concepts and Invariants (normative)

The dictionary defines window, member, and granule. The dictionary
defines last-2-byte address and member bitmap. This section states
the BTBv2 invariants for those concepts. This section does not
restate the dictionary definitions.

One entry stores one window of records. One record sits at one
granule slot. The slot is the last-2-byte address of the branch. No
record stores a branch start address. No record stores a separate
key field.

The window is a key range. The range holds 16 granules at default
geometry. The range is `[window_base, window_base + FT_SIZE)`. One
read names the complete member set. A straddling branch belongs to
its key window (BACv2 §0.1).

Only slot-consumer classes hold target slots. The consumers are
`DirectCond`, `DirectUncond`, and `CallDirect`. Returns hold record
metadata only. Indirect branches hold record metadata only. RAS
serves return targets. IndirectPred serves indirect targets.

The branch class field is authoritative. Boolean flags are a
convenience copy. A flags-only record can be ambiguous. Consumers
prefer the class field. Consumers fall back to flags only without a
class.

## 1. Scope and Role

BTBv2 is a sub-block of BPredUnitv2 (BPredUnitv2 §3). BTBv2 owns
window storage. BTBv2 owns target slot accounting. BTBv2 owns
replacement state. BTBv2 owns install agreement evaluation (§4.4).

BPredUnitv2 owns install admission. BPredUnitv2 §6.5 states the
admission conditions. BACv2 owns member filtering. BACv2 owns
terminal selection.

The multi-cycle configuration has two arrays. L1 is the stage-1
array. L2 is the authoritative array.

Both arrays share window organization. BPredUnitv2 §6.6 and
BPredUnitv2 §6.6a define transport. BTBv2 owns the arrays only.

## 2. Parameters and Configuration

Frontend §2 gives the shared frontend parameters. Each default below
is the parity default. Each range below is the configuration space.
BPredUnitv2 §2 gives shared predictor parameters.

| Parameter | Default | Meaning |
|---|---|---|
| `BTBEntries` | 4096 | Total window entries in one array, derived below |
| `btbWindows` | 64 | Window entries in one way of one set |
| `num_sets` | 16 | Sets in one array |
| `ways` | 4 | Ways in one set |
| `cfg_tag_bits` | 16 | Tag width, enforced |
| `FT_SIZE` | — | Shared parameter (BACv2 §2 `FT_SIZE`) |
| `cfg_slots` | 16 | Granule slots in one window |
| `L2Entries` | `16 * L1Entries` | L2 capacity |
| `L2Ways` | 4 | L2 ways, equal to L1 ways |
| `btb_num_banks` | 1 | L1 bank count |
| `btb_l2_num_banks` | 1 | L2 bank count |
| `btb_install_buf_depth` | 8 | Install buffer records for each bank |
| `btb_fill_buf_depth` | 1 | Refill buffer windows for each bank |

`btbWindows`, `num_sets`, and `ways` are the primary geometry.
`BTBEntries` is derived. It equals `btbWindows * num_sets * ways`.
The parity value is `64 * 16 * 4 = 4096` window entries.
No configuration sets `BTBEntries` directly.

`cfg_slots` is structural. The count equals
`FT_SIZE / minInstSize` at the parity value 2
(Frontend §2 `minInstSize`). The default value is 16.
`misa.C` does not change the count.
`L1Entries` is `BTBEntries`. `L1Ways` is `ways`. `L2Ways` is at
least `L1Ways`. Construction checks that relation.
Fewer L2 ways can replace an L1 window. The refill cannot remove
that window. Equal ways are the shipped geometry.

Bank counts are independent for L1 and L2. Each count is a power of
2. Each count is at most the set count. One bank owns whole sets.
The target pool is set-local. Replacement state is set-local. Slot
claims are set-local. No bank splits one set.

Buffer depths are per bank. Install and refill buffers are separate.
One install entry holds one record. One refill entry holds one
window. A refill never waits on install traffic. An install can
drop. A refill never drops.

## 3. Interfaces

### 3.1 Window read

In one-cycle mode BPredUnitv2 calls `fixed_window_req` once for
each accepted FT. The request holds `start_pc` and `suppress_start`.
The read covers the aligned window. The BTB compares the window tag
and masks slots below the first usable slot (BACv2 §6.1). The
response holds one record position per granule and the `slots_valid`
bitmap. Each eligible record remains in its absolute slot.

The raw `btb_window_req` view holds `window_base`, `records`, and
`count`. The raw view carries unfiltered records for refill and
multi-cycle transport.

| Record field | Width | Meaning |
|---|---|---|
| `valid` | 1 | The record is valid |
| `offset` | 4 | Last-2-byte granule slot |
| `target` | `AddrWidth` | Slot-resolved target address |
| `br_type` | 3 | Branch class |
| `is_call` | 1 | The branch is a call |
| `is_return` | 1 | The branch is a return |
| `is_indirect` | 1 | The branch is indirect |
| `is_uncond` | 1 | The branch is unconditional |
| `inst_size` | 1 | Size code, 0 is 2 bytes, 1 is 4 bytes |

The size code is one convention everywhere. Every key path consumes
the code directly. No raw byte size alternative exists on a key path. Address
length conversion uses one helper. The FT end needs no size value.
The end is `l2b + 2` for both sizes.

Branch class values are fixed notation.

| Value | Name | Target slot |
|---|---|---|
| 0 | `NoBranch` | none |
| 1 | `Return` | no |
| 2 | `CallDirect` | yes |
| 3 | `CallIndirect` | no |
| 4 | `DirectCond` | yes |
| 5 | `DirectUncond` | yes |
| 6 | `IndirectCond` | no |
| 7 | `IndirectUncond` | no |

One read buffers one replacement update. Readiness means a buffer
entry is free. Each bank accepts at most one window read per cycle.
The update depth is 1 for each bank.

### 3.2 Install port

`btb_update_req` installs one branch record. The first field is
`key`. The key is the last-2-byte address. A start-address producer
converts once at the edge. An L2 refill record needs no conversion.
Its slot address is already the key.

| Field | Meaning |
|---|---|
| `key` | Last-2-byte address of the branch |
| `tid` | Thread of the branch |

The other field meanings stand in §3.1 `target`.

At most 8 installs pend in one cycle. Same-window writes coalesce
(§4.3). Visibility is one cycle after accept. The port is polled. A
full buffer drops the request. The caller checks readiness first.
BPredUnitv2 §6.5 states the retry law.

Each port belongs to one bank. The request address selects the bank.
The bank is the low set index bits. The requester performs bank
selection. A shared guard cannot select a bank. A request for a
foreign set is a caller error. That request is never a miss.

An out-of-slot install address asserts. No silent record loss
exists. The row derives from the key alone. The slot derives from
the key alone.

### 3.3 Flush port

`btb_flush` invalidates all ways. The flush is global. The flush
carries no thread index. The flush carries no address. No bank
selection applies. The flush fans out to L1 and L2. An L1-only flush
is not a flush. A stale L2 window would reinstall at probe.

BACv2 drives one flush pulse (BACv2 §3.4). One serialize-after
redirect gives one pulse. Each such redirect flushes the arrays.
The bank latches the flush in the redirect cycle. The flush commits
at the cycle edge. The first later read sees an empty array. A
same-cycle read answers from committed state. No post-redirect read
runs in the redirect cycle.

### 3.4 Targeted clear port

BACv2 §5.5 offers at most one `btb_clear_req` per cycle
across all threads. The call carries one `AddrWidth` key.
The key selects a window and a granule as in §3.2.
Each enabled level selects its own bank. The request has
no response and no retry. It never requests a global flush.

## 4. Mechanisms

### 4.1 Storage and indexing

Storage is sets of ways. Each way of each set holds `btbWindows` entries. One entry holds valid, tag, and records.
Records number `cfg_slots` in one entry. One target pool serves one
set. The pool holds `cfg_slots + 1` addresses. Pool index 0 is a
reserved null slot. A record with slot 0 has no target. Index 0 is
never handed out. Usable pool slots number 16 at default geometry.

One set hosts `ways` windows. Slot consumers can reach 64 at 4 ways.
The pool holds 16 usable slots. Admission evicts ways for slots
(§4.3). A whole-window rebuild can destroy sibling records. That
destruction is intended behavior. The written window never destroys
itself.

Indexing uses the window number. The formulas are notation.

```
win = pc >> log2(FT_SIZE)
index = win % num_sets
tag = (win >> log2(num_sets)) & ((1 << cfg_tag_bits) - 1)
```

The tag compare is enforced. An aligned base index alone is wrong.
Window number indexing spreads windows across sets.

Occupancy recomputes from live records. Each admission pass
recomputes occupancy. No reference counts exist. Eviction releases
slots with no bookkeeping. Overwrite releases slots likewise. Flush
releases slots likewise.

### 4.2 Window read mechanism

The read is a pure array read. The read buffers one replacement
update. The update promotes the read way. The promotion applies in
the update pass. A held predict cycle reads nothing. A held cycle
takes no promotion (BPredUnitv2 §4.6).

The L1 read and L2 probe for A share a cycle and window key. An L1
hit does not cancel the L2 probe. The L2 response remains necessary for subset law.

### 4.2a Paired window read

Each L1 leader read can supply a pair descriptor for the next
group. Register the candidate from the earlier group leader.
Hold it through a stall. Invalidate it on redirect, correction,
context change, code invalidation or owner change. The descriptor
does not replace a branch record or a live L2 probe.

| Descriptor facts | Contents |
|---|---|
| Leader | Expected A start, A target and B start |
| Prefix for each lane | Member slots, classes, conditional key and outcome, terminal and target |
| Alternative B paths | Separate taken target validity and complete sequential tail validity |
| Limits | Instruction count, split status and direct call lane |
| Owner | Set, way and generation of the earlier leader |

Compare the full A start and prefix. Combine B alternatives only for
the same A path, B start and B conditional key. Use last-halfword
keys.

A direct jump, direct conditional or direct call can end either lane.
B may also end sequentially. Each FT has at most one conditional.

The group has at most `MaxWidth` instructions and one direct call
with link register x1 or x5. Exclude returns, indirect transfers,
split instructions and replay. Two calls require separate scalar
service.

Paired mode requires at least two L2 banks. The window bases must
differ in bit 5. Read complete L2 windows for A and B in parallel.

Only A needs an L1 window read. BPredUnitv2 §6.6b defines direction
checks. A conflict gives scalar service. Buffer both required refills
or hold the affected result until its port accepts.

Learn descriptors from complete instruction boundaries and resolved
paths. Validate the owner on delayed feedback. Replacement or refill
that changes the owner invalidates prior feedback even on a tag hit.
Drain old references before generation reuse.

### 4.3 Admission and eviction

Admission runs in the update pass. Writes touch next state only.
Pending installs group by set and tag. Groups process in pending
order. One merged window write serves one group.

A way hit overwrites records in place. Sibling records stay intact.
The written window is never its own victim. A short pool takes slots
from other ways. Victim order is least-recently-used first. The
write lands in the hit way. Hit records stay intact.

A way miss selects a victim way. An invalid way is the first victim.
Otherwise evictions accumulate in replacement order. Eviction stops
at sufficient free slots. Victim sibling records die with the way.
That loss is intended behavior.

Needed slots count new slot consumers. The bound is `needed <= 16`.
A bound violation asserts. A bound violation never drops a record.
The bound makes eviction always succeed. Own slot holders plus
needed fit the usable pool. Freeing each other way covers the need.

No random demotion exists. Invalid ways take victim preference.
Replacement order decides other victims. One merged write runs for
each bank in one cycle. One buffered promotion runs for each bank.

### 4.4 Agreement evaluation

Agreement evaluation sits in the array. The array holds the stored
record. Resolve emits on each taken resolution. The array drops an
agreeing group before admission. Agreement covers target, class, and
flags. Every group member must agree.

A dropped group writes no cell. A dropped group marks no way. A
dropped group promotes no replacement state. A repair keeps ordinary
install behavior. A repair promotes its way. BPredUnitv2 §6.5 states
condition 5b.

Row residency cannot test agreement. A resident row can name an
evicted record. A terminal offset sits in the member bitmap by construction.
Target repair cases therefore look resident. Agreement gates the
write, not residency. The compare uses the resolved outcome. The row
stores no predicted target.

### 4.5 Reset and flush

Reset invalidates each way. Flush clears all ways (§3.3). Occupancy
recomputation releases each pool slot. No slot bookkeeping survives
a flush.

### 4.6 Targeted clear

The clear uses the existing bank ports. In the offer cycle
a prediction read has priority. If any selected bank lacks
a free read port, the whole clear expires. Otherwise each
level reads the selected set without a replacement update.
The match requires the window tag and the valid granule
at the requested key.

The bank retains the match and slot for the next cycle.
A conflicting set write in the read cycle cancels the clear.
Reset or global flush cancels it in either cycle.
Refills and installs have priority on every write port.
An install for the same key also cancels the clear if
agreement suppresses the install write.

In the next cycle every matched level must have a free
write port. A conflict at either level cancels the entire
operation. Otherwise all matched levels clear the record
valid bit at the same edge. A miss changes nothing.
The first later read sees the change. A concurrent
prediction reads committed state.

No clear allocates a way, promotes a way or removes a
sibling record. An empty window loses its valid bit.
The occupancy rule of §4.1 releases any unused target slot.
A clear changes no counter, history image or checkpoint.
It creates no install or refill. A later install or refill
can populate the slot again.

## 5. Timing

Array ports are `1R1W` for each bank. Ports are read-first. A
same-cycle read takes committed state. Install visibility is next
cycle. Pending state becomes next state. Next state becomes
committed state.

Each bank supports one window read per cycle. One merged write runs
for each bank. Refill priority precedes update priority.

A lost update recovers through refill. A refill never drops.
BPredUnitv2 §7.1 states shared port priority.

Bank count changes cycle count only. The committed stream is
independent of bank count. More banks retire work in fewer cycles.
Bank count is a performance parameter.

A way-hit eviction counts in `way_hit_evictions`. The count is per
array. The count sums across banks. The array owns that count. No
requester call reads that count.

Refusal counts name their resource. `btb_l1_fill_port_lost` counts a
lost L1 update. `btb_dual_install_queue_full` counts a refused dual
install. One count covers both legs. Both legs lose together. An install
loss recovers through refill. A BTB write loss also recovers
through install retry.

## 6. Prohibitions

Frontend §5 states the frontend prohibitions. The window key names each entry.

No branch record stores a branch start address. No record stores a
separate key field. No reference count tracks pool slots.

No random demotion exists. No L1-only flush exists. No silent install
loss exists.
