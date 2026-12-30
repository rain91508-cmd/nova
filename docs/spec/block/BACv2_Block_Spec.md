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

One FT lies in at most one window. A BB can end at a redirect before
its predicted ending FT. Every confirmed FT of one BB stamps the same
BB row index. Branch-less FTs stamp the row index too. Duplicate row
indices across one BB are correct.

An FT with one member or more ends its BB. An FT with only not-taken
members still ends its BB. That FT ends at the window edge.
`ftq_is_branch` means this FT ends the BB. The field does not mean this
FT contains a branch.

The terminal facts stand in `ftq_term_kind` and `ftq_term_slot`.

The exit test is positional. Fetch §4.8 states the test by `term_slot`.
A taken FT ends after the selected key granule (§6.1).
A fall-through FT ends at the window edge. The window edge
can divide an instruction.

Fetch learns the exit instruction kind from pre-decode. That kind does
not depend on BTB residency.

All branches of one BB use one history image. The image is the GHR value
at the first BB cycle. A retained BB row keeps that image in its
checkpoint. Each consumer of a retained row reads the checkpoint image.
BPredUnitv2 §0 `history image` states the retained-row rule.

BPredUnitv2 owns the checkpoint and the training mechanism.

A squash anchor is the flush point of the squash. The anchor names the
BB row of the causing instruction. BACv2 never selects an anchor by row age. §3.6 states the anchor contract in full.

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

All branch predictor keys use the last-2-byte address. Branch direction indices use
the last-2-byte address. Direction training uses that address. Gshare
and conditional predictor lookups use that address. BTB indexing and
tagging use that address.

A start-address key is a different key. BPredUnitv2 owns the predictor
lookup and training mechanisms.

The member bitmap uses absolute window granules. Bit `i` names a member
at byte offset `2i`. The address at bit `i` is a last-2-byte address. A
16-bit member starts at byte offset `2i`. A 32-bit member starts at byte
offset `2i - 2`.

The member bitmap encoding equals the BB row bitmap encoding. No conversion
stands between the two encodings. Leading members below an offset push a
zero direction. The ending FT predict cycle writes the row bitmap.
BPredUnitv2 owns that row bitmap write.

The candidate key range is `[start_pc, window_base + FT_SIZE)`.
Every record in that range is a member except the false key
on boundary replay (§6.1).

The branch belongs to the FT with its last-2-byte address.

An FT can begin on instruction tail bytes. A 32-bit instruction can
cross a fall-through window edge. BACv2 emits byte ranges only. BACv2
has no instruction byte access. BACv2 does not decide instruction
boundaries.

Fetch §4.6 assigns a straddle to the FT that supplies the key.
A branch-less predecessor leaves the BB open. Both FTs then
carry the same row. A predecessor with only not-taken members
ends its BB at the edge. The successor then carries a new row.

A straddling branch has key slot zero in the successor window.
Other members can follow it in that window. Fetch §4.7 applies
to the complete instruction.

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

BPredUnitv2 §6.3 retains the named row. The commit walk
releases older rows only. A commit in the same row never
releases that row.

No end-of-BB discriminator exists beyond `ftq_is_branch` and its
stamp form. No ROB entry bit names a BB end for release. No commit
interface bit names a BB end. No predictor update bit names a BB end.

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

BACv2 holds no predictor state. BACv2 holds no BTB records. BACv2
holds no BB row state. BACv2 supplies a row index at confirmation or
at a final insert. BACv2 never maintains that row index.

BACv2 holds no physical register mapping. All BACv2 work uses
architectural names only.

Fetch does not ask BACv2 for a prediction. Each Decode or Commit
correction reaches BACv2 as a squash. A Fetch correction
reaches BACv2 as a resteer (Fetch §3.5).

Frontend §4.2 states the shared squash flow.

Frontend §1 states the decoupled frontend contract and boundary.

## 2. Parameters and Configuration

Frontend §2 gives the shared frontend parameters. Each default below is
the parity default. Each range below is the configuration space. This
section gives the BACv2 local parameters. BPredUnitv2 owns predictor
geometry and transport parameters.

| Parameter | Default | Meaning |
|---|---|---|
| `FT_SIZE` | 32 | Window bytes and maximum FT bytes |
| `minInstSize` | — | Shared parameter (Frontend §2 `minInstSize`) |
| `cfg_ft_max_branches` | 16 | Maximum members in one FT |
| `maxFTPerCycle` | — | Shared parameter (Frontend §2 `maxFTPerCycle`) |
| `maxTakenPredPerCycle` | — | Shared parameter (Frontend §2 `maxTakenPredPerCycle`) |
| `FTQEntries` | — | Shared parameter (Frontend §2 `FTQEntries`) |
| `MaxThreads` | — | Shared parameter (Frontend §2 `MaxThreads`) |
| `BBRowIdxWidth` | — | Shared width (BPredUnitv2 §4 `BBRowIdxWidth`) |
| `L2Enable` | — | Shared parameter (BPredUnitv2 §2 `L2Enable`) |
| `predict_latency` | — | Shared parameter (BPredUnitv2 §2 `predict_latency`) |
| `train_buf_depth` | 4 | Resolve train buffer entries, derived below |

`FT_SIZE` is a derived value. The derivation is `next_pow2(MaxWidth*4)`.
The default derivation gives 32 bytes. A window never exceeds one cache
block.

The bound is `FT_SIZE <= CacheLineWidth`.
ICache §2 `CacheLineWidth` states the line width.
Fetch construction raises on a wider window.

The granule count is `FT_SIZE / minInstSize` at the parity value
2. The default granule count is 16.

The member cap is structural. The cap is
`cfg_ft_max_branches`. The cap equals `FT_SIZE / minInstSize`
at the parity value 2. The default cap is 16.
`misa.C` does not change the cap. A dynamic minimum of 4
does not halve the cap.

A window holds at most 16 granules
at default geometry. The member count never exceeds the cap.
No over-cap truncation case exists.

No configuration sets the cap. The cap is derived only.
A lower cap value is not a supported configuration. §6.1 states
the generation consequence.

