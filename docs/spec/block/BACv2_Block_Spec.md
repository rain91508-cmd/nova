# BACv2 — Branch Address Calculation Block Specification

All statements in this file are requirements. Words in the prose of this
file have the meanings in the project dictionary. Notation — tuples,
formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Interfaces. 4. State.
5. Tick and Signal Checking. 6. FT Generation. 7. Timing.
8. Flows and Control States. 9. Prohibitions.

BACv2 makes FTs ahead of Fetch. BACv2 selects the terminal of each FT.
BACv2 steers the next FT from each prediction. BACv2 redirects the next
FT after each squash. Frontend §3 gives the decomposition.

Frontend §4 gives the shared flows.

## 0. Concepts and Invariants (normative)

The dictionary defines FT, terminal, member, and leading member. The
dictionary defines ending FT, BB, BB row, and window. The dictionary
defines checkpoint, history image, steer, and demote. This section
states the BACv2 invariants for those concepts. This section does not
restate the dictionary definitions.

One FT lies in at most one window. One BB has exactly one ending FT.
Every FT of one BB stamps the same BB row index. Branch-less FTs stamp
the row index too. Duplicate row indices across one BB are correct.

An FT with one member or more ends its BB. An FT with only not-taken
members still ends its BB. That FT ends at the window edge.
`ftq_is_branch` means this FT ends the BB. The field does not mean this
FT contains a branch.

The terminal facts stand in `ftq_term_kind` and `ftq_term_slot`.

The exit test is `is_exit = pc + inst_size >= end_pc`. The test names
the instruction at the exclusive FT end. A member FT ends at `l2b + 2`
for its last member. A fall-through FT ends at the window edge. The
window edge is not always an instruction boundary.

Fetch learns the exit instruction kind from pre-decode. That kind does
not depend on BTB residency.

All branches of one BB use one history image. The image is the GHR value
at the first BB cycle. A retained BB row keeps that image in its
checkpoint. Each consumer of a retained row reads the checkpoint image.
No consumer reads the live GHR for a retained row.

BPredUnitv2 owns the checkpoint and the training mechanism.

A squash anchor is the flush point of the squash. The anchor names the
BB row of the causing instruction. The anchor never names the live
in-flight row. §3.6 states the anchor contract in full.

### 0.1 Last-2-byte addressing

The BTB uses the last 2-byte address of each branch. The BTB does not
use the branch start address. Index, tag, allocation, and installation
all use that address.

```
l2b(pc, inst_size) = (pc + sz - 1) & ~1
sz = 4 if inst_size else 2
l2b(pc, inst_size) = pc + sz - 2
```

The record `offset` is the last-2-byte window granule. The offset
formula is `offset = (l2b - window_base) >> 1`. The inverse formula is
`l2b = window_base + 2*offset`. BACv2 does not recover a branch start
from a record. Decode recovers a start from instruction bytes.

Decode never recovers a start from a BTB field.

An FT end from a record is `window_base + 2*offset + 2`. The formula
serves every branch class. The formula serves both instruction sizes.
The FT end needs no `inst_size` value. The end therefore agrees with the
record address.

All predictor keys use the last-2-byte address. All counter indices use
the last-2-byte address. Direction training uses that address. Gshare
and conditional predictor lookups use that address. BTB indexing and
tagging use that address.

A start-address key is a different key. BPredUnitv2 owns the predictor
lookup and training mechanisms.

The member bitmap uses absolute window granules. Bit `i` names a member
at byte offset `2i`. The address at bit `i` is a last-2-byte address. A
16-bit member starts at byte offset `2i`. A 32-bit member starts at byte
offset `2i - 2`.

The bitmap encoding equals the BB row bitmap encoding. No conversion
stands between the two encodings. Leading members below an offset push a
zero direction. The ending FT predict cycle writes the row bitmap.
BPredUnitv2 owns that row bitmap write.

The members of an FT are exact by address range. A record is a member
when its address is in range. The range is `[start_pc, window_base +
FT_SIZE)`. One window read therefore names the complete member set. A
branch with bytes outside the window has no exception.

The branch belongs to the FT with its last-2-byte address.

An FT can begin on instruction tail bytes. A 32-bit instruction can
cross a fall-through window edge. BACv2 emits byte ranges only. BACv2
has no instruction byte access. BACv2 does not decide instruction
boundaries.

Fetch and Decode own instruction assembly across the edge. Fetch assigns
the instruction start from the bytes. Fetch attaches the row index of
the key-owning FT. Fetch does not derive the index from the head-byte
FT. The two FTs share the index under §3.1.

A predicted-taken non-control instruction is a control miss. Decode
corrects a control miss with a squash. The correction path is the same
after a straddle. Fetch does not compare a prediction with pre-decode.
Fetch does not correct a prediction.

Frontend §0 states the correction sources.

A 32-bit branch can straddle a window edge. Two FTs then fetch that
branch. The second FT predicts that branch. The second FT range is the
2-byte branch tail. The straddle costs one extra FT.

The straddle costs one extra predict access. The straddle costs one
extra row read. The successor FT reads the same row again.

A straddle does not change the member vectors. Termination decides the
BB member placement. One BB never has members in two FTs. A straddling
branch is granule 0 of its ending FT. The branch is the only member of
that BB.

BPredUnitv2 writes the row bitmaps by full overwrite.

BACv2 needs no instruction bytes for an FT boundary. The record offset
states the branch end granule. Arithmetic alone gives the FT boundary.
The BTB therefore controls history row allocation. An FT can end at the
first control transfer.

BACv2 needs no pre-decode for that end.

This section fixes the address of each record. This section does not fix
BTB capacity accounting. BTBv2 owns slot consumption and the shared
pool. A slot consumption change is a separate spec decision.

### 0.2 Squash, release, and commit invariants

A squash frees a BB row and its checkpoint together. Both truncations
use the same anchor. Neither pool outlives the other pool. The same
squash corrects RAS and IndirectPred. BPredUnitv2 owns the row and
checkpoint truncations.

Commit names the BB row of each committed branch. The release walk frees
head rows before the named row. The named row stays live under commit. A
BB row frees at the commit of its BB end. Frontend §4.3 states the
shared release flow.

BPredUnitv2 owns the release walk and its rate bound.

No end-of-BB discriminator exists. No ROB entry bit names a BB end for
release. No commit interface bit names a BB end. No predictor update bit
names a BB end. No fetch mark names a BB end.

No commit mark names a BB end. No mispredict mark names a BB end.
Release uses row index disagreement only.

Every ROB commit carries a valid BB row index. Each commit carries the
row index of its instruction. The producer of each commit event owns
that obligation. A commit event never carries an absent row index.
§5.6 states the BACv2 commit trigger.

A row index alone is a pool slot. Slot magnitude is never an age test.
The history list order gives row age. Reachability from the history head
gives row liveness. A reachable row is a live row.

An unreachable row is not a live row. The commit check tests liveness of
the named row. The check runs for each commit event. The check does not
prove instruction identity. A live but wrong row passes the liveness
check.

Identity stays a producer obligation. No identity token stands on the
commit interface. BPredUnitv2 owns the history list and reachability.

## 1. Scope and Role

