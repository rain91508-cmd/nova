# Fetch — Fetch Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces. 4. Mechanisms.
5. Timing and Flows. 6. Prohibitions.

Fetch requests one window for each FT at the request cursor.
One cycle requests up to `maxFetchReqPerCycle` FTs.
Fetch assembles instructions from two stages. Fetch supplies
Decode with instructions and BACv2 with resteers (§3.5).

## 0. Concepts and Invariants (normative)

Each requested FT owns one ledger entry and at most one outstanding transaction.
Each complete fill frees the entry and pops the corresponding
FTQ head FT.
A discarded request never fills (§4.2).

Fetch reads the request cursor and the confirmed head prefix
(FTQ §3.2 and FTQ §3.3a). It holds no cached head. Each fill
takes the final stamp with bytes, a fault or validated trace coverage. The walk reads
only the stage stamp for each FT.

The assembly pointer names a stage and a granule. The pointer is
the only assembly position. An instruction address describes the
pointer position. No address decides the next assembly position.
Fetch computes one program counter for steering only. That value
is the resteer PC of §3.5.

A terminal states that an FT is finished. The next FT in the queue
is the predicted path. Fetch jumps nowhere at a terminal.
The target travels to Decode. §4.5a also uses the target to
check a successor before a merge.

A walk without a usable stage writes no status. Other
phases can update status independently. Commit and Decode
squashes cancel the whole thread stream.

## 1. Scope and Role

Fetch is a Frontend child (Frontend §3). Fetch owns instruction
fetch and pre-decode. Fetch owns the ledger and the assemble
stages. Fetch owns the fetch queue. The FTQ owns entry storage
and the request cursor. Decode owns full decode and early
mispredict detection.

ICache is a neighbour block. Translation
stands in the external memory system. Fetch sees virtual addresses only.
Fetch carries the virtual-machine context of §3.4 to the cache.
Fetch interprets no context field.

Fetch sends BACv2 one resteer bundle only (§3.5). Fetch resteers on a false
terminal (§4.6) or a control miss (§4.7). A target disagreement is a Decode
correction. A branch type disagreement is a Decode correction.

A stream discontinuity is a Decode correction. An indirect branch
correction is a Decode or Commit correction. A retired mispredict
is a Commit squash.

Fetch carries each prediction as stated data. Fetch checks the
terminal position and control presence. Fetch
compares no predicted target with a direct target. Fetch
manipulates no predictor state.
All frontend work uses architectural names only (Frontend §0).

## 2. Parameters and Configuration

Each default is the parity default. Shared frontend parameters
stand in Frontend §2. The independent `fetchFTWidth` bounds
request, response and fill counts across all threads.
stand in Frontend §2. The `maxFetchReqPerCycle` bound
covers the whole frontend. No configuration requests more
FTs in a cycle than that bound. Both request lanes belong
to the granted thread.

| Parameter | Default | Meaning |
|---|---|---|
| `fetchWidth` | `MaxWidth` | Instructions assembled in one cycle, all threads |
| `decodeWidth` | Frontend §2.1 | Ordinary instructions drained to Decode per cycle |
| `fetchQueueSize` | 16 | Fetch queue entries for each thread |
| `MaxThreads` | — | Shared parameter (Frontend §2 `MaxThreads`) |
| `MaxWidth` | — | Shared parameter (Frontend §2 `MaxWidth`) |
| `minInstSize` | — | Shared parameter (Frontend §2 `minInstSize`) |
| `FT_SIZE` | — | Shared parameter (BACv2 §2 `FT_SIZE`) |
| `CacheLineWidth` | — | Shared parameter (ICache §2 `CacheLineWidth`) |
| `maxOutstandingIcacheReqs` | 8 | Ledger entries for each thread, derived below |
| `FaultWidth` | — | Shared parameter (ICache §2 `FaultWidth`) |
| `maxFetchReqPerCycle` | — | Shared parameter (Frontend §2 `maxFetchReqPerCycle`) |

The window width is `FT_SIZE`. BACv2 §2 `FT_SIZE` states
the derivation. The bound is `FT_SIZE <= CacheLineWidth`.
Construction raises on a wider window.

Two stages give a
readable span of `2 * FT_SIZE`. No Fetch parameter sets
the window width. No Fetch parameter sets the cache line
width.

`fetchQueueSize` is a power of two. Construction raises
on another value. The ledger depth for each thread is
`maxOutstandingIcacheReqs`. The default depth is
`4 * CacheLineWidth / FT_SIZE`. The depth is 8 in the
single-request form. The depth stays 8 in the
dual-request form.

The depth counts fetch
targets, not cache lines. The total ledger depth is
`maxOutstandingIcacheReqs * MaxThreads`. No depth
relation stands between the FTQ and the ledger.

## 3. Interfaces

### 3.1 FTQ ports

Fetch reads the presentation at the request cursor. The seat
states and the cursor rules stand in FTQ §3.2. Fetch raises the
advance, the reset, and the pop request.

The peek signals stand in FTQ §3.2 `ftq_peek_peek`. The pop signals stand in FTQ §3.3 `pop_head_req_valid`.

A complete fill raises `pop_head_req_valid`. No other event raises the
request. Consumption raises no pop. Abandonment raises no pop.

A fault retirement raises no pop. The pop contract stands in
FTQ §3.3. The end PC field is a report only. The report chooses
no entry and refuses no entry.

Fetch raises `ftq_peek_advance` in one cycle only. The
advance value is the accepted FT count. That cycle
allocates one ledger entry for each accepted FT. That
cycle raises one instruction-cache request for each
accepted FT. The advance is the accept of the accepted
prefix. The advance is never a step over an FT.

`ftq_peek_reset` re-seats the cursor on the current head. The
reset is idempotent for each thread. The re-seat is a standing
request. The request takes effect when a head exists. A squash
raises the re-seat. A ledger destroy raises the re-seat.

FTQ §3.3a supplies confirmed facts at fill. An empty queue
or parked cursor presents no new request.

The head view serves fill only. It cannot gate request advance. `ftq_peek_valid` is 0 for an empty queue. `ftq_peek_valid`
is 0 for a parked cursor. Fetch distinguishes neither case.

The presentation count is `ftq_peek_count` (FTQ §3.2
`ftq_peek_count`). Fetch accepts one FT or two FTs from
the presentation.

### 3.2 Fetch to Decode

`fetch_to_decode` is registered. The bundle latency is one cycle.
Decode selects one thread in each cycle. Fetch drains the selected
thread queue. All instructions in one beat share one thread.

