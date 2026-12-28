# Fetch — Fetch Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces (3.1 FTQ ports.
3.2 Fetch to Decode. 3.3 Instruction fields. 3.4 Instruction-cache
port. 3.5 Backward bus and Decode squash). 4. Mechanisms
(4.1 Assemble stages and assembly pointer. 4.2 Ledger.
4.3 Requester. 4.4 Fill and stage motion. 4.5 Walk.
4.6 Straddle. 4.7 Pre-decode. 4.8 Instruction build and attach.
4.9 Fetch queue and drain. 4.10 Squash. 4.11 Fault and fault seal.
4.12 Thread selection. 4.13 Status machine.
4.14 Reset). 5. Timing and Flows. 6. Prohibitions.

Fetch consumes fetch targets from the FTQ head. Fetch requests one
window for each FT. Fetch assembles instructions from two assemble
stages. Fetch gives pre-decoded instructions to Decode. Fetch
resteers one control-miss form only (§4.7). Fetch corrects no
other prediction.

## 0. Concepts and Invariants (normative)

One FT is one instruction-cache request. One FT is one ledger
entry. One FT is one assemble-stage fill. The fill frees the ledger
entry and the FTQ head together. No other event frees an FTQ entry
for Fetch (FTQ §3.3 `pop_head_req_valid`).

Fetch holds no copy of the FTQ head entry. The request cursor
presentation is the only Fetch read of the queue (FTQ §3.2). A
stamp carries the FT facts with the FT bytes. The stamp states the
terminal kind and the terminal slot. The stamp is the only FT view
the walk reads.

The assembly pointer names a stage and a granule. The pointer is
the only assembly position. An instruction address describes the
pointer position. No address decides the next assembly position.
Fetch computes one program counter for steering only. That value
is the control-miss resteer target of §4.7.

A terminal states that an FT is finished. The next FT in the queue
is the predicted path. Fetch jumps nowhere at a terminal.
`pred_target` is instruction data for Decode. Fetch never reads
`pred_target` as a decision.

A cycle with no usable stage writes no status. The refusal stands
at the request port. No wait state holds the thread. A squash
cancels the whole thread stream. Only a squash un-seals a fault
seal.

## 1. Scope and Role

Fetch is a Frontend child (Frontend §3). Fetch owns instruction
fetch and pre-decode. Fetch owns the ledger and the assemble
stages. Fetch owns the fetch queue. The FTQ owns entry storage
and the request cursor. Decode owns full decode and early
mispredict detection. ICache is a neighbour block. Translation
stands in the external memory system. Fetch sees virtual addresses only.
Fetch carries the virtual-machine context of §3.4 to the cache.
Fetch interprets no context field.

Fetch sends BACv2 one resteer bundle only (§3.5). A control miss
is a Fetch resteer (§4.7). A target disagreement is a Decode
correction. A branch type disagreement is a Decode correction. A
stream discontinuity is a Decode correction. An indirect branch
correction is a Decode or Commit correction. A retired mispredict
is a Commit squash.

Fetch carries each prediction as stated data. Fetch compares a
prediction with a pre-decode for control presence only. Fetch
compares no predicted target with a direct target. Fetch
manipulates no predictor state.
All frontend work uses architectural names only (Frontend §0).

## 2. Parameters and Configuration

Each default is the parity default. Shared frontend parameters
stand in Frontend §2. The `maxFTPerCycle` bound
covers the whole frontend. No configuration requests more
than one FT in a cycle in total.

| Parameter | Default | Meaning |
|---|---|---|
| `fetchWidth` | `MaxWidth` | Instructions assembled in one cycle, all threads |
| `decodeWidth` | `MaxWidth` | Instructions drained to Decode in one cycle |
| `fetchQueueSize` | 16 | Fetch queue entries for each thread |
| `MaxThreads` | — | Shared parameter (Frontend §2 `MaxThreads`) |
| `MaxWidth` | — | Shared parameter (Frontend §2 `MaxWidth`) |
| `minInstSize` | — | Shared parameter (Frontend §2 `minInstSize`) |
| `FT_SIZE` | — | Shared parameter (BACv2 §2 `FT_SIZE`) |
| `CacheLineWidth` | — | Shared parameter (ICache §2 `CacheLineWidth`) |
| `maxOutstandingIcacheReqs` | 8 | Ledger entries for each thread, derived below |
| `FaultWidth` | — | Shared parameter (ICache §2 `FaultWidth`) |

The window width is `FT_SIZE`. BACv2 §2 `FT_SIZE` states
the derivation. The bound is `FT_SIZE <= CacheLineWidth`.
Construction raises on a wider window. Two stages give a
readable span of `2 * FT_SIZE`. No Fetch parameter sets
the window width. No Fetch parameter sets the cache line
width.

`fetchQueueSize` is a power of two. Construction raises
on another value. The ledger depth for each thread is
`maxOutstandingIcacheReqs`. The default depth is
`4 * CacheLineWidth / FT_SIZE`. The depth counts fetch
targets, not cache lines. The total ledger depth is
`maxOutstandingIcacheReqs * MaxThreads`. No depth
relation stands between the FTQ and the ledger.

## 3. Interfaces

### 3.1 FTQ ports

Fetch reads the presentation at the request cursor. The seat
states and the cursor rules stand in FTQ §3.2. Fetch raises the
advance, the reset, and the pop request.

The peek signals stand in FTQ §3.2 `ftq_peek_peek`. The pop signals stand in FTQ §3.3 `pop_head_req_valid`.

A fill raises `pop_head_req_valid`. No other event raises the
request. Consumption raises no pop. Abandonment raises no pop. A
fault retirement raises no pop. The pop contract stands in
FTQ §3.3. The end PC field is a report only. The report chooses
no entry and refuses no entry.

Fetch raises `ftq_peek_advance` in one cycle only. That cycle
allocates the ledger entry for the presented FT. That cycle raises
the instruction-cache request for the FT. The advance is the
accept of the presentation. The advance is never a step over an
entry.

`ftq_peek_reset` re-seats the cursor on the current head. The
reset is idempotent for each thread. The re-seat is a standing
request. The request takes effect when a head exists. A squash
raises the re-seat. A ledger destroy raises the re-seat.

No head delivery to Fetch exists. No head-ready gate stands in
Fetch. `ftq_peek_valid` is 0 for an empty queue. `ftq_peek_valid`
is 0 for a parked cursor. Fetch distinguishes neither case.

### 3.2 Fetch to Decode

`fetch_to_decode` is registered. The bundle latency is one cycle.
Decode selects one thread in each cycle. Fetch drains the selected
thread queue. All instructions in one beat share one thread.

An instruction assembled in a cycle drains in a later cycle. The
drain in a cycle serves entries in the queue at the start of the
cycle. No same-cycle walk-to-drain path exists.

