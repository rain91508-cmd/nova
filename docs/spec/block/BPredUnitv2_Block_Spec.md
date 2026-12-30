# BPredUnitv2 — Branch Predictor Unit Block Specification

All statements in this file are requirements. Words in the prose of
this file have the meanings in the project dictionary. Notation —
tuples, formulas, tables, and identifiers — is exact and is not prose.

**Contents:** 0. Concepts and Invariants. 1. Scope and Role.
2. Parameters and Configuration. 3. Decomposition. 4. Interfaces.
5. State. 6. Mechanisms. 7. Timing and Scheduling. 8. Flows and
Control States. 9. Prohibitions.

BPredUnitv2 predicts one group at a time. BPredUnitv2 owns the BB rows.
BPredUnitv2 owns the checkpoints of each BB. Resolve training trains
the predictor. Commit releases rows and trains nothing.

Frontend §3 gives the decomposition. Frontend §4 gives the shared
flows. BACv2 §0 gives the shared frontend invariants.

## 0. Concepts and Invariants (normative)

The dictionary defines FT, terminal, member, and leading member. The
dictionary defines ending FT, BB, BB row, and window. The dictionary
defines checkpoint, history image, and resolve training. This
section states the BPredUnitv2 invariants for those concepts. This
section does not restate the dictionary definitions.

Frontend §0 states the BB row and conditional checkpoint counts.
All branches of one BB share one history image. The image is the GHR
value at the first predict of the BB.

The checkpoint of a row stores that image. The stored image equals
the pre-BB GHR for each FT of the BB. One image serves all lookups
of the BB. One image serves all trainings of the BB.

A retained row outlives the predict cycles of its BB. §6.3 defines commit release. A consumer of a retained row reads the
checkpoint image. No consumer reads the live GHR for a retained row.

Only BTB-resident conditional members push history bits. Unconditional
branches push no bit. Calls push no bit. Returns push no bit.
Indirect branches push no bit. A branch with no BTB record pushes no
bit.

The GHR advances once for each resolved conditional in program order.
An ending FT issues its pushes in member order. The pushes commit in
the update pass of that cycle. The advanced GHR is visible next
cycle. A corrective overwrites the next GHR value. The corrective
value is the exact re-advanced image (§6.4).

A cycle allocates at most `maxFTPerCycle` rows. Each row frees
exactly once. The commit walk frees older rows (§6.3). A squash truncation
frees each wrong-path row (§6.4). No other event frees a row.

The derived leading-member count is `k_cnt`. No port carries a
`k_cnt` field. The count derives from the row member bitmap at use.

```
key = last2byte_key(pc, inst_size)
ft_off = (key - row.ft_wbase) >> 1
ft_off = 0 when align_down(key, FT_SIZE) != row.ft_wbase
k_cnt = popcount(row.ft_bitmap[0 : ft_off])
```

The derivation uses the key. The member bitmap bit position is the key
granule (BACv2 §0.1). The count is 5 bits at the default cap.

In the multi-cycle configuration, stage 1 allocates no row. The
checkpoint image then equals the stage-1 window image. The equality
check runs at finalize (§6.6). A branch-less FT pushes zero bits.
The first window image therefore equals the member window image.

## 1. Scope and Role

BPredUnitv2 is a child of Frontend (Frontend §3). BPredUnitv2
returns the terminal and its predicted target. BPredUnitv2 returns the BB row
index of the FT.

BPredUnitv2 owns BB row allocation. BPredUnitv2 owns checkpoint
allocation and truncation. BPredUnitv2 owns resolve training.
BPredUnitv2 owns BTB install admission (§6.5). BPredUnitv2 owns the
multi-cycle transport (§6.6).

The FTQ owns FT storage and list order. Decode owns full decode.

BPredUnitv2 predicts only members. Fetch §4.7 can override
the fall-through prediction for a direct control miss.

## 2. Parameters and Configuration

Frontend §2 gives the shared frontend parameters. Each default below
is the parity default. Each range below is the configuration space.
A sub-block spec owns its local geometry.

| Parameter | Default | Meaning |
|---|---|---|
| `BBRowDepth` | `MaxBPUHistoryDepth` | BB rows in the history list |
| `CkDepth` | `BBRowDepth` | Conditional checkpoints, one for each row |
| `MaxBPUHistoryDepth` | — | Shared parameter (Frontend §2 `MaxBPUHistoryDepth`) |
| `MaxThreads` | — | Shared parameter (Frontend §2 `MaxThreads`) |
| `FT_SIZE` | — | Shared parameter (BACv2 §2 `FT_SIZE`) |
| `minInstSize` | — | Shared parameter (Frontend §2 `minInstSize`) |
| `cfg_ft_max_branches` | — | Shared parameter (BACv2 §2 `cfg_ft_max_branches`) |
| `ipred_enabled` | false | Indirect prediction use enable |
| `cfg_update_btb_at_resolve` | true | Resolve installs BTB records (§6.5) |
| `L2Enable` | false | Multi-cycle transport enable |
| `predict_latency` | 2 | Multi-cycle latency and in-flight bound |
| `cfg_cpred_type` | `gshare` | L1 engine is `gshare` or `bimodal` |
| `cfg_cpred_l2_type` | `gshare` | L2 engine is `gshare`, `bimodal`, or `TAGE` |
| `maxFTPerCycle` | — | Shared parameter (Frontend §2 `maxFTPerCycle`) |

BACv2 §2 `cfg_ft_max_branches` states the structural
member cap. Each FT slot can hold one member. No
over-cap case exists at the default geometry.

`BBRowDepth` bounds rows in flight. The depth covers the FTQ span
and the commit span. Rows count BBs, not branches. `BBRowDepth`
equals `MaxBPUHistoryDepth`. One depth bounds rows and checkpoints.
The parity depth is 64. `CkDepth` equals `BBRowDepth`. One
checkpoint pairs with one row.

The one-cycle configuration is the default. `L2Enable` false selects
that configuration. `L2Enable` true selects the multi-cycle
configuration (§6.6). The L1 stage is one cycle in both
configurations. The L1 stage is not a knob.