Frontend §2 `maxFTPerCycle` states the whole-frontend bound. One FT
has at most one terminal. Frontend §2 defines the group width.

BPredUnitv2 §2 defines the latency and transport bounds. §6.2 defines
scalar multi-cycle generation without early mode. §6.2a defines early
mode.

Per-thread state exists for each thread index. The resolve train buffer depth
has one formula. The depth is `train_buf_depth`.
The formula is `IssueWidth_Branch * CPredTrainBufDepth`.

`IssueWidth_Branch` is 2. CPredv2 §2
`cpred_train_buf_depth` states the L1 depth value 2.
The default depth is 4 entries for each thread. §5.3 states the
resolve train buffer rules.

## 3. Interfaces

### 3.1 FTQ insert

BACv2 sends `ftq_insert(FTQInsertReq)` to the FTQ. The FTQ callee
name for that bundle is `bac_to_ftq` (FTQ §3.1 `bac_to_ftq`). The
registered insert has one cycle of latency.

FTQ §3.1 defines the lane count. The fields below apply to each lane.
§6.1 defines one-cycle admission. §6.2a defines provisional
admission.

No separate insert valid field stands on the bundle. The insert call
is the valid strobe. A cycle with no insert call makes no FT entry.

| Field | Width | Meaning |
|---|---|---|
| `ftq_tid` | `ThreadIdWidth` | Thread index of the FT |
| `ftq_start_pc` | `AddrWidth` | FT start address |
| `ftq_end_pc` | `AddrWidth` | Exclusive FT end address |
| `ftq_window_base` | `AddrWidth` | Aligned window base of the FT |
| `ftq_pred_target` | `AddrWidth` | Predicted target of the terminal |
| `ftq_pred_target_valid` | 1 | A terminal target exists |
| `ftq_is_branch` | 1 | This FT ends the BB |
| `ftq_term_kind` | 2 | FT end kind |
| `ftq_term_slot` | 4 | Last FT granule in window granules |
| `ftq_bb_idx` | `BBRowIdxWidth` | BB row only on final insertion |
| `ftq_trace_hint` | 2 | Validity and preference of §6.2b |
| `ftq_slots_valid` | 16 | Member bitmap in absolute granules |

A final insert starts at `bacPC`. §6.2a defines provisional starts.
The window base is `align_down(start_pc, FT_SIZE)`. Downstream blocks
need no `FT_SIZE` value. The carried window base serves downstream
address math.

A record end gives `ftq_end_pc` by one formula. The formula is
`window_base + 2*offset + 2`. The offset is the absolute window granule.
A fall-through FT ends at `window_base + FT_SIZE`. No third end address
form exists.

§0.1 states the address convention.

`ftq_pred_target_valid` 0 means no terminal target. The
`ftq_pred_target` field then carries no meaning. No sentinel
value in `ftq_pred_target` states absence.

`ftq_term_kind` is
`NO_TERMINAL` or `TAKEN`. `TAKEN` means the granule at `ftq_term_slot`
is taken. `TAKEN` requires `ftq_pred_target_valid` 1. BACv2 demotes a
taken terminal with no valid target.

§6.1 states the demote step. The target field is payload for
Fetch. Fetch §4.5a checks the target before a merge.

The term granule formula is exact. The formula is `(ftq_end_pc -
ftq_window_base) / 2 - 1`. A taken FT ends at its terminal address plus
2. An all-not-taken FT ends at the window edge. Both end laws place the
last granule by that formula.

The row comes from the predictor. Each confirmed FT of one BB carries
the same index. The index is never a per-FT value. A confirmed
branch-less FT carries the open row index. No inheritance mechanism
stands in BACv2.

§3.6 defines the anchor sources.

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

The insertion mode determines row validity.
Early insertion supplies no row. FTQ §3.3a supplies the final row.

An accepted pop needs no response. FTQ owns the queue entry and
pop mechanisms.

### 3.2 FTQ control and status

BACv2 sends `ftq_squash(tid)` to the FTQ. The call clears every queued
FT of the thread. The call carries no PC. A full clear is correct for a
redirect. BACv2 sends `ftq_reset_state(tid)` at reset. The FTQ callee
names are `squash` and `reset_state` (FTQ §3.4 `reset_state`).

§5.7 states the reset sequence.

The FTQ returns `ftq_full[tid]` to BACv2. The FTQ returns
`ftq_ready[tid]` to BACv2. Those level names state the `is_full`
and `is_ready` reads. The BACv2 caller names for the reads are
`ftq_is_full` and `ftq_is_ready` (FTQ §3.5 `is_full`). A true
`ftq_ready` value means status is valid. Status validity gates FT generation. §5.2 states the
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

The model bundle nests the commit fields in one record for each
thread. That record is `commit_info[tid]`. The field `pc` in that
record is `bc_commit_pc`. That same field is the corrective target
`bc_target`. No second target field stands in the record. The field
`branchTaken` in that record is `bc_branch_taken`.

A present
`mispredictInst` record is a present `bc_mispredict_inst` value. The
fields in that record are `bc_pc`, `bc_br_type`, `bc_inst_size`, and
`bc_is_uncond`. The model alone nests these fields. The hardware form is
flat wires with the same bits. Other fields in that record are
shared bus fields. BACv2 reads no other field in that record.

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
`branch_mispredict` and `bb_idx`.

The bundle carries the corrective
payload fields. The bundle is scalar. One decode squash serves one
thread in one cycle. The `tid` field names that thread.

The decode size field is a 0 or 1 value. That value is the
`squash_req` size encoding. BACv2 forwards that value with no
conversion. Conversion applies to the commit raw byte count only.
No decode call field stands in the normative bundle. Call identity
comes from the decode branch type field.