The walk chains up to 8 granule reads in series. Each read is a wide mux. The chain
also carries pointer advance, instruction build, queue-head mux,
and sequence assignment. The chain exceeds the stage budget at the
high timing tier. The queue is the buffer boundary. The cost is
one cycle when the queue is empty. Throughput is unchanged with
entries in the queue.

| Signal | Width | Direction | Meaning |
|---|---|---|---|
| `fd_valid[decodeWidth]` | `decodeWidth` | Fetch to Decode | Valid bit for each instruction |
| `fd_insts[decodeWidth]` | §3.3 bundle | Fetch to Decode | Instruction data of §3.3 |
| `fd_size` | `log2(decodeWidth+1)` | Fetch to Decode | Valid instructions in the beat |
| `fd_tid_not_empty[MaxThreads]` | `MaxThreads` | Fetch to Decode | Thread queue holds an entry after the drain |
| `fd_tid_sel_valid` | 1 | Decode to Fetch | Decode selection is valid |
| `fd_tid_sel` | `ThreadIdWidth` | Decode to Fetch | Thread Decode selects |
| `get_fd_tid_not_empty(tid)` | 1 | Query | Thread queue holds an entry now |

A beat exists in a cycle with a drain only. A drain of zero
instructions makes no beat. `fd_size` is 1 to `decodeWidth` in a
beat. `fd_valid[i]` is 1 for `i < fd_size`. `fd_valid[i]` is 0 for
`i >= fd_size`. Entries at or after `fd_size` carry no meaning.
The beat thread is `fd_inst_tid` of each valid entry. No beat
thread field exists. The selection signals travel from Decode to
Fetch. The beat fields travel from Fetch to Decode. No bundle
carries both directions.

`fd_tid_not_empty` in a beat states the queue after the drain.
The beat value is no continuous signal. `get_fd_tid_not_empty(tid)`
is the continuous selection signal. The query reads the committed
queue count. Decode selection reads the query. No occupancy count
field exists. No not-full field exists. No consumer reads either
field.

Fetch stops the drain at `decodeWidth` instructions. Fetch stops
the drain at an empty thread queue. No block signal comes from
Decode. Queue capacity alone gives backpressure.

### 3.3 Instruction fields

Fetch sets the fields it can produce. Decode sets the remaining
fields. An unset field carries 0 or false.

| Field | Width | Meaning | Set by |
|---|---|---|---|
| `fd_inst_seqnum` | 48 | Sequence number, assigned at drain | Fetch |
| `fd_inst_tid` | `ThreadIdWidth` | Thread of the instruction | Fetch |
| `fd_inst_pc` | `AddrWidth` | Address of the pointer position | Fetch |
| `fd_inst_pred_pc` | `AddrWidth` | Predicted next PC of §4.8 | Fetch |
| `fd_inst_pred_taken` | 1 | Taken prediction on the exit only | Fetch |
| `fd_inst_fault` | `FaultWidth` | Fetch fault, or `NoFault` | Fetch |
| `fd_inst_bb_idx` | `BBRowIdxWidth` | BB row of the completing FT, or absent | Fetch |
| `fd_inst_size` | 3 | Instruction size in bytes, 2 or 4 | Fetch |
| `fd_inst_fetch_tick` | 48 | Carried at 0, assigned nowhere | Fetch |
| `fd_inst_is_branch` | 1 | Instruction is a branch | Fetch |
| `fd_inst_ftq_is_branch` | 1 | Stamp `is_branch` of the FT | Fetch |
| `fd_inst_is_call` | 1 | Instruction is a call | Fetch |
| `fd_inst_is_return` | 1 | Instruction is a return | Fetch |
| `fd_inst_is_uncond` | 1 | Instruction is unconditional | Fetch |
| `fd_inst_branch_type` | 3 | Branch type encoding below | Fetch |
| `fd_inst_static_opcode` | 32 | Raw instruction encoding | Fetch |
| `fd_inst_op_class` | 7 | Operation class, 0 to 70 | Decode |
| `fd_inst_num_srcs` | 3 | Source register count, 0 to 4 | Decode |
| `fd_inst_num_dests` | 2 | Destination register count, 0 to 2 | Decode |
| `fd_inst_flat_dest_reg[MaxDestRegs]` | 4 + 5 | Destination register class and index | Decode |
| `fd_inst_is_nop` | 1 | Instruction is a NOP | Decode |
| `fd_inst_flat_src_reg[MaxSrcRegs]` | 4 + 5 | Source register class and index | Decode |
| `fd_inst_serialize_after` | 1 | Serialize after this instruction | Decode |
| `fd_inst_is_load` | 1 | Instruction is a load | Decode |
| `fd_inst_is_store` | 1 | Instruction is a store | Decode |
| `fd_inst_is_atomic` | 1 | Instruction is atomic | Decode |
| `fd_inst_is_store_conditional` | 1 | Instruction is a store-conditional | Decode |
| `fd_inst_force_virt` | 1 | Force-virtualized access | Decode |
| `fd_inst_can_issue` | 1 | Issue needs no source value | Decode |
| `fd_inst_fault_addr` | `AddrWidth` | Fault address, or 0 | Fetch |
| `fd_inst_fault_addr2` | `AddrWidth` | Second fault address, or 0 | Fetch |
| `fd_inst_fault_inst` | `AddrWidth` | Fault instruction value, or 0 | Fetch |

`fd_inst_pc` describes the assembly pointer position. The value
is the stage window base plus the granule offset. No assembly
decision reads the value. `fd_inst_bb_idx` comes from the stamp of
the completing FT. The row is the row of the requested generation.
A re-formed range keeps the requested row. Fetch notices no
re-form.

The sequence number counter starts at 1. The build carries 0 before
the drain assigns a number. The drain assigns the number. `fd_inst_fetch_tick`
carries 0 through Decode unchanged. The field is no timestamp.

`ThreadIdWidth` is 4. `BBRowIdxWidth` is `log2(BBRowDepth)`
(BPredUnitv2 §4). The parity value is 6. `fd_inst_bb_idx` can be
absent. Absence is out of band. Validity stands apart from the
index. Row 0 is a legal row. No sentinel value states absence.

| Code | `fd_inst_branch_type` |
|---|---|
| 0 | `NoBranch` |
| 1 | `Return` |
| 2 | `CallDirect` |
| 3 | `CallIndirect` |
| 4 | `DirectCond` |
| 5 | `DirectUncond` |
| 6 | `IndirectCond` |
| 7 | `IndirectUncond` |

Decode preserves `fd_inst_static_opcode`. Decode sets the
operation class in `fd_inst_op_class`. The encoding is the Decode
encoding. Values run 0 to 70. Fetch sets no operation class. The
unset value is 0. Decode sets the class before a consumer reads
the field. A 5-bit form truncates classes 32 to 70. No 5-bit form
is legal.