| Configuration | Stages | Finalize |
|---|---|---|
| One-cycle | 1 | At predict |
| Multi-cycle gshare or bimodal | `predict_latency` (default 2) | Last stage |
| TAGE | 4 | S4 |
| TAGE with `scEnable` | 5 | S5 |

`scEnable` defaults to false. It requires early mode and TAGE. TAGEv2 §2 defines latency checks.

Frontend §2 defines lane counts. Multi-cycle transport holds at most
`predict_latency` groups. The skid has space for
`predict_latency * maxFTPerCycle` windows. A partial group retains one group slot until
its last lane leaves.

## 3. Decomposition

This file is the parent spec of five sub-blocks. Each sub-block spec
owns its mechanism. This file does not restate a sub-block mechanism.

| Sub-block | Role |
|---|---|
| BTBv2 | Window branch records and target storage |
| CPredv2 | Conditional direction counters and the GHR |
| TAGEv2 | Tagged conditional direction prediction |
| RAS | Return address prediction |
| IndirectPred | Indirect target prediction |

BTBv2 §4 owns window storage and install agreement evaluation. CPredv2 §4 owns the
counter index rule. CPredv2 §4 owns counter training writes.
TAGEv2 §4 owns provider selection and useful updates. RAS §4 owns
push and pop state. IndirectPred §4 owns indirect target state.

The target provider order is fixed. RAS serves a return first.
IndirectPred serves an indirect branch second. The BTB record target
serves third. No provider gives a fall-through target. A taken
terminal with no target demotes (BACv2 §6.1 `demote`).

Sub-predictor activation follows the BB-end branch class. The table
states the activation for each class. The ending FT cycle is the
activation cycle.

| BB-end class | RAS | IndirectPred | Counter member | History push |
|---|---|---|---|---|
| `DirectCond` | none | none | yes | yes |
| `DirectUncond` | none | none | no | no |
| `CallDirect` | push | none | no | no |
| `CallIndirect` | push | lookup | no | no |
| `Return` | pop | none | no | no |
| `IndirectCond` | none | lookup | no | no |
| `IndirectUncond` | none | lookup | no | no |

An all-not-taken member set ends at the window edge (BACv2 §6.1). No RAS or IndirectPred allocation occurs for
that BB end. A corrective allocates independently (§6.4). The
corrective allocation follows the truncation. The new checkpoint
lands after the anchor checkpoint.

Each row holds at most one RAS checkpoint index. Each row holds at
most one IndirectPred checkpoint index. The value -1 means no
allocation. A branch-less FT activates no sub-predictor.

## 4. Interfaces

BACv2 §3.4 lists the predictor ports. This section states the
BPredUnitv2 side of each port. Calls are same-tick callee calls in
the one-cycle configuration. State effects apply in the update pass.
Responses are readable in the call cycle.

Widths are notation. `AddrWidth` is the address width.
`ThreadIdWidth` is the thread index width. `BBRowIdxWidth` is
`log2(BBRowDepth)`. `CkIdxWidth` is `log2(CkDepth)`.
`BranchTypeWidth` is 3. `SlotCount` is 16.

### 4.1 Predict port

BACv2 calls `predict_ft` once for each FT in one-cycle mode.
BPredUnitv2 starts the BTB and counter reads from the request in
the same cycle. The request is `BPUPredictFTReq`. The response is
`BPUPredictFTResp`.

| Request field | Width | Meaning |
|---|---|---|
| `valid` | 1 | Always 1 on call |
| `tid` | `ThreadIdWidth` | Thread of the FT |
| `start_pc` | `AddrWidth` | FT start address |
| `window_base` | `AddrWidth` | Aligned window base of the FT |
| `suppress_start` | 1 | Exclude the start key on replay |

The BTB returns records in absolute last-2-byte granule order.
The counter batch has the same slot order. The BPU applies the BTB
mask and selects the first taken slot. An empty member mask still
returns a BB row.

| Response field | Width | Meaning |
|---|---|---|
| `valid` | 1 | A prediction exists |
| `hist_full` | 1 | Allocation pools are short |
| `bb_idx` | `BBRowIdxWidth` | BB row index of the FT |
| `slots_valid` | 16 | Eligible BTB slots |
| `taken_mask` | 16 | Taken bitmap in absolute slot order through the terminal |
| `terminal_idx` | 5 | Absolute slot of the first taken record, or -1 |
| `pred_target` | `AddrWidth` | Terminal target |
| `pred_target_valid` | 1 | A terminal target exists |

`pred_target_valid` 0 states no terminal target exists. The
`pred_target` field then carries no meaning. No sentinel value
in `pred_target` states absence. BACv2 keys the demote rule on
`pred_target_valid` (BACv2 §6.1 `demote`).

A `hist_full` response is a reject. The reject has no side effect.
Nothing allocates on a reject. No lookup runs on a reject. No push
runs on a reject. BACv2 holds its PC and retries unchanged.

BACv2 §6.1 checks the port guard before the call.
Only a call can return `hist_full`.
§6.1 states the predict mechanism. §6.6 states the multi-cycle form.

### 4.2 Commit update port

BACv2 calls `update_req` for each commit event. One call carries one
retiring instruction event. The event names its BB row.

| Field | Width | Meaning |
|---|---|---|
| `valid` | 1 | The event is valid |
| `tid` | `ThreadIdWidth` | Thread of the instruction |
| `bb_idx` | `BBRowIdxWidth` | BB row of the instruction |

The commit event trains nothing. The event releases rows only
(§6.3). No counter write occurs on this port. No BTB install occurs
on this port. Resolve training is the only training (§6.5).

Member identity derives from the row bitmap. No per-instruction
member flag exists. No address field stands on this port. No size
code stands on this port. No direction field stands on this port.

### 4.3 Squash port

BACv2 calls `squash_req` for each squash. At most one squash is
outstanding for each thread. A false readiness value means retry.
BACv2 never drops a squash request. A dropped corrective loses its
history image.