An instruction assembled in a cycle drains in a later cycle. The
drain in a cycle serves entries in the queue at the start of the
cycle. No same-cycle walk-to-drain path exists.

§4.9 defines the transfer and capacity rules.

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
queue count.

Decode selection reads the query. No occupancy count
field exists. No not-full field exists. No consumer reads either
field.

Fetch stops the drain at `decodeWidth` instructions. Fetch stops
the drain at an empty thread queue. The port handshake governs beat acceptance.
No separate Decode stall signal gates assembly.

### 3.3 Instruction fields

Fetch sets the fields it can produce. Decode sets the remaining
fields. An unset field carries 0 or false.

| Field | Width | Meaning | Set by |
|---|---|---|---|
| `fd_inst_seqnum` | 48 | Sequence number, assigned at drain | Fetch |
| `fd_inst_tid` | `ThreadIdWidth` | Thread of the instruction | Fetch |
| `fd_inst_pc` | `AddrWidth` | Address of the pointer position | Fetch |
| `fd_inst_pred_pc` | `AddrWidth` | Predicted next PC of §4.8 | Fetch |
| `fd_inst_pred_taken` | 1 | Direction from §4.8 | Fetch |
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
the completing FT.

The row is the row of the requested generation.
A re-formed range keeps the requested row. Fetch notices no
re-form.

The sequence number counter starts at 1. The build carries 0 before
the drain assigns a number. The drain assigns the number. `fd_inst_fetch_tick`
carries 0 through Decode unchanged. The field is no timestamp.

`ThreadIdWidth` is 4. `BBRowIdxWidth` is `log2(BBRowDepth)`
(BPredUnitv2 §4). The parity value is 6. `fd_inst_bb_idx` can be
absent.

Absence is out of band. Validity stands apart from the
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
encoding. Values run 0 to 70. Fetch sets no operation class.

The unset value is 0. Decode sets the class before a consumer reads
the field. A 5-bit form truncates classes 32 to 70. No 5-bit form
is legal.

`slot`, `is_member`, and `is_exit` are internal facts. No
instruction field carries `slot`. No instruction field carries
`is_member`. No instruction field carries `is_exit`. §4.8 states
the derivation.

### 3.4 Instruction-cache port

The signals below apply per lane. Fetch and the CPU bridge
support `fetchFTWidth` simultaneous requests and responses.
ICache §4.8a defines dual acceptance.

Fetch requests one initial window per FT. Section §4.4a controls reissue.

Each request lane
carries one FT. Lane 0 carries the older FT. The request granularity is
the window, not the cache line. The cache line is no Fetch
concept. ICache §4.8b supplies opaque line references.

| Signal | Width | Meaning |
|---|---|---|
| `icache_req_check_only[maxFetchReqPerCycle]` | 1 | Access and line check without a data read |
| `icache_req_valid[maxFetchReqPerCycle]` | 1 | Request is valid |
| `icache_req_ready[maxFetchReqPerCycle]` | 1 | Cache accepts the request |
| `icache_req_vaddr[maxFetchReqPerCycle]` | `AddrWidth` | Window-aligned virtual address |
| `icache_req_size[maxFetchReqPerCycle]` | `log2(FT_SIZE) + 1` | Requested byte count, `FT_SIZE` |
| `icache_req_tid[maxFetchReqPerCycle]` | `ThreadIdWidth` | Thread of the request |
| `icache_req_txn_id[maxFetchReqPerCycle]` | `TxnIdWidth` | Global transaction index (§4.2) |
| `icache_req_cur_priv[maxFetchReqPerCycle]` | 2 | Current privilege |
| `icache_req_satp[maxFetchReqPerCycle]` | 64 | First-stage translation root |
| `icache_req_mxr[maxFetchReqPerCycle]` | 1 | Make-executable-readable control |
| `icache_req_sum[maxFetchReqPerCycle]` | 1 | Supervisor user-access control |
| `icache_req_v[maxFetchReqPerCycle]` | 1 | Virtualization mode |
| `icache_req_force_virt[maxFetchReqPerCycle]` | 1 | Force-virtualized fetch |
| `icache_req_vsatp[maxFetchReqPerCycle]` | 64 | Virtual-supervisor translation root |
| `icache_req_hgatp[maxFetchReqPerCycle]` | 64 | Guest translation root |
| `icache_req_hade_m[maxFetchReqPerCycle]` | 1 | Machine access delegation |
| `icache_req_hade_h[maxFetchReqPerCycle]` | 1 | Hypervisor access delegation |
| `icache_req_menvcfg_pbmt[maxFetchReqPerCycle]` | 1 | Machine page-based memory type enable |
| `icache_req_henvcfg_pbmt[maxFetchReqPerCycle]` | 1 | Hypervisor page-based memory type enable |
| `icache_resp_valid[maxFetchReqPerCycle]` | 1 | Response is valid |
| `icache_resp_ready[maxFetchReqPerCycle]` | 1 | Fetch accepts the response |
| `icache_resp_data[maxFetchReqPerCycle]` | `CacheLineWidth * 8` | Bytes on a successful data response |
| `icache_resp_kind[maxFetchReqPerCycle]` | 2 | Data, check hit, check miss or fault |
| `icache_resp_line_valid[maxFetchReqPerCycle]` | 1 | Valid line reference |
| `icache_resp_line[maxFetchReqPerCycle]` | `lineRefWidth` | Line reference on a resident hit |
| `icache_resp_mask[maxFetchReqPerCycle]` | `traceMaskWidth` | Start mask for the selected window |
| `icache_resp_txn_id[maxFetchReqPerCycle]` | `TxnIdWidth` | Global transaction index (§4.2) |
| `icache_resp_fault[maxFetchReqPerCycle]` | `FaultWidth` | Translation fault, or 0 |
| `icache_resp_fault_addr[maxFetchReqPerCycle]` | `AddrWidth` | Faulted window base address |
| `icache_resp_fault_addr2[maxFetchReqPerCycle]` | `AddrWidth` | Second fault address, or 0 |
| `icache_resp_fault_inst[maxFetchReqPerCycle]` | `AddrWidth` | Fault instruction value, or 0 |

The request address is `align_down(start_pc, FT_SIZE)`. The
request size is a memory fact. The cache learns no FT fact. The
cache learns no BB row and no prediction. The FT byte count comes
from the stamp in Fetch.

Fetch captures the context at request time. The capture reads
the CSR state of the request thread. The context travels with
the request. A held request keeps its captured context. Fetch
interprets no context field.

