# FTQ — Fetch Target Queue Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces (3.1 Insert bundle.
3.2 Peek port and request cursor. 3.3 Pop request. 3.4 Control and
status. 3.5 Queries). 4. Mechanisms (4.1 Entry. 4.2 Storage.
4.3 Insert. 4.4 Pop. 4.5 Squash and flush record. 4.6 Covering
read. 4.7 Reset and invalidate. 4.8 Status machine and arbitration.
4.9 Counters). 5. Flows. 6. Prohibitions.

The FTQ holds fetch targets in program order. BACv2 appends a
prediction group. Fetch reads through the request cursor.

Each assemble-stage fill frees one head FT. A squash discards the
thread list. An early correction can cut a provisional suffix.

## 0. Concepts and Invariants (normative)

Each FT occupies one entry. A final insert creates a confirmed entry.
An early insert creates a provisional entry. Only a provisional entry
can change.

Confirmation freezes the entry. Confirmed entries form a prefix. Each
confirmed FT of a BB has the same row. The row cannot identify one
FT.

The head is the front of the thread list. Fetch pops a confirmed
head prefix in order. A valid pop has no refusal or response.
A squash clears the list. A retry or override uses §4.5a.

## 1. Scope and Role

The FTQ is the queue between BACv2 and Fetch (Frontend §3). The FTQ
decouples BACv2 from Fetch (Frontend §1). Fetch consumes FTs in
program order.

The FTQ owns entry storage and list order. The FTQ owns the request
cursor. The FTQ owns full and ready status. BPredUnitv2 owns BB
rows and checkpoints.

A live FT owns at most one Fetch ledger entry and one accepted
window request at a time. Only a fill can produce a pop.

## 2. Parameters and Configuration

Each default is the parity default. Each range is the configuration
space. Shared frontend parameters stand in Frontend §2.

| Parameter | Default | Range | Meaning |
|---|---|---|---|
| `FTQEntries` | — | — | Shared parameter (Frontend §2 `FTQEntries`) |
| `MaxThreads` | — | — | Shared parameter (Frontend §2 `MaxThreads`) |
| `BBRowIdxWidth` | — | derived | Shared width (BPredUnitv2 §4 `BBRowIdxWidth`) |
| `AddrWidth` | — | — | Shared parameter (Frontend §2 `AddrWidth`) |
| `fetchTargetWidth` | — | — | Shared parameter (Frontend §2 `fetchTargetWidth`) |

The local capacity name is `FTQSize`. `FTQSize` equals `FTQEntries`.
Frontend §2 defines the capacity bound.

BPredUnitv2 §2 `predict_latency` states the latency value. Frontend
§2 `maxFTPerCycle` states the whole-frontend bound. Fetch uses the
independent `fetchFTWidth`.

The local window name is `FT_SIZE`. `fetchTargetWidth` equals
`FT_SIZE` (BACv2 §2 `FT_SIZE`). One entry stores one FT. The
queue never names the window width.

## 3. Interfaces

### 3.1 Insert bundle

BACv2 drives `bac_to_ftq`. The BACv2 caller name for that bundle is
`ftq_insert` (BACv2 §3.1 `ftq_insert`). The bundle is registered. An
FT arrives one cycle after BACv2 makes it.

The bundle carries up to `maxFTPerCycle` lanes. No separate insert
valid field stands on the bundle. The insert call is the valid
strobe. A cycle with no insert call makes no FT entry.

| Signal | Width | Meaning |
|---|---|---|
| `ftq_tid` | `ThreadIdWidth` | Thread of the FT |
| `ftq_start_pc` | `AddrWidth` | Start PC of the FT |
| `ftq_end_pc` | `AddrWidth` | End PC of the FT, exclusive |
| `ftq_pred_target` | `AddrWidth` | Predicted target PC |
| `ftq_pred_target_valid` | 1 | A terminal target exists |
| `ftq_is_branch` | 1 | The FT ends its BB |
| `ftq_term_kind` | 2 | How the FT ends |
| `ftq_term_slot` | 4 | Last granule of the FT |
| `ftq_bb_idx` | `BBRowIdxWidth` | BB row of the FT |
| `ftq_window_base` | `AddrWidth` | Window base of the FT |
| `ftq_slots_valid` | 16 | Member bitmap of the window |