BACv2 owns FT generation and terminal selection. BACv2 owns the next FT
start address for each thread. BACv2 asks BPredUnitv2 for one prediction
for each FT. BACv2 writes each accepted FT to the FTQ. BACv2 receives
squash signals from Commit and Decode.

BACv2 sends each squash request to BPredUnitv2. BACv2 sends commit
events to BPredUnitv2. BACv2 meters resolve training into BPredUnitv2.

BACv2 holds no predictor state. BACv2 holds no BTB records. BACv2 holds
no BB row state. BACv2 carries a row index on each FTQ insert. BACv2
never maintains that row index.

BACv2 holds no physical register mapping. All BACv2 work uses
architectural names only.

Fetch does not ask BACv2 for a prediction. Fetch reads the prediction
from the FT. Decode detects an early mispredict. Commit detects a late
mispredict. Each correction reaches BACv2 as a squash.

Frontend §4.2 states the shared squash flow.

Decoupled mode is the frontend contract. BACv2 runs ahead of Fetch.
Prediction stays off the Fetch critical path. The FTQ decouples BACv2
from Fetch. Frontend §1 states the frontend boundary.

## 2. Parameters and Configuration

Frontend §2 gives the shared frontend parameters. Each default below is
the source default. Each range below is the configuration space. This
section gives the BACv2 local parameters. BPredUnitv2 owns predictor
geometry and transport parameters.

| Parameter | Default | Meaning |
|---|---|---|
| `FT_SIZE` | 32 | Window bytes and maximum FT bytes |
| `minInstSize` | 2 | Smallest instruction size in bytes |
| `cfg_ft_max_branches` | 16 | Maximum members in one FT |
| `maxFTPerCycle` | 1 | Maximum FTs made in one cycle |
| `maxTakenPredPerCycle` | 1 | Maximum taken predictions in one cycle |
| `FTQEntries` | 8 | Total FTQ entries across threads |
| `MaxThreads` | 1 | Maximum hardware threads, a power of 2 |
| `BBRowIdxWidth` | `log2(BBRowDepth)` | Width of a BB row index |
| `L2Enable` | false | Multi-cycle predictor transport enable |
| `predict_latency` | 2 | Multi-cycle prediction latency in cycles |

`FT_SIZE` is a derived value. The derivation is `next_pow2(MaxWidth*4)`.
The default derivation gives 32 bytes. A window never exceeds one cache
block. The bound is `FT_SIZE <= cfg_cache_blk_size`.

The granule count is `FT_SIZE / minInstSize`. The default granule count
is 16.

The member cap is structural. The cap equals `FT_SIZE / minInstSize`. A
window holds at most 16 granules at default geometry. The member count
never exceeds the cap. No over-cap truncation case exists.

A lower cap value is not a supported configuration. §6.1 states
the generation consequence.

One `maxFTPerCycle` value serves all configurations. The value is 1. No
configuration makes more than one FT in a cycle. One FT has at most one
terminal. The taken prediction count is therefore at most 1.

Frontend §2 states the same shared bound.

The multi-cycle configuration sets `L2Enable`. The TAGE configuration
sets `L2Enable` too. The TAGE configuration uses `predict_latency` 4.
The TAGE in-flight bound is 4. No other latency value is valid for TAGE.

BPredUnitv2 rejects another TAGE latency value. BACv2 couples to the
transport through `ready` only. §6.2 states the multi-cycle
generation rules.

Per-thread state exists for each thread index. The train buffer depth
has one formula. The depth is `IssueWidth_Branch * CPredTrainBufDepth`.
The default depth is 4 entries for each thread. §5.3 states the
train buffer rules.

## 3. Interfaces

### 3.1 FTQ insert

BACv2 sends `ftq_insert(FTQInsertReq)` to the FTQ. The insert is
registered. The insert latency is 1 cycle. BACv2 inserts at most one FT
in one cycle. §6.1 states the insert order and refusal rule.

| Field | Width | Meaning |
|---|---|---|
| `ftq_entry_valid` | 1 | An FT insert occurs in this cycle |
| `ftq_tid` | `ThreadIdWidth` | Thread index of the FT |
| `ftq_start_pc` | `AddrWidth` | FT start address |
| `ftq_end_pc` | `AddrWidth` | Exclusive FT end address |
| `ftq_window_base` | `AddrWidth` | Aligned window base of the FT |
| `ftq_pred_target` | `AddrWidth` | Predicted target of the terminal |
| `ftq_is_branch` | 1 | This FT ends the BB |
| `ftq_term_kind` | 2 | FT end kind |
| `ftq_term_slot` | 4 | Last FT granule in window granules |
| `ftq_bb_idx` | `BBRowIdxWidth` | BB row index of the FT |
| `ftq_slots_valid` | 16 | Member bitmap in absolute granules |

The FT start equals the held `bacPC` value. The window base is
`align_down(start_pc, FT_SIZE)`. Downstream blocks need no `FT_SIZE`
value. The carried window base serves downstream address math.

A record end gives `ftq_end_pc` by one formula. The formula is
`window_base + 2*offset + 2`. The offset is the absolute window granule.
A fall-through FT ends at `window_base + FT_SIZE`. No third end address
form exists.

§0.1 states the address convention.

A zero `ftq_pred_target` means no terminal. `ftq_term_kind` is
`NO_TERMINAL` or `TAKEN`. `TAKEN` means the granule at `ftq_term_slot`
is taken. `TAKEN` requires a non-zero `ftq_pred_target`. BACv2 demotes a
taken terminal with no target.

§6.1 states the demote step. The target field is payload for
Fetch. Fetch does not use the target as a decision input.

The term granule formula is exact. The formula is `(ftq_end_pc -
ftq_window_base) / 2 - 1`. A taken FT ends at its terminal address plus
2. An all-not-taken FT ends at the window edge. Both end laws place the
last granule by that formula.

The row index comes from `predict_ft`. Every FT of one BB carries the
same index. The index is never a per-FT value. A branch-less FT carries
the open row index. No inheritance mechanism stands in BACv2.

The FTQ head row index names no unique row. No squash anchor comes from
the FTQ head.

Bit `i` of `ftq_slots_valid` names one member. The member address is
`window_base + 2i`. That address is a last-2-byte address. A bit can
name a member from the previous FT bytes. §0.1 states the
straddle ownership rule.

Member `i` of the request sets one bit. The bit index is
`records[i].offset`. The bit index is not the request index `i`. BACv2
clears bits with an address below `start_pc`. Leading members need no
per-granule type field.

Leading members need no per-granule prediction field. Terminal facts
stand in the FT level fields. Absolute indexing serves the row bitmap
prefix count. Two FTs can share one window after a straddle. Each row
marks only its own members.

History validity is implicit at insert. No history valid field stands on
the insert. The FTQ pop is unconditional. FTQ owns the queue entry and
pop mechanisms.

### 3.2 FTQ control and status

BACv2 sends `ftq_squash(tid)` to the FTQ. The call clears every queued
FT of the thread. The call carries no PC. A full clear is correct for a
redirect. BACv2 sends `ftq_reset_state(tid)` at reset.

§5.7 states the reset sequence.