The translation neighbour consumes
the context. The two fault tail fields travel with the fault.
Fetch stores the tail fields in the ledger entry. The fill
moves the tail fields with the stamp.

ICache §4.8b defines the response fields for trace access.
For a data response, ICache selects the requested window from the line.

Fetch reads the low `FT_SIZE * 8` response bits. The first
byte is the byte at the requested address. Fetch applies
no second line offset.
The response stamps nothing. The stamp in Fetch carries the byte
count.

Two FTs can name one window. Each FT gets its own request. Each
FT gets its own ledger entry. Duplicate window requests are legal
traffic. Fetch suppresses no duplicate request. Coalescing stands
inside the cache only.

Each refused lane retains its request, context and `txn_id`. Retry
held lanes first in order. A partial grant clears only accepted
lanes.

A held younger lane becomes the oldest offer. Never reissue the
accepted predecessor. While a hold blocks new offers,
`pt_icache_req_blocked` stops new allocations and cursor advance.
A refused request stays in one pending slot. The slot keeps the
request and its `txn_id` unchanged. Fetch re-presents the request
until the cache accepts it. One slot has one writer. The
dual-request form holds two pending slots. One slot stands
for each request lane. Partial acceptance accepts the
older lane only. No cycle accepts the younger lane and
refuses the older lane. The refused younger request stays
in its slot. No duplicate request exists. No prediction
replay exists.

While a
slot is full, each requester reads `pt_icache_req_blocked`. A
blocked requester allocates nothing for that lane. A
blocked requester advances no cursor for that lane. The
presented FT waits for a later cycle.

A squash of the holding thread clears each hold. The squash frees
the entry of each unsent request. No response drains that entry.
The entry therefore frees at the squash.

Fetch never sees a physical address. Fetch tracks no translation
state. A translation fault arrives in `icache_resp_fault`.

### 3.5 Backward bus, Decode squash, and Fetch resteer

Commit drives the backward bus. The bus delay is one cycle.
Decode drives an internal frontend squash. The squash delay is
one cycle. Fetch drives one resteer bundle to BACv2. The resteer
delay is one cycle.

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
| `fetch_resteer_valid` | Fetch | A Fetch resteer stands |
| `fetch_resteer_tid` | Fetch | Thread to resteer |
| `fetch_resteer_next_pc` | Fetch | Direct target, fall-through PC or replay PC |
| `fetch_resteer_bb_idx` | Fetch | Anchor row of the cause |
| `fetch_resteer_replay` | Fetch | One bit, 1 for boundary replay, 0 for a control miss |
| `fetch_resteer_clear` | Fetch | One bit, a targeted clear applies |
| `fetch_resteer_key` | Fetch | Last-2-byte address of the suspect record, `AddrWidth` bits |

Decode can squash one thread per cycle. Fetch can resteer
one thread per cycle. The registered detection of §4.6 or §4.7
supplies the bundle in the next cycle. BACv2 §5.2 selects
the redirect. Fetch stores no restart PC for assembly.

The first new fill seats the pointer. Reset clears valid.
A replay supplies the predecessor stamp row. A control
miss supplies the completing stamp row. The following table defines the clear request.

| Cause | `fetch_resteer_clear` | `fetch_resteer_key` |
|---|---|---|
| False terminal | 1 | Terminal key in the head stamp |
| Taken exit without control | 1 | Terminal key in the completing stamp |
| Direct control miss | 0 | Inert |

Fetch forms the key from `window_base + 2 * term_slot`.
The key travels with the registered cause. It can equal
zero. BACv2 §5.5 gates the request on the redirect winner.
A fault or a refused instruction sends no request.

### 3.6 Internal per-thread boundary

The tick response repeats request, pop and advance fields per
lane. Activity, reset and instruction count remain common.

| Field | Width | Meaning |
|---|---|---|
| `pt_activity` | 1 | The thread did work in the cycle |
| `pt_icache_req_valid[maxFetchReqPerCycle]` | 1 | A cache request stands on the lane |
| `pt_icache_req_vaddr[maxFetchReqPerCycle]` | `AddrWidth` | Window address of the request |
| `pt_icache_req_txn_id[maxFetchReqPerCycle]` | `TxnIdWidth` | Global transaction index (§4.2) |
| `pt_icache_req_check_only[maxFetchReqPerCycle]` | 1 | The lane requests only access checks |
| `pt_ftq_pop_req` | 1 | A complete fill raises the pop request |
| `pt_ftq_pop_count` | `log2(maxFetchReqPerCycle + 1)` | Popped FT count from complete fills |
| `pt_ftq_pop_end_pc[maxFetchReqPerCycle]` | `AddrWidth` | End PC report of each fill |
| `pt_ftq_peek_advance` | `log2(maxFetchReqPerCycle + 1)` | Accepted FT count at the cursor |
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
`AB1` holds the successor FT. The roles are fixed.

No index names
an active stage. Each stage holds one window span of bytes. Each stage
holds the stamp of its FT. Each stage holds its window base and
its fault.

The stamp holds `start_pc` and `end_pc`. The stamp holds
`bb_idx` and `window_base`. The stamp holds `slots_valid`, the
member bitmap. The stamp holds `pred_target`, `pred_target_valid`,
and `is_branch`.

The stamp holds `term_kind` and `term_slot`. It forms at fill
from the confirmed entry, including a same-cycle confirmation.

`term_kind` is `TAKEN` or `NO_TERMINAL`. `term_slot` is a 4-bit
field. Every valid FT uses the boundary from FTQ §4.1 `term_slot`.
A fall-through FT uses the last window granule. Its slot
bounds the walk even when it supplies no taken prediction.
An empty stage supplies no boundary.

An all-not-taken
ending FT carries `is_branch` 1. Its `pred_target_valid` is 0. Its
`term_kind` is `NO_TERMINAL`. The next FT is the fall-through path.
`is_branch` means the FT ends the BB (FTQ §4.1). `is_branch` is
not terminal-ness.

A stage stored state is `E` or `V`. `E` holds no valid
information. `V` holds one FT. `C` is a combinational used mark.
`C` clears at the top of each cycle.

`C` is never registered. A
fill moves `E` or `V` to `V`. A used stage with no fill moves to
`E`. §4.10 defines the direct stage clears.

A stage becomes used when the walk abandons it, reaches
its terminal, crosses its edge or accepts its fault.
A complete use of the successor marks `AB1` used.