Fetch §1 assigns correction sources. Decode sends no separate
BTB-miss bundle. Fetch §3.5 supplies the registered resteer
inputs. BACv2 samples them once for the named thread.
§5.2 states the priority of both sources.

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
| `fixed_window_req` | BPredUnitv2 to BTBv2 | One window read for one FT in one-cycle mode |
| `btb_window_req` | BACv2 to BTBv2 | Raw window read in multi-cycle mode |
| `predict_ft` | BACv2 to BPredUnitv2 | One prediction for one FT |
| `update_req` | BACv2 to BPredUnitv2 | One commit event |
| `squash_req` | BACv2 to BPredUnitv2 | One squash request |
| `resolve_req` | BACv2 to BPredUnitv2 | One resolve training event |
| `train_filter_query` | BACv2 to BPredUnitv2 | Training work query |
| `resolve_entry_not_younger` | BACv2 to BPredUnitv2 | Resolve age order query |
| `released_rows_tid` | BACv2 pull | Freed row set for one thread |
| `resolve_rdy_tid` | BACv2 pull | Resolve readiness for one thread |
| `ftq_bb_idx_covering` | BACv2 to FTQ | Covering FT row query |
| `bpu_void_inflight` | BACv2 to BPredUnitv2 | Void whole in-flight transport |
| `bpu_notify_ftq_full` | BACv2 to BPredUnitv2 | FTQ full level notice |
| `predict_ft_accept` | BACv2 to BPredUnitv2 | Multi-cycle predict accept |
| `finalized_record` | BACv2 pull | Finalized FT record pull |
| `bpu_retry_pending` | BACv2 pull | Retry notice pull |
| `btb_flush_req` | BACv2 to BTBv2 | Serialize-after flush pulse |
| `btb_clear_req` | BACv2 to BTBv2 | Targeted clear of one key (BTBv2 §3.4) |

BTBv2 §3.1 states the window read and record fields. In one-cycle
mode BPredUnitv2 reads the BTB and counter window in parallel. The BTB
applies the start filter and retains absolute slot positions.
Readiness means an MRU entry is free. That readiness is structurally
true.

BPredUnitv2 §4.1 `predict_ft` states the request and response fields.
BACv2 calls the port for a zero member count too. The call
allocates a BB row at a BB start.

A `hist_full` response rejects the prediction. §6.1 states the
reject protocol. BPredUnitv2 owns the predict response fields.

The update request is `update_req{valid, tid, bb_idx}`. The request
releases the row only. The request trains nothing and installs
nothing. §5.6 states the commit trigger rule. BPredUnitv2 states the
resolve training rule.

BPredUnitv2 §4.3 `squash_req` states the squash fields and response.

One port serves type 0 and type 1. BPredUnitv2 §4.3 `squash_req`
states the outstanding and readiness rules. §5.4 states the merge
and retry rules.

BPredUnitv2 §4.4 `resolve_req` states the resolve fields. One call carries
one resolved branch. BACv2 checks readiness before
each call. A full resolve entry fails the run. BACv2 never drops a
resolve silently. §5.3 states the metering rules.

The filter query takes one `BranchResolve`. The response names three
owed work kinds. The kinds are counter write and install. The third kind
is TAGE work. The query reads the live row of the resolve.

BACv2 calls the query at presentation. BACv2 calls the query at
companion receipt. BPredUnitv2 reapplies the
predicate at drain. That reapplication is authoritative.

§5.3 states the filter decision rules.

The age order query takes a resolve row and PC. The query takes a
squash bound row and PC. A true value means the resolve is not
younger than the bound. BACv2 calls the query at squash issue.
§5.3 states the selective clear use. BPredUnitv2 owns the row
order mechanism.

The released rows pull takes one thread index. The pull returns freed
row indices for that thread. The return set covers rows since the last
pull. The record is held state in BPredUnitv2.

An unconsumed record survives across cycles. BACv2 pulls at the head of
training intake. The pull precedes the resolve train buffer drain. §5.3
states the invalidation rule.

The resolve readiness pull takes one thread index. A true value means
the thread resolve skid is free. The resolve skid depth is 1 for each thread. One thread
resolve skid never blocks another thread. §5.3 states the drain gate.

FTQ §4.6 `bb_idx_covering_pc` states the covering query. The query
returns a row index or none.

The covering row and flush set therefore agree. The compare covers up
to `FTQEntries` confirmed entries. §5.2 states the anchor cascade
use.

The void call drops the whole in-flight transport. The drop covers
each in-flight window. The drop covers an emitted record in the skid.
BACv2 calls the port on a squash. BACv2 calls the port on `set_pc`.

BACv2 calls the port on `clear_states`. The call occurs in multi-cycle
mode only. The call crosses a connected port pair. The call is not a
direct child call. §6.2 states the void and retry path.

The FTQ full notice carries a thread and a level. BACv2 drives the
notice at the tick top. BACv2 drives the notice in multi-cycle mode
only.

No notice call occurs with `L2Enable` false. Outside early mode this
level gates finalize. In early mode it gates admission only.

Early mode uses the messages in BPredUnitv2 §4.6a. The retry
pull below serves multi-cycle mode outside early mode.

The retry pull returns an entry or none. An entry carries `in_flight_id`
and `window_base`. BACv2 pulls the notice at the tick top. The pull
precedes FT generation. A BPU level from one pass is readable next
cycle.

The pull therefore precedes that cycle in-flight window issue.
One committed PC reset can supersede the notice. §6.2 states the retry count
rule.

BTBv2 §3.3 `btb_flush` states the flush port. One pulse serves one
serialize-after redirect. Readiness is the AND across BTB levels. A
false value means a flush is already buffered. That buffered pulse
flushes the same global array.

§5.5 states the flush timing.

### 3.5 Other ports

The `tick_req_ifc` bundle carries the tick inputs. The bundle carries
control and status signals. The bundle carries backward control signals.
No deactivate port exists.
`bpu_drain_complete(tid)` reports quiescence.

`clear_states(tid, committed_pc)` resets one thread. `set_pc` sets one
thread PC. §5.7 states the clear effects. No `updatepc` port
exists. No pre-decode update port exists.

The pending squash query is `get_pending_squash(tid)`. That query
returns the un-issued squash entry or none. The query serves the
forward progress check only. The query changes no state.