The FTQ returns `ftq_full[tid]` to BACv2. The FTQ returns
`ftq_ready[tid]` to BACv2. A true `ftq_ready` value means status is
valid. Status validity gates FT generation. §5.2 states the
status legs.

No squash anchor comes from the status port. The status port carries
full and ready only. No head-derived anchor is valid. No oldest-derived
anchor is valid. FT entries leave at fetch.

BB rows free at commit. An oldest FT row can name a near-tail row. That
row can have an empty younger set. No fallback anchor comes from the
FTQ.

One FTQ read exception exists. The covering query is that exception.
§3.4 gives the covering query port. §5.2 gives the
covering query use.

### 3.3 Backward control inputs

Commit and Decode signals arrive in `tick_req`. The bundle inputs are
registered. Each thread has its own commit and decode fields. The
training presentation array is machine-wide. §5.3 states the
training intake rules.

| Signal | Width | Meaning |
|---|---|---|
| `bc_commit_squash[tid]` | 1 | Commit squash for mispredict or trap |
| `bc_commit_pc[tid]` | `AddrWidth` | Corrected PC from Commit |
| `bc_mispredict_inst[tid]` | 1 | A corrective payload is present |
| `bc_bb_idx[tid]` | `BBRowIdxWidth` | Row of the squashing instruction |
| `bc_commit_bb_idx[tid]` | `BBRowIdxWidth` | Row of the retiring instruction |
| `bc_serialize_after_squash[tid]` | 1 | Serialize-after level from Commit |
| `train_presentation` | `IssueWidth_Branch` entries | Resolve training presentations |
| `bc_train_companion[tid]` | `BranchResolve` or none | Companion resolve on a squash beat |

A present `bc_mispredict_inst` selects squash type 1. An absent value
selects squash type 0. Type 1 is a corrective squash. Type 0 is a trap
or simple squash. `bc_bb_idx` anchors both commit squash types.

Commit latches `bc_bb_idx` at squash set. §3.6 states the anchor
contract.

`bc_commit_bb_idx` serves the commit walk only. The field never anchors
a squash. The field names the commit head row. That row can sit at the
history list tail. The causing instruction row can be older.

§5.6 states the commit trigger use.

The corrective payload fields ride the bundle. The fields are
`bc_branch_taken` and `bc_target`. The fields are `bc_pc` and
`bc_br_type`. The fields are `bc_inst_size` and `bc_is_uncond`. BACv2
forwards the payload to `squash_req`.

`bc_inst_size` is a raw byte count on the bundle. `inst_size` is a 0 or
1 value on `squash_req`. Conversion occurs at that one boundary. No
`bc_is_call` field exists. Call identity comes from `branch_type`.

The values are `CallDirect` and `CallIndirect`. No consumer reads a
hardcoded call bit. No `bc_k_cnt` field exists. BPredUnitv2 derives the
count from the row bitmap. BACv2 neither computes nor carries that
count.

No count field stands on any BACv2 port.

The serialize-after signal is a level. The level is high in
`SquashAfterPending`. The level rides the commit squash beat. The level
is not a separate event. BACv2 does not queue the level.

The level alone redirects nothing. The level gates the BTB flush pulse.
§5.5 states the flush pulse rule.

Each presentation entry has three fields. The fields are `valid`, `tid`,
and `resolve`. An occupied entry carries its owner thread index. An
occupied entry carries one `BranchResolve`. The branch units are shared
across threads.

The presentation width is machine-wide. Commit arbitrates presentations
from thread backlogs. Commit uses round-robin arbitration for the array.
BACv2 takes entries for its thread in array order.

A companion resolve rides a squash beat. The companion is valid on a
commit squash beat. The corrective arm carries a companion. The fence
bulk arm carries a companion too. A companion in `SquashAfterPending`
rides the fence beat.

BACv2 receives the companion at the squash leg. The companion never
enters the presentation array. The companion never enters the train
buffer. §5.3 states the companion lifecycle.

Decode sends one squash bundle to BACv2. The bundle is `dec_bpu_squash`.
The bundle carries `tid` and `next_pc`. The bundle carries
`branch_mispredict` and `bb_idx`. The bundle carries the corrective
payload fields.

Decode correction is a type mismatch correction. §5.2 states the
decode squash leg. No BTB-miss squash bundle exists.

The bundle carries `bc_committed_pc`. No BACv2 code reads that field.
The field is not a reload path. Thread start uses `clear_states(tid,
committed_pc)`. Committed PC reload uses the same accessor.

§5.7 states the reset and reload rules. BACv2 does not read a
drain stall signal. No drain leg stands in the priority chain. Squash
and flush paths truncate the FTQ.

### 3.4 Predictor and covering ports

BACv2 and BPredUnitv2 exchange one call pair for each FT. The calls are
same-tick callee calls in one-cycle mode. §6.2 states the
multi-cycle transport form.

| Port | Direction | Meaning |
|---|---|---|
| `btb_window_req` | BACv2 to BTBv2 | One window read for one FT |
| `predict_ft` | BACv2 to BPredUnitv2 | One prediction for one FT |
| `update_req` | BACv2 to BPredUnitv2 | One commit event |
| `squash_req` | BACv2 to BPredUnitv2 | One squash request |
| `resolve_req` | BACv2 to BPredUnitv2 | One resolve training event |
| `train_filter_query` | BACv2 to BPredUnitv2 | Training work query |
| `released_rows_tid` | BACv2 pull | Freed row set for one thread |
| `resolve_rdy_tid` | BACv2 pull | Resolve readiness for one thread |
| `ftq_bb_idx_covering` | BACv2 to FTQ | Covering FT row query |
| `bpu_void_inflight` | BACv2 to BPredUnitv2 | Void one in-flight window |
| `bpu_notify_ftq_full` | BACv2 to BPredUnitv2 | FTQ full level notice |
| `bpu_retry_pending` | BACv2 pull | Retry notice pull |
| `btb_flush_req` | BACv2 to BTBv2 | Serialize-after flush pulse |

The window request is `BTBWindowReq{start_pc, tid}`. The response is
`BTBWindowResp{window_base, records, count}`. The response holds at most
16 records. BACv2 makes exactly one window read for each FT. The
response holds raw window records.

BACv2 filters the records for the FT. Readiness means an MRU entry is
free. That readiness is structurally true. BTBv2 owns the window storage
mechanism.

The predict request is `BPUPredictFTReq`. The predict response is
`BPUPredictFTResp`. BACv2 calls `predict_ft` once for each FT. BACv2
calls the port for a zero member count too. The call allocates a BB row
at a BB start.

A `hist_full` response rejects the prediction. A reject has no side
effect. §6.1 states the reject protocol. BPredUnitv2 owns the
predict response fields.

The update request is `update_req{valid, tid, bb_idx}`. Train fields can
ride the request in commit mode. Readiness means a train entry is free
in commit mode. Readiness is true outside commit mode. §5.6
states the commit trigger rule.

The squash request carries type, thread, and row index. The request
carries `pc`, `target`, and `taken`. The request carries `br_type` and
`inst_size`. The request carries `is_call` and `is_uncond`. The response
is `squash_resp{valid, bb_idx}`.