Entry field meanings stand in §4.1. The insert mechanism stands in
§4.3.

### 3.1a Admission and identity

Grant a contiguous prefix of the requested lanes. A count of zero
means refusal. One free entry permits A.

Two grants assign distinct slots in list order. Charge each granted
slot once, including a pending registered append. Admission cannot
use a pending pop credit. A grant reserves capacity until append or
cancellation.

An FT token contains `tid`, slot and generation. The slot width is
`ceil(log2(FTQEntries))`. Advance the generation on slot reuse.

A generation cannot recur while any producer can return its old
token. Hold reuse through wrap until all old references drain. This
rule also applies across reset and squash.

Early insertion sets the provisional bit and clears row validity.
The grant supplies the same tokens to BACv2 and BPredUnitv2.
The insertion mode determines row validity without a separate wire.
Only accepted lanes enter the queue. No operation inserts B alone.

### 3.2 Peek port and request cursor

The combinational peek port presents up to `fetchFTWidth` consecutive
entries from the cursor for one thread. The signals below apply
per lane. Each presentation includes its FT token. §3.3a defines
the separate final payload view.

| Signal | Width | Meaning |
|---|---|---|
| `ftq_peek_peek[MaxThreads]` | `FTQHeadEntry` | Entry at the cursor |
| `ftq_peek_valid[MaxThreads]` | `MaxThreads` | The cursor names an entry |
| `ftq_peek_advance[MaxThreads]` | `MaxThreads` | Consume the presented entry |
| `ftq_peek_reset[MaxThreads]` | `MaxThreads` | Re-seat the cursor on the head |

The cursor has three seat states. A never-seated cursor names the
current head. A seated cursor names its own entry. A parked cursor
names no entry. `ftq_peek_valid` is 0 for a parked cursor.

A parked cursor advanced past the tail of a non-empty list. The
next append past the parked position re-seats the cursor. The
cursor then names the appended entry. A parked cursor never re-names the head.

Advance by the prefix that acquires Fetch ledger ownership.
A held request retains its owner. A refused lane without an owner
stays at the cursor. No lane can skip an unowned predecessor.

`ftq_peek_reset` re-seats the cursor on the current head. The
reset is idempotent for each thread. A squash and a reset each
re-seat the cursor. The re-seat is a standing request. The request
takes effect when a head exists.

The peek port has no status gate. The seat rules apply in every
status. Entries that wait for a squash stay peekable.

### 3.3 Pop request

Fetch drives the pop request. The request is combinational. An
assemble-stage fill raises the request. No other event raises the
request. Consumption raises no pop. Release raises no pop.
Abandonment raises no pop. A terminal stop raises no pop.

| Signal | Width | Meaning |
|---|---|---|
| `pop_head_req_valid` | 1 | Request to pop the head entry |
| `pop_head_req_tid` | `ThreadIdWidth` | Thread list to pop |
| `pop_head_req_end_pc` | `AddrWidth` | End PC report of the fill |

The end PC field is a report only. The FTQ compares the report
with the head end PC. A difference counts in `pop_name_mismatch`.
The comparison chooses nothing. The comparison refuses nothing.
The comparison retries nothing. A report of 0 is no name. A
report of 0 counts no mismatch.

FT endpoints are not identities. A redirect moves a start PC. A
new prediction moves an end PC. List order is the invariant. The
report states whether the order held.

### 3.3a Confirmation and pop width

Accept up to `maxFTPerCycle` confirmations for consecutive oldest
provisional entries. Each needs a live token match and a successful
finalize with a valid BB row. Replace the provisional facts with the
final payload.

Clear the provisional bit. Confirmation consumes no insert credit. A
stale response changes nothing.

Present the final facts of up to `fetchFTWidth` consecutive head
entries to Fetch. Bypass a successful confirmation to this view on
the same edge. Each pop needs a matching ledger token, data or
buffered fault, a confirmed row and a free assembly destination.

The pop request carries a count and one §3.3 report per lane. Only a
contiguous ready prefix can pop. A blocked pop preserves the
confirmed entry. It never repeats finalize.

### 3.4 Control and status