`slot`, `is_member`, and `is_exit` are internal facts. No
instruction field carries `slot`. No instruction field carries
`is_member`. No instruction field carries `is_exit`. §4.8 states
the derivation.

### 3.4 Instruction-cache port

Fetch requests one window for each FT. The request granularity is
the window, not the cache line. The cache line is no Fetch
concept. No Fetch decision names a line.

| Signal | Width | Meaning |
|---|---|---|
| `icache_req_valid` | 1 | Request is valid |
| `icache_req_ready` | 1 | Cache accepts the request |
| `icache_req_vaddr` | `AddrWidth` | Window-aligned virtual address |
| `icache_req_size` | `log2(FT_SIZE) + 1` | Requested byte count, `FT_SIZE` |
| `icache_req_tid` | `ThreadIdWidth` | Thread of the request |
| `icache_req_txn_id` | `TxnIdWidth` | Ledger entry index |
| `icache_req_cur_priv` | 2 | Current privilege |
| `icache_req_satp` | 64 | First-stage translation root |
| `icache_req_mxr` | 1 | Make-executable-readable control |
| `icache_req_sum` | 1 | Supervisor user-access control |
| `icache_req_v` | 1 | Virtualization mode |
| `icache_req_force_virt` | 1 | Force-virtualized fetch |
| `icache_req_vsatp` | 64 | Virtual-supervisor translation root |
| `icache_req_hgatp` | 64 | Guest translation root |
| `icache_req_hade_m` | 1 | Machine access delegation |
| `icache_req_hade_h` | 1 | Hypervisor access delegation |
| `icache_resp_valid` | 1 | Response is valid |
| `icache_resp_ready` | 1 | Fetch accepts the response |
| `icache_resp_data` | `CacheLineWidth * 8` | Window bytes of the line |
| `icache_resp_txn_id` | `TxnIdWidth` | Ledger entry index |
| `icache_resp_fault` | `FaultWidth` | Translation fault, or 0 |
| `icache_resp_fault_addr` | `AddrWidth` | Faulted window base address |
| `icache_resp_fault_addr2` | `AddrWidth` | Second fault address, or 0 |
| `icache_resp_fault_inst` | `AddrWidth` | Fault instruction value, or 0 |

The request address is `align_down(start_pc, FT_SIZE)`. The
request size is a memory fact. The cache learns no FT fact. The
cache learns no BB row and no prediction. The FT byte count comes
from the stamp in Fetch.

Fetch captures the context at request time. The capture reads
the CSR state of the request thread. The context travels with
the request. A held request keeps its captured context. Fetch
interprets no context field. The translation neighbour consumes
the context. The two fault tail fields travel with the fault.
Fetch stores the tail fields in the ledger entry. The fill
moves the tail fields with the stamp.

The response data is the window bytes of the full line. A shift
and a mask extract the window bytes. A memory fill always moves
a whole line.
The response stamps nothing. The stamp in Fetch carries the byte
count.

Two FTs can name one window. Each FT gets its own request. Each
FT gets its own ledger entry. Duplicate window requests are legal
traffic. Fetch suppresses no duplicate request. Coalescing stands
inside the cache only.

A refused request stays in one pending slot. The slot keeps the
request and its `txn_id` unchanged. Fetch re-presents the request
until the cache accepts it. One slot has one writer. While the
slot is full, each requester reads `pt_icache_req_blocked`. A
blocked requester allocates nothing. A blocked requester advances
no cursor. The presented FT waits for a later cycle.

A squash of the holding thread clears the hold. The squash frees
the entry of the unsent request. No response drains that entry.
The entry therefore frees at the squash.

Fetch never sees a physical address. Fetch tracks no translation
state. A translation fault arrives in `icache_resp_fault`.

### 3.5 Backward bus, Decode squash, and Fetch resteer

Commit drives the backward bus. The bus delay is one cycle.
Decode drives an internal frontend squash. The squash delay is
one cycle. Fetch drives one resteer bundle to BACv2. The resteer
delay is one cycle (§4.7).

| Signal | Source | Meaning |
|---|---|---|
| `commitInfo[tid].squash` | Commit | Squash the thread |
| `commitInfo[tid].pc` | Commit | Corrected next PC |
| `commitInfo[tid].mispredictInst` | Commit | Mispredicting branch |
| `commitInfo[tid].doneSeqNum` | Commit | Latest retired sequence number |
| `commitInfo[tid].branchTaken` | Commit | Branch outcome |
| `commitInfo[tid].trapPending` | Commit | Trap is pending |
| `dec_squash_valid` | Decode | Early mispredict squash |
| `dec_squash_next_pc` | Decode | Corrected PC |
| `dec_squash_seqnum` | Decode | Mispredicted instruction |
| `dec_squash_tid` | Decode | Thread to squash |
| `fetch_resteer_valid` | Fetch | A control-miss resteer stands |
| `fetch_resteer_tid` | Fetch | Thread to resteer |
| `fetch_resteer_next_pc` | Fetch | Direct target, or fall-through PC |
| `fetch_resteer_bb_idx` | Fetch | BB row of the causing instruction |

One thread squashes from Decode in one cycle at most. One thread
resteers from Fetch in one cycle at most. The resteer bundle is
registered. BACv2 consumes the bundle in the cycle after the
detect cycle. BACv2 truncates younger rows at the anchor row.
BACv2 sets `bacPC` to `fetch_resteer_next_pc`.

Fetch discards younger assembled instructions of that thread.
Fetch stores no
corrected PC from a squash source. The next presented FT names
the resumed position. The fill of that FT seats the pointer.

### 3.6 Internal per-thread boundary

The per-thread tick response carries the fields below only.

| Field | Width | Meaning |
|---|---|---|
| `pt_activity` | 1 | The thread did work in the cycle |
| `pt_icache_req_valid` | 1 | A cache request stands |
| `pt_icache_req_vaddr` | `AddrWidth` | Window address of the request |
| `pt_icache_req_txn_id` | `TxnIdWidth` | Ledger entry index |
| `pt_ftq_pop_req` | 1 | A fill raises the pop request |
| `pt_ftq_pop_end_pc` | `AddrWidth` | End PC report of the fill |
| `pt_ftq_peek_advance` | 1 | The request cursor advances |
| `pt_ftq_peek_reset` | 1 | The request cursor re-seats |
| `pt_new_num_inst` | `log2(fetchWidth+1)` | Instructions assembled in the cycle |

Per-thread state stays in the per-thread block. No state mirror
field crosses the boundary. No PC field crosses the boundary. No
fetch offset field crosses the boundary. No buffer PC field
crosses the boundary. No translation request crosses the boundary.
Translation stands in the external memory system. No instruction
list crosses in the response. The fetch queue drain moves
instructions. No status-change field exists. No predicted-branch
field exists. The tick request carries no interrupt-pending field.