The pointer names a stage and a granule. The pointer
advances by the assembled width. A fill of `AB0` seats
the pointer at the resume granule of §4.4a for an ordinary suffix.
Otherwise use `(start_pc - window_base) / 2`.

A shift preserves the next unconsumed granule of the successor.
A straddle or dual walk can consume successor granules.
Without consumption the shift seats at the successor start.
A squash or reset un-seats the pointer.

No stored assembly PC exists. §4.4a holds partial coverage outside the walk. The
offset reads off the pointer granule. Only `AB0` and `AB1` supply bytes to the walk.

Per-thread state also holds `fetchStatus`. State holds the fault
seal of §4.11. Global state holds `instSeqNum` and `numInst`.
`numInst` counts the instructions assembled in the cycle.

The count is the cycle budget of §4.12. No global status field
exists. `Active` and `Inactive` derive from the thread states
of §4.13. No time-buffer flag exists.

Performance counters stand outside this contract. No behavior
reads a performance counter. No counter name is a requirement.
No counter width is a requirement.

### 4.2 Ledger

The ledger records each requested FT. The ledger also stores the
FT bytes or a check result. §4.4a permits a later data transaction. Entries stand
in FT order for each thread. A complete fill releases its ledger entry.

Each thread holds one entry pool. The pool depth is
`maxOutstandingIcacheReqs` entries. No thread borrows an
entry from another thread. A free entry bounds each
request.

`count[tid]` counts the live chain only.
Discarded entries stand outside the count. A discarded
entry holds its pool slot until its response.

| Component | Meaning |
|---|---|
| `data[N]` | FT token, address, window bytes, fault, fault address and tail fields |
| `trace[N]` | Kind, line reference, preference, mask, coverage, resume granule and pending data request bit |
| `next[N]` | Next-entry link |
| `state[N]` | Entry state of the table below |
| `head[tid]` | Oldest entry, the fill source |
| `tail[tid]` | Newest entry |
| `count[tid]` | Live chain length |

| State | Code | Meaning |
|---|---|---|
| `Free` | 00 | Entry is available |
| `Allocated` | 01 | Request held or sent, no response yet |
| `DataValid` | 10 | Data, check result or fault available |
| `Discarded` | 11 | Squashed, waits for its response |

The pending request slot distinguishes an unsent allocation.
Allocation saves the FT token. No provisional stamp enters a stage.
Each local slot has a zero-based index `i`.
The global transaction index has the following value.

```
N = maxOutstandingIcacheReqs
txn_id = tid * N + i
0 <= i < N
MaxThreads * N <= (1 << TxnIdWidth) - 1
```

Construction checks the bound. The all-ones code remains
reserved for ICache. A response selects only the owner
thread and slot. The transaction retains that index until
the response arrives. Each accepted request has one response.

| Slot at response | Action |
|---|---|
| Allocated | Record kind and matching fields, then set DataValid |
| Discarded | Free the slot without delivery or wake |
| DataValid or Free | Ignore the response |
| Index outside all pools | Ignore the response |

Only a fault-free response for the live head can change
`Running` to `IcacheAccessComplete`. No other status changes
on a response. A response writes no stage. A fill reads only
entries that held `DataValid` at cycle entry. §4.4 governs
the first eligible fill.

No entry frees under an outstanding transaction. A freed index
could name a younger FT. The late response would then write old
bytes into a young entry. The pop therefore waits for delivery.
A squash detaches the live chain before response processing.

Fetch frees each `DataValid` entry and each unsent request
of that thread (§3.4). Each sent `Allocated` entry becomes
`Discarded`. A response in that cycle sees the new state.
Older discarded entries stay reserved until their responses.
No response can restore the detached chain.

A committed store destroys no ledger chain. A committed store
flushes no instruction cache from Fetch. Without `fence.i`, store
visibility to fetch is eventual. `fence.i` reaches Fetch as a
squash. The squash rules above then apply.

### 4.2a Provisional traffic

Apply FTQ §4.5a before response processing. A surviving override
keeps the same window request or buffered response if the address,
context and epoch still match. A context or epoch invalidation
requires fresh service under the applicable flush rules.

Detach only the cancelled suffix. Free unsent and `DataValid` entries
immediately. Mark sent entries `Discarded` until their single
response drains.

Do not reuse their transaction indices. A simultaneous cancelled
reply releases its slot once. A discarded fault cannot wake the walk
or set a seal. No provisional response can cause a resteer or fault
delivery.

Each response lane selects its own transaction. Two valid replies
can write distinct entries together in dual mode. A younger reply
waits for its predecessor at fill. Neither arrival nor cancellation
of a younger reply changes the older entry.

### 4.3 Requester

One requester raises every instruction-cache request. The
requester uses the cursor for new FTs and §4.4a for reissue. The requester reads
no FTQ head. Cold start uses the presentation rule.

Post-squash
recovery uses the presentation rule. Steady prefetch uses the
presentation rule. An unseated cursor names the head (FTQ §3.2).

A seated cursor is an unconsumed presentation. A grant allocates
one ledger entry for each accepted FT in one cycle. The
grant raises one request for each accepted FT in that
cycle. The grant consumes the accepted prefix in that
cycle. Without a grant the cursor retains the presentation.

Cache refusal after the grant uses the hold of §3.4. A presentation is held
and never double-claimed. The grant moves the cursor by
the accepted count. No FT is asked
for twice through one presentation. A refused younger FT
stays at the cursor. The next presentation starts at that
FT. The next presentation can pair that FT with its
successor.

The requester runs after the walk and before stage motion.
One thread can acquire up to `fetchFTWidth` consecutive ledger
entries per cycle. Each lane needs its own free slot. Request
grants and cache acceptance are separate. Apply vetoes in order.
The requester runs after the walk in the cycle. The requester runs
before the stage motion of §4.4. The requester is the only writer
of the request slots. One grant serves all threads each cycle at most.
Both lanes of the grant name the granted thread. No lane
names another thread.

A continuously eligible requester eventually receives
a grant if the cache accepts requests. Only the granted
thread allocates and advances. A held request
owns its lane before any new grant on that lane.

For new allocations, vetoes stop the request and hold the cursor. The veto order is
the order below. A vetoed FT waits for a later cycle. No veto
skips an FT.

1. `pt_icache_req_blocked` stops the request first. The blocked requester
allocates nothing and advances no cursor.
2. A same-cycle squash re-arm stops the request. Cleanup discards
the old presentation.
3. A pending re-arm seats the cursor and returns. The re-arm persists
until a head exists.
4. A presentation with no entry stops the request. The queue is
empty or the cursor is a parked cursor.
5. `TrapPending` stops the request.
6. An empty free list stops the request. A free slot is the only
capacity bound. The accepted count is at most the free
slot count. One free slot accepts one FT only.

