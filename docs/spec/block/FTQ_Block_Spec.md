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

Each complete fill frees one head FT. A squash discards the
thread list. An early correction can cut a provisional suffix.

## 0. Concepts and Invariants (normative)

One entry is a pair entry. The entry holds one FT or two
FTs in program order. A count field states the FT count.

The count is at most `maxFTPerCycle`.
Early insertion creates provisional FTs. Final insertion creates confirmed FTs.

Confirmation freezes one FT. Confirmed FTs form a prefix.
A pair entry can hold a confirmed A and a provisional B.

Consumption and pop masks are queue state.
Free a slot when no live FT remains.
All confirmed FTs of one BB share a row. A row cannot identify an FT.

The head is the front of the thread list. Fetch pops a confirmed
head prefix in order. A valid pop has no refusal or response.
A squash clears the list. A retry or override uses §4.5a.

The FTQ confirmation sidecar holds the BB row per confirmed FT. The BB row is not a lookup key. The BB row is not a
pairing identity. Order in the list is the pairing invariant.

The pop is positional and unconditional. The pop frees up
to `maxFetchReqPerCycle` head FTs. The pop consults no
cursor position. The pop has no failure case. The pop has
no response.

A squash names no entry. A squash discards the whole thread list.
The request cursor therefore needs no squash position. Fetch holds
no queue position of its own.

## 1. Scope and Role

The FTQ is the queue between BACv2 and Fetch (Frontend §3). The FTQ
decouples BACv2 from Fetch (Frontend §1). Fetch consumes FTs in
program order.

The FTQ owns entry storage and list order. The FTQ owns the request
cursor. The FTQ owns full and ready status. BPredUnitv2 owns BB
rows and checkpoints.

A live FT owns at most one Fetch ledger entry and one outstanding transaction.
Fetch §4.4a defines continuation, reissue and trace fill.
Only a complete fill can produce a pop.

The FTQ presents the oldest unconsumed FTs to Fetch. The
presentation holds up to `maxFetchReqPerCycle` FTs. The
presentation can cross an entry boundary. Fetch holds no
copy of a presented FT before acceptance.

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
| `maxFetchReqPerCycle` | — | 1 or 2 | Shared parameter (Frontend §2 `maxFetchReqPerCycle`) |

The local capacity name is `FTQSize`. `FTQSize` equals
`FTQEntries`. Capacity is at least `predict_latency` times
`maxFTPerCycle`. BPredUnitv2 §2 `predict_latency`
states the latency value. Frontend §2 `maxFTPerCycle` states the
whole-frontend bound. Fetch uses the independent `fetchFTWidth`,
which equals `maxFetchReqPerCycle` (Frontend §2).

The entry width is `maxFTPerCycle` even with scalar Fetch.
The maximum FT capacity is `FTQEntries * maxFTPerCycle`.

The local window name is `FT_SIZE`.
`fetchTargetWidth` equals `FT_SIZE` (BACv2 §2 `FT_SIZE`).

## 3. Interfaces

### 3.1 Insert bundle

BACv2 drives `bac_to_ftq`. The BACv2 caller name for that bundle
is `ftq_insert` (BACv2 §3.1 `ftq_insert`). The bundle is
registered. An FT arrives one cycle after BACv2 makes it.

One entry arrives in a cycle at most. All its FTs name one thread.

The bundle carries up to `maxFTPerCycle` lanes. No separate insert
valid field stands on the bundle. The insert call is the valid
strobe. A cycle with no insert call makes no FT entry.
The insert is atomic. Ready needs one free entry only.

| Signal | Width | Meaning |
|---|---|---|
| `ftq_tid` | `ThreadIdWidth` | Thread of each FT in the entry |
| `ftq_count` | `log2(maxFTPerCycle + 1)` | FT count in the entry, 1 or 2 |
| `ftq_start_pc[maxFTPerCycle]` | `AddrWidth` | Start PC of the FT |
| `ftq_end_pc[maxFTPerCycle]` | `AddrWidth` | End PC of the FT, exclusive |
| `ftq_pred_target[maxFTPerCycle]` | `AddrWidth` | Predicted target PC |
| `ftq_pred_target_valid[maxFTPerCycle]` | 1 | A terminal target exists |
| `ftq_is_branch[maxFTPerCycle]` | 1 | The FT ends its BB |
| `ftq_term_kind[maxFTPerCycle]` | 2 | How the FT ends |
| `ftq_term_slot[maxFTPerCycle]` | 4 | Last granule of the FT |
| `ftq_bb_idx[maxFTPerCycle]` | `BBRowIdxWidth` | BB row on final insertion only |
| `ftq_window_base[maxFTPerCycle]` | `AddrWidth` | Window base of the FT |
| `ftq_slots_valid[maxFTPerCycle]` | 16 | Member bitmap of the window |
| `ftq_trace_hint[maxFTPerCycle]` | 2 per FT | Validity and trace preference from BACv2 §6.2b |