The drain query takes one thread index. That query is the
`bpu_drain_complete` caller port. No BACv2 drain wrapper port
exists. Test accessors read PC, status, and the training census.

One test accessor sets status. Those accessors are test access
only. No hardware port stands for a test accessor.

No last valid row query port exists.

### 3.6 Anchor contract

`squash_req.bb_idx` names the flush point row. The row belongs to the
causing instruction. BACv2 selects no anchor by current row, head, tail or age.
A stamped index can equal any of these indices. Only the
Decode type 0 cascade can query the FTQ for a row.

Fetch supplies `fetch_resteer_bb_idx` directly. No covering
query or fallback applies to Fetch.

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

An absent anchor value is none.
Row 0 is a legal row. Row 0 never states absence. A bundle default
value never supplies an anchor.

No valid-zero escape exists. No repair-only mode exists. A stage with a
truncation duty names a row. A row index names an FT row. A non-control
exit therefore supplies a row.

A stage with no row owes no truncation. That stage does not issue a
squash. An anchor at the newest row has no younger row to free.

## 4. State

| State | Width | Meaning |
|---|---|---|
| `suppress_start[tid]` | 1 | Suppress the start key on boundary replay (§6.1) |
| `bacPC[tid]` | `AddrWidth` | Next FT start address |
| `bacStatus[tid]` | 2 | Thread control state |
| `pending_squash[tid]` | entry or none | Oldest un-issued squash |
| `issued_tick[tid]` | 1 | Squash issue budget for the tick |
| resolve train buffer[tid] | 4 entries at default | Resolve training buffer |
| companion hold[tid] | entry or none | Companion resolve hold |
| `lookaheadPC[tid]` | `AddrWidth` | Speculative FT address |
| `windows_in_flight[tid]` | count | Accepted un-inserted in-flight windows |
| `consumed_record[tid]` | record or none | Last consumed finalized record |
| `retry_consumes` | count | Consumed retry notices |
| `retry_superseded` | count | Superseded retry notices |
| `_void_tick[tid]` | 1 | Void mark for the tick |

`bacPC` advances by FT generation. §5.2 states the redirect sources.

`bacStatus` has four values. The values are `Idle` and `Running`. The
values are `Squashing` and `FTQFull`. A predict reject is not a state.
§8.3 states the control state rules.

`pending_squash` is register state. The entry holds anchor and squash
type. The entry holds payload and redirect PC. The source field distinguishes Commit, Decode and Fetch.
The entry survives refusal.

§5.4 selects the winner.
Each tick seeds the next value from the retained entry.
Issue clears the issued entry. §5.7 states the reset rules.

A reset clear flag suppresses that seed.

`issued_tick` is a per-tick local. The budget sets at the one squash
issue. The budget clears at each tick top. The budget is an explicit
flag. Slot occupancy never derives the budget.

§5.4 states the budget reason.

The resolve train buffer is per thread. The companion hold has one entry for
each thread. The hold keys to the pending squash lifecycle. §5.3
states both lifecycles.

Multi-cycle state is dark in one-cycle mode. Dark values are zero or
none. `lookaheadPC` is the speculative FT address. Provisional
responses advance `lookaheadPC`. A scalar retry outside early mode
restores `lookaheadPC` to `bacPC`.

One-cycle mode asserts equality at generation. Multi-cycle divergence
needs an in-flight window. A split with no in-flight window fails the
run. A split means a lost consume or PC skew. Committed `bacPC`
advances on finalized records or confirmations.

No provisional value enters `bacPC`.

`windows_in_flight` counts accepted in-flight windows. A finalized
consume requires a positive count. A zero count at consume fails the
run.

Each accepted lane adds one. Each finalized or cancelled lane
subtracts one. A whole transport void clears the count.

A residue strands the equality assert. The count has an in-flight bound.
Excess over the bound fails the run. Excess is not a stall.

Outside early mode `consumed_record` holds the last finalized record.
The record marks an in-flight skid entry as consumed. The consume leg
does not insert that record again. A new finalized record overwrites
the entry.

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

BACv2 checks signals for every active thread before generation.
Only a thread in `Running` can generate. One grant serves the
whole frontend. The grant permits at most `maxFTPerCycle`
new predictions in total.

The same bound applies separately
to final inserts or confirmations. Each grant uses the selected thread's
readiness. A blocked thread consumes no grant.

Leg numbers are labels. Leg numbers are not an execution sequence. The
execution order below is normative. Unused leg numbers stay unused. No
new leg reuses an unused number.

Phase names differ from leg numbers. §7.1 gives the phase names.
A phase is not a priority leg. Multi-cycle steps use words, not leg
numbers.

### 5.2 Priority chain

Resolve training intake runs after P8 and P0a. Intake runs above
every row truncation leg. §5.3 states the intake order. The chain
then runs in the order below.

The order is a timing choice. P8 and P0a are short status and
retry legs. Resolve intake carries anchor validation, the filter
query, and buffer work. The short legs do not wait on that path.
Resolve intake still precedes every leg that truncates rows.

```
P8   Squashing to Running, before the chain
P0a  pending squash retry
resolve intake
P2   commit event update_req
P1   commit squash
P3a  decode squash
Fetch resteer
P6   not ftq_ready to Idle
P7   not ftq_full and FTQFull to Running
P9   ftq_full to FTQFull
P10  Idle and ready to Running
multi-cycle finalize consume and retry consume
generation
```

P8 moves `Squashing` to `Running`. P8 runs before the chain. A later P8
can undo a same-cycle P1 squash set. That undo can restore generation in
the squash cycle. P8 precedes all redirect sources.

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

P1 requires a winning `bc_commit_squash` (§5.4). P1 sends `ftq_squash` for the thread. P1
sets `bacPC` to `bc_commit_pc`. P1 sets status to `Squashing`. A
mispredict payload selects type 1.

Type 1 sends the full corrective payload. No mispredict payload selects
type 0. Type 0 sends the row index and PC. P1 anchors at `bc_bb_idx`. P1
never anchors at `bc_commit_bb_idx`.