One port serves type 0 and type 1. At most one squash is outstanding for
each thread. A false readiness value means retry. BACv2 never drops a
squash request. §5.4 states the merge and retry rules.

The resolve request is `resolve_req(BranchResolve)`. One call carries
one resolved branch. The payload carries `bc_resolve_bb_idx`. That
anchor field is mandatory. The payload carries actual direction and
target.

The payload carries actual branch type. BACv2 checks readiness before
each call. A full resolve entry fails the run. BACv2 never drops a
resolve silently. §5.3 states the metering rules.

The filter query takes one `BranchResolve`. The response names three
owed work kinds. The kinds are counter write and install. The third kind
is TAGE work. The query reads the live row of the resolve.

The query is a pure read. BACv2 calls the query at presentation. BACv2
calls the query at companion receipt. BPredUnitv2 reapplies the
predicate at drain. That reapplication is authoritative.

§5.3 states the filter decision rules.

The released rows pull takes one thread index. The pull returns freed
row indices for that thread. The return set covers rows since the last
pull. The pull clears the record after the return. The record is held
state in BPredUnitv2.

An unconsumed record survives across cycles. BACv2 pulls at the head of
training intake. The pull precedes the train buffer drain. §5.3
states the invalidation rule.

The resolve readiness pull takes one thread index. A true value means
the thread skid is free. The skid depth is 1 for each thread. One thread
skid never blocks another thread. §5.3 states the drain gate.

The covering query takes a thread index and a PC. The query returns a
row index or none. The row comes from the queued FT with the PC. The FT
range test is `start_pc <= pc < end_pc`. None means no FT covers the PC.

None also means the queue is empty. None also means the covering row is
absent. The query walks at most `FTQEntries` entries. The walk starts at
the FTQ committed head. The first match wins.

The covering row and flush set therefore agree. The hardware form is an
8-entry range compare. §5.2 states the anchor cascade use.

The void call drops one in-flight window entry. BACv2 calls the port
after a window discard. The call crosses a connected port pair. The call
is not a direct child call. §6.2 states the void and retry path.

The FTQ full notice carries a thread and a level. BACv2 drives the
notice at the tick top. BACv2 drives the notice in multi-cycle mode
only. No notice call occurs with `L2Enable` false. BPredUnitv2 gates
finalize progress with the level.

The retry pull returns an entry or none. An entry carries `in_flight_id`
and `window_base`. BACv2 pulls the notice at the tick top. The pull
precedes FT generation. A BPU level from one pass is readable next
cycle.

The pull therefore precedes that cycle window issue. One committed PC
reset can supersede the notice. §6.2 states the retry count
rule.

The flush request is `BTBFlushReq{valid}`. One pulse serves one
serialize-after redirect. Readiness is the AND across BTB levels. A
false value means a flush is already buffered. That buffered pulse
flushes the same global array.

§5.5 states the flush timing.

### 3.5 Other ports

The `tick_req_ifc` bundle carries the tick inputs. The bundle carries
control and status signals. The bundle carries backward control signals.
`deactivate_thread_ifc` deactivates one thread.
`bpu_drain_complete(tid)` reports quiescence.

`clear_states(tid, committed_pc)` resets one thread. `set_pc` sets one
thread PC. §5.7 states the clear effects. No `updatepc` port
exists. No pre-decode update port exists.

No last valid row query port exists.

### 3.6 Anchor contract

`squash_req.bb_idx` names the flush point row. The row belongs to the
causing instruction. The row never names the live in-flight row.
The row never names `BPU.cur_bb_idx`. The row
never names an FTQ head row. The row never names an FTQ oldest row.

A commit squash never anchors at `bc_commit_bb_idx`. The covering query
is the sole FTQ read exception. That query returns the containing FT
row. That row is not a head row. That row is not an oldest row.

Commit origin anchors at `bc_bb_idx`. Type 1 uses the latch directly.
Type 0 uses the latch only. Commit type 0 has no covering step. An
absent latch value fails the run.

An unreachable latch value fails the run.

Decode origin anchors at `dec_bpu_bb_idx`. Type 1 uses the stamped row
directly. Type 0 uses the cascade in §5.2. The cascade tries the
stamped row first. The cascade tries the covering row second.

Failure of both steps fails the run. No third cascade step exists.

BACv2 validates every squash anchor. An absent value fails the run. A
negative value fails the run. An unreachable value fails the run. The
failure names the origin stage.

No valid-zero escape exists. No repair-only mode exists. A stage with a
truncation duty names a row. A row index names an FT row. A non-control
exit therefore supplies a row.

A stage with no row owes no truncation. That stage does not issue a
squash. A newest row anchor frees an empty set. That anchor strands rows
from the flush. BACv2 never substitutes a newest row anchor.

## 4. State

| State | Width | Meaning |
|---|---|---|
| `bacPC[tid]` | `AddrWidth` | Next FT start address |
| `bacStatus[tid]` | 2 | Thread control state |
| `pending_squash[tid]` | entry or none | Oldest un-issued squash |
| `issued_tick[tid]` | 1 | Squash issue budget for the tick |
| `_num_taken` | 1 | Taken budget for the tick |
| train buffer[tid] | 4 entries at default | Resolve training buffer |
| companion hold[tid] | entry or none | Companion resolve hold |
| `lookaheadPC[tid]` | `AddrWidth` | Speculative FT address |
| `windows_in_flight[tid]` | count | Accepted un-inserted windows |
| `consumed_record[tid]` | record or none | Last consumed finalized record |
| `retry_consumes` | count | Consumed retry notices |
| `retry_superseded` | count | Superseded retry notices |
| `_void_tick[tid]` | 1 | Void mark for the tick |

`bacPC` advances by FT generation. A commit squash redirects `bacPC`. A
decode squash redirects `bacPC`. §6.1 states the advance rule.
§5.2 states the redirect legs.

`bacStatus` has four values. The values are `Idle` and `Running`. The
values are `Squashing` and `FTQFull`. A predict reject is not a state.
§8.3 states the control state rules.

`pending_squash` is register state. The entry holds anchor and squash
type. The entry holds payload and redirect PC. The entry holds source as
commit or decode. The entry holds the oldest un-issued squash.

The entry is the same-origin winner while occupied. A commit event can
replace an un-issued decode event. A decode event never replaces a
commit event. The entry survives back-pressured ticks. A same-cycle
hand-off buffer cannot hold the entry.

A per-tick local cannot hold the entry. Either form can drop the squash.
The entry clears at squash issue. §5.7 states the other clear
events. Each tick seeds the next value from the state value.

A reset clear flag suppresses that seed.

`issued_tick` is a per-tick local. The budget sets at the one squash
issue. The budget clears at each tick top. The budget is an explicit
flag. Slot occupancy never derives the budget.

§5.4 states the budget reason.

`_num_taken` is a per-tick local wire. The value seeds to 0 at each tick
top. The value stays in the range 0 to 1. One FT in one cycle gives that
bound. The value is not a register.

The train buffer is per thread. The companion hold has one entry for
each thread. The hold keys to the pending squash lifecycle. §5.3
states both lifecycles.