## 4. Mechanisms

### 4.1 Assemble stages and assembly pointer

Each thread holds two assemble stages. `AB0` holds the older FT.
`AB1` holds the successor FT. The roles are fixed. No index names
an active stage. Each stage holds one window span of bytes. Each stage
holds the stamp of its FT. Each stage holds its window base and
its fault.

The stamp holds `start_pc` and `end_pc`. The stamp holds
`bb_idx` and `window_base`. The stamp holds `slots_valid`, the
member bitmap. The stamp holds `pred_target`, `pred_target_valid`,
and `is_branch`. The
stamp holds `term_kind` and `term_slot`. The stamp forms at
request time. The stamp travels with the bytes.

`term_kind` is `TAKEN` or `NO_TERMINAL`. `term_slot` is a 4-bit
field. The field holds a window slot from 0 to 15. No sentinel
value is live in the encoding. A stamp with no boundary in view
carries `NO_TERMINAL`. Its slot is inert. No exit test reads an
inert slot as a position. Exit tests gate on `term_kind` first.

A terminal-less FT is a different case. Its boundary is the window
edge. Its `term_slot` is the last window granule. An all-not-taken
ending FT carries `is_branch` 1. Its `pred_target_valid` is 0. Its
`term_kind` is `NO_TERMINAL`. The next FT is the fall-through path.
`is_branch` means the FT ends the BB (FTQ §4.1). `is_branch` is
not terminal-ness.

A stage stored state is `E` or `V`. `E` holds no valid
information. `V` holds one FT. `C` is a combinational used mark.
`C` clears at the top of each cycle. `C` is never registered. A
fill moves `E` or `V` to `V`. A used stage with no fill moves to
`E`. Only a squash forces a stage to `E` directly.

Abandonment counts as used. Reaching the stated terminal marks
the stage used. Walking off the stage marks the stage used.
Spending the whole successor FT marks `AB1` used. A retired fault
marks the stage used.

The assembly pointer names a stage and a granule. The pointer
advances by the assembled instruction width. A fill of `AB0` seats
the pointer. Seating names the first granule of the FT. An FT can
start inside a window. Seating therefore names no fixed granule.
A shift of an unentered FT seats the pointer. A shift of an
entered FT translates the pointer. Translation moves the position
by one stage. A squash un-seats the pointer. Reset un-seats the
pointer.

No stored assembly PC exists. No stored fetch offset exists. The
offset reads off the pointer granule. Bytes live in `AB0` and
`AB1` only. No third byte store exists.

Per-thread state also holds `fetchStatus`. State holds the fault
seal of §4.11. Global state holds `instSeqNum` and `numInst`.
`numInst` counts the instructions assembled in the cycle. The
count is the cycle budget of §4.12. No global status field
exists. `Active` and `Inactive` derive from the thread states
of §4.13. No time-buffer flag exists.

Performance counters stand outside this contract. No behavior
reads a performance counter. No counter name is a requirement.
No counter width is a requirement.

### 4.2 Ledger

The ledger records each requested FT. The ledger also stores the
FT bytes. One FT has one transaction and one entry. Entries stand
in FT order for each thread. A staged FT has no ledger entry. The
fill freed the entry.

Each thread holds one entry pool. The pool depth is
`maxOutstandingIcacheReqs` entries. No thread borrows an
entry from another thread. A free entry bounds each
request. `count[tid]` counts the live chain only.
Discarded entries stand outside the count. A discarded
entry holds its pool slot until its response.

| Component | Meaning |
|---|---|
| `data[N]` | Address, window bytes, fault, fault address and tail fields, stamp |
| `next[N]` | Next-entry link |
| `state[N]` | Entry state of the table below |
| `head[tid]` | Oldest entry, the fill source |
| `tail[tid]` | Newest entry |
| `count[tid]` | Live chain length |

| State | Code | Meaning |
|---|---|---|
| `Free` | 00 | Entry is available |
| `Allocated` | 01 | Request sent, response outstanding |
| `DataValid` | 10 | Response bytes are in hand |
| `Discarded` | 11 | Squashed, waits for its response |

`Allocated` is coverage. The FT has been asked for. A stage with
bytes is not coverage. The stamp forms before the bytes exist.
Allocation writes the stamp into the entry. The allocated entry
index is the `txn_id`. A response therefore names its entry by
lookup. No inference matches a response to an FT.

A response marks its own entry and nothing else. A response writes
no stage. A response frees no entry. The response data waits one
cycle in the entry. Bytes reach a stage by the fill only. The
fill runs in the cycle after the response. The buffer breaks the
response path. The path chains the `txn_id` compare, the ledger
write mux, and the stage read mux. The chain exceeds the stage
budget at the high timing tier. The buffer costs one cycle on
each response. Lookahead hides the cost in steady state. Refill
and redirect show the cost. A non-head response records data and claims nothing. A
response for a `Discarded` entry frees the entry. That response
delivers no data. That response creates no fault instruction. A
stale response names no entry and does nothing.

The head response can wake the walk. A fault-free head response
sets `IcacheAccessComplete`. A faulted head response records the
fault only. A faulted head response sets no wake status. A
non-head response sets no wake status.

No entry frees under an outstanding transaction. A freed index
could name a younger FT. The late response would then write old
bytes into a young entry. The pop therefore waits for delivery.
An outstanding transaction blocks no new request. A completed
transaction blocks no new request.

A squash destroys the whole ledger chain. The squash marks each
live entry `Discarded`. The squash starts a fresh empty chain.
`DataValid` entries free at the squash. Their responses already
arrived. Nothing drains them later. `Allocated` entries free on
their responses. A squash drops no pending response. A dropped
response would orphan its entry. The free list would stay empty.
Fetch would stall without end.

A committed store destroys no ledger chain. A committed store
flushes no instruction cache from Fetch. Without `fence.i`, store
visibility to fetch is eventual. `fence.i` reaches Fetch as a
squash. The squash rules above then apply.

### 4.3 Requester

One requester raises every instruction-cache request. The
requester reads the cursor presentation only. The requester reads
no FTQ head. Cold start uses the presentation rule. Post-squash
recovery uses the presentation rule. Steady prefetch uses the
presentation rule. An unseated cursor names the head (FTQ §3.2).

A seated cursor is an unconsumed presentation. A grant allocates
the ledger entry in one cycle. The grant raises the request in
that cycle. The grant consumes the presentation in that cycle. A
refused cycle leaves the cursor in place. A presentation is held
and never double-claimed. Asking moves the cursor. No FT is asked
for twice through one presentation.

The requester runs after the walk in the cycle. The requester runs
before the stage motion of §4.4. The requester is the only writer
of the request slot. One request leaves for one thread in one
cycle at most.