No address test gates the oldest request. Two FTs on one window each
get a request. The new FT has no earlier transaction.

The requested window is the start window of the FT. The window is
`align_down(start_pc, FT_SIZE)`. The end PC names no window.

Coverage is a cursor protocol fact. No ledger lookup tests
coverage. No boundary value tests coverage. No address signature
tests coverage. The seat alone states coverage.

The pop consults no cursor position (FTQ §3.3). A pop of the
cursor entry moves the cursor. The cursor then names the new
head. No read stall reports from the pop.

Re-seat requests from
two sources merge. Both sources name the head. The duplicate
request drops. No request stacks.

The pairing counts hold in every run. Consumed FTs equal
ledger allocations. Each allocation starts one request.

A reissue adds a request without an allocation. Complete fills equal popped FTs. The counts state acts, not placement. The
case table of §4.4 states placement.

### 4.4 Fill and stage motion

This section applies to ordinary assembly destinations.
Section §4.4a selects the destination before stage motion.

Stage motion runs once in each cycle. Motion runs at the end of
the cycle. Motion runs after a walk or after no walk. Motion
reads cycle-entry stage states.

Motion reads the used marks of
the cycle. A fault seal blocks no motion. The seal blocks
assembly only.

Both stages require the final head view of FTQ §3.3a.

A fill requires a matching FT token, valid row and cycle-entry
`DataValid` with bytes or a fault. A check response cannot supply bytes. Successful
confirmation can bypass on the fill edge. The equations below
apply to scalar Fetch.

```
destinations = []
if (AB0 is E or C) and (AB1 is V and not C):
    shift = true
    destinations = [AB1]
elif (AB0 is E or C) and (AB1 is E or C):
    shift = false
    destinations = [AB0, AB1]
elif (AB0 is V and not C) and (AB1 is E or C):
    shift = false
    destinations = [AB1]
else:
    shift = false
    destinations = []
fill_count = min(len(destinations), DataValid prefix count,
                 maxFetchReqPerCycle)
```

The fills take the oldest `DataValid` ledger entries in
order. The fills take the destinations in order. One fill
lands in the single-request form. Up to two fills land in
the dual-request form. Both stages can fill in the cycle
the walk consumes both stages. No stage writes twice in
one cycle.

A shift copies `AB1` into `AB0`. The shift empties `AB1`. The
shift is a move, not a copy. One FT never stands in two stages.
§4.1 defines the pointer after a shift.

In dual mode compact unused stages in order after the walk. Fill free
destinations from `AB0` toward `AB1`. One thread can fill up to two
consecutive confirmed FTs per cycle.

A blocked first entry blocks the second. A ready first entry can fill
alone. A shift needs no grant. A continuously eligible fill request
eventually receives a grant.

Each fill moves bytes, window base, fault, tail fields and stamp.
The stage writes, ledger releases and FTQ pop are atomic.

Each ordinary fill contributes one to the shared pop count. A fill of `AB0` seats the pointer. A fill of `AB1` stages
the successor. The walk can use the new bytes next cycle.

A used stage without a shift or fill into it becomes `E`.
No bytes bypass an empty stage. Consumption never pops an FT.

### 4.4a Trace access and ownership

The requester starts TraceCache §3 beside the initial window access.
A provisional FT can launch both. Entry from ordinary Decode always requests bytes.
After the first accepted trace append, the thread enters trace mode.

Only new requests in trace mode can set `icache_req_check_only`.
Pending requests keep their original kind.
Both kinds require the access checks of ICache §4.8b.
A trace preference alone cannot suppress a data read.

Select the oldest unserved position before a destination accepts it.
TraceCache §3.2 supplies validated coverage.
Decode §2 determines eligibility and order.
An older ordinary instruction retains its transfer right through a stall.

A buffered fault selects ordinary service with the original fault fields.
Outside trace mode, ready ordinary service wins if no eligible trace prefix is ready.
A speculative lookup cannot hold an ordinary fill.
No probe, unconfirmed row or tentative reservation changes ownership.

One shared arbiter accepts a contiguous prefix of at most `fetchFTWidth` complete FTs per cycle.

Each FT needs a matching live ledger entry, final stamp, completed access and reserved destination.
An ordinary fill transfers to §4.4. A trace fill transfers to TraceCache §3.3.

Transfer the final stamp, release the ledger owner and pop the FT together.
Each FT contributes one end report. A blocked predecessor blocks younger transfers.
A delivery queue append never repeats a pop.

Accepted trace coverage has the same synchronization rules as ordinary fetched bytes.
Later line changes cannot require a second transfer of that coverage.
A squash or instruction synchronization can still discard it.
TraceCache §5 controls the untransferred suffix.

For an internal cut, transfer only the validated instructions.
Preserve the FT token, final stamp and ledger entry.
Advance the resume granule only on accepted coverage.

TraceCache §3.1 supplies the continuation.
A suffix fill uses the original absolute member slots and the resume granule.
A split retains both FT references until both halves are safe.
Do not pop the first FT before the second half has a guaranteed owner.

A trace split needs both final FT views together.
With scalar Fetch, use ordinary assembly from the first halfword.
With dual Fetch, reserve both halves before the first pop.
The completing FT supplies the row and member facts.
A fallback preserves earlier accepted coverage in both modes.

A definitive tag miss for the oldest uncovered position can request ordinary data before confirmation.
An unresolved comparison cannot force fallback.
On a miss, refusal or uncovered suffix, restore ordinary service at the first unserved instruction.
Reuse matching bytes or an outstanding data request.

For a check request set the pending data bit.
Keep the check result until the replacement request takes the slot.
A matching fault cancels the bit and takes the ordinary fault path.

After the check drains, reissue once through the same requester at the first available grant.
Reissue uses fresh translation and the same ledger owner.
On a reissue grant, clear the bit and set the slot to `Allocated`.
A data retry never advances the cursor or allocates a second FT.

Held requests keep priority. An older required reissue precedes new allocations.
All requests share the §3.4 lane limit.

A blocked reissue keeps its bit until acceptance or cancellation.
An existing owner needs neither a cursor presentation nor a free ledger slot.
A full ledger or parked cursor cannot block that request.
The access block, squash, re-arm and trap vetoes of §4.3 still apply.

Check younger gated windows again for uncovered data.