Entry field meanings stand in §4.1. The insert mechanism stands in
§4.3.

### 3.1a Admission and identity

Grant the longest admissible prefix. A zero count means refusal.
One free slot accommodates the entire admitted group.
A grant reserves that slot once until registered append or cancellation.
No pending pop supplies a credit.

An FT token contains `tid`, pair slot, original FT offset and generation.
The slot width is `ceil(log2(FTQEntries))`.
The offset width is `ceil(log2(maxFTPerCycle))`.
A surviving B retains offset one even in presentation lane zero.
Advance the generation on slot reuse.

A generation cannot recur while any producer can return its old
token. Hold reuse through wrap until all old references drain. This
rule also applies across reset and squash.

A trace hint arrives with the registered append or stays absent.
Discard any later result. A surviving hint follows its original token to Fetch.
An override clears the hint in both the entry and its ledger copy.
The original start still determines the feedback index.

Early insertion sets the provisional bit for each granted FT and clears its row validity.
The grant supplies the same tokens to BACv2 and BPredUnitv2.
The insertion mode determines row validity without a separate wire.
Only accepted lanes enter the queue. No operation inserts B alone.

### 3.2 Peek port and request cursor

The combinational peek port presents up to `fetchFTWidth` consecutive
FTs from the cursor for one thread. The signals below apply
per lane. Each presentation includes its FT token. §3.3a defines
the separate final payload view.

| Signal | Width | Meaning |
|---|---|---|
| `ftq_peek_peek[MaxThreads][maxFetchReqPerCycle]` | `FTQHeadEntry` | Presented FTs at the cursor, oldest first |
| `ftq_peek_count[MaxThreads]` | `log2(maxFetchReqPerCycle + 1)` | Presented FT count, 0 to `maxFetchReqPerCycle` |
| `ftq_peek_valid[MaxThreads]` | `MaxThreads` | The cursor names an FT |
| `ftq_peek_advance[MaxThreads]` | `log2(maxFetchReqPerCycle + 1)` | Consumed FT count, 0 to the presented count |
| `ftq_peek_reset[MaxThreads]` | `MaxThreads` | Re-seat the cursor on the head |

The cursor has three seat states. A never-seated cursor names the
current head FT. A seated cursor names its own FT. A parked cursor
names no FT. `ftq_peek_valid` is 0 for a parked cursor.
The cursor names one entry and one FT offset in the entry.
The presentation starts at the cursor FT. The presentation
holds the oldest unconsumed FTs. A presentation that starts
at the second FT reads the successor entry. The second
presented FT then comes from that entry.

A parked cursor advanced past the tail of a non-empty list. The
next append past the parked position re-seats the cursor. The
cursor then names the first appended FT. A parked cursor never
re-names the head.

Advance by the prefix that acquires Fetch ledger ownership.
A held request retains its owner. A refused lane without an owner
stays at the cursor. No lane can skip an unowned predecessor.
Fetch raises `ftq_peek_advance` in one cycle only. The
advance count equals the accepted lane count. That cycle
allocates one prefetch entry for each accepted FT. That
cycle raises one instruction-cache request for each
accepted FT. A seated cursor is an unconsumed presentation.
The advance is the accept of the accepted prefix. An
unaccepted presented FT stays unconsumed. The next
presentation starts at that FT. The advance is never a
step over an FT.

`ftq_peek_reset` re-seats the cursor on the current head. The
reset is idempotent for each thread. A squash and a reset each
re-seat the cursor. The re-seat is a standing request. The request
takes effect when a head exists.

The peek port has no status gate. The seat rules apply in every
status. Entries that wait for a squash stay peekable.

### 3.3 Pop request

Fetch drives one combinational pop request for both fill destinations.
Fetch §4.4a supplies the complete prefix.
Consumption, partial coverage and abandonment raise no pop.

| Signal | Width | Meaning |
|---|---|---|
| `pop_head_req_valid` | 1 | Request to pop head FTs |
| `pop_head_req_tid` | `ThreadIdWidth` | Thread list to pop |
| `pop_head_req_count` | `log2(maxFetchReqPerCycle + 1)` | Popped FT count, 1 to `maxFetchReqPerCycle` |
| `pop_head_req_end_pc[maxFetchReqPerCycle]` | `AddrWidth` | End PC report of each fill |