Multi-cycle state is dark in one-cycle mode. Dark values are zero or
none. `lookaheadPC` is the speculative FT address. Provisional responses
advance `lookaheadPC`. A retry restores `lookaheadPC` to `bacPC`.

One-cycle mode asserts equality at generation. Multi-cycle divergence
needs an in-flight window. A split with no window fails the run. A split
means a lost consume or PC skew. Committed `bacPC` advances on finalized
records only.

No provisional value enters `bacPC`.

`windows_in_flight` counts accepted windows. A provisional accept
increments the count. A finalized consume decrements the count. A retry
zeroes the count. A void zeroes the count.

A residue strands the equality assert. The count has an in-flight bound.
Excess over the bound fails the run. Excess is not a stall.

`consumed_record` holds the last finalized record. The record marks a
skid entry as consumed. The consume leg does not insert that record
again. A new finalized record overwrites the entry.

The retry counts form one count set. Each retry notice is consumed or
superseded. §6.2 states the count equation. `_void_tick` marks a
void in the tick. A reset or squash sets the mark.

The retry leg reads the mark in that tick. The mark clears at each tick
top.

No BTB scan state lives in BACv2. No predictor state lives in BACv2. No
BB row state lives in BACv2. Transport bookkeeping is the sole
exception. That bookkeeping holds no row identity.

BPredUnitv2 owns row and checkpoint state.

## 5. Tick and Signal Checking

### 5.1 Tick order

BACv2 checks signals for each active thread. BACv2 then generates at
most one FT for the thread. Generation runs only in `Running` state.
BACv2 then updates the global active state. The global values are
`Active` and `Inactive`.

```
tick():
  for each active tid:
    checkSignalsAndUpdate(tid)
    if bacStatus == Running: generateFetchTarget(tid)
  updateBACStatus()
```

Leg numbers are labels. Leg numbers are not an execution sequence. The
execution order below is normative. Unused leg numbers stay unused. No
new leg reuses an unused number.

Phase names differ from leg numbers. §7.1 gives the phase names.
A phase is not a priority leg. Multi-cycle steps use words, not leg
numbers.

### 5.2 Priority chain

Resolve training intake runs first. Intake runs above every row
truncation leg. §5.3 states the intake order. The chain then runs
in the order below.

```
resolve intake
P8   Squashing to Running, before the chain
P0a  pending squash retry
P2   commit event update_req
P1   commit squash
P3a  decode squash
P6   not ftq_ready to Idle
P7   not ftq_full and FTQFull to Running
P9   ftq_full to FTQFull
P10  Idle and ready to Running
deactivate
multi-cycle finalize consume and retry consume
generation
```

P8 moves `Squashing` to `Running`. P8 runs before the chain. A later P8
can undo a same-cycle P1 squash set. That undo can restore generation in
the squash cycle. P8 therefore precedes P1 and P3a.

P8 requires an empty pending squash entry. An un-issued squash holds
`Squashing` state. Generation cannot run through that squash.

P0a retries a pending `squash_req`. The retry runs before the chain. The
retained retry owns the one outstanding squash. A landed retry restores
`Running` next cycle. P8 makes that restore.

The restore does not occur in the landing cycle.

P2 runs on a valid `bc_commit_bb_idx`. P2 sends `update_req` with that
row index. P2 is unconditional. P2 is non-exclusive. P2 falls through to
P1.

P2 runs above P1. A commit event can arrive on a squash cycle. P1 must
not drop that commit event. A later commit names a different row. That
later commit frees the earlier row.

Suppression on the squash cycle strands the row. No not-P1 guard stands
on P2. §5.6 states the update readiness rule.

P1 runs on `bc_commit_squash`. P1 sends `ftq_squash` for the thread. P1
sets `bacPC` to `bc_commit_pc`. P1 sets status to `Squashing`. A
mispredict payload selects type 1.

Type 1 sends the full corrective payload. No mispredict payload selects
type 0. Type 0 sends the row index and PC. P1 anchors at `bc_bb_idx`. P1
never anchors at `bc_commit_bb_idx`.

Commit type 0 has no covering step. The latch names a live row or the
run fails. §3.6 states the validation rule. P1 ends the chain for
the cycle. The P1 squash cancels generation.

P3a runs only when P1 does not run. A serialize-after level rides the P1
beat. §5.5 states the flush pulse on that beat.

P3a runs on a decode squash. P3a sends `ftq_squash` for the thread. P3a
sets `bacPC` to the decode next PC. P3a sets status to `Squashing`. Type
1 anchors at `dec_bpu_bb_idx` directly.

Type 0 uses the cascade below. The cascade order is normative.

1. The stamped row `dec_bpu_bb_idx` serves first.
Fetch stamps that row as `fd_inst_bb_idx`.
The row names the FT of the correcting branch.
The step requires a live row.
2. The covering row serves second.
The query is `ftq_bb_idx_covering(dec_bpu_pc)`.
The row names the FT with the branch PC.
The step requires a live row.
3. Failure of both steps fails the run.
No oldest row fallback exists.
Fetch is not an anchor source.
Decode P3a is the sole decode source.

P6 moves the thread to `Idle`. The condition is a false `ftq_ready`
value. P7 moves `FTQFull` to `Running`. The condition is a false
`ftq_full` value. P9 moves the thread to `FTQFull`.

The condition is a true `ftq_full` value. P10 moves `Idle` to `Running`.
The condition is a true `ftq_ready` value. Deactivate runs after the
status legs. Multi-cycle consume legs run after deactivate.

Generation runs after every chain leg. §6.2 states the consume
legs.

The status write is a priority encoder. No retry state exists. The state
encoding stays at four values. A back-pressured squash holds its status.
P8 requires an empty pending entry.

That gate holds `Squashing` across retry cycles. §7.3 states the
redirect latencies.

A P1 squash cancels the cycle prediction. A P3a squash cancels the cycle
prediction. Each leg sets `Squashing` before generation. The generation
state test is then false. No separate cancel mechanism exists.

The first redirect FT forms next cycle. That FT starts at the corrected
PC.

### 5.3 Resolve training intake

Training intake runs above row truncation legs. A branch train sees its
anchor row alive. A branch train sees its history image alive. Status
never defers training intake. Status never drops training intake.

Intake runs in `Squashing` state too. A resolve is not a redirect.
Suppression in `Squashing` loses ordinary training.

The intake order is fixed. The released rows pull runs first. Companion
delivery runs second. Train buffer drain runs third. Presentation intake
runs fourth.

Companion receipt occurs at P1. §5.2 states the P1 leg.

BACv2 pulls released rows at intake start. The pull precedes the buffer
drain. BACv2 removes entries for freed rows. The removal covers train
buffer entries. The removal covers a held companion too.

Each removal counts once in the stale class. A freed row can take a new
allocation. A drain reachability test cannot split the two rows. The
pull is therefore the invalidation mechanism. The drain test is a
backstop only.

A held companion delivers before buffer drain. Delivery requires
per-thread resolve readiness. Delivery occurs in the first drain cycle
after squash. The companion never enters the train buffer. No buffer
drop class reaches the companion.

A released row hit removes the companion. That removal counts in the
stale class. No delivery occurs after that removal.