Vetoes stop the request and hold the cursor. The veto order is
the order below. A vetoed FT waits for a later cycle. No veto
skips an FT.

1. `pt_icache_req_blocked` stops the request first. A blocked
cycle changes no state. The cycle allocates nothing. The cycle
advances no cursor. The cycle raises no request.
2. A same-cycle squash re-arm stops the request. The presented
queue is under destruction. Asking would append an orphan entry.
3. A pending re-arm seats the cursor and returns. The re-arm is a
standing request. The request stands until a head exists.
4. A presentation with no entry stops the request. The queue is
empty or the cursor is a parked cursor.
5. `TrapPending` stops the request.
6. An empty free list stops the request. A free slot is the only
capacity bound.

No address test gates the request. Two FTs on one window each get
a request. No outstanding-transaction test gates the request. The
requested window is the start window of the FT. The window is
`align_down(start_pc, FT_SIZE)`. The end PC names no window.

Coverage is a cursor protocol fact. No ledger lookup tests
coverage. No boundary value tests coverage. No address signature
tests coverage. The seat alone states coverage.

The pop consults no cursor position (FTQ §3.3). A pop of the
cursor entry moves the cursor. The cursor then names the new
head. No read stall reports from the pop. Re-seat requests from
two sources merge. Both sources name the head. The duplicate
request drops. No request stacks.

The pairing counts hold in every run. Consumed presentations equal
ledger allocations. Ledger allocations equal cache requests. Fills
equal pop releases. The counts state acts, not placement. The
case table of §4.4 states placement.

### 4.4 Fill and stage motion

Stage motion runs once in each cycle. Motion runs at the end of
the cycle. Motion runs after a walk or after no walk. Motion
reads cycle-entry stage states. Motion reads the used marks of
the cycle. A fault seal blocks no motion. The seal blocks
assembly only.

```
shift   = (AB0 is E or C) and (AB1 is V and not C)
fillAB0 = (AB0 is E) or (AB0 is C and (AB1 is E or C))
fillAB1 = (AB0 is not E) and ((AB0 is C and AB1 is V and not C)
                              or (AB0 is not C and AB1 is E))
if fillAB0: shift = false
```

`fillAB0` and `fillAB1` never hold together. One fill lands in
one cycle at most. The `E` and `V` row fills only. That row
writes no stage twice in one cycle.

A shift copies `AB1` into `AB0`. The shift empties `AB1`. The
shift is a move, not a copy. One FT never stands in two stages.
A shift of an entered FT translates the pointer. A shift of an
unentered FT seats the pointer.

A fill takes the ledger head entry. The head must hold bytes. An
`Allocated` head fills nothing. A `Discarded` head fills nothing.
The fill moves bytes, window base, fault and tail fields, and
stamp. The fill frees
the ledger head. The fill raises the FTQ pop in that cycle. The
three acts are one act. A fill of `AB0` seats the pointer. A fill
of `AB1` stages the successor. Both fills pop.

A used stage with no landed fill becomes `E`. An empty stage is a
stall, not a bypass. The fill of the same cycle can end the
stall. No carried bytes pass around an empty stage.

Consumption touches the queue never again. A terminal stop marks
the stage used. A walk off the stage marks the stage used. A
spent successor marks `AB1` used. A retired fault marks the stage
used. None of these acts pops.

### 4.5 Walk

The walk assembles instructions from `AB0`. The walk continues
into `AB1` for a straddle only. The walk starts at the assembly
pointer. The pointer advances by each assembled width. The walk
emits no instruction past the stated terminal. The fetch queue
therefore holds in-range instructions only.

A usable stage meets three conditions. `AB0` is `V`. `AB0`
carries a stamp. The thread stands under no fault seal. No range
test gates the stage. No head name gates the stage. An unseated
pointer seats on the FT first granule. The walk latches the stamp
as the cycle FT view. The latch is a pure predicate. The latch
fills nothing.

An empty `AB0` stops the walk. The cycle
writes no status. An unstamped `AB0` stops the walk. The machine
produces no unstamped stage. A sealed thread stops the walk. The
seal count increments with a valid stamped `AB0` only. The cycle
writes no status.

One test bounds the walk. A pointer in the other stage ends the
walk. A granule past `term_slot` ends the walk. Either case marks
`AB0` used. Leaving the stage is the window edge. Passing
`term_slot` is the FT end. No address comparison bounds the walk.
A pointer inside a stage is never below the stage.

The walk stops at `fetchWidth` instructions. The walk stops at a
full fetch queue. A taken terminal ends the cycle walk.
The pointer then stands past the terminal. Slot motion decides
the next `AB0` content. The walk jumps nowhere.

After the walk, one mark can remain. A pointer past the terminal
marks `AB0` used. A pointer in the other stage marks `AB0` used.
The mark raises no pop. The pop left at the fill.

No enough-data gate stands before the walk. Status selects the
ticked thread. The usable-stage test gates assembly. The straddle
wait gates the straddle. Data sufficiency has no other test.

Whether staged FTs form a legal stream is a Decode question.
Fetch judges no stream continuity. Fetch raises the control-miss
resteer of §4.7 only.

### 4.6 Straddle

A straddle is a 4-byte instruction at the terminal slot. Its head
granule is the last claimed granule. Its key granule stands in the
successor FT. The key is the last-2-byte address (BACv2 §0.1).
The trigger is positional. The granule equals `term_slot`. The
instruction size is 4.

The successor FT completes the instruction. The tail bytes stand
in `AB1` granule 0. The member record stands in the successor
window. The BB row is the successor row. The prediction is the
successor prediction. The fault is the successor fault. Fetch
emits the instruction in the predecessor cycle. The instruction
carries the successor facts. The predecessor supplies no ending
instruction for the straddle. Exit-ness fires at completion only.

Room gates the straddle first. A full budget emits no half
instruction. A full fetch queue emits no half instruction. The
boundary returns in a later cycle. The predecessor stage stays in
place.

The successor must be in hand. `AB1` must be valid. `AB1` granule
0 must be the key granule. The `AB1` window must number the key.
A missing successor waits. The walk stops and emits nothing. The
wait guesses no bytes. The wait attributes no row. The request
port stands open during the wait.

Emission enters the look-ahead. The pointer seats on successor
granule 1. The first successor granule is spent. The end-of-cycle
shift translates the position. The position becomes `AB0` granule
1. The straddled instruction emits exactly once. The walk resumes
one granule into the successor.

A spent successor is finished-with. `term_slot` 0 states the spent
case. The stated last granule is the first granule. Fetch marks
`AB1` used. The mark moves no pointer. The fill can then replace
`AB1`. The successor terminal steers nothing here. No jump reads
the successor target. No jump reads the successor end PC.