| Signal | Width | Meaning |
|---|---|---|
| `ftq_squash[MaxThreads]` | `MaxThreads` | Squash every entry of the thread |
| `reset_state` | callee | Clear the thread and set `Valid` |
| `invalidate_ifc[MaxThreads]` | `MaxThreads` | Set the thread status `Invalid` |
| `ftq_full[MaxThreads]` | `MaxThreads` | The thread list is full |
| `ftq_ready[MaxThreads]` | `MaxThreads` | The thread status is not `Invalid` |
| `ftq_empty[MaxThreads]` | `MaxThreads` | The thread list is empty |
| `ftq_head_ready[MaxThreads]` | `MaxThreads` | Ready and non-empty |
| `ftq_entry_count` | count | Committed entry count |

BACv2 drives `ftq_squash`. The FTQ callee name is `squash`.
BACv2 calls `reset_state` through its
caller interface. No frontend block calls `invalidate_ifc`. The
invalidate port is part of the block contract. `ftq_full` and
`ftq_ready` give BACv2 flow control. Both signals are combinational.

`ftq_head_ready` gates nothing. Fetch holds no head entry. The
frontend wait is the assemble stage wait. The wait is not a queue
wait.

### 3.5 Queries

| Operation | Output | Rule |
|---|---|---|
| `is_full(tid)` | `ftq_full[tid]` | `count_eff[tid] >= FTQSize` |
| `is_empty(tid)` | `ftq_empty[tid]` | `count[tid] == 0` |
| `is_ready(tid)` | `ftq_ready[tid]` | `ftqStatus[tid] != Invalid` |
| `is_head_ready(tid)` | `ftq_head_ready[tid]` | ready and `count[tid] > 0` |
| `num_free_entries(tid)` | count | `FTQSize - count_eff[tid]` |
| `size(tid)` | `ftq_entry_count` | `count[tid]` |
| `get_sq_flush(tid)` | pair | Flush record of §4.5 |
| `bb_idx_covering_pc(tid, pc)` | row or `None` | Covering read of §4.6 |

`count_eff[tid]` sums committed entries across all threads and
reserved lanes on both ports. A registered append moves a lane
from reserved to committed without a second charge. `is_full` reads
`count_eff`. `num_free_entries` reads `count_eff`. A buffered insert
that reaches capacity asserts full in that cycle.

A buffered pop does not reduce `count_eff`. The storage apply pass
commits an append before a pop. A pop in the same pass makes no
room. The freed capacity appears after the pop applies.

`is_empty` reads committed state only. `is_head_ready` reads
committed state only. `size` reads committed state only. A
buffered operation is visible after the commit edge. The covering
read walks the committed list.

No query keys on the BB row. `get_by_bb_idx_ifc` raises on a call.
The raising callee makes a resurrected caller loud.

## 4. Mechanisms

### 4.1 Entry

| Field | Width | Meaning |
|---|---|---|
| `start_pc` | `AddrWidth` | Start address of the FT |
| `end_pc` | `AddrWidth` | End address, exclusive |
| `pred_target` | `AddrWidth` | Predicted target address |
| `pred_target_valid` | 1 | A terminal target exists |
| `is_branch` | 1 | The FT ends its BB |
| `term_kind` | 2 | `NO_TERMINAL` or `TAKEN` |
| `term_slot` | 4 | Last granule, absolute window slot |
| `bb_idx` | `BBRowIdxWidth` | BB row, or `None` |
| `window_base` | `AddrWidth` | Aligned base of the window |
| `slots_valid` | 16 | Member bitmap of the window |

`end_pc` is valid at insert. Early mode permits a provisional end.
`MaxAddr` encodes a null end PC. A null end PC does not occur in
normal operation.

`pred_target_valid` 1 states a terminal target exists.
`pred_target_valid` 0 states no terminal target. The
`pred_target` field then carries no meaning. No sentinel
value in `pred_target` states absence. Fetch keys on
`pred_target_valid`. Fetch does not key on `is_branch`.

`is_branch` states the FT ends its BB. At least one member stands
in the window. `is_branch` does not state terminal-ness. An ending
FT with `term_kind` `NO_TERMINAL` is legal. That FT has an
all-not-taken member set. The BB ends at the window edge. No taken
branch stands in that FT.