The train buffer drains one entry each cycle. The drain rate is one for
each thread. The drain target is the BPredUnitv2 skid. The skid depth is
1 for each thread. `resolve_rdy_tid` gates the drain.

The oldest drain entry can name an unreachable row. That entry drops in the stale
class. That drop never raises an error. A release can overtake a
buffered entry. The intake anchor raise does not repeat at drain.

Commit presents training on the shared array. BACv2 takes entries for
the thread in array order. BACv2 validates each resolve anchor at
intake. An absent anchor fails the run. A negative anchor fails the run.

An unreachable anchor fails the run. BACv2 queries the train filter in
parallel. The query reads the live row of the resolve. §3.4
states the query response.

An event can owe no work. No counter write is owed. No install is owed.
No TAGE work is owed. BACv2 drops that event at intake.

The drop counts in the filtered class. BACv2 is a drop site for that
class only. An install-owing event always delivers. Delivery occurs with
a filtered counter write. A TAGE configuration drops no event at the
filter.

TAGE work is always owed in that configuration. The filter is a metering
decision. The filter is not the training decision. BPredUnitv2 reapplies
the predicate at drain. That reapplication decides the training work.

A passing event enters the train buffer. The buffer is per thread.
§2 gives the buffer depth formula. A full buffer can evict one
resident. The victim is the oldest resident by allocation position.

The position field is `bc_resolve_alloc_pos`. Commit stamps that
position at resolve assembly. Arrival order is not age order. The victim
owes a counter write only. That sole work condition is exact.

Mispredict entries are pinned. Install-owing entries are pinned.
TAGE-owing entries are pinned. A pinned entry never takes eviction. An
arrival can displace no resident.

That case needs a full buffer. That case needs all residents pinned.
BACv2 then drops the arrival itself. The drop counts in the drop-arrival
class. The arrival class does not change that result.

A dropped mispredict train is a counted loss. A corrective writes no
counter. A corrective installs no record. Resolve training is the sole
training site. A mispredict train is not redundant.

A squash issues in its arrival cycle. The squash never waits on the
train buffer. At squash issue, BACv2 clears younger entries. Younger
means younger than the squash boundary. Each cleared entry counts in the
stale class.

Older entries stay in the buffer. At-boundary entries stay in the
buffer. Those entries drain after the squash.

The training count is exact. The count equation is notation.

```
presented = filtered + drop_oldest + drop_arrival
          + stale + delivered + buffered_now
```

The `buffered_now` term includes the companion hold. Every presented
event stands in one count class. A companion counts as presented once.
§5.3 below states companion receipt.

A companion rides a commit squash beat. BACv2 counts the companion as
presented once. BACv2 queries the train filter at receipt. An
owing-nothing companion counts as filtered. No hold entry forms for that
companion.

One exact configuration gives that result. The predictor has no TAGE.
The branch is conditional. The branch mispredicts as not-taken. The
branch has no BTB record.

Resolve training then writes nothing. The drop is exact, not a loss.
Every other companion enters the hold. The hold has one entry for each
thread. The hold keys to the pending squash lifecycle.

The hold survives back-pressure retries. A successful squash issue flips
the hold state. The new state awaits delivery. Any squash type makes
that flip. The retry leg makes that flip too.

The squash issue test never reads the hold.

### 5.4 Squash merge and retry

Exactly one `squash_req` issues in one cycle. The limit applies for each
thread. One winner takes that issue. A commit event beats a pending
decode event. The commit instruction is older.

The decode event has not issued. The commit event replaces the decode
event. Otherwise, a pending event is the winner. That event is
un-issued. That event is older than same-origin chain events.

Otherwise, the oldest chain event is the winner. Same-cycle order is
commit before decode. The priority chain encodes that order. The chain
never falls through to a second source.

A commit event can arrive after a decode issue. P0a can issue the decode
event in that cycle. BACv2 cannot unsend that BPU event. BACv2 holds the
commit event in the pending entry. The commit redirect applies
immediately.

The commit event issues next cycle. BACv2 never drops that commit event.

Every other squash merges into the winner. Same-cycle sources merge into
the winner. A chain event merges into a pending retry. Same-origin
events fuse into the older squash. A cross-origin commit replaces
un-issued decode.

No merged squash queues as a second issue.

The retained anchor frees a superset. The superset covers the discarded
anchor set. A smaller set strands rows from the discard. A commit
instruction has retired. That instruction is older than decoded
wrong-path work.

The commit anchor is at or before the decode anchor. The commit
truncation set contains the decode set. That order is a stated premise.
The merge path makes no history list comparison.

The issue budget is an explicit flag. BACv2 sets the budget at the one
issue site. BACv2 clears the budget at each tick top. Slot occupancy
never derives the budget. A successful retry empties the pending entry.

The retry runs before the priority chain. Occupancy derivation then sees
a free entry. A later chain source can issue a second squash. The
explicit budget prevents that second issue.

A merged younger corrective does not issue. Its branch is on the wrong
path. That branch never retires on that path. That branch trains after a
correct-path refetch. The checkpoint image stays the training authority.

§0 states the history image rule.

The redirect applies in the winner cycle. The winner sends `ftq_squash`
at once. The winner sets `bacPC` at once. The winner sets status at
once. Those actions have no readiness gate.

Only `squash_req` issue can wait. A false readiness value defers that
issue. The winner retries until issue. BACv2 never discards a winner
squash. A corrective reads its own history image.

A discarded corrective has no reconstruction path. Retry is therefore
mandatory for every source.

### 5.5 Squash handling and BTB flush

One `squash_req` carries anchor and payload. Type 1 carries the
corrective payload. Type 0 carries the simple payload. BPredUnitv2
truncates predictor structures internally. BACv2 never calls a
truncation port directly.

No second bulk squash port exists. §7.3 states the squash
latencies.

A serialize-after level can ride P1. BACv2 then pulses `btb_flush_req`
once. The pulse occurs in the redirect cycle. The pulse joins the
redirect step. The pulse is not later cleanup.

The pulse is global. The pulse flushes both BTB levels. The levels are
L1 and L2. L2 flush applies with L2 enabled. A serialize-after stream
can be stale in either level.

The BTB latches the pulse in the redirect cycle. The flush commits at
the next clock edge. The first post-redirect read sees an empty array. A
redirect cycle read sees committed state. Readiness is the AND across
BTB levels.

A false value means a flush is already buffered. A second thread pulse
can buffer that flush. That pulse flushes the same global array. BACv2
is the sole BTB flush producer. No separate flush port exists.

No flush scheduler exists.

### 5.6 Commit update trigger

P2 sends `update_req` for each retiring event. The request carries the
retiring row index. BPredUnitv2 owns the release decision. BPredUnitv2
owns train-mode event handling. BACv2 keeps no release walk state.

`bc_commit_bb_idx` names the retiring row. Train fields can ride the
event in commit mode. §3.4 states the request form.

BACv2 checks readiness before the call. A refused update loses the
release event. The commit event lasts one cycle. A refusal therefore
fails the run. BACv2 never absorbs a refused update.

§5.2 states the P2 chain position.

### 5.7 Reset, reload, and deactivate

`clear_states(tid, committed_pc)` resets one thread. Status becomes
`Running`. `bacPC` becomes `committed_pc`. The pending squash entry
clears. The companion hold clears with that entry.