Fetch marks `AB0` used after emission. The straddle ends the cycle
walk. A mid-window straddle successor cannot present. An FT ends
at a taken terminal or the window edge. At a taken terminal, the
successor is the target. The walk steps over the terminal key
granule. The walk starts no instruction at that granule. At the
window edge, the successor starts a window. Its stage base equals
the key. The base check guards hand-made overruns only.

A member-free FT can select no exit. Its last slot can start a
4-byte instruction. That instruction belongs to the successor. No
BB ends at that FT. The empty selection is correct.

### 4.7 Pre-decode

Pre-decode reads window bytes at the pointer granule. Pre-decode
gives instruction size. Pre-decode gives branch, call, and return
facts. Pre-decode gives the unconditional fact. Pre-decode gives
the branch type. Fetch records the facts on the instruction.
Decode owns the branch facts for every correction except the
control miss below. Decode overwrites the facts before a consumer
reads them for target, type, or discontinuity correction.

A control miss has two forms. One form is a direct control
instruction with no member record in its FT. The member bitmap
has no bit at the instruction key slot. That instruction is a
BTB-miss direct branch. A leading member is no control miss. The
predictor predicts a leading member not taken. A taken terminal
is no control miss.

The other form is a taken exit that is not a control
instruction. The stamp states `TAKEN` at the exit slot.
Pre-decode states no control instruction at that slot.

Fetch resteers a control miss. The resteer is registered. BACv2
consumes the resteer in the cycle after the detect cycle. A
direct control miss resteers to the direct target. The direct
target is the instruction PC plus the sign-extended immediate.
That resteer is a taken prediction for a conditional branch.
Decode or Commit resolves the true direction.

A taken-exit control miss resteers to the fall-through PC. The
fall-through PC is the exit PC plus the instruction size. Fetch
queues the causing instruction. Fetch queues no younger
instruction from the old path. The causing instruction carries
the resteer target as `fd_inst_pred_pc`.

A direct control miss carries `fd_inst_pred_taken` 1. A
taken-exit control miss carries `fd_inst_pred_taken` 0.

No target check stands in pre-decode. Fetch compares no predicted
target with a direct target. A target mismatch is a Decode
correction. An indirect branch has no direct target. Fetch
resteers no indirect branch. A fault instruction resteers
nothing. A straddle instruction resteers only after assembly
completes the instruction.

The detect path is shallow. An opcode class compare costs about
5 FO4. A member and terminal test costs about 1 to 2 FO4. The
detect path is about 5 to 7 FO4. That depth fits the high-tier
usable budget of 5 to 8 FO4. Immediate extraction runs in
parallel with the detect.

The target add runs in the resteer stage. No detect, add, and
compare chain stands in one cycle. The registered resteer
breaks that chain. The cost is one cycle of redirect latency.
The saving is the Decode-stage latency.

The low two bits state the size. Bits `11` give 4 bytes. Other
bits give 2 bytes. No pre-decode port exists. The size rule
stands in the walk.

Register fields stand outside Fetch. Decode owns register
counts and indices. Decode owns the operation class. Decode
owns the NOP fact. Fetch sets the static opcode. The static
opcode is the raw encoding.

`misa.C` sets the legal instruction size. Fetch reads `misa.C`
from the CSR file each cycle. With `misa.C` 1, `minInstSize` is
2. A 2-mod-4 position holds a legal compressed instruction. A
4-byte instruction can start at an even position. With `misa.C`
0, `minInstSize` is 4. Only 4-aligned positions are fetchable. A
2-mod-4 fetch is a misaligned fault. The fault cause is 0. The
fault name is `FAULT_TYPE_MISALIGNED_FETCH`.

The misaligned fault is a synchronous fetch fault. Fetch builds
one fault instruction at the position. The status becomes
`TrapPending`. The fault seals the assembly. The pointer moves
past the fault by 4 bytes. The seal stops a fault each cycle.
Only the trap squash un-seals. A branch target fault stands at
resolve. Fetch catches a sequential misaligned fetch only.

### 4.8 Instruction build and attach

The build creates one instruction per assembled position. The
build pushes the instruction to the fetch queue. The build sets
thread, address, and size. The build sets the pre-decode facts.
The build assigns no sequence number. The build carries
`fd_inst_fetch_tick` at 0.

Three facts derive per instruction. The facts are internal.

```
key       = pc + inst_size - 2
slot      = (key - window_base) >> 1
is_member = slots_valid[slot]
is_exit   = term_kind gates, and slot >= term_slot
bb_idx    = row of the completing FT
```

`slot` is the absolute window slot. The slot range is 0 to 15.
The key forms before the member bitmap test. A test at `pc` reads one
slot low. Every 32-bit member would read as not resident. The
member bitmap marks the last-2-byte granule (BACv2 §0.1). Fetch tests
that same granule.

`is_exit` is a greater-or-equal test. The exit instruction ends on
the FT end. A crossing instruction also is the exit. An equality
test can select no instruction. A terminal-less FT needs no
tiling by instructions. The two tests agree on a terminal FT.
They differ on terminal-less FTs only.

The prediction attaches to the exit only. Interior members carry
`bb_idx` only. Interior members inherit no `pred_target`. Interior
members inherit no `term_kind`. A non-exit instruction carries no
taken prediction. Each instruction carries the stamp `is_branch`
as `fd_inst_ftq_is_branch`. Decode reads that field for BTB miss
detection.

`pred_taken` and `pred_pc` form one pair. A taken exit carries
the predicted target. Every other instruction carries fall-through.
Fall-through is the first byte plus the width. A terminal-less FT
carries no taken prediction. Its `pred_target_valid` is 0. Its pair
stays at fall-through. A taken terminal with no target is no
prediction. The producer demotes that terminal (BACv2 §6.1 `demote`). Fetch
repairs no demotion case. The demotion count is
`ftq_term_taken_no_target`. The count want is 0.

No BB-end mark exists. `is_exit` is an internal fact only. No
field carries `is_exit`. No field carries a BB-end mark. Row
release keys on row disagreement alone (BPredUnitv2 §6.3). A
branch-less FT and an ending FT take the same release path.

No `k_cnt` field attaches to the instruction. The predictor
derives the count from the retained row. No ROB field carries the
count.

Address arguments are instruction data. Decode reads the address.
The predictor reads the address. The resolver reads the address.
No Fetch site reads an address back. No address decides assembly.

### 4.9 Fetch queue and drain

The fetch queue is a shared instruction pool. Each thread
holds a linked list in the pool. The total depth is
`fetchQueueSize * MaxThreads`. No thread holds more than
`fetchQueueSize` entries. The payload is the field bundle
of §3.3.