`term_kind` states how the FT ends. `NO_TERMINAL` states nothing
is predicted taken. The FT runs out at its last granule. `TAKEN`
states the granule at `term_slot` jumps. The jump target is
`pred_target`.

`TAKEN` with `pred_target_valid` 0 is illegal. BACv2 demotes a
taken terminal with no valid target (Frontend §4.1). The FTQ counts an illegal
arrival in `ftq_term_taken_no_target`. The count is diagnostic
only.

`term_slot` is `(end_pc - window_base) / 2 - 1`. The slot is an
absolute window slot. The keying matches `slots_valid`. Every valid entry has a boundary. No slot sentinel exists.

`bb_idx` is the row the predictor returned for the FT. Every
confirmed FT carries its returned row. A confirmed branch-less FT carries the
open BB row. No propagation supplies a row.

No fallback value supplies a row. `None` states no known row. Absence
is out of band. Validity stands apart from the index.

No sentinel value states absence. A wire value of -1 is not a row.
The checkpoint index value -1 is a separate encoding. That encoding
states no checkpoint allocation (BPredUnitv2 §3).

`window_base` is `align_down(start_pc, FT_SIZE)`. The FT lies in
that one window. Fetch and Decode compute slot indices from the
stated base. Fetch still sizes requests by the window width.

`slots_valid` is a 16-bit member bitmap. Bit `i` marks a member last
granule at offset `2i`. The offset is from `window_base`. Indexing is
absolute in the window.

The ending FT bitmap equals the final BB member bitmap. No
conversion exists at any boundary. No packing exists at any boundary.
No re-indexing exists at any boundary.

A 16-bit member starts at offset `2i`. A 32-bit member starts at
offset `2i - 2`. A member can stand in a window partly. That
window fetched only the trailing half. BACv2 owns the ownership rule
for that instruction.

The entry holds no thread field. List membership states the
thread. Each entry also holds its generation and provisional bit.

A taken exit that is not a control instruction is a control miss.
A direct control instruction with no member record is a control
miss. The prediction fact is exit-scoped. No separate terminal
bit states the fact. Fetch owns the control-miss check at
pre-decode (Fetch §4.7).

### 4.2 Storage

The FTQ storage is a shared linked list. The same list design
serves the predictor structures. One free list serves all threads.
Capacity is shared across threads.

| State | Form | Meaning |
|---|---|---|
| `data[N]` | entry array | Payload of each entry |
| `next[N]` | link array | Next entry index |
| `valid[N]` | bit array | Entry is live |
| `head[tid]` | index | Oldest live entry, or invalid |
| `tail[tid]` | index | Newest live entry, or invalid |
| `count[tid]` | count | Live entries of the thread |
| `ftqStatus[tid]` | 1 bit | `Invalid` 0 or `Valid` 1 |
| `peek_head[tid]` | index | Cursor entry, or invalid |
| `peek_parked[tid]` | 1 bit | The cursor is a parked cursor |
| `_pending_reset_state[tid]` | 1 bit | A reset request waits |

An invalid `peek_head` has two meanings. A clear `peek_parked`
states never-seated. A set `peek_parked` states parked cursor. The two
states name different entries. The states are never one state.

Storage supports one group append and one confirmation prefix
per cycle. Head and cursor reads each cover `fetchFTWidth` entries.
Both use the same committed list order. The head view also takes
the confirmation bypass. No read bubble follows a pop.

### 4.3 Insert

Apply the append below once per granted lane in order. A pending
bundle holds the whole prefix. The plain port is independent of
the lane count. A composed grant cannot fail for capacity.

Insert appends one FT at the thread tail. The insert call is
the trigger. BACv2 gates prediction on `ftq_full`. BACv2 gates
prediction on `ftq_ready`. The precondition is count below
capacity. The precondition is status not `Invalid`.

Insert copies every bundle field verbatim. `window_base` copies
verbatim. `slots_valid` copies verbatim. Insert derives no field.
Insert defaults no field. The incoming bitmap excludes slots below
`start_pc`. In one-cycle mode the BTB window read applies this mask.