A stall alone preserves trace mode.
A redirect or genuine exit clears the gate for new requests.
Section §4.2a cancels obsolete work before result selection.
An override requires fresh path validation even when the bytes remain usable.

### 4.5 Walk

The walk selects a program-order prefix. Granule size
tests run in parallel. The start mask follows from the
pointer and the width of each preceding instruction.
Only instruction starts consume lanes. The first stop
condition masks all younger lanes.

The walk assembles instructions from `AB0`. In the
dual-request form, the walk continues into `AB1` past the
`AB0` terminal. The continuation needs lane budget and
queue space. The continuation needs a valid `AB1` stage.
In the single-request form, the walk continues into `AB1`
for a straddle only. The walk starts at the assembly
pointer. The pointer advances by each assembled width. The walk
emits no instruction past a stated terminal. The fetch queue
therefore holds in-range instructions only. Each lane
takes the stamp facts of its stage. The row, fault and
terminal facts follow the stage of the instruction.

A usable stage meets three conditions. `AB0` is `V`. `AB0`
carries a stamp. The thread stands under no fault seal. No range
test gates the stage.

No head name gates the stage. An unseated
pointer seats at the granule of §4.1. The walk latches the stamp
as the current FT view. The latch is a pure predicate. The latch
fills nothing.

An empty `AB0` stops the walk. The cycle
writes no status. An unstamped `AB0` stops the walk. The machine
produces no unstamped stage.

A sealed thread stops the walk. The
seal count increments with a valid stamped `AB0` only. The cycle
writes no status.

The walk marks `AB0` used when the pointer leaves `AB0`.
The walk marks `AB0` used when the pointer passes the
`AB0` `term_slot`. A complete use of `AB1` marks `AB1`
used. The walk tests granule positions only.

The walk stops at `fetchWidth` instructions.
§4.9 limits the walk to available queue space. A taken
terminal ends the stage part of the walk. In the
dual-request form, the walk then continues in `AB1` under
the conditions above. In the single-request form, a taken
terminal ends the cycle walk. The pointer then stands past
the terminal. Slot motion decides the next `AB0` content.
The walk jumps nowhere.

After the walk, used marks can remain on either stage. A
pointer past a terminal marks that stage used. A pointer
in the other stage marks `AB0` used. The marks raise no
pop. The pop left at the fill.

No enough-data gate stands before the walk. Status selects the
ticked thread. The usable-stage test gates assembly. The straddle
wait gates the straddle. Data sufficiency has no other test.

Decode checks stream continuity. Fetch checks the boundary
before it uses any successor bytes (§4.6).

### 4.5a Dual walk

Pre-decode the two confirmed stages independently. Merge adjacent FTs
of one thread in order. Their prediction groups can differ.

The older FT must finish normally. Check the successor start against
the valid taken target or the sequential exclusive end. On mismatch
stop the merge and preserve scalar continuity checks.

Use each FT's own stamp, start mask, terminal, member slots and row.
Each FT uses §4.7 and §4.8 separately. Select the oldest prefix that
fits `fetchWidth` and the free queue space.

A fault, replay, resteer or other stop masks all younger effects. A
younger fault cannot pass older instructions. Only the oldest
eligible resteer can leave Fetch.

Mark each exhausted stage used. Preserve any unconsumed successor
at its next granule on shift. A split uses §4.6 alone.
A split at the second window waits until that window reaches
`AB0`. No third stage supplies data.

### 4.6 Straddle and boundary replay

The walk first checks the lane budget and queue space.
Without both, the instruction waits in place. An alignment
fault or a head fault takes priority (§4.11). The following
rules apply to a 4-byte start at `term_slot` in `AB0`.

A `TAKEN` stamp at that start is a false terminal.
The key of this instruction is one granule later. Fetch
requests boundary replay even at the last window granule.
Fetch neither waits for `AB1` nor reads its bytes or fault.
No successor address comparison gates this decision.

The walk stops before that instruction. Fetch keeps the
older prefix. It queues no part of the split instruction.
Fetch registers the instruction PC as the replay PC and
sets `fetch_resteer_replay` on the bundle of §3.5.
§4.10 defines cleanup. BACv2 §6.1 defines suppression.
The replayed instruction undergoes the normal walk.

A `NO_TERMINAL` stamp at that start requests a straddle.
The start occupies the last granule of the window.

The successor FT completes the instruction. The tail bytes stand
in `AB1` granule 0. Any member record belongs to the successor window. The BB row is the successor row. The prediction is the
successor prediction.

The fault is the successor fault. Fetch
emits the instruction in the predecessor cycle. The instruction
carries the successor facts. The predecessor supplies no ending
instruction for the straddle. Exit-ness fires at completion only.

The head remains in place until the successor arrives.

The successor must be in hand. `AB1` must be valid. `AB1` granule
0 must be the key granule. The `AB1` window must number the key.

A missing successor stops the walk before the straddle. The
wait guesses no bytes. The wait attributes no row. The request
port stands open during the wait.

A tail fault uses §4.11 before prediction or pointer advance.
Fetch consumes both stages and emits one fault at the head PC.
The fault uses the successor row and tail fault address.

A fault-free emission consumes `AB0` and successor granule
zero. In the single-request form, the walk ends. In the
dual-request form, the walk can continue in `AB1` from
granule one. The continuation needs lane budget and queue
space. If the successor ends at slot zero,
Fetch also marks `AB1` used. The next fill seats `AB0`.
Otherwise the shift moves the successor into `AB0` and
the walk resumes at granule one. §4.7 can resteer the
complete instruction.

A 4-byte start at the last granule of `AB1` has no third
stage. The walk stops before that instruction. The cycle
is a stall cycle. Slot motion then shifts `AB1` to `AB0`.
A fill stages the successor in `AB1`. The straddle rules
above then apply in the next cycle.

### 4.7 Pre-decode

Pre-decode reads the candidate parcel positions in parallel. The start
mask from §4.5 selects the instruction starts at or after the pointer.
The last parcel uses the separate straddle path when it starts a wide
instruction. Pre-decode gives instruction size and the branch, call,
return, and unconditional facts.

Pre-decode gives
the branch type. Fetch records the facts on the instruction.
Decode owns the branch facts for every correction except the
control miss below. Decode overwrites the facts before a consumer
reads them for target, type, or discontinuity correction.

A control miss has two forms. One form is a direct control
instruction with no member record in its FT. The member bitmap
has no bit at the instruction key slot. That instruction is a
BTB-miss direct branch.

A leading member is no control miss. The
predictor predicts a leading member not taken. A taken terminal on a control instruction
is no control miss.