| Field | Width | Meaning |
|---|---|---|
| `valid` | 1 | The request is valid |
| `tid` | `ThreadIdWidth` | Thread of the squash |
| `type` | 1 | 0 is bulk, 1 is corrective |
| `bb_idx` | `BBRowIdxWidth` | Squash anchor row |
| `pc` | `AddrWidth` | Branch or redirect address |
| `target` | `AddrWidth` | Corrected target address |
| `taken` | 1 | Actual direction of the branch |
| `br_type` | 3 | Branch class of the branch |
| `is_call` | 1 | The branch is a call |
| `is_uncond` | 1 | The branch is unconditional |
| `inst_size` | 1 | Size code of the branch |

The anchor names the causing instruction row. BACv2 §3.6
`squash_req.bb_idx` states the anchor contract and its failure
cases. No fallback row exists.

The response is `squash_resp{valid, bb_idx}`. The response computes
in the call cycle. A bulk squash always succeeds. Readiness is false
while a squash is unprocessed. §6.4 states the corrective mechanism.

### 4.4 Resolve port

BACv2 calls `resolve_req` for each resolved branch. One call carries
one resolved branch. Correct and incorrect branches both arrive.
§6.5 states the training mechanism.

| Field | Width | Meaning |
|---|---|---|
| `bac_resolve_valid` | 1 | A branch resolved this cycle |
| `bac_resolve_tid` | `ThreadIdWidth` | Thread of the branch |
| `bac_resolve_rob_idx` | `log2(ROBSize)` | ROB index of the branch |
| `bac_resolve_rob_gen` | 2 | Generation of the ROB index |
| `bac_resolve_bb_idx` | `BBRowIdxWidth` | BB row of the branch |
| `bac_resolve_pc` | `AddrWidth` | Start address of the branch |
| `bac_resolve_inst_size` | 1 | Size code of the branch |
| `bac_resolve_taken` | 1 | Actual direction of the branch |
| `bac_resolve_target` | `AddrWidth` | Actual target of the branch |
| `bac_resolve_branch_type` | 3 | Branch class of the branch |
| `bac_resolve_is_call` | 1 | The branch is a call |
| `bac_resolve_is_uncond` | 1 | The branch is unconditional |
| `bac_resolve_mispredict` | 1 | The prediction was wrong |

The row field is mandatory. The row supplies the training image. No
predicted direction field exists. No predicted target field exists.
The row holds the prediction facts. Training ignores the mispredict
field. The field selects the following corrective only.

BACv2 meters resolve events into this port (BACv2 §5.3). Presentation
width is `IssueWidth_Branch` each cycle machine-wide. Consumption is
one resolve for each thread in each pass. A depth-1 resolve skid holds the
arrival for each thread.

`resolve_rdy_tid` reports resolve skid readiness for one thread. The query is
a pure read. One thread resolve skid never blocks another thread.

`train_filter_query` reports owed training work. The response names
counter write owed. The response names install owed. The response
names TAGE work owed. The query reads the live row of the resolve.
The query is a pure read. An invalid anchor answers all owed. The
query never drops work on uncertainty. The drain reapplication is
authoritative (§6.5).

`released_rows_tid` returns freed row indices. The pull takes one
thread index. The pull returns rows since the last pull. The pull
clears the record after the return. The record is held state. An
unconsumed record survives across cycles. §6.3 and §6.4 state the
two write sites.

### 4.5 Status and counters

`drain_complete_req(tid)` reports quiescence for one thread. The
thread requires empty row and checkpoint lists. It also requires
empty prediction transport and no outstanding training events.

Performance pulses count prediction events. The pulses are
`predicted_ft` and `mispred_squash`. The pulse `btb_window_hit`
counts window hits. The histogram `ft_member_hist` counts member
counts. The pulse `multimember_ft` counts multi-member FTs. The
pulse `k_cnt_nonzero` counts folding correctives.

Two counters are should-never-fire assertions. A nonzero value fails
the run. `i1_violation` checks the image equality at each predict.
The check compares checkpoint image and live GHR. An existence check
is not that check. The multi-cycle check runs at finalize (§6.6).
`release_accounting_mismatch` checks row release accounting.

### 4.6 Multi-cycle messages

This section and §6.6 apply outside early mode.

The multi-cycle configuration keeps the request payload. The single
return becomes an accepted bit and two messages. No response carries
a row index at stage 1. §6.6 states the transport mechanism.

| Message | Direction | Payload |
|---|---|---|
| `predict_ft_accept` | BACv2 to BPredUnitv2 | §4.1 request and `suppress_start` (1 bit) |
| `predict_ft_accept` response | BPredUnitv2 to BACv2 | `in_flight_id`, `window_base`, `terminal_idx`, `end_pc`, `pred_target`, `pred_target_valid` |
| `finalized_record` | BPredUnitv2 to BACv2 | FTQ insert shape and terminal triple |
| `retry_pending` | BPredUnitv2 to BACv2 | `in_flight_id` and `window_base` |
| `predict_ft_accept.rdy()` | BPredUnitv2 to BACv2 | Predict readiness level |

The provisional response advances the lookahead PC only. The response
carries no row index. The response carries no slot fields. The
finalized record touches committed state. That record alone advances
the committed PC. That record alone writes the FTQ.

The `retry_pending` message crosses a connected port pair. BACv2
pulls the retry notice through `bpu_retry_pending`. The pull
precedes FT generation (BACv2 §3.4). One committed PC reset
supersedes a retry notice. Each retry is consumed
or superseded. The count equation is exact.

`predict_ft_accept.rdy()` is the predict guard. The short name
for that level is `ready`. No separate guard signal exists. The
level falls at the in-flight bound. The level falls while finalize
stalls. BACv2 issues no window read while the level is low. BACv2
issues no predict while the level is low.

The L1 window read and L2 probe share one cycle. Both reads use the
same window key. An L1 hit does not cancel the L2 probe. The BTB
install port keeps its shape. Two triggers share that port (§6.6).

A message with its own type crosses a port pair. That rule covers a
child target too. That rule covers a read direction too. The
finalized record is a plain method read. Row anchor queries are
plain method reads. Each other message crosses a connected pair.