```
insert(tid, entry):
    free_idx = priority_encoder(~valid)
    valid[free_idx] = 1
    data[free_idx] = entry
    if count[tid] > 0: next[tail[tid]] = free_idx
    else: head[tid] = free_idx
    next[free_idx] = INVALID
    tail[tid] = free_idx
    count[tid]++
    if peek_parked[tid]:
        peek_head[tid] = free_idx
        peek_parked[tid] = false
```

Each lane takes one entry. The entry is visible at the
storage commit. A parked cursor re-seats on the appended entry.
The requester then sees the new FT.

A second insert port exists. The plain `insert` port takes a
thread and a request. No composed producer drives the plain port.
Tests drive the plain port. Composition wires `bac_to_ftq` only.

Each insert port buffers one pending request. One apply pass
consumes both ports. The pass applies plain `insert` first. The
pass applies `bac_to_ftq` second.

Each port ready signal is false in two cases. A pending slot is
occupied in the first case. Either slot counts for both ports.
The shared storage is full in the second case. A caller that
respects ready never holds two pending requests. Such a caller
never overwrites a pending request.

A buffered pop is not room for an insert. The apply pass commits
the append before the pop. Ready stays false until the pop
applies.

Each pending request has an apply gate. The gate is status not
`Invalid`. The gate is no same-cycle squash for the thread. The
gate is no same-cycle reset for the thread.

A consumed insert can fail in two ways. A capacity refusal counts
in `ftq_inserts_refused`. The storage append returns invalid in
that case. A control drop counts in
`ftq_inserts_dropped_control`. Status `Invalid` causes a control
drop. A same-cycle squash causes a control drop. A same-cycle
reset causes a control drop. The FTQ repairs no refused insert.

### 4.4 Pop

Apply this operation once for each accepted fill in order (§3.3a).

The pop frees the head position of one thread. The trigger is
`pop_head_req_valid` 1. The request is buffered. The apply pass
applies the request. The thread holds a head at the pop. A pop
with no head is a caller error. No refusal path exists.

```
popHead(req):
    assert peek_front(req.tid) != None
    report_mismatch_if(head.end_pc != req.end_pc
                       and req.end_pc != 0)
    head[tid] = next[head[tid]]
    valid[old] = 0
    count[tid]--
    if count[tid] == 0: tail[tid] = INVALID
    if cursor seated on old: cursor = new head
```

A pop of the cursor entry re-seats the cursor. The cursor moves
to the new head. The popped link becomes a free-list link. The
cursor never follows a free-list link.

One suppression exists. A same-cycle squash suppresses the pop. A
same-cycle reset suppresses the pop. The squash already cleared
the entry. An applied pop would drive the count negative. Each
suppression counts in `ftq_pops_suppressed`.

A pop can reach apply with no head. That pop counts in
`ftq_pops_dropped`. The count is 0 in correct operation. A pop in
status `Invalid` still frees the head. The pop has no status
gate. Status does not change at a pop.

Nothing waits on the pop. No reader sees an intermediate head
state. The entry is gone at the storage commit.

### 4.5 Squash and flush record

A squash discards every FT of one thread. BACv2 §5.4
defines the FTQ redirect independently of predictor readiness.
BACv2 §3.6 defines the anchor.

```
squash(tid):
    record flush record for tid
    head[tid] = INVALID
    tail[tid] = INVALID
    count[tid] = 0
    ftqStatus[tid] = Valid
    peek_reset(tid)
```

The squash takes one cycle. Pointer reset clears the list.
Background clearing frees the valid bits. Status is `Valid` after
a squash. The cursor re-seats on the absent head. The cursor is
then never-seated.

Only reset has priority over squash. A buffered pop in
the squash cycle is suppressed (§4.4). A buffered insert in the
squash cycle is dropped (§4.3).

Each squash writes a flush record first. The record is written
before the clear destroys the list. The record states the rows
the flush discards. A reset writes no flush record.

The record holds a row bitmask. Bit `1 << bb_idx` is set for each
discarded entry. Distinct rows set distinct bits. The walk starts
at the committed head. The walk covers at most `count[tid]`
entries. An entry with row `None` sets no bit. `None` is not a
row.