Each end PC field is a report only. The FTQ compares each
report with the matching head FT end PC. A difference counts in `pop_name_mismatch`.
The comparison chooses nothing. The comparison refuses nothing.
The comparison retries nothing. A report of 0 is no name. A
report of 0 counts no mismatch.

FT endpoints are not identities. A redirect moves a start PC. A
new prediction moves an end PC. List order is the invariant. The
report states whether the order held.

### 3.3a Confirmation and pop width

Accept up to `maxFTPerCycle` confirmations for consecutive oldest provisional FTs.
Each requires a live token, successful finalize and a valid BB row.

Replace the provisional facts and write the row on one edge.
Clear the matching provisional bit. Ignore stale, duplicate and cancelled confirmations.
Confirmation consumes no insert credit. A full queue can confirm.

Present final facts for up to `fetchFTWidth` consecutive head FTs, even across slots.
Bypass a successful confirmation on the same edge.
A pop needs a live ledger match and the accepted destination of Fetch §4.4a.

The pop request carries a count and one §3.3 report per lane. Only a
contiguous ready prefix can pop. A blocked pop preserves the
confirmed FT. It never repeats finalize.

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
thread. Each entry holds its generation.

The sidecar holds each provisional bit and row. The entry
holds one FT record for each counted FT. A record past the
count carries no meaning.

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
| `data[N]` | entry array | Correctable FT payload and advisory hint |
| `confirmation[N][maxFTPerCycle]` | `1 + BBRowIdxWidth` bits per FT | Provisional bit and BB row |
| `live[N]` | mask | Allocated FTs that remain after cuts and pops |
| `next[N]` | link array | Next entry index |
| `valid[N]` | bit array | Entry is live |
| `head[tid]` | index | Oldest live entry, or invalid |
| `tail[tid]` | index | Newest live entry, or invalid |
| `count[tid]` | count | Live entries of the thread |
| `ftqStatus[tid]` | 1 bit | `Invalid` 0 or `Valid` 1 |
| `peek_head[tid]` | index | Cursor entry, or invalid |
| `peek_offset[tid]` | 1 bit | Cursor FT offset in the cursor entry |
| `consumed[N]` | mask | Per-FT consumed mask of the entry |
| `popped[N]` | mask | Per-FT popped mask of the entry |
| `peek_parked[tid]` | 1 bit | The cursor is a parked cursor |
| `_pending_reset_state[tid]` | 1 bit | A reset request waits |

An invalid `peek_head` has two meanings. A clear `peek_parked`
states never-seated. A set `peek_parked` states parked cursor. The two
states name different entries. The states are never one state.

Storage supports one group append and one confirmation prefix
per cycle. Head and cursor reads each cover `fetchFTWidth` FTs.

Both use the same committed list order. The head view also takes
the confirmation bypass. No read bubble follows a pop.
One append port writes the reserved pair slot.

Independent confirmation writes can coincide with that append.
At 16 slots, two lanes and six row bits the sidecar uses 224 bits.
The head and cursor views follow the same list but can start at different FTs.

Both views skip invalid lanes and can read the successor slot.
The cursor carries the live token and provisional facts.
Only final facts can enter the fill stamp.

### 4.3 Insert

Insert appends one pair entry at the thread tail. The insert call is
the trigger. BACv2 gates prediction on `ftq_full`. BACv2 gates
prediction on `ftq_ready`. The precondition is count below
capacity. The precondition is status not `Invalid`.

Insert copies every bundle field verbatim. `window_base` copies
verbatim. `slots_valid` copies verbatim. Insert derives no field.
Insert defaults no field. The incoming bitmap excludes slots below
`start_pc`. In one-cycle mode the BTB window read applies this mask.

```
insert(tid, entry):
    free_idx = granted_slot
    valid[free_idx] = 1
    data[free_idx] = entry
    initialize_live_mask_and_sidecar(free_idx, entry)
    if count[tid] > 0: next[tail[tid]] = free_idx
    else: head[tid] = free_idx
    next[free_idx] = INVALID
    tail[tid] = free_idx
    count[tid]++
    if peek_parked[tid]:
        peek_head[tid] = free_idx
        peek_parked[tid] = false
```

Insert takes one entry in a cycle. The entry is visible at the
storage commit. A parked cursor re-seats on the first
appended FT. The requester then sees the new FTs. A pair
insert is atomic. No partial pair append exists.

A second insert port exists. The plain `insert` port takes a
thread and a request. No composed producer drives the plain port.
Tests drive the plain port. Composition wires `bac_to_ftq` only.

The plain port reserves a free slot under §3.1a.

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