The other form is a taken exit that is not a control
instruction. The stamp states `TAKEN` at the exit slot.
Pre-decode states no control instruction at that slot.

Only the first redirect in program order can resteer. The
oldest suspect wins. A suspect in `AB1` surfaces only
after the `AB0` prefix queues. An earlier control miss masks a later false terminal.
For a control miss the queue accepts the cause and all older lanes. No younger
lane enters the queue. A refusal retains the instruction at
the pointer and produces no resteer. §4.10 defines cleanup.

| Cause | `fd_inst_pred_taken` | `fd_inst_pred_pc` and `fetch_resteer_next_pc` |
|---|---|---|
| Direct control miss | 1 | Instruction PC plus sign-extended immediate |
| Taken exit without control | 0 | Instruction PC plus instruction size |

The direct rule includes conditional branches. A control miss
clears `fetch_resteer_replay`. Fetch registers
the selected PC, addend, direction, thread and row at detection.
The resteer stage computes the sum modulo `2^AddrWidth` in
the next cycle.

The same sum supplies BACv2 and completes
the prediction pair of the queued cause. A drain of the cause
in that cycle takes the sum directly. Otherwise the queue
retains the completed pair. An older squash cancels both
writes for that thread.

No target check stands in pre-decode. Fetch compares no predicted
target with a direct target. A target mismatch is a Decode
correction. An indirect branch has no direct target.

Fetch
resteers no indirect branch. A fault instruction resteers
nothing. A straddle instruction resteers only after assembly
completes the instruction.

Immediate extraction runs in parallel with control detection.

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

The internal fault code for `FAULT_TYPE_MISALIGNED_FETCH`
is `0x100`. The architectural cause remains zero.
The misaligned fault is a synchronous fetch fault. Fetch builds
one fault instruction at the position. §4.11 governs acceptance.