Commit type 0 has no covering step. The latch names a live row or the
run fails. §3.6 states the validation rule. P1 ends the chain for that thread. The P1 squash cancels generation.

P3a runs only when P1 does not run. A serialize-after level rides the P1
beat. §5.5 states the flush pulse on that beat.

P3a requires a winning Decode squash (§5.4). P3a sends `ftq_squash` for the thread. P3a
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

The Fetch leg runs after P3a and before P6. A valid Fetch
resteer competes under §5.4. A winning resteer uses type 0
with the anchor of §3.6 and `fetch_resteer_next_pc`.
The anchor row survives even when open. The winner sets
`suppress_start[tid]` to `fetch_resteer_replay`.
A winning Commit or Decode redirect clears that bit instead.

The bulk squash truncates younger rows and checkpoints
(BPredUnitv2 §6.4). It requests no training or corrective history push. The first
redirected FT takes a new BB row at allocation (§7.3). §5.5 governs
the optional targeted clear. §8.2 governs any later branch resolve.

Every winning redirect ends the chain for that thread.
§5.4 states the immediate effects. A retained squash blocks
P6 through P10 and generation. The cycle of a successful
retry also blocks those legs and generation.

P6 moves the thread to `Idle`. The condition is a false `ftq_ready`
value. P7 moves `FTQFull` to `Running`. The condition is a false
`ftq_full` value. P9 moves the thread to `FTQFull`.

The condition is a true `ftq_full` value. P10 moves `Idle` to
`Running`. The condition is a true `ftq_ready` value.

Multi-cycle consume legs run after the status legs. Outside early
mode the finalize consume leg requires `Running`. In early mode §6.2a
permits confirmation in `FTQFull`. The retry consume leg has no
`Running` gate.

Generation follows status and consume. §6.2 and §6.2a define consume.

The status write is a priority encoder. No retry state exists. The state
encoding stays at four values. A back-pressured squash holds its status.
P8 requires an empty pending entry.

That gate holds `Squashing` across retry cycles. §7.3 states the
redirect latencies.

No redirect cycle generates a prediction for that thread.
§7.3 states the earliest restart.

### 5.3 Resolve training intake

Training intake runs after P8 and P0a, above row truncation legs.
A branch train sees its
anchor row alive. A branch train sees its history image alive. Status
never defers training intake. Status never drops training intake.

Intake runs in `Squashing` state too. A resolve is not a redirect.
Suppression in `Squashing` loses ordinary training.

The intake order is fixed. The released rows pull runs first. Companion
delivery runs second. Resolve train buffer drain runs third. Presentation intake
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
after squash. The companion never enters the resolve train buffer. No buffer
drop class reaches the companion.

A released row hit removes the companion. That removal counts in the
stale class. No delivery occurs after that removal.

BACv2 delivers at most one entry for each thread in one cycle. The
drain target is the BPredUnitv2 resolve skid. The resolve skid depth
is 1 for each thread. `resolve_rdy_tid` gates delivery only. The gate
does not block stale removal.

Drain first removes each stale head entry. A stale head entry names an
absent row. A stale head entry names a negative row. A stale head
entry names an unreachable row. Each removal counts once in the stale
class.

Each removal occurs in that same cycle. Removal repeats at the
new head entry. Removal stops at the first reachable head entry.
Removal also stops at an empty buffer.

BACv2 then delivers that reachable head entry. Delivery needs a true
`resolve_rdy_tid` value. A false value leaves that entry at the head.
No delivery occurs in that cycle.

A stale removal raises no error. A
release can overtake a buffered entry. The intake anchor raise does
not repeat at drain.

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

A passing event enters the resolve train buffer. The buffer is per thread.
§2 gives the buffer depth formula. A full buffer can evict one
resident. The victim is the oldest resident by allocation position.

The position field is `bc_resolve_alloc_pos`. Commit stamps that
position at resolve assembly. Arrival order is not age order. The victim
owes a counter write only. That sole work condition is exact.

Mispredict entries are pinned. Entries that owe an install are pinned.
TAGE-owing entries are pinned. A pinned entry never takes eviction. An
arrival can displace no resident.

That case needs a full buffer. That case needs all residents pinned.
BACv2 then drops the arrival itself. The drop counts in the drop-arrival
class. The arrival class does not change that result.

A dropped mispredict train is a counted loss. A corrective writes no
counter. A corrective installs no record. Resolve training is the sole
training site. A mispredict train is not redundant.

A squash attempts issue under §5.4. The squash never waits on the
resolve train buffer. At squash issue, BACv2 clears younger entries. Younger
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
the hold state. The new state awaits delivery. Only issue of the associated
Commit squash makes that change. A retry of that squash
has the same effect.

The squash issue test never reads the hold.

### 5.4 Squash merge and retry

At most one `squash_req` issues per thread per cycle.
The source order is Commit, Decode, Fetch. An older source
wins over a younger source for the same thread. Within one
source the retained event wins. A losing event changes no PC,
anchor, payload or pending entry. It issues no request.

P0a first tries the retained entry. If P0a fails, an older
incoming winner replaces the unissued entry. If P0a succeeds,
an older incoming winner occupies the entry for the next cycle.
In both cases the older redirect takes effect immediately.
A younger or equal source cannot override the retry in its
issue cycle. The issue flag retains the source for that cycle.

With no retained entry, the oldest incoming event wins.
The winner issues if the port accepts it. Otherwise the
pending entry holds the complete request. A retry issues only
the predictor request. It never repeats the local redirect.

The issue budget is an explicit flag for each thread. BACv2 sets the budget at the one
issue site. BACv2 clears the budget at each tick top. Slot occupancy
never derives the budget. A successful retry removes its entry.

A successful retry consumes the issue budget even when
the pending entry becomes empty.

The winner sends `ftq_squash` and writes the redirect PC
to `bacPC` immediately. Status becomes `Squashing`.
In multi-cycle mode the winner also sets `lookaheadPC` to
that PC and voids the transport (§6.2). No old record inserts
in that cycle. Only predictor issue can wait.