`push_tail(tid, inst)` appends at the thread tail. `pop_head(tid)`
removes the oldest instruction. `flush_all(tid)` clears the thread
list. Flush resets head, tail, and count. A background pass clears
valid bits. No entry identifier stands in the queue. Drain order
is program order.

Decode selects the drain thread. Fetch drains that thread only.
The drain moves at most `decodeWidth` instructions. The drain
assigns sequence numbers in order. The counter is global across
threads. The counter increases without reuse. An entry pushed in
a cycle drains in a later cycle. The drain set of a cycle is the
queue at the start of the cycle.

### 4.10 Squash

Commit squash and Decode squash share one cleanup. Signal
processing runs in priority order. The order below is the chain
order. Numbers 1, 5, and 7 name no live arm.

| Priority | Condition | Action |
|---|---|---|
| 2 | commit squash | Cleanup and remove non-ROB instructions |
| 3 | trap pending | Set `TrapPending` |
| 3a | trap cleared, no live squash transient | Set `Running` |
| 4 | Decode squash, not already squashing | Cleanup and remove younger instructions |
| 6 | `Squashing` | Set `Running` |
| 8 | `Idle` and a presentation stands | Set `Running` |

Priority 3a needs a fetch-eligible thread. The thread must tick to
take the transition. Priority 6 reads the committed status. The
`Squashing` transient survives one edge. A same-cycle commit
squash wins over priority 6. A live transient defers `TrapPending`.
Priority 8 reads the cursor presentation. The presentation is the
only availability signal Fetch sees.

Cleanup un-seats the assembly pointer. Cleanup un-seals the fault
seal. Cleanup sets `Squashing`. Cleanup flushes the fetch queue.
Cleanup forces both stages to `E`.
Every stage field clears with the stage. Bytes, window base, fault,
and stamp all clear. Cleanup destroys the ledger chain of §4.2. Cleanup raises the cursor
re-arm. The re-arm is a standing request.

Cleanup stores no corrected PC. Cleanup allocates no ledger
entry. The requester asks in a later cycle. A squash is
whole-thread. Fetch carries no squash position. No head copy
needs clearing. Fetch holds no head copy.

Only a squash forces a stage to `E` directly. Every other empty
stage comes through the used mark. A squash is the only event
that destroys fetch-side bytes. No residue survives a squash. No
store event destroys fetch-side bytes.

### 4.11 Fault and fault seal

A translation fault arrives with the window response. The fault
stands in the ledger entry. The fill moves the fault with the
stamp. The walk reaches the fault at the pointer position. Fetch
embeds the fault in a fault instruction. The instruction flows to
Commit. Commit handles the trap.

A synchronous fetch fault is an exit. Surfacing a fault seals the
thread. Assembly runs
never while sealed. Only a squash un-seals. Reset also un-seals.
The successor behind a fault is unreachable. That successor often
carries the same fault. Assembly on it would emit fault after
fault. Each fault would be younger than the held fault. A
synchronous exception permits no such stream.

The seal is separate state. The seal is not `TrapPending`.
Priority 3a releases `TrapPending` in one cycle. A status cannot
hold assembly across the trap wait. The seal holds until the trap
squash arrives. A sealed cycle counts with a valid stamped `AB0`
only. The count is `fetch_fault_seal_cycles`.
The count want is not 0. The count states a fault consequence.
The count separates a fault wait from a deadlock.

The fault instruction flows under the seal. The seal blocks no
fault flow. A blocked flow would hide the awaited fault. The
requester also runs under the seal. A sealed thread still
prefetches. Stage motion runs under the seal. Only assembly
stops.

The fault waits in its stage. No separate parked-fault state
exists. A full fetch queue stops the walk before the fault
position. The fault stays in the stage stamp. The hold seals
nothing. The hold sets no
`TrapPending`.

The walk surfaces the fault when conditions clear. The queue
must have room. Surfacing builds
the fault instruction. Surfacing sets `TrapPending`. Surfacing
seals the assembly. Surfacing stops the cycle walk. Surfacing
marks the stage used.

A surfaced fault takes the full stage stamp. The stamp is the
faulted stage stamp. No delivery-time stamp replaces it. A fault
forces terminal-ness inert. Its `term_kind` is `NO_TERMINAL`.
Its slot is inert. A fault invents no taken pair. A fault is a
trap, not a redirect.

The fault address identity is the window base. The surfaced fault
stamps `FaultInfo.fault_addr`. The value is `max(inst_pc,
window_base)`. The value is the faulting access address. The value
reaches `mtval` or `stval`. A straddle fault keeps the window
base. The base is the tail parcel address.

A fault is a property of the faulted fetch window. A faulted line
gives two faulted fetch windows. The trap fires at the first
reached fetch window.
No stitch decides the trap cause. The misaligned fault of §4.7 is
a surfaced fault. The seal law covers it alike.

### 4.12 Thread selection

`RoundRobin` is the only selection policy. The order is fixed list
order. Each thread gets one turn in a cycle. No rotation carries
across cycles. The priority index resets each selection.
`IQCount` is no live policy. `LSQCount` is no live policy. The
`iewInfo` inputs serve no live selection. Fetch consumes neither
occupancy input.

Tick eligibility names the ticked threads. `Running` is eligible.
`IcacheAccessComplete` is eligible. `Idle` is eligible.
`Squashing` is eligible. `TrapPending` is eligible. Eligibility
is not walk selection. A ticked thread assembles under §4.5 only.

`Squashing` eligibility lets the transient exit. Exclusion would
deadlock the thread. `TrapPending` eligibility lets priority 3a
fire. Exclusion would strand the thread. `Idle` eligibility lets
the presentation arm fire. An un-ticked thread sees no
presentation.

Walk selection scans eligible threads in list order. The first
thread with a usable stage assembles. No usable stage means no
assembly. The cycle is a stall, not a wait state. `fetchWidth` is
one budget across threads. The instruction sum never passes the
budget.

### 4.13 Status machine

| State | Encoding | Meaning |
|---|---|---|
| `Running` | 0 | Normal assembly from `AB0` |
| `Idle` | 1 | No work, waits for a presentation |
| `Squashing` | 2 | Cleanup done, exits next cycle |
| `TrapPending` | 5 | Fault or trap waits for Commit |
| `IcacheAccessComplete` | 10 | Head bytes delivered, transient |

Encoding 6 names no state. The encoding is a hole.

`IcacheAccessComplete` means head delivery. A non-head response
reaches no such state. The state resolves to `Running` at the
next edge. The walk falls through in the same cycle. Reset gives
`Idle`, not `Running`. Activation is a separate transition.