BACv2 sends `ftq_reset_state(tid)`. BPredUnitv2 resets separately. That
reset sets the new BB allocation state. That reset clears the current
row index. That reset clears the GHR to 0.

BPredUnitv2 owns those reset values.

`set_pc` clears the pending squash entry. Deactivate clears the pending
squash entry. Each clear precedes a P0a retry. The clear is a same-tick
flag. Tick seeding consumes that flag.

Reset can run before tick seeding. An old squash never reissues on a new
front. No acknowledge pulse state exists. No resteer buffer state
exists.

## 6. FT Generation

### 6.1 One-cycle generation

Generation runs only in `Running` state. BACv2 makes at most one FT in
one cycle. The step order below is normative.

```
if ftq_full[tid]:
    status = FTQFull
    return
wbase = align_down(bacPC, FT_SIZE)
resp = btb_window_req(bacPC, tid)
recs = [r in resp.records | wbase + 2*r.offset >= bacPC]
presp = predict_ft(start=bacPC, wbase, recs, len(recs), tid)
if not presp.valid:
    return
term = presp.terminal_idx
if term >= 0 and presp.pred_target != 0:
    end_pc = wbase + 2*recs[term].offset + 2
    next_pc = presp.pred_target
    is_branch = 1
    term_kind = TAKEN
else:
    end_pc = wbase + FT_SIZE
    next_pc = end_pc
    is_branch = (len(recs) > 0)
    term_kind = NO_TERMINAL
    pred_target = 0
assert ftq_insert.rdy()
ftq_insert(bundle with slots(recs))
bacPC = next_pc
if ftq_full[tid]:
    status = FTQFull
```

The entry test runs first. A full FTQ makes no FT in the cycle. Status
becomes `FTQFull` at the entry test. P7 re-arms generation after full
clears. §5.2 states the P7 leg.

The window read runs second. The record filter uses the last-2-byte
address. A record passes at an address at or after `bacPC`. Equality
names a real member. That member can straddle from the previous FT.

§0.1 states the membership law. BACv2 pre-filters bits below
`start_pc`. §3.1 states the bitmap form.

The predict call runs third. BACv2 calls `predict_ft` for every FT. A
zero member count still takes the call. The member count never exceeds
the cap. No truncation branch stands in generation.

§2 states the structural cap.

A `hist_full` response rejects the predict. BACv2 emits nothing after a
reject. `bacPC` stays unchanged after a reject. Generation ends for the
tick. Status stays `Running` after a reject.

BACv2 retries the identical call next cycle. A fall-through FT never
passes a rejected predict. That FT can continue a BB without allocation.
The allocation can still await a row. §7.4 states the reject
timeline.

A terminal with a target ends the FT. The end is the terminal address
plus 2. The next PC is the predicted target. `ftq_is_branch` is 1 for
that FT. `ftq_term_kind` is `TAKEN` for that FT.

A terminal with no target demotes. BACv2 demotes that terminal at the
FTQ boundary. The demoted FT has no terminal. The demoted FT ends at the
window edge. The next PC is the window edge.

The next PC is never 0 from a demote. `ftq_pred_target` is 0 for that
FT. `ftq_term_kind` is `NO_TERMINAL` for that FT. Frontend §4.1 states
the demote contract.

No terminal also ends at the window edge. That case covers all-not-taken
members. That case covers a branch-less FT. `ftq_is_branch` reports
member presence. A member FT ends its BB at the edge.

A branch-less FT does not end its BB. `ftq_pred_target` is 0 with no
terminal. `ftq_term_kind` is `NO_TERMINAL` with no terminal.

The insert runs after an accepted predict. BACv2 asserts insert
readiness before the call. A refused insert is a lost FT. A refusal
fails the run. BACv2 never drops an accepted FT.

A drop breaks the reject invariant. A drop desynchronizes `bacPC` from
the FT stream. Insert order is predicted program order. The order
applies for each thread.

`bacPC` advances after the insert. The advance covers `[start_pc,
end_pc)` only. A taken terminal steers `bacPC` to the target. A
no-terminal FT steers `bacPC` to the edge. An FT never crosses a window.

The fullness test runs after the insert. The answer includes the
buffered insert. The cycle that fills the FTQ latches `FTQFull`. An
accepted FT always inserts before that test. The fullness value is
post-insert fullness.

Exactly one window read serves one FT. Exactly one predict call serves
one FT. An FT emits only after an accepted prediction. An accepted
prediction always emits its FT. That pair is the formation no-drop rule.

### 6.2 Multi-cycle generation

The one-cycle rules stay normative. This section states the multi-cycle
deltas. `L2Enable` selects the multi-cycle configuration. BPredUnitv2
owns transport messages and finalize law. BACv2 owns the lookahead
address view.

A prediction answer has two parts. An accepted bit arrives first. A
provisional response arrives with that bit. A finalized record arrives
later. Only a finalized record carries a row index.

A provisional response carries no row index. Nothing provisional takes a
row stamp. Nothing provisional takes a release. Nothing provisional
takes a squash anchor.

Provisional responses advance `lookaheadPC`. Finalized records advance
committed `bacPC`. No provisional value enters `bacPC`. Committed status
advances on finalized records only. The FTQ advances on finalized
records only.

Committed history advances on finalized records only. A retry restore is
therefore exact. The restore target is `lookaheadPC` from `bacPC`.

The FTQ insert uses the finalized record form. BACv2 inserts that
`FTQInsertReq` verbatim. §3.1 states the insert fields. A full
FTQ stalls finalize. That stall deasserts `ready` in turn.

Fullness checks at finalize in this mode. §6.1 states the
one-cycle fullness rule.

Short pools stall finalize in this mode. The stall deasserts `ready`.
`ready` is the stall signal. Generation gates on `ready`. The
`hist_full` reject protocol does not apply.

An unfinalized window touches no committed state. No fall-through FT can
pass that window. One-cycle `ready` is always true. One-cycle
backpressure is the `hist_full` reject.

A retry restores `lookaheadPC` to `bacPC`. BACv2 discards younger
in-flight window records. `bacPC` stays untouched by the retry. The FTQ
stays untouched by the retry. Committed history stays untouched by the
retry.

Nothing younger than the retry point has finalized. The restore target
is `bacPC`. The signal `window_base` is not the target. Retries target
the oldest in-flight window only. That rule makes the two windows the
same.

BACv2 validates `window_base` against the front. BACv2 does not act on
`window_base` directly. A same-tick squash supersedes the retry. A
same-tick committed PC reset supersedes the retry. Each superseding
restore reaches further.

BACv2 counts a superseded retry. BACv2 never drops a retry notice
silently.

The retry count is exact. The count equation is notation.

```
retry_total = retry_consumed + retry_superseded
```

A consumed retry rewinds the lookahead front. A superseded retry meets a
further restore. Every retry notice stands in one class. §4
states the retry count state.

A void discards an in-flight window record. BACv2 calls
`bpu_void_inflight` for that window. BPredUnitv2 drops the in-flight
entry. §3.4 states the void port. BACv2 notifies FTQ fullness
each tick.