On acceptance the pointer
moves past the fault by 4 bytes.
§4.11 defines the seal lifetime. A branch target fault stands at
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
is_exit   = (term_kind == TAKEN) and (slot >= term_slot)
bb_idx    = row of the completing FT
```

`slot` is the absolute window slot. The slot range is 0 to 15.
The key selects the bitmap bit in the completing FT.
A fall-through FT supplies no taken exit. The physical
window edge still bounds the walk (§4.5).

The following order determines the prediction pair.

1. A fault uses §4.11. No fault issues a resteer.
2. A control miss uses §4.7 even at an interior position.
3. An exit with a valid taken target carries that target
and a taken direction.
4. Every other instruction carries a not-taken direction
and the instruction PC plus its size.

The stamp supplies `fd_inst_ftq_is_branch` in every case.
That field never substitutes for the member bitmap.
BACv2 §6.1 demotes a terminal without a target.

No BB-end mark exists. `is_exit` is an internal fact only. No
field carries `is_exit`. No field carries a BB-end mark. Row
release keys on row disagreement alone (BPredUnitv2 §6.3). A
branch-less FT and an ending FT take the same release path.

No `k_cnt` field attaches to the instruction. The predictor
derives the count from the retained row. No ROB field carries the
count.

Addresses supply instruction data and the sum of §4.7.
The pointer alone selects the assembly position.

### 4.9 Fetch queue and drain

The fetch queue is a shared instruction pool. Each thread
holds a linked list in the pool. The total depth is
`fetchQueueSize * MaxThreads`. No thread holds more than
`fetchQueueSize` entries. The payload is the field bundle
of §3.3.

`push_tail(tid, inst)` appends at the thread tail. `pop_head(tid)`
removes the oldest instruction. `flush_all(tid)` clears the thread
list. Flush resets head, tail and count.

Detached slots return
to the free pool once. No delayed clear can invalidate a
new allocation. A slot awaits reclamation before reuse.

The walk reserves the smaller of the free pool count and
the thread allowance at cycle entry. The thread allowance
is `fetchQueueSize` minus the queue occupancy for that thread. The accepted
prefix fits that reservation and the remaining width budget.
Only accepted instructions advance the pointer. A refused
instruction retains its position and produces no side effect.

Decode selects one thread. A flush cancels that thread's
drain before selection takes effect. The drain offers up to
`decodeWidth` entries from the cycle-entry list in program
order. A new entry cannot drain in its push cycle.

A refused beat retains selection, lane count, entries
and order until acceptance or flush. A flush of the selected
thread cancels the held beat before acceptance. Only acceptance removes entries and assigns
consecutive global sequence numbers. No refused beat advances
the sequence counter.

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
`Squashing` transient survives one edge.

A same-cycle commit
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
entry. The requester asks in a later cycle. A Commit or Decode squash clears the whole thread.

Fetch carries no squash position. No head copy
needs clearing. Fetch holds no head copy.

A Fetch resteer preserves the older queue prefix.
A control miss also retains its complete cause. Boundary
replay retains no part of its cause. Neither path admits
a younger lane in the detect cycle.
In the next cycle Fetch clears both stages and the pointer,
destroys the ledger chain and requests cursor re-arm.
Cleanup blocks requests, fills and the walk for that
thread in that cycle.

It cancels an unsent request before
cache acceptance. The cursor waits for the redirected head. A retained queue entry can still drain.
A concurrent Commit or Decode squash for that thread takes
priority and flushes the queue. It cancels the Fetch clear
request and the replay bit. Only the winning redirect
reaches the predictor (BACv2 §5.4).

### 4.11 Fault and fault seal

A translation fault arrives with the window response. The fault
stands in the ledger entry. The fill moves the fault with the
stamp. The walk reaches the fault at the pointer position.

Fetch
embeds the fault in a fault instruction. The instruction flows to
Commit. Commit handles the trap.

A fault waits in its stage until the queue has space.
The wait sets neither the seal nor `TrapPending`. No
separate parked fault exists.

On acceptance Fetch builds one fault instruction, marks
the stage used and stops the walk. It sets `TrapPending`
and the fault seal together. The seal prevents further
assembly until squash or reset. A status change alone
cannot clear the seal.

The seal permits queue drain, stage motion and requests
subject to §4.3. A sealed cycle increments
`fetch_fault_seal_cycles` only with a valid stamped `AB0`.

The fault uses the faulted stage stamp. The prediction
has no taken terminal. The direction is not taken and the
prediction PC is the instruction PC plus its size.

The fault address identity is the window base. The surfaced fault
stamps `FaultInfo.fault_addr`. The value is `max(inst_pc,
window_base)`. The value is the faulting access address.

The value
reaches `mtval` or `stval`. A straddle fault keeps the window
base. The base is the tail parcel address.

The first reached fault takes effect. A fault in `AB1`
surfaces only after the `AB0` prefix queues. A fault in
`AB0` masks every `AB1` fault in that cycle. The same seal rule
applies to a misaligned fetch (§4.7).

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

Walk selection scans eligible threads in list order.
The first thread with a usable stage and queue space
receives the walk grant. No usable stage means no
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

No state uses code 6.

`IcacheAccessComplete` means head delivery. A non-head response
reaches no such state. The state resolves to `Running` at the
next edge. The walk falls through in the same cycle. Reset gives
`Idle`, not `Running`. Activation is a separate transition.

| Current | Condition | Next | Action |
|---|---|---|---|
| `Running` | `AB0` empty or unstamped | `Running` | No status write |
| `Running` | Fault seal stands, `AB0` valid and stamped | `Running` | Count the sealed cycle |
| `Running` | Requester grants | `Running` | Up to `maxFetchReqPerCycle` cache requests |
| `Running` | Fault-free live head response arrives | `IcacheAccessComplete` | Mark the head entry |
| `Running` | Fault surfaces | `TrapPending` | Build fault, seal assembly |
| `Running` | Commit or Decode squash | `Squashing` | Run cleanup |
| `IcacheAccessComplete` | Next cycle edge | `Running` | Fall through to walk |
| `Squashing` | Next cycle, no new squash | `Running` | Exit the transient |
| `Idle` | Presentation stands | `Running` | Start assembly path |
| `Idle` | `clearStates(tid)` | `Idle` | Partial reset only |
| `TrapPending` | Commit squash | `Squashing` | Squash wins |
| `TrapPending` | Trap cleared, no transient | `Running` | Seal stands unchanged |
| Any | `bc_trap_pending[tid]` | `TrapPending` | Defer under live transient |

A held fault sets no seal. The table row for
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

`clearStates(tid)` is a partial reset. The act clears stages and the fault seal.
It cancels the registered resteer and requests cursor re-arm.
It applies §4.2 to the old ledger. The act leaves status untouched.

The act leaves the
pointer untouched. The next fill re-seats the pointer. `Running`
comes from the presentation arm.
No stored start PC resets. The arriving FT names the position.

System reset reuses each ledger index. No response stands
outstanding at reset. System reset quiesces the instruction
cache before Fetch restarts. A late response after reset
names no live transaction.

## 5. Timing and Flows

| Phase | Action |
|---|---|
| 1 | Process backward signals and registered resteers, then apply cleanup and suffix cancellation (§4.10 and §4.2a) |
| 2 | Process responses against the surviving ledger state (§4.2) |
| 3 | Walk the selected thread with cycle-entry stage data (§4.5) |
| 4 | Grant requests (§4.3) |
| 5 | Select destinations (§4.4a), move stages and fill from cycle-entry data (§4.4) |
| 6 | Drain the selected queue under the flush and acceptance rules (§4.9) |

The following cycles give the earliest path for a nominal
ordinary hit with an FT already confirmed. The ledger and both stages start empty.
No port refuses an operation. Decode selects this thread.

| Cycle | Event |
|---|---|
| R | ICache accepts the request |
| R+1 | ICache returns the window (ICache §5) |
| R+2 | The head fills `AB0` and pops the FTQ |
| R+3 | The walk assembles and queues the first instruction |
| R+4 | The queue drains the first instruction |
| R+5 | Decode receives the registered beat |

In five-stage mode S1 inserts at N. Fetch can request at N+1. A
nominal hit returns at N+2.

The data can qualify at N+3. S5 can confirm and fill at N+4. The walk
can start at N+5. A stall can delay any dependent transfer.

Trace lookup can start beside the N+1 request.
The registered directory result precedes payload selection.
S3 and S4 corrections cancel incompatible spans before transfer.
At N+4 a ready trace prefix can take the S5 stamp instead of an ordinary fill.
A later confirmation or access result delays the affected transfer.

On a trace run, the N+1 request can omit data.
A check miss at N+2 then needs the ordinary data request of §4.4a.
That request must drain through the ledger before an ordinary fill.
No fixed response delay applies to a reissue.

For a later response the fill waits until at least the next
cycle after that response. A non-head entry also waits for
all older entries. A miss can delay assembly without a
fixed bound. Requests can continue while slots remain free.

Commit and Decode signals reach Fetch one cycle after issue.
Cleanup precedes any drain for the affected thread (§4.10).
A return to `Running` permits a walk only with a usable stage.
BACv2 §7.3 defines prediction restart. Cursor re-arm, request,
response and fill precede assembly on the redirected path.

Normal assembly runs in FT order. BACv2 writes FTs to the FTQ. The
cursor presents FTs. The requester records each accepted FT token. The requester requests each window and
consumes the accepted prefix.

Each response marks
its entry. Each fill moves bytes and stamp. The fills pop
the head FTs. The walk seats and assembles. The drain gives the
instructions to Decode in a later cycle.

A miss flow stalls assembly only. The walk writes no status. The
requester asks for later FTs. A free slot bounds each request. An
outstanding transaction blocks a second request for its own FT.

Another thread can assemble meanwhile. The response marks its entry.
A fault-free head response wakes the walk. The fill waits for
confirmation and a free stage. The walk assembles after the fill.

§4.7 defines detection and prediction for a control miss.
BACv2 §5.2 defines the redirect.

§4.11 defines fault acceptance and drain.

A registered presentation retains its reservation until
acceptance or cleanup. The requester never consumes the
same presentation twice. §4.3 and §4.4 define independent
request and fill grants.

## 6. Prohibitions

Frontend §5 states the frontend prohibitions. The stamp names the
confirmed BB row.

No cached FTQ head exists in Fetch. Only fill and its validation read the final head view.
No assembly PC exists. The ledger resume granule is independent of the assembly pointer.

No active stage index exists. No merge register exists. No FT carry buffer
exists. Only the two stages supply the walk.

No demand requester exists in the walk. No second request source
exists. No coverage lookup exists in the ledger. No address
signature test exists. No stop-and-jump exists at a terminal.

No Fetch correction exists outside §4.6 and §4.7. No
target check exists in pre-decode. No drain-stall flag exists.
No decode-stall flag exists.

No wait state holds a thread for the FTQ. No wait state holds a
thread for translation. No wait state holds a thread for a cache
response. A stalled walk writes no status. No `k_cnt` field
exists on the instruction. No line-shaped path exists in Fetch.