| Current | Condition | Next | Action |
|---|---|---|---|
| `Running` | `AB0` empty or unstamped | `Running` | No status write |
| `Running` | Fault seal stands, `AB0` valid and stamped | `Running` | Count the sealed cycle |
| `Running` | Requester grants | `Running` | One cache request |
| `Running` | Head response arrives | `IcacheAccessComplete` | Mark the head entry |
| `Running` | Fault surfaces | `TrapPending` | Build fault, seal assembly |
| `Running` | Commit or Decode squash | `Squashing` | Run cleanup |
| `IcacheAccessComplete` | Next cycle edge | `Running` | Fall through to walk |
| `Squashing` | Next cycle, no new squash | `Running` | Exit the transient |
| `Idle` | Presentation stands | `Running` | Start assembly path |
| `Idle` | `clearStates(tid)` | `Idle` | Partial reset only |
| `TrapPending` | Commit squash | `Squashing` | Squash wins |
| `TrapPending` | Trap cleared, no transient | `Running` | Seal stands unchanged |
| Any | `bc_trap_pending[tid]` | `TrapPending` | Defer under live transient |

A held fault seals nothing before surfacing. The table row for
a surfaced fault sets `TrapPending`. A `TrapPending` exit clears no
seal. The seal and the status are separate state.

`Active` and `Inactive` are derived. No field stores either
value. `Active` means one thread is `Running`. `Squashing` also
counts active. `IcacheAccessComplete` also counts active.
`TrapPending` also counts active. `Inactive` means every thread
is `Idle`. A `TrapPending` thread must tick. The tick lets
priority 3a fire.

### 4.14 Reset

| State | Reset value |
|---|---|
| `fetchStatus[tid]` at `reset_stage` | `Idle` |
| `fetchStatus[tid]` at `clear_states` | Untouched |
| Assembly pointer at `reset_stage` | Un-seated |
| Assembly pointer at `clear_states` | Untouched |
| Fault seal | Unsealed |
| `fetchBufPC[0..1]` | 0 |
| `fetchBufValid[0..1]` | `E` and `E` |
| `abUsed[0..1]` | False |
| Fetch queue | Empty |
| Ledger | Empty |
| `instSeqNum` | 1 |

`clearStates(tid)` is a partial reset. The act clears stages and
ledger. The act leaves status untouched. The act leaves the
pointer untouched. The next fill re-seats the pointer. `Running`
comes from the presentation arm.
No stored start PC resets. The arriving FT names the position.

Reset reuses each ledger index. No response stands
outstanding at reset. System reset quiesces the instruction
cache before Fetch restarts. A late response after reset
names no live transaction.

## 5. Timing and Flows

One cycle runs six phases in order. Phase 1 processes backward
signals. Phase 1 updates thread status. Phase 2 processes cache
responses. Each response marks its entry only. The response data
waits one cycle in the entry. Phase 3 runs the walk. The walk
sees no response from the same cycle. Phase 4 runs the requester. Phase 5 runs stage motion.
Phase 6 drains the fetch queue. The drain serves Decode selection
in round order. The drain set is the queue at the start of the
cycle. An entry assembled in Phase 3 drains in a later cycle.

Thread select and stage check take one cycle. Pre-decode, build,
and pointer advance take one cycle. Slot motion takes the same
cycle end. Motion is no extra pipeline stage. No buffer swap
stands in the walk. No merge stands in the walk.

A cache hit answers in 2 to 3 cycles. A cache miss answers in
variable cycles. Other FTs proceed during a miss. The missing
entry stays `Allocated`. Requests pipeline at one per cycle.
Responses arrive out of order. The `txn_id` matches each response.
An unfilled head waits for the fill. The wait is no wait state.
The request port stands open during the wait.

Commit to Fetch delay is 1 cycle. Decode to Fetch delay is 1
cycle. IEW to Fetch delay is 1 cycle. Squash to resume takes 2
cycles at least. One cycle processes the squash. One cycle moves
to `Running`.

A commit squash lands in the next cycle. Cleanup flushes the
queue. Both stages force to `E`. The pointer un-seats. The seal
clears. The following cycle assembles the redirected FT. A Decode
correction lands in the next cycle. Cleanup runs the same way.
BACv2 takes the correction on its own path. The anchor row comes
from the causing instruction. Training follows the correction
kind in Decode and BACv2.

Normal flow runs in FT order. BACv2 writes the FT to the FTQ. The
cursor presents the FT. The requester allocates and stamps. The
requester requests the window and consumes. The response marks
its entry. The fill moves bytes and stamp. The fill pops the
pair. The walk seats and assembles. The drain gives the
instructions to Decode in a later cycle.

A miss flow stalls assembly only. The walk writes no status. The
requester asks for later FTs. A free slot bounds each request. An
outstanding transaction bounds no request. Another thread can
assemble meanwhile. The response marks its entry. A fault-free
head response wakes the walk. The fill stages the FT in the
next cycle. The walk assembles after the fill.

A control-miss flow resteers from Fetch. The resteer lands in
BACv2 in the cycle after the detect cycle. BACv2 anchors on the
causing instruction row. No predictor training stands on the
resteer. A target mismatch goes to Decode. A branch type
disagreement goes to Decode. A discontinuity goes to Decode. An
indirect branch correction goes to Decode or Commit. A match
needs no owner. The FT claim left at its fill.

A fault flow seals assembly. A held fault waits in its stage.
The walk surfaces it when conditions clear. Surfacing seals.
Sealed cycles assemble nothing. The fault instruction flows to
Commit. The trap squash un-seals and un-seats.

The request path is one combinational chain. Cursor read, stamp
build, and allocate stand in the chain. The cache request stands
in the chain. The fill reads the ledger in the same cycle. The
fill frees the head and raises the pop. Hardware staging registers
the presentation. A one-cycle handshake credit absorbs the cycle.
The staging is no cached head view. Fetch holds no head copy.

Fill throughput is one fill in a cycle. One slow head stalls
fills. The stall starts after both stages exhaust. Miss latency
bounds the stall length. The stall is no deadlock. The head
response arrives or a squash discards. Anchor walks take bounded
cycles or parallel comparators. No walk gates a fill. No walk
gates a request in its cycle.

## 6. Prohibitions

Frontend §5 states the frontend prohibitions. The BB row index names each entry.

No cached FTQ head exists in Fetch. No head delivery port exists.
No assembly PC exists. No fetch offset register exists. No active
stage index exists. No merge register exists. No FT carry buffer
exists. Bytes live in `AB0` and `AB1` only.

No demand requester exists in the walk. No second request source
exists. No coverage lookup exists in the ledger. No address
signature test exists. No stop-and-jump exists at a terminal. No
Fetch correction exists except the control-miss resteer. No
target check exists in pre-decode. No drain-stall flag exists.
No decode-stall flag exists.

No wait state holds a thread for the FTQ. No wait state holds a
thread for translation. No wait state holds a thread for a cache
response. A stalled cycle writes no status. No `k_cnt` field
exists on the instruction. No line-shaped path exists in Fetch.