### 5.5 Squash handling and BTB flush

One `squash_req` carries anchor and payload. Type 1 carries the
corrective payload. Type 0 carries the simple payload. BPredUnitv2
truncates predictor structures internally. BACv2 never calls a
truncation port directly.

The type 0 simple payload is anchor, thread index, and redirect PC.
The redirect PC rides the target field. Every other payload field
is inert in type 0. BPredUnitv2 reads no inert field in type 0.
BACv2 can carry bundle values in an inert field. No zeroing gate
stands on an inert field.

No second bulk squash port exists. §7.3 states the squash
latencies.

Only a winning Fetch resteer with `fetch_resteer_clear` set
offers `btb_clear_req`. The request carries `fetch_resteer_key`
unchanged. BACv2 offers it once in the redirect cycle.
A pending squash retry never repeats the offer. Refusal
blocks neither redirect nor generation. Success never
cancels the suppression of §6.1.

The clear installs no record and trains no counter.
BTBv2 §4.6 defines priority and visibility.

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
retiring row index. BPredUnitv2 owns the release decision. The event
releases only. BACv2 keeps no release walk state.

`bc_commit_bb_idx` names the retiring row. §3.4 states the request
form.

BACv2 checks readiness before the call. A refused update loses the
release event. The commit event lasts one cycle. A refusal therefore
fails the run. BACv2 never absorbs a refused update.

§5.2 states the P2 chain position.

### 5.7 Reset and reload

Reset, `clear_states` and `set_pc` clear `suppress_start`
for the affected thread before prediction.

`clear_states(tid, committed_pc)` resets one thread. Status becomes
`Running`. `bacPC` becomes `committed_pc`. The pending squash entry
clears.

The companion hold clears with that entry. A cleared
companion that still owes delivery counts once as stale.
The clear prevents both seeds in the reset cycle.

BACv2 sends `ftq_reset_state(tid)`. BPredUnitv2 resets separately. That
reset sets the new BB allocation state. That reset clears the current
row index. That reset clears the GHR to 0.

BPredUnitv2 owns those reset values.

`set_pc` clears the pending squash entry. The clear precedes a P0a retry. The clear is a same-tick
flag. Tick seeding consumes that flag.

Reset can run before tick seeding. An old squash never reissues on a new
front. No acknowledge pulse state exists. No resteer buffer state
exists in BACv2. The resteer bundle is registered in Fetch.

## 6. FT Generation

### 6.1 One-cycle generation

Generation runs only in `Running` state. BACv2 makes at most one FT in
one cycle. The step order below is normative.

```
if ftq_full[tid]:
    status = FTQFull
    return
if not predict_ft.rdy():
    return
wbase = align_down(bacPC, FT_SIZE)
presp = predict_ft(start=bacPC, wbase, suppress_start[tid], tid)
# Accepted request launches both reads in BPredUnitv2:
# BTB masks slots below ((bacPC - wbase) >> 1) + suppress_start[tid].
# CPred reads the whole aligned window.
assert presp is not None
assert presp.valid != presp.hist_full
if presp.hist_full:
    return
term = presp.terminal_idx
if term >= 0 and presp.pred_target_valid:
    end_pc = wbase + 2*term + 2
    next_pc = presp.pred_target
    is_branch = 1
    term_kind = TAKEN
    pred_target_valid = 1
else:
    end_pc = wbase + FT_SIZE
    next_pc = end_pc
    is_branch = (presp.slots_valid != 0)
    term_kind = NO_TERMINAL
    pred_target_valid = 0
assert ftq_insert.rdy()
ftq_insert(bundle with presp.slots_valid)
suppress_start[tid] = 0
bacPC = next_pc
if ftq_full[tid]:
    status = FTQFull
```

The entry test runs first. A full FTQ makes no FT in the cycle. Status
becomes `FTQFull` at the entry test. P7 re-arms generation after full
clears. §5.2 states the P7 leg.

The predict guard test runs second. BACv2 reads `predict_ft.rdy()`
before the window read. A false guard value ends generation for
the tick. BACv2 makes no window read in that tick. BACv2 makes
no predict call in that tick.

`bacPC` stays unchanged. Status
stays `Running`. BACv2 retries the identical generation next
cycle. The guard protects the pending predict buffer from
overwrite. The guard also prevents an MRU promotion in a held
tick.

The window read uses the original PC. The filter compares
window slots at the structural granule size of §2.
Normally a key equal to the start PC passes. A straddle
can own that key.

Boundary replay starts at the first byte of the split
instruction (Fetch §4.6). Only the key at that byte fails
the additional test. The next key remains eligible.
The comparison uses an extra carry bit. At the last
granule the filtered set is empty. The FT still starts
at the replay PC and supplies the head bytes.

The filtered set determines prediction, history pushes,
row bitmaps and FTQ membership. No mask changes the BTB
arrays. A stall, a rejected prediction or a squash issue
retry preserves the bit. The first replay insert consumes
it. A later visit uses ordinary membership.

BACv2 calls `predict_ft` after the guard test. An accepted prediction
reads one BTB window and one counter window. A window with zero
members still takes the call. The member count never exceeds
the cap. No truncation branch stands in generation.

§2 states the structural cap.

A missing response fails the run. Equal `valid` and
`hist_full` bits also fail the run. A `hist_full` response rejects the predict. BACv2 emits nothing after a
reject.

`bacPC` stays unchanged after a reject. Generation ends for the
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

The next PC is never 0 from a demote. `ftq_pred_target_valid` is 0
for that FT. `ftq_term_kind` is `NO_TERMINAL` for that FT. Frontend §4.1 states
the demote contract.

No terminal also ends at the window edge. That case covers all-not-taken
members. That case covers a branch-less FT. `ftq_is_branch` reports
member presence. A member FT ends its BB at the edge.

A branch-less FT does not end its BB. `ftq_pred_target_valid` is 0
with no terminal. `ftq_term_kind` is `NO_TERMINAL` with no terminal.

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

This section applies with `L2Enable` and without `earlyFTQ`.
Early mode uses §6.2a instead.