Predict readiness takes no thread index. Readiness is the any-thread
reduction of the bound. One full thread closes the port for all
threads. One thread makes that reduction exact.

An in-flight record holds `in_flight_id` and `window_base`. The
record holds `tag_image` and `saved_tos`. The identifier is a local
in-flight skid slot index. Order comes from the pipeline FIFO structure. Row
identity stays the BB row index.

### 4.6a Early mode messages

Each group has a thread, a count and ordered lanes A then B.
A count of zero transfers nothing. Each accepted lane has these fields.

| Transfer | Payload |
|---|---|
| S1 admission | FT token, start, window base, `suppress_start`, end, target, target valid, terminal and member mask |
| Transport | Admission facts, pre-FT GHR and path, member outcomes and keys, RAS effect, source and evidence mask |
| Override | FT token, stage, replacement FT facts and new successor |
| Retry | FT token, stage, original start and suppression bit |
| Confirmation | FT token, final FTQ payload and valid BB row |

The FTQ grant and required predictor reads accept the same prefix.
BACv2 §6.2a defines acceptance. A held lane retains its facts and
age.

A stage response requires an exact live FT token and stage match. A
skid index alone cannot validate a response. FTQ §3.3a defines the
confirmation transfer. A cancelled lane emits no confirmation.

## 5. State

### 5.1 BB row

One row is one fixed record. The row holds pointers and member and saturation bitmaps. The
row holds no branch identity data. The row holds no member list. The
row holds no terminal fields. The row holds no ownership flags. A
row owns exactly the checkpoints it names.

| Field | Width | Meaning |
|---|---|---|
| `valid` | 1 | The row is live |
| `tid` | `ThreadIdWidth` | Thread of the BB |
| `ckpt_idx` | `CkIdxWidth` | Conditional checkpoint index |
| `rasCkIdx` | `CkIdxWidth` | RAS checkpoint index, or -1 |
| `indCkIdx` | `CkIdxWidth` | IndirectPred checkpoint index, or -1 |
| `ft_wbase` | `AddrWidth` | Window base of the ending FT |
| `ft_bitmap` | 16 | Member bitmap of the ending FT |
| `sat_bitmap` | 16 | Saturation bitmap of the ending FT |
| SC maps | 4 × 16 when enabled | Resolve facts from TAGEv2 §4.6 |

The ending FT writes `ft_wbase` and `ft_bitmap`. The write is a full
overwrite. The write is never a merge. Bit `i` is 1 for a member at
granule `i`. The encoding equals the FTQ member bitmap encoding
(FTQ §4.1). No conversion stands between the encodings.

One member-bearing FT exists in one BB. The ending FT is that FT. The
member bitmap records the final prediction.

No consumer re-derives the member bitmap from the BTB. A retrained
BTB cannot change the snapshot. The snapshot lifetime equals the row
lifetime.

Leading members below an offset pushed zero. Formation enforces that
fact. Consumption does not check that fact. A branch outside the row
window derives a zero count. Allocation writes a fresh entry. No
stale bit survives row reuse.

Finalize writes `sat_bitmap`. Missing counter evidence clears its
bit. Bit `i` is 1 under one condition. Each counter table for that
member is saturated.

The saturation direction is the row direction. The bit key equals the
member bitmap key. One bit serves the provider pair. TAGEv2 §4.4
defines the provider exception.

Commit uses the retained row index (§6.3).
No instruction mark triggers release.

### 5.2 History list

The history list is a linked list. Storage is `data`, `next`, and
`valid` arrays. Each thread has head, tail, and count state.
Allocation appends at the tail. Allocation returns the index in the
call cycle. The state apply is deferred to the update pass.

Operations are `alloc`, `release_head`, and `squash_to`. Operations
are `get_by_index` and `write_entry`. Queries are `is_full` and
`is_empty`. Queries are `head`, `tail`, and `next`. The query
`is_reachable` tests list membership. `squash_to` truncates strictly
younger entries. The tail update is one cycle. Entry free runs in
the background. Background free never blocks prediction.

Reachability is load-bearing. BPredUnitv2 asserts reachability before
each truncation. An unreleased anchor fails the run. The truncation
never silently does nothing. No fallback exists at this boundary.

Checkpoint lists use the same list mechanism. CPredv2 owns the
conditional checkpoint list. RAS owns its checkpoint list.
IndirectPred owns its checkpoint list. Allocation and release run in
lockstep with rows.

### 5.3 Registers

| State | Meaning |
|---|---|
| `ANB[tid]` | Allocate-new-BB flag for the thread |
| `cur_bb_idx[tid]` | Current BB row index of the thread |
| Walk latch | Active flag and target row for release |
| Squash slot | One pending squash for each thread |
| Released record | Freed row set for each thread |
| In-flight records | Accepted windows in multi-cycle mode |
| Front views | Committed history views for finalize |
| Lookahead views | Speculative history views for stage 1 |

CPredv2 owns the GHR registers. TAGEv2 owns the path registers. RAS
owns the stack state. IndirectPred owns its history state.

## 6. Mechanisms

### 6.1 Predict, one-cycle configuration

The `ANB` flag is the allocation policy. Reset sets the flag. An
ending FT predict sets the flag. Each squash sets the flag.
The next predict entry consumes the flag.

Entry allocation runs first. The pools must cover one row. The pools
must cover one conditional checkpoint. Short pools return the
reject (§4.1). Covering pools allocate the row and checkpoint. The
checkpoint stores the live GHR of that cycle. `cur_bb_idx` takes the
new row index. The flag clears.

Allocation is lazy. Allocation runs at a predict need only. A
redirect with no FT allocates nothing. No orphan row exists. Full
pools pin the flag. BACv2 stalls on the reject. The GHR stays frozen
while rejected. A later retry stores the same image. Allocation can
be late. Allocation is never wrong.

A zero member count returns the current row. The terminal index is
-1. The target is 0. The BB continues. No flag sets. A branch-less
FT is never an ending FT.

Member keys derive from record offsets. The key formula is
`window_base + 2*offset`. The slot address is the counter key. The
slot address is the BTB index address. `inst_size` takes no part in
key derivation. No branch start address forms for record key derivation.