That notice runs in multi-cycle mode only. §3.4 states the notice
port. BACv2 pulls retry notices before generation. §3.4 states
the pull timing.

Squash law does not change in multi-cycle mode. The anchor names a
finalize-created row. §3.6 states the anchor contract. The tick
phase order keeps its shape. A provisional step issues `predict_req`.

That step consumes an older window response. A finalize step latches
`bacPC` and FTQ insert. A retry step runs before generation. Finalize
can stall across cycles. Enqueue latency is a floor in this mode.

§7.2 states the one-cycle latency.

BACv2 owns one speculative address view. That view is `lookaheadPC`.
Direction history belongs to the predictor. Path history belongs to the
predictor. RAS top state belongs to the predictor.

Indirect history belongs to the predictor. Row allocation state is
finalize-domain state. Current row state is finalize-domain state.
BPredUnitv2 owns those finalize-domain values.

## 7. Timing

### 7.1 Phases in one cycle

| Phase | Work in cycle N | Visibility |
|---|---|---|
| Phase A | `checkSignalsAndUpdate` | Phase B reads the next view |
| Phase B | Window read, filter, predict | FT payload complete in N |
| Phase C | Insert, `bacPC`, status latch | Visible in cycle N+1 |

Phase A is combinational. Phase A writes next-state values. Phase B
reads those values in the same tick. Phase B is one combinational chain.
The chain has no intermediate latch.

Window read and counter reads fit in Phase B. Terminal select fits in
Phase B. Target selection fits in Phase B. At most 8 batch counter reads
occur. Phase C latches the FTQ insert request.

Phase C latches `bacPC` and `bacStatus`. The single-stage form is
one-cycle mode. §6.2 states the multi-cycle deltas.

### 7.2 Enqueue to consumption

| Cycle | BACv2 | FTQ | Fetch |
|---|---|---|---|
| N | Produce FT | No entry yet | No attach yet |
| N+1 | No insert action | Insert entry | Read head, start access |
| N+2 | No insert action | Entry stays queued | Attach branch facts |

Enqueue to consumption takes 2 cycles. Fetch attaches facts for each
instruction. The granule formula uses the last-2-byte address. The
formula is `(l2b - window_base) >> 1`. A branch instruction takes
prediction facts.

Those facts are prediction, size, and row index. The exit takes the
stated terminal facts. Those facts are term kind and term slot. Fetch
makes no jump from the FT target. Assembly steers with no address input.

Fetch owns the attach mechanism. §6.2 states the multi-cycle
floor.

### 7.3 BB boundary and squash latency

| Cycle | BACv2 | BPredUnitv2 |
|---|---|---|
| N | Form ending FT | Look up, push, set allocation |
| N+1 | Form next FT | Allocate row, stamp FT |
| N+2 onward | Form branch-less FTs | Stamp the same row |
| Later | Form next ending FT | Repeat the boundary cycle |

Cycle N forms the ending FT of one BB. Lookups use the history image of
that BB. Direction pushes issue in cycle N. The new BB allocation flag
sets in cycle N. Cycle N+1 forms the next FT.

That FT can be branch-less. Entry allocation creates the next row. The
checkpoint takes the live GHR. That value is the next BB history image.
The FT stamps the next row index.

Later branch-less FTs keep that index. No pushes occur for branch-less
FTs. The allocation flag stays unchanged. The next ending FT repeats the
cycle. BPredUnitv2 owns allocation and checkpoint writes.

| Source | Latency | Sequence |
|---|---|---|
| Commit | 2 cycles | Signal, squash, Running |
| Decode | 1 cycle | Signal, Running |

Commit signal arrives in cycle N. Squash and FTQ flush occur in cycle
N+1. `bacPC` takes the corrected PC in cycle N+1. `Running` resumes in
cycle N+2. The first redirect FT forms in cycle N+2.

Decode signal arrives in cycle N. `Running` resumes in cycle N+1. A
retried squash restores `Running` after landing. P8 makes that restore
in the next cycle. The restore never occurs in the landing cycle.

§5.2 states the P8 gate.

The squash response is same-tick. The response cost is constant. The
redirect BB row allocates at first predict. That predict follows the
redirect. The predict observes the committed GHR set value.

That value commits one cycle after squash issue. BPredUnitv2 owns the
GHR set mechanism.

### 7.4 Reject timeline

Cycle N returns a `hist_full` reject. The response has valid false. The
response has `hist_full` true. The reject has no side effect. BACv2
emits no FT in cycle N.

`bacPC` holds its value. Status stays `Running`. Generation ends for the
tick. No FT means no lookup. No lookup means no direction push.

The GHR stays frozen. Cycle N+1 retries the identical call. Pool cover
then allocates the row. The FT emits with the fresh row index. Section
6.1 states the reject rule.

## 8. Flows and Control States

### 8.1 Normal, squash, and commit flows

The normal flow is the boundary cycle in §7.3. Generation
follows §6.1 in each cycle. The squash flow follows the
winner rules in §5.4. The commit flow follows the trigger
rule in §5.6. This section does not restate those mechanisms.

### 8.2 BTB-miss branch flow

A branch can have no BTB record. That branch fetches in a branch-less
FT. That branch can fetch inside an ending FT. Prediction is not-taken
for that branch. The end flag follows the FT position rule.

The FT stamps its BB row index.

A taken resolve trains that branch. Training uses the checkpoint history
image. The resolve arms a BTB install. The corrective squash follows the
resolve. The corrective overwrites the history register.

The count comes from the row bitmap. No count field rides the
corrective. The allocation flag sets for a new BB. Younger rows truncate
at the anchor. The branch inherits its BB.

The branch becomes its BB end. That commit releases the BB row.
BPredUnitv2 owns install and truncation.

A not-taken resolve still delivers. That resolve writes nothing. The
branch has no counter to strengthen. No redirect follows that resolve.
Only a commit squash redirects after it.

Only a decode squash redirects after it. §5.3 states resolve
delivery.

### 8.3 Control states

The control state has four values. The values are `Idle` and `Running`.
The values are `Squashing` and `FTQFull`. The status write is a priority
encoder. §5.2 states every transition leg.

A predict reject keeps `Running` state. That reject emits no FT. Reject
stall is not a state. The global state is `Active` or `Inactive`.
§5.1 states the global update order.

No BTB-miss transition exists. No retry state exists.

## 9. Prohibitions

No `bacResteer` interface exists. Fetch does not resteer BACv2. No
`branchPlaceholder` operation exists. No placeholder row exists. No
`seqnum` comparison finds a frontend entry.

The BB row index names each entry. No `ftq_branch_taken` field exists.
The FT end kind names how an FT ends. Frontend §5 states the same
prohibitions.

No end-of-BB bit exists. No `k_cnt` field exists on a BACv2 port. No
`bc_k_cnt` field exists. No `bc_is_call` field exists. No
`ftq_slot_size` field exists.

No history valid field stands on the insert. No `updatepc` port exists.
No FTQ head anchor exists. No FTQ oldest anchor exists. No live-row
squash anchor exists.

No drain leg exists in the priority chain. No placeholder squash path
exists. BACv2 holds no predictor state. BACv2 holds no BB row state.
Fetch does not correct a prediction.