The one-cycle rules stay normative. This section states the multi-cycle
deltas. `L2Enable` selects the multi-cycle configuration. BPredUnitv2
owns transport messages and finalize law. BACv2 owns the lookahead
address view.

For boundary replay BACv2 passes `suppress_start` with
the first accepted window. Both array views apply §6.1
before prediction and triple comparison. No younger window
of that thread issues until the replay inserts or a redirect
or reset cancels it. Finalize and retry remain enabled.

A retry restores the replay PC and retains suppression.
A provisional response or a held finalized record cannot
clear the bit. The finalized FTQ insert clears it.
The reset and redirect rules of §5 still apply.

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

The FTQ insert uses the finalized record form. BACv2 inserts the
carried record fields verbatim. The carried fields are start PC,
end PC, target, branch flag, row index, window base, and member
bitmap. §3.1 states the insert fields.

BACv2 forms two insert fields at the consume leg. The record
carries no term kind field. The record carries no term slot field.
A present terminal with a valid target gives `TAKEN`.

Every other
record gives `NO_TERMINAL`. The term slot value is the §3.1
formula value. That formula uses end PC and window base. No other
record field takes a new derivation at the consume leg.

Fullness checks run at two points in this mode. The
generation entry test runs before the window read. §6.1
states that entry test. A true full value at entry sets
`FTQFull`.

BACv2 makes no FT in that tick. The finalize
consume leg checks fullness after the insert. That check
includes the buffered insert. A true full value after the
insert latches `FTQFull`.

The finalize consume leg runs only in `Running` state.
In `FTQFull`, `Squashing`, or `Idle` state, BACv2 takes
no delivery in that tick. The FTQ takes no insert from
that record. `bacPC` does not advance on that record.

A record that no squash or reset discards stays in the
in-flight skid. P7 re-arms the thread to `Running` after
full clears. The consume leg can take the held record in
that same tick. §5.2 states the P7 leg and the leg order.

Short pools stall finalize in this mode. `ready` is the stall
signal. Generation gates on `ready` before the window read.
A false `ready` value ends generation for the tick.

BACv2 makes no window read in that tick. `lookaheadPC`
stays unchanged. The `hist_full` reject protocol does
not apply in this mode.

An unfinalized window touches no committed state. No fall-through FT can
pass that window. One-cycle generation gates on the
`predict_ft.rdy()` guard. §6.1 states that guard test.
One-cycle backpressure after the predict call is the
`hist_full` reject.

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

A void discards the whole in-flight transport. BACv2 calls
`bpu_void_inflight` on a squash. BACv2 calls `bpu_void_inflight` on
`set_pc`. BACv2 calls `bpu_void_inflight` on `clear_states`. The void
call occurs in multi-cycle mode only.

BPredUnitv2 drops each in-flight
window. BPredUnitv2 drops an emitted record in the skid. §3.4 states
the void port. BACv2 notifies FTQ fullness each tick.

That notice runs in multi-cycle mode only. §3.4 states the notice
port. BACv2 pulls retry notices before generation. §3.4 states
the pull timing.

Squash law does not change in multi-cycle mode. The anchor names a
finalize-created row. §3.6 states the anchor contract. The tick
phase order keeps its shape. A provisional step issues `predict_ft_accept`.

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

### 6.2a Early mode

The address and member rules of §6.1 apply. BPredUnitv2 §4.6a defines
the transport. BACv2 issues at most one group per cycle.

The start of A is `lookaheadPC`. A taken A with a valid target can
supply the start of B. The two FTs have independent window bases,
end facts and FT tokens. The last admitted lane supplies the next
`lookaheadPC`.

BACv2 accepts the longest legal prefix with transport and FTQ
capacity. FTQ §3.1a defines the token grant.

At S1 one slot reserves the admitted prefix.
Send each token to the predictor and the registered append.
A lane resource shortage can restrict the prefix to A.

The selected prefix enters the FTQ and predictor together. A refusal
changes neither PC nor history. No ICache grant gates this transfer.

An external redirect or reset takes priority under §5.2. For live
predictor events, the oldest FT wins. For one token the later stage
wins.

An override updates that FT and removes its younger suffix. A retry
removes that FT too. FTQ §4.5a defines the cut. No new group enters
on a cut for that thread.

The next `lookaheadPC` is the corrected successor on an override. For
a retry it is the original start of the removed FT. BPredUnitv2 §6.6a
restores the corresponding history.

An older change cancels a dependent restart. A scalar retry excludes
pair prediction for that attempt. An unchanged late prediction does
not trigger a second retry.

A boundary replay carries `suppress_start` on both BTB views.
The replay runs alone. Suppression survives a retry and blocks
younger issue until confirmation or external cancellation.

The oldest surviving lanes can confirm in `Running` or `FTQFull`.
Each confirmation advances `bacPC` to the final successor in lane
order. It uses the existing FTQ entry.

No held final insert follows. A full queue stops new issue only. A
blocked confirmation retains its token and result. No cancelled FT
advances `bacPC`.

### 6.2b Trace preference

BACv2 owns the Trace Confidence Table.
The TCT predicts the benefit of entry from ordinary Decode.
It cannot authorize delivery, change a branch prediction or suppress the initial ICache data request.
BPredUnitv2 §6.6b owns pair confidence separately.

| Parameter | Reference value | Meaning |
|---|---:|---|
| `tctEntries` | 512 | Power of two, at least 32 |
| `tctReadLanes` | 1 | Leader only, or both lanes at 2 |
| `tctRetryPeriod` | 16 | Eligible low-score opportunities per trial |
| `tctThreshold` | 8 | Original instructions for one reward |
| `tctFeedbackDepth` | 4 | Ordered updates per thread |
| `tctEnable` | true | False permits every eligible switch |

Each thread has its own untagged table.
The key uses the FT start, including the halfword offset.
Different starts at one index share preference and retry state only.