CPredv2 batch lookup reads the full counter window in parallel with
the BTB read. The read uses the history image of the BB. CPredv2 §3.1
states the lookup. Always-taken classes force a taken direction. The
BTB bitmap masks the directions. The terminal is the lowest eligible
taken slot.

The terminal target comes from the provider order (§3). A call pushes
the return address on RAS. The return address is `key + 2`. The row
records the RAS checkpoint index. A return pops RAS. A nonempty RAS
gives the target. An indirect terminal looks up IndirectPred. A hit
gives the target. Other terminals take the record target. A taken terminal with no
target demotes (BACv2 §6.1 `demote`).

History pushes follow terminal selection. Conditional records up to
the terminal push in order. Each push carries its predicted
direction. The pushes land next cycle (§7). An ending FT writes the
row bitmaps (§5.1). An ending FT sets the `ANB` flag.

Entry reads the GHR before push apply. Pushes buffer for the update
pass. The scheduling edges fix that order (§7.2). Lookup steps form
one batch. RAS and IndirectPred serialize after terminal selection.

### 6.2 Allocation lifecycle

In multi-cycle mode finalize takes the place of predict in this section.

Reset sets `ANB` for each thread. The first predict allocates row
zero. The checkpoint image is zero. A running BB stamps one row
index. The ending FT predict sets `ANB` again. Both squash types
set `ANB` for the first redirected predict.

### 6.3 Commit release

A commit event sets the walk latch target. The target is the named
row. The walk releases head rows before the target. The walk stops
at the target row. That row stays live under commit. The walk
resumes from the retained target. A per-cycle budget bounds releases.
The budget is `max_releases_per_cycle`.

A commit naming a newer row proves older rows complete. Each commit
carries the row of its instruction. No end-of-BB discriminator takes
part. No ROB bit takes part. No interface field takes part. Row
disagreement alone keys the release.

Release frees the row and its checkpoints. The conditional checkpoint
frees with the row. A RAS checkpoint frees when present. An
IndirectPred checkpoint frees when present. Each row frees once.

The latch is inert before the first commit. The squash path never
reads the latch. The squash path never writes the latch. A live
target must be reachable from the head. Slot recycling makes a stale
index reachable by chance. Reachability is a liveness test only.

The commit check tests named row reachability. An unreachable named
row fails the run. The check does not prove instruction identity. A
live but wrong row passes the check. Identity stays a producer
obligation (BACv2 §0.2).

Wrong-path rows never release here. Squash truncation frees those
rows (§6.4). The commit event trains nothing. No commit-time GHR
replay exists. Release is constant time at the event.

Each commit release writes the released record. The record holds the
freed head index. BACv2 pulls that record (§4.4).

A live row is a pre-rename prediction. The row can sit unnamed by the
backend. The history depth is a lookahead span. A `hist_full`
reject is expected backpressure. No per-row holder count exists. No
discard notification exists.

### 6.4 Squash and corrective

A bulk squash truncates younger rows and checkpoints. The anchor row
survives. The truncation covers the history list. The truncation
covers each checkpoint list. RAS and IndirectPred restore from the
anchor state.

A corrective squash repairs history for branch `Z`. The anchor row
`R` is the stamped row of `Z`. The corrective trains no counter.
Resolve training already trained `Z` (§6.5). The corrective keeps the
outcome fields. History repair needs those fields.

The derivation reads the retained row. The count `k_cnt` derives from
the row bitmap (§0). The corrected image is one formula.

```
g' = (R.ckpt.ghr << (k_cnt + 1)) | Z.taken
```

Leading members pushed zero. The shift folds those members exactly.
One flow serves each branch position. A leading member uses the
flow. An interior BTB-miss branch uses the flow. The terminal uses
the flow. The pre-branch members retire normally. Those members
train at the row image.

CPredv2 sets the next GHR to `g'`. The value is visible next cycle.
The value wipes younger history pollution. The `ANB` flag sets. The
next predict allocates the redirected BB row. That checkpoint stores
`g'`.

Reachability asserts before truncation. The history list truncates
strictly younger rows. The conditional checkpoint list truncates in
step. RAS and IndirectPred truncate in step. A poisoned successor
row truncates as a younger row. Checkpoint truncation writes no GHR
value. The corrected image survives truncation.

RAS correction follows the restore. Correction runs for a taken `Z`
only. A call pushes `key(Z) + 2`. A return pops RAS. Other classes do
nothing. A not-taken `Z` needs no correction. The restore already
gives the pre-prediction state. Correction allocates a fresh RAS
checkpoint. The checkpoint lands after the anchor. The row records
the new RAS checkpoint index.

An indirect `Z` corrects IndirectPred. IndirectPred §4.3 states that
correction. BTB installation runs at resolve (§6.5). The anchor row
does not release here. §6.3 governs its later release.

The ending FT of `Z` can already exist. Post-branch members then die
untrained. The ending FT can also not exist. The derived count is
then zero. One flow serves both cases. No special case exists.

Each squash truncation writes the released record. The record holds
the strictly younger set. The anchor row never enters that set. The
squash does not free the anchor row.

### 6.5 Resolve training and BTB install admission

Resolve is the only training event. One call trains one branch. The event can write counters or install a BTB record.
A targeted clear (BTBv2 §4.6) performs neither action. The event
mutates no history. Speculative advance ran at predict. The
corrective repairs that advance (§6.4).

Row residency derives from the row bitmap. The branch window must
equal the row window. The member bitmap bit at the branch granule must be
set. Residency is a row property. Array agreement is a BTBv2
property (BTBv2 §4.4).

A conditional branch trains under one condition. The branch is
resident or resolved taken. Training reads the checkpoint image. The
counter key is the last-2-byte key. CPredv2 §4.3 states the write.
TAGEv2 §4.4 states the TAGE write.

The filter below applies to simple counter writes. TAGEv2 §4.4
and TAGEv2 §4.6 govern raw TAGE and SC training. A resolved participant
uses the saved prediction facts even if SC changed its direction.
Pair feedback uses §6.6b independently.