The record holds a sequence number. The number increments by 1
at each squash. A consumer tells a new record from an old record.
Each squash overwrites the record. Records do not accumulate.

The mask width equals `BBRowDepth`. One bit stands for
one row. The parity mask width is 64 bits.
`get_sq_flush(tid)` returns the mask and the sequence. The getter
reads committed state. The getter is the only supported view.
BPredUnitv2 pairs the flush set with its squash set. The pairing
finds stranded history rows. A reset leaves the record unchanged.

BACv2 §7.3 defines the earliest prediction restart.
BACv2 §7.2 defines visibility of the new insert.

### 4.5a Provisional suffix removal

Reset takes priority over external squash. Both precede predictor
changes. BACv2 §6.2a selects the oldest live change. Apply it
before request grants, response matches, confirmations and fills.

An override preserves the named FT token, start and window base. It
replaces prediction facts and removes all younger entries of that
thread. Retry removes the named entry too.

Cancel affected pending appends and release each removed slot exactly
once. Repair the tail, links and count. Preserve unaffected list
order.

Notify Fetch of every removed token. Re-seat the cursor at the first
surviving entry without ledger ownership. Park it after a fully owned
tail. An empty list uses the never-seated state.

No confirmed entry can belong to this cut. It produces no flush
record. A provisional entry supplies no squash anchor.

### 4.6 Covering read

`bb_idx_covering_pc(tid, pc)` reads the committed list. The read
skips provisional entries and returns the covering confirmed row.
Coverage is `start_pc <= pc < end_pc`. The end bound is exclusive.

The read returns `None` in three cases. No entry covers the PC in
the first case. The queue is empty in the second case. The
covering row is `None` in the third case. The read coerces no
absent value to -1. The read coerces no absent value to 0.

BACv2 calls the covering read as an anchor rung. The walk source
matches the flush record walk. The covering row and the flush set
cannot disagree.

### 4.7 Reset and invalidate

`reset_state` clears one thread in full. Initialization calls the
reset. Thread removal calls the reset. The request buffers in
`_pending_reset_state[tid]`. The apply pass processes the request.

```
reset_state(tid):
    head[tid] = INVALID
    tail[tid] = INVALID
    count[tid] = 0
    ftqStatus[tid] = Valid
    peek_reset(tid)
```

The reset takes one cycle. The queue is `Valid` and empty after
the reset. The queue accepts new entries after the reset. The
cursor is never-seated after the reset. A never-seated cursor
names the head when a head exists. A reset writes no flush record
(§4.5).

`invalidate_ifc` sets status `Invalid`. The invalidate changes
status only. Entries stay in storage. A squash frees those
entries. No frontend block calls the invalidate. Status `Invalid`
is not a live frontend condition.

A pending invalidate persists across one cycle kind. A same-cycle
squash blocks the apply. A same-cycle reset blocks the apply. The
invalidate applies in a later cycle. The later cycle has no
squash or reset pending. A restored `Valid` status can therefore
return to `Invalid`.

### 4.8 Status machine and arbitration

Status is per thread. Status has two states. `Valid` encodes as
1. `Invalid` encodes as 0. Fullness is a count comparison.
Fullness is not a state. No locked state exists. Mismatch recovery
uses squash directly.

| State | Count | `ftq_ready` | `ftq_head_ready` | Insert |
|---|---|---|---|---|
| `Valid` | any | 1 | count above 0 | accepted |
| `Invalid` | any | 0 | 0 | blocked |

| # | State | Event | Next | Action |
|---|---|---|---|---|
| T1 | `Valid` | `ftq_squash` | `Valid` | clear list, re-seat cursor |
| T2 | `Invalid` | `ftq_squash` | `Valid` | clear list, re-seat cursor |
| T3 | `Valid` | pop from a fill | `Valid` | free the head position |
| T4 | `Valid` | pop and squash or reset | `Valid` | suppress the pop |
| T5 | `Invalid` | pop | `Invalid` | free the head position |
| T6 | any | `reset_state` | `Valid` | clear list, never-seated |
| T7 | `Valid` | insert, count 0 | `Valid` | head and tail take the entry |
| T8 | `Valid` | insert, count above 0 | `Valid` | tail link takes the entry |
| T9 | `Valid` | `invalidate_ifc` | `Invalid` | status only |