```
w = log2(tctEntries)
x = ((startPC >> 1) XOR (startPC >> (w + 1))) mod tctEntries
index = x with bit 4 replaced by startPC[5]
confidence[index] = 2 bits, reset 2, prefer trace at 2 or 3
retry[index] = ceil(log2(tctRetryPeriod)) bits, reset 0
```

The reference table has 128 bytes of confidence and 256 bytes of retry state per thread.
The predictor reads A beside S1. The optional B read uses the registered candidate start.

Index bit 4 selects the bank in dual mode.
A wins a conflict. A missing, late or cancelled result means no hint.
A hint cannot delay admission, next-PC selection or confirmation.

Register the result against the original FT token.
FTQ §3.1a and FTQ §4.5a control its lifetime.
Ignore a result that missed the registered append.

A new presentation lane cannot change the hint owner.
Preserve the index with the start through FTQ pop.
An unhinted start can train by its actual entry key.

An eligible start has an available trace prefix and satisfies Decode §2.
Evaluate only the oldest such start at its ownership decision.
For each eligible start outside trace mode, apply these rules in order.

1. If the TCT is disabled, permit the switch without feedback.
2. If no hint exists or confidence favors trace, permit the switch.
3. If the first bank already has `renameWidth` contiguous validated scalar instructions, permit the switch.
4. Otherwise increment the retry count once for the original eligible start.
5. At the retry period, clear the count and permit one trial. Otherwise retain ordinary service.

The override needs the actual validated prefix of TraceCache §3.2.
It never waits for further evidence. A vector expansion cannot satisfy it.

A held decision stays stable. A repeated presentation cannot advance the retry count.
A refusal is neither a trace demand miss nor a negative update.
No hint interrupts an active trace run.

Decode §4 supplies accepted observations.
Keep the original index, active bit and count per thread.
The count saturates at `tctThreshold`.
The first transfer at or above that threshold emits one increment and clears the retry count.

An earlier genuine return emits one decrement.
Either event closes the observation until a new run starts.
A stall or an incomplete micro-op sequence cannot end the observation.
A simultaneous cancellation wins. A later redirect preserves a completed update.
No retirement event trains the TCT.

Each single-source append emits at most one confidence update.
A FIFO record holds the index and direction.
Apply at most one record per cycle in order with saturation from zero to three.
Use the latest counter for each update, including a prior write to the same index.
A concurrent prediction reads the previous registered value.

Apply an older retry clear before a younger increment.
On overflow discard the newest update and count the loss.
Feedback cannot stall either source.
Reset or a context change discards old hints, active observations and queued feedback for the thread.
Restore the cold state before hints resume.

## 7. Timing

### 7.1 Phases in one cycle

The table describes one-cycle generation. §6.2 and §6.2a define
the corresponding multi-cycle transfers.

| Phase | Work in cycle N | Visibility |
|---|---|---|
| Phase A | `checkSignalsAndUpdate` | Phase B reads the next view |
| Phase B | Window read, filter, predict | FT payload complete in N |
| Phase C | Insert, `bacPC`, status latch | Visible in cycle N+1 |

Phase A is combinational. Phase A writes next-state values. Phase B
reads those values in the same tick. Phase B is one combinational chain.
The chain has no intermediate latch.

BTB and counter reads run in parallel. CPredv2 §3.1 reads
`FT_SIZE / minInstSize` counters at the structural granule
size of §2. The default window has 16 positions. The batch
covers every position before member selection. Phase B selects
the first taken member and its target. §6.2 states the
multi-cycle rules.

### 7.2 Enqueue to consumption

An insert in cycle N becomes visible to the cursor in N+1 at the
earliest. Early mode uses the provisional insert cycle N. Other modes
use the final insert cycle N. Fetch §5 defines the subsequent
request, fill, assembly and drain cycles. Fetch §4.8 defines
attachment.

### 7.3 BB boundary and squash latency

The table and BB example describe one-cycle generation.
BPredUnitv2 §6.6a defines early mode. The external redirect
latencies apply in all modes.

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

A Commit or Decode signal sent in N reaches BACv2 in N+1.
A Fetch detection in N reaches BACv2 in N+1. The winner
redirects in that cycle. If the predictor accepts the squash
in cycle S, P8 can restore `Running` in S+1 at the earliest.
With immediate acceptance, S is N+1. A further winning redirect
or a pending request prevents that restart.

The first accepted predict after the squash starts a new BB.
The redirected BB receives its own row at allocation.
A corrective history write becomes visible at the edge after
issue. BPredUnitv2 §6.4 owns history repair.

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

An instruction without a member record retains the row of
the FT that supplies its key. Fetch §4.7 supplies the
prediction for a direct control miss. An indirect miss
receives no Fetch resteer.

At execution the branch unit determines direction and target.
Commit presents the resulting `BranchResolve` to BACv2
(§5.3). A non-control instruction produces no branch resolve.
If the targeted clear misses or loses arbitration,
a false key can recur on a later visit.

Resolve delivers the actual outcome in both directions.
BPredUnitv2 §6.5 determines training and installation.
A direct conditional miss can resolve not taken against
a taken Fetch prediction. That outcome requires correction
even when the resolve owes no training. A matching outcome
and target require no second redirect. §0.2 governs release.

### 8.3 Control states

The control state has four values. The values are `Idle` and `Running`.
The values are `Squashing` and `FTQFull`. The status write is a priority
encoder. §5.2 states every transition leg.

A predict reject keeps `Running` state. That reject emits no FT. Reject
stall is not a state.

A Fetch redirect uses the existing `Squashing` state. No retry state exists.

## 9. Prohibitions

Frontend §5 states the frontend prohibitions. A BB row names confirmed history.

No end-of-BB bit exists beyond `ftq_is_branch`. No `k_cnt` field exists on a BACv2 port. No
`bc_k_cnt` field exists. No `bc_is_call` field exists. No
`ftq_slot_size` field exists.

Early inserts imply an absent row until confirmation. No `updatepc` port exists.
No queue position or current row supplies a fallback anchor.

No drain leg exists in the priority chain. No placeholder squash path
exists. BACv2 holds no predictor state. BACv2 holds no BB row state.