The saturation filter can withhold the write. The branch is resident.
The prediction was correct. The saturation bit is set. All three
facts hold together. The event still counts as filtered. No counter
table takes an address. No port takes a claim. The install leg runs
independently. The filter never withholds an install.

A training event and a training write differ. The event always
counts. The event releases and installs what it owes. The filter
withholds the write before table addressing.

A mispredict is exempt from the filter. An out-of-window branch
borrows no member bitmap bit. The correct direction equals the row
direction. SC metadata follows TAGEv2 §4.6.

Opposite saturations clear the shared bit. One table at 3 and one
table at 0 disagree in direction. That disagreement moves the
terminal at finalize. The veto then repairs the pair. A stale bit
can withhold one later write. The next finalize grades both tables.
That finalize vetoes and repairs. Staleness bounds to one finalize.

Always-taken classes never train counters. A forced direction reads
no counter. Those classes install records only. A BTB-miss branch
resolved not taken trains nothing. That branch installs nothing. A
BTB-miss branch resolved taken trains a counter. That branch
installs a record.

| Case | Counter train | BTB install |
|---|---|---|
| Resident, correct not taken | yes | no |
| Resident, correct taken, record agrees | yes | request, write suppressed |
| Resident, correct taken, record stale | yes | request, write repairs |
| Resident, correct, saturation bit set | event only | per agreement |
| BTB miss, resolved taken | yes | yes |
| BTB miss, resolved not taken | no | no |
| Always-taken class | no | yes |

BTB install admission is class-only. No direction counter gate
exists. No sticky admission state exists. Each resolve re-evaluates
the conditions. An unadmitted branch retries at each execution. An
admitted branch trains at each resolve.

| # | Condition | Effect |
|---|---|---|
| 1 | The branch resolved taken | Else no install |
| 2 | `cfg_update_btb_at_resolve` is true | The resolve path installs |
| 3 | `is_uncond` or `is_call` | Install |
| 4 | Class is return or indirect or direct unconditional | Install |
| 5 | Class is direct conditional | Install on taken resolve |
| 5b | The stored record already agrees | The array drops the group |
| 6 | The install port is free | Else the install drops |

Condition 5b sits inside condition 5. Agreement covers target, class,
and flags. BTBv2 evaluates agreement (BTBv2 §4.4). A stale record
repairs in place. An agreeing group writes no cell. An agreeing
group marks no way. An agreeing group promotes no replacement state.

The commit path installs nothing. The corrective installs nothing.
The corrective re-applies history only. Installs flow through
`btb_update_req`. At most 8 installs pend in one cycle. Same-window
writes coalesce in BTBv2. Visibility is one cycle after accept.

The install port is polled. A full pending buffer drops the request.
The caller checks readiness first. A dropped install retries. An
unadmitted taken branch mispredicts at each execution. Each
execution gives a fresh resolve. Each resolve re-attempts the
install. Port pressure costs latency only. No retry buffer exists.

An agreeing install is not a dropped install. No pending effect
exists to lose. The array decision consumes no pending slot. Eviction
is self-healing. A lost record misses at lookup. The next taken
resolve re-attempts installation.

Resolve runs before the corrective in one cycle. One sequential chain
fixes that order (§7.2). The anchor image stays live at training. An
older corrective can follow a younger training. That pollution is
accepted and counted.

Counter ports are read-first. A same-cycle read takes the old array
value. The write lands through the bank train buffer. CPredv2 §4.3 states
buffer merge and refusal. A full buffer refuses the write. No
training write drops silently. Collisions count and never assert.

Faulting branches never reach this port. A trap suppresses pending
resolves at the producer. Commit owns wrong-path authority at
assembly. BACv2 owns the two counted drop classes (BACv2 §5.3).

### 6.6 Finalize and retry, multi-cycle configuration

This section describes final insertion. Early mode uses §6.6a.

BPredUnitv2 owns the multi-cycle transport. BPredUnitv2 owns the
in-flight window records. BPredUnitv2 owns finalize and retry.
BTBv2 owns the arrays, window storage, replacement state, and
install agreement evaluation (BTBv2 §1). No transport state
lives in BTBv2.

Stage 1 allocates nothing. Stage 1 reads the L1 and L2 arrays. Stage
1 batch-predicts on lookahead views. Stage 1 forms the provisional
FT. Stage 1 records the in-flight window. Stage 1 mutates lookahead
state only.

Finalize runs strictly in order. One in-flight window finalizes
in one cycle.
The oldest in-flight window finalizes first. Short pools stall
finalize. A full FTQ stalls finalize. The stall deasserts `ready`.
No predict reject exists in this configuration. A stalled
in-flight window touches no committed state.

Finalize compares two terminal triples. The L2 triple can differ from
the provisional triple. A difference raises a retry. Retry restores
lookahead views from front views. Retry kills that in-flight
window and each younger in-flight window. Retry repairs both arrays for that
window. The BTB repair is the L2 window refill. The counter repair installs L2
member counters. The install uses the carried window image. The
window re-forms from computed L2 results. No second lookup runs.

A retry that repairs nothing is a re-do. The fresh stage-1 read needs
a changed array. Both repairs are therefore mandatory. A direction
disagreement needs the counter install. A missing record needs the
window refill.

A counter install is a write only. The install charges the write
port. The install charges no read port. No deferral buffer holds an
install. Fill priority orders install against training (§7.1). The
install key uses the carried image. The install never uses the live
register.

An empty L2 window entry abstains. Abstention is not a
fall-through answer.
Finalize adopts the stage-1 triple. Finalize emits that triple. No
compare runs. No retry raises. The abstention counts in
`l2_abstain_fallback`. Abstention permits no array divergence. A
window entry in L1 only still violates subset law. The violation counter
must read zero.

The count law is exact. Compared triples plus abstentions equal
finalizes plus retries. The equation is notation.

```
triple_compared + l2_abstain_fallback == finalize_count + retry_total
```

One kill law has two causes. A squash voids the in-flight set. A
front reset voids the in-flight set. A retry voids the in-flight
set. A squash discards an emitted record. A front reset discards
an emitted record. Retry elders sit on the committed path. The
in-flight skid entry survives a retry. A resolve voids nothing.