The pop frees head FTs of one thread. The trigger is
`pop_head_req_valid` 1. The count states the FT count.
The request is buffered. The apply pass applies the request.

The thread holds a head FT at the pop. A pop
with no head FT is a caller error. No refusal path exists.

The pop marks each popped FT in the popped mask. The pop
can cross an entry boundary. An entry frees when the
last live FT leaves the slot. The head then names
the next live entry. A partial pop keeps the head entry.

```
popHead(req):
    assert peek_front(req.tid) != None
    for each popped FT in order:
        report_mismatch_if(ft.end_pc != req.end_pc[i]
                           and req.end_pc[i] != 0)
        set the popped mask bit and clear the live bit for the FT
    free each entry with no live FT
    head[tid] = oldest live entry, or INVALID
    count[tid] = live entry count
    if count[tid] == 0: tail[tid] = INVALID
    if cursor seated on a freed entry: cursor = new head
```

A pop that frees the cursor entry re-seats the cursor. The
cursor moves to the new head FT. A partial pop of the
cursor entry keeps the cursor. The popped link becomes a
free-list link. The cursor never follows a free-list link.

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
discarded FT. Distinct rows set distinct bits. The walk starts
at the committed head. The walk covers at most `count[tid]`
entries. The walk reads only live confirmed FTs. An
FT with row `None` sets no bit. `None` is not a row.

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

An override preserves the named FT token, start and window base.
It replaces the prediction facts and clears the affected hint.
Remove all younger FTs of that thread. A retry removes the named FT too.
Apply the cut to pending appends and resident slots.

Clear each removed lane and its sidecar state.
Preserve the other lane, its original offset and the slot generation.
No new FT can occupy a cancelled lane of a surviving slot.
Release each empty slot once. Repair links, tail and count.

Notify Fetch of every removed token. Re-seat the cursor at the first
surviving FT without ledger ownership. Park it after a fully owned
tail. An empty list uses the never-seated state.

No confirmed FT can belong to this cut. It produces no flush
record. A provisional entry supplies no squash anchor.

### 4.6 Covering read

`bb_idx_covering_pc(tid, pc)` reads the committed list. The read
returns the row of the covering FT. The read tests only live confirmed FTs in list order. Coverage is `start_pc <= pc
< end_pc`. The end bound is exclusive.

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
| T3 | `Valid` | pop from fills | `Valid` | free the head FTs |
| T4 | `Valid` | pop and squash or reset | `Valid` | suppress the pop |
| T5 | `Invalid` | pop | `Invalid` | free the head FTs |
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

A pop suppresses advance only if it frees the cursor
entry. Otherwise the advance consumes the accepted FTs
even when fills pop older head FTs in the same cycle.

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

Count completed FTs at both destinations in FT units.
A partial trace transfer adds zero to `trace_fills`.

The identity is `fill_pop_residual
= ab_fills + trace_fills - (ftq_pops + ftq_pops_suppressed +
ftq_pops_dropped)`. The residual is 0.

The insert and pop and
clear and live residual is 0. One popped FT pairs with
each fill. The pop count states popped FTs. A
suppressed pop is the one legal difference.

## 5. Flows

BACv2 makes FTs from a prediction. BACv2 drives the registered
bundle. The FTQ appends the pair entry at the tail. The
cursor presents FTs to Fetch. Fetch allocates and requests
for each accepted FT in that cycle. Fetch advances the
cursor by the accepted count in that cycle.

A response updates only its ledger owner.
Fetch §4.4a selects the destination of each complete fill.

The final stamp travels with the instruction through either source.
A fill releases one ledger entry and requests one FT pop.
Only the last live lane releases the pair slot.

A squash discards the thread list at once. BACv2 anchors at the
causing row (§4.5). The flush record states the discarded rows.
The cursor re-seats by reset alone. Fetch discards its ledger.
Fetch re-arms its cursor. New FTs enqueue from the corrected PC.

Fullness asserts from the effective count. BACv2 reads `ftq_full`.
BACv2 stops FT production while full. A fill pop frees
head FTs. The entry count falls after an entry frees.
Fullness then clears. BACv2 resumes prediction.

Fullness does not stall assembly directly. An empty stage starves
assembly. An empty queue does not starve assembly.

An incomplete transfer retains the FT.
A stalled access can therefore delay slot release.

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

No head register exists. No head copy exists in Fetch. No lookup
keys on the BB row. The FT token stays fixed.

Section §4.5a permits corrections and hint removal. Section §3.3a permits confirmation.
No other change to the live payload is legal.

No pop
refusal exists. No pop response exists. No early pop
exists. No FT copy stands in Fetch before acceptance.