A squash or reset clears the valid bits in background. A T7 insert
re-seats a parked cursor (§4.3). A T4 pop counts as suppressed
(§4.4). A T5 pop has no status gate (§4.4).

Same-cycle priority is fixed. Reset wins over squash. Squash wins
over pop. Pop wins over insert.

| Concurrent signals | Result |
|---|---|
| squash and pop | squash wins, pop suppressed |
| squash and insert | squash wins, insert dropped |
| pop and insert | both apply, head freed, tail appended |
| pop and peek advance | §4.4 re-seat wins only for a pop of the cursor entry |
| plain insert and bundle insert | both apply, plain first |
| reset and any signal | reset wins, other signals ignored |
| squash and peek reset | reset follows the squash |

A pop suppresses advance only if it removes the cursor
entry. Otherwise the advance consumes the presented FT
even when a fill pops an older head in the same cycle.

Outside composition two insert ports can share an apply pass. The
plain insert applies first. The bundle insert applies second.

Each insert has its own apply gate. A first insert can fill the
storage. The second append then fails. The second request is consumed
and dropped (§4.3).

### 4.9 Counters

| Counter | Counts |
|---|---|
| `ftq_term_taken_no_target` | `TAKEN` arrivals with `pred_target_valid` 0 |
| `pop_name_mismatch` | Pop reports unlike the head end PC |
| `ftq_pops_suppressed` | Pops suppressed by squash or reset |
| `ftq_pops_dropped` | Applied pops with no head |
| `ftq_inserts_refused` | Inserts refused for capacity |
| `ftq_inserts_dropped_control` | Inserts dropped by control |

`ftq_pops_dropped` is 0 in correct operation. A capacity refusal
is an FT lost by capacity. A control drop is an FT lost by
control. A control drop comes from the plain port in correct
operation. A composed caller checks ready before a call.

Global reset clears the performance counters. One counter is an
exception. `ftq_term_taken_no_target` survives global reset.

Pairing is a counted identity. The identity is `fill_pop_residual =
ab_fills - (ftq_pops + ftq_pops_suppressed + ftq_pops_dropped)`. The
residual is 0.

Each committed append contributes once to the occupancy equation.
A suffix removal counts only entries that reached storage.

```
appends = pops + squash_clears + suffix_removals + live_entries
```

One pop pairs with each fill. A suppressed pop is
the one legal difference.

## 5. Flows

BACv2 appends a granted prefix. Fetch acquires ledger ownership in
list order. Responses can arrive out of order.

Fetch takes the final stamp from the confirmed head view at fill.
Each fill frees its ledger and FTQ entry. Assembly consumption
changes neither list. §4.5a removes cancelled entries independently
of fill.

A squash discards the thread list at once. BACv2 anchors at the
causing row (§4.5). The flush record states the discarded rows.
The cursor re-seats by reset alone. Fetch discards its ledger.
Fetch re-arms its cursor. New FTs enqueue from the corrected PC.

Fullness asserts from the effective count. BACv2 reads `ftq_full`.
BACv2 stops FT production while full. A fill pop frees the head.
The count falls after the pop applies. Fullness then clears. BACv2
resumes prediction.

Fullness does not stall assembly directly. An empty stage starves
assembly. An empty queue does not starve assembly.

On the surviving path each fill frees one entry. Bytes that never
land free no entry. Memory latency therefore reaches FTQ occupancy.
Fullness stalls BACv2 production in that case.

Fetch marks an unusable target used. Abandonment counts in Fetch.
The stage slot then takes a replacement. The queue head is not
blocked forever. Abandonment frees no FTQ entry.

Clock gating follows occupancy and status. The gate is
`gate_clock[tid] = (count[tid] == 0)`. The gate applies in status
`Valid`. The gate applies in status `Invalid`. A non-empty list
keeps the clock on. A reader can reach the list at any time.
Entries in `Invalid` stay readable until a squash.

## 6. Prohibitions

Frontend §5 states the frontend prohibitions. List order and the FT
token identify each entry.

No head register exists. No head copy exists in Fetch. No lookup keys
on the BB row.

No confirmed field changes. No pop refusal exists. No pop response
exists.