The terminal triple subsumes each trigger. A direction disagreement
changes the FT shape. No direction vector travels from L2. A target
change for one terminal also compares. The L2 triple forms over the
FT range. Records behind the FT start take no part. The filter tests
the key address. BACv2 §6.1 defines start-key eligibility.
The in-flight window retains `suppress_start`. Both levels
exclude the same false key before terminal selection.
Array refill retains the unfiltered window image.

Finalize allocates the row and checkpoints. Allocation uses the
carried window image. The TAGE checkpoint also takes raw path state.
TAGEv2 §4.3 states that payload. The first finalize of a BB creates
the row. A later branch-less window reuses that row. Both windows
carry the same image.

Finalize advances front history. Direction bits advance the front
GHR. Final branch keys advance the TAGE path. Program order governs
both advances. Finalize absorbs terminal RAS operations. Finalize
emits the finalized record. Finalize drops the in-flight record.

An L2 hit with an L1 miss refills L1. That refill is capacity-driven.
That refill is independent of retry. L2 is authoritative. The subset
law is `L1 ⊆ L2`. Allocation always reaches L2. L1 eviction never
loses a branch.

No allocation rollback exists. Each allocation sits on a committed
path. Row accounting keeps strict form. The anchor law moves stage
only. A named row comes from finalize. Anchor failure rules stand
(BACv2 §3.6).

Retries target the oldest window only. The lookahead restore is
therefore exact. Each elder finalized by match or abstention. Each
elder emitted its carried triple. Front views equal the captured
image.

### 6.6a Early mode validation and finalize

S1 advances only lookahead views. It retains GHR, folds and
ordered keys for exact path recovery. B sees the predicted effects of A. No S1
operation allocates a row or checkpoint. A return uses RAS §4.1a.

For gshare or bimodal, validate at the last stage before allocation.
For TAGE, use the stages in TAGEv2 §4.4.

Each level selects the first terminal again from the eligible slots.
The filter includes `suppress_start`. TAGEv2 §4.4 defines coverage.
Compare the start, ordered members, classes, directions, end, target
validity, target and history effects against the current live result.
Equal successors alone do not establish agreement.

A complete direct change updates the same token. This includes a
direction change with a complete alternative prefix. A change in
reachable BTB records or classes requires structural repair.
A newly reachable member due only to direction selection does
not imply a change in the BTB records.

An incomplete B requires full scalar replay from its original
start. Do not refill absent counters from sparse evidence.
An empty L2 window permits §6.6 abstention for a scalar FT or
a leader with scalar L1 evidence. In the latter case retry B alone.

For structural repair with full evidence, install the complete
window and required member counters under §6.6 before reissue.
A direction disagreement alone needs no repair. A scalar attempt
applies a complete L2 or SC correction directly.

A newly exposed indirect or return without target evidence requires
scalar service. On that attempt hold the selected terminal while
the scalar target lookup completes. Use RAS §4.1a or IndirectPred
§4.1. Apply the normal demotion rule on a miss. The same direction
change cannot trigger another retry for that lookup.

BACv2 §6.2a orders changes. Restore the pre-FT GHR and path for the
oldest change. Apply its corrected effects only on override. The
result equals the front views plus all surviving provisional effects
in order.

Rebuild pending RAS effects from that same prefix. Hold issue until
these views agree. External recovery discards the affected transport
before restore. Dead replies have no side effects.

Finalize takes the oldest validated prefix in order. Check each saved
image against the front views after all older lanes. Allocate a row
and conditional checkpoint together only for a new BB.

Otherwise reuse the open row. Write final member metadata and apply
the final GHR, path, RAS and indirect effects exactly once. A
conditional in a sequential FT still ends its BB.

Each lane needs all its row and checkpoint resources before transfer.
Two new BBs can allocate two distinct rows in one cycle. If only A
can finalize, retain B alone.

If A stalls, B cannot pass. If a correction would add a second
call, retry B alone. A cancelled lane allocates
nothing.

Each transfer confirms the original FT token, including the original lane offset.
In five-stage operation S5 supplies the final facts and row to FTQ §3.3a.

A blocked B cannot repeat A's effects. Neither free FTQ space
nor Fetch readiness gates finalize. A stall preserves all live
results and stops issue at capacity.

### 6.6b Pair admission and feedback

BTBv2 §4.2a supplies a registered candidate. The current A lookup
and direction prediction must match its complete taken prefix and target.
Use the hinted A prefix to form B's history in parallel. Append
one for a taken conditional or zero for a leading conditional.
A direct unconditional transfer alone adds no bit.
Use all hinted A member keys in order for the B path folds.

Read a separate B direction counter with its conditional key and
post-A history. Read pair confidence with A's PC and pre-A history.
Neither table consumes trace preference or delivery feedback (BACv2 §6.2b).
Both tables require strong confidence for issue.

The reference configuration uses two-bit saturating counters. It
requires maximum pair confidence. A conditional B needs a counter of
zero or three.

A taken B needs a valid target. A non-taken B needs a complete known
suffix through a direct terminal or the window boundary. No direction
prediction may truncate a non-taken suffix.

Both lanes must meet BTBv2 §4.2a and TAGEv2 §4.4. A failed or
late check permits A alone. The next start then follows A.
An invalid B cannot force a retry of an unchanged valid A.

Retain the table indices, owner and candidate even on confidence
refusal. Train B direction toward the actual conditional outcome.
Reward pair confidence only for a complete correct candidate.
Penalize a mismatch or weak answer.

Without a descriptor, use resolved pair eligibility for initial
confidence training. A suppressed attempt uses the next scalar
successor only if A survives. Ignore stale and squashed feedback. No
predicted result trains these tables.

### 6.7 Reset

Reset clears the GHR in both registers. Reset sets `ANB` for each
thread. Reset clears `cur_bb_idx` to invalid. Reset clears the
history list. Reset clears each checkpoint list. Reset clears walk
and update latches.

CPredv2 §4.5 states counter reset values. RAS §4.4 states stack
reset. BTBv2 §4.5 states array reset.

IndirectPred §4.4 states table reset. The first allocation uses row
zero. That checkpoint image is zero.

## 7. Timing and Scheduling

### 7.1 Cycle timing

In one-cycle mode the predict request launches both window reads.
The reads run in parallel and feed terminal selection. The response
is readable in the call cycle. BACv2 writes the FTQ insert in that
cycle. The insert bundle is registered (FTQ §3.1).

Update passes drain allocations in the same tick. The conditional
update pass drains history pushes. The GHR commits at the cycle edge.
The advanced GHR is visible next cycle. Row and checkpoint state is
visible next cycle.

The next BB allocation reads the committed GHR. That value is the BB
history image. Short pools reject and freeze the GHR. A retry stores
the same correct value.

Commit release applies at the event cycle. Freed slots give headroom
next cycle. A retry still requires the guard and both pools. Squash
response computes in the call cycle. Truncations apply in the update
pass. The corrected GHR is visible next cycle. Younger slots enter
background free. BACv2 §7.3 defines restart.

| Operation | Latency |
|---|---|
| Truncation tail update | 1 cycle |
| History restore | 1 cycle |
| Background entry free | Multi-cycle, non-blocking |
| Corrective image computation | Call cycle, buffered |

Write priority on a shared port is fixed. An older squash precedes a
younger squash. A refill precedes an update. Squash writes touch
history lists only. Squash writes address no array cell. Refill and
update contend for array ports. A lost update recovers at refill. A
refill never drops. BTBv2 §4.6 gives a targeted clear
lower priority than either write.

Speculative updates run at predict in one-cycle mode and at finalize
otherwise. The GHR takes member pushes. RAS takes terminal push or
pop. IndirectPred takes a speculative update. Checkpoints name the
restore state for each structure.

### 7.2 Scheduling edges

The edges below describe base operation. Early mode also orders
external recovery before cuts, cuts before confirmation and
confirmation before FTQ pop. Fetch readiness has no return edge
to finalize.
Notation names update passes and call sites.

```
U(cpred.chkpt.up_process) < U(hist_buf.up_process)
U(hist_buf.up_process) < U(ras.ckpt.up_process)
U(ras.ckpt.up_process) < U(bac.up_tick)
M(btb.window_req|update|flush) < U(btb.up_process)
M(cpred.update_hist|train|squash_to|set_ghr) < U(cPred.up_process)
U(up_bpu_comb) < U(btb.up_process)
U(bac.up_tick) < U(bpu.up_process)
U(bpu.up_process) < U(cPred.up_process)
```

The checkpoint list pass and register drain pass differ. The list
pass sits before the BACv2 tick. The register drain sits after the
BPredUnitv2 pass. One name never serves both passes.

Intra-pass order in CPredv2 is fixed. History update precedes GHR
set. GHR set precedes checkpoint truncation. Truncation precedes
training. Truncation writes no register state. The corrective image
cannot take a truncation overwrite. CPredv2 §4.3 states that order.

Resolve adds no scheduling edge. Resolve is a branch in one update
pass. Predict, corrective, and commit share that pass. Resolve
before corrective is statement order. No second update pass exists
for resolve.

The two composition edges are required. The BACv2 tick precedes the
BPredUnitv2 pass. The BPredUnitv2 pass precedes the CPredv2 drain.
Without the first edge, allocation reads a stale image. Without the
second edge, correction misses its allocation cycle.

## 8. Flows and Control States

A normal BB boundary allocates one row. Batch lookup predicts each
member. Terminal selection picks the first taken member. RAS or
IndirectPred serves the terminal. Pushes advance the GHR. The ending
FT sets `ANB`.

Commit release frees head rows in order. The walk stops at the named
row. Each row and checkpoint frees once. A corrective re-advances
history from the row bitmap. The flag re-arms for the redirected BB.
Younger rows truncate at the anchor. The corrected branch ends its
BB. The anchor remains subject to §6.3.

BACv2 §8.2 states the BTB-miss flow. Fetch §4.7 determines
the direct miss prediction. §6.5 governs training at resolve.

BACv2 §6.1 defines the one-cycle guard and reject cases.

| State | Condition | Behavior |
|---|---|---|
| Ready | Flag clear or pools cover | Accepts predict calls |
| Stalled | Flag set and pools short | Rejects, BACv2 holds |
| Draining | Rows or checkpoints outstanding | Release and truncation proceed |
| Drained | Drain conditions met | Quiescence reports true |

Multi-cycle transport is busy while any lane remains live. The bound
in §2 stops further admission. A shortage of rows or checkpoints can
stall finalize. A full FTQ also stalls final insertion outside early
mode.

Retry changes no finalized state. A global squash clears all
in-flight records. Each dead response drops. Early mode also checks
the FT token (§4.6a).

Three failure conditions raise. A resolve names an absent row. A
resolve names an unreachable row. A resolve arrives behind its
corrective. BACv2 validation raises the first two cases. Producer
ordering prevents the third case. No failure condition is a state.

Quiescence requires the drain conditions in §4.5. The history list is empty. Each
checkpoint list is empty. No allocated row waits unreleased.
Allocation count equals release count. Commit releases plus squash
releases give that count.

Assertions fail the run. Allocation accounting asserts. Anchor
reachability asserts before truncation. A false squash readiness
retries. No silent fallback exists. No compatibility shim exists.

## 9. Prohibitions

Frontend §5 states the frontend prohibitions. The BB row index names
confirmed history.

No `k_cnt` field exists on any port. No `ft_off` field exists on any
port. No per-branch predict port exists. No fused lookup and
allocation port exists. No successor preallocation exists. No
predict-time checkpoint repurposing exists.

No commit-time counter training exists. No corrective counter
training exists. No training mode knob exists. No commit-time GHR
replay exists. No per-branch ownership flag exists. No placeholder
squash type exists.

No direction counter gate gates BTB admission. No sticky admission
state exists. No training write drops silently. No squash request
drops silently. No fallback anchor row exists. No current row supplies a fallback anchor.
