---
kind: landing
date: 2027-01-01
topic: round3-residue-semi-auto
queue-id: LSQ-15
blocks: [LSQv2_LSQParentCL, LSQv2_LoadUnit, LSQv2_MergeBuffer, LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit, LSQv2_VirtualStoreQueue]
supersedes: []
---

# Round-3 residue, semi-auto round

Semi-auto-ruled (class rules and HW guidelines: rare case
pays time or one small register, never capacity or a wide
port; spec stands unless functionally wrong). Source:
round-3 consolidation and HW-cost screen, 2026-12-30.
Baseline Nova 3cba97f, pulled before landing.

- Item 6 breaker: breaker-dedicated payload register per
  thread (Parent 2, 3.5 rule 6). The audit's conditional
  form needed an acknowledgment-independence proof that
  the LSQ text cannot supply, so the small unconditional
  form lands. Breaker presents first on the shared port;
  the held RAW/RAR presentation is never dropped.
- Item 9b promotion rate: one grant per cycle named as
  accepted recovery serialization (Parent 3.6 rule 2).
  Dispatch bypasses promotion on an empty own-thread head.
- Item 10 vector IO diversion: retire-ready defers until
  generation done and every cflow settled, counted in
  state_coalesce (LoadUnit 2, 3.2 #5).
- Item 11 segment admission: closed, no edit. Chunk-group
  reserve, chunk-resolution release, and the LSQ-13 tuple
  floor supersede whole-instruction reservation, which
  would contradict LSQ-10 streaming. Code proof residue
  stays in LSQ-11 and LSQ-13.
- Item 15 set_executed: faulting scalar arm at STA fault
  landing, Nacked arm on the PSQ deferred-fire
  notification (StoreUnit 1.2, PSQ 3.9), arbitrated inside
  the five VSQ slots (VSQ 1.1). Exactly one fire per uop.
- Item 16 write_data bound: at most one AMO/SC resolution
  call per cycle inside the bound, stealing one scalar
  STD slot (PSQ 1.1). No queue, no widened port.
- Item 19 fault finality and cover: non-fof trap fire
  waits for finality below fault_elem, witnessed by
  resolution counts so it survives slot release; cover is
  owed to resident slots only, repriced to MergeBufferSize
  (MergeBuffer 3.4 #1, #4, #5).

Companion residue: the item 6 acknowledgment-attribution
sentence is owed on the Commit side; the LSQ clause states
the requirement. A vector retry fault landing after the
delivery fire has no fault-record update path; that
adjacent hole needs its own disposition.

Hard residue, posed not landed: item 17 indexed operand
beat protocol, queued as LSQ-15. It changes the frozen
execute-port and IQ-lifetime contract with ReadOperand,
plus squash and replay identity for partial beat
sequences. That is an interface ruling, not class-rule
text. Code conformance for the landed items is owed with
the deviation slices.

Human-ruled addendum, LSQ-15 item 17 (a), 2027-01-01:
multi-beat index/address carrier on both execute ports.
Beat count ceil(idx_eew / max(EEW, SEW)), at most 8.
idx_beat_idx 3 bits plus idx_beat_last, ready per beat,
in-order, full payload repeats, context latches beat 0.
IQ residence to last beat; load free edge is last-beat
accept; store STA ack waits for last beat; vec_exec_context
fires beat 0 only. No element cflow before its beat lands.
Squash kills a partial carrier whole, stale beats drop,
replay restarts at beat 0, live-entry LRQ replay re-reads
nothing. Judgment calls: each segment field uop runs its
own carrier with no beat sharing (rare case pays repeat
reads, not coupling state); beat slice is operand bits
[j*VLEN, (j+1)*VLEN), which also covers idx_eew narrower
than the data width in one beat. Queue LSQ-15 narrowed
to code conformance and qualification.

Semi-auto addendum, items 1-4, 2027-01-01. Item 1 reset
quiesce (human-ruled a, landed now): Block 0 response-
lands-post-reset sentences deleted. Reset is a quiesce
contract. No response crosses a reset. Hint reuse after
reset is safe. An unmatched post-reset response is a
contract violation, not a drop case. Item 2 vector retry
fault after delivery fire: MergeBuffer set_retry_fault
(tid, uop_id, FaultInfo) record-direct update (3.4 #9),
no slot resurrection, counts convert clean to fault-
latched without double count, carrier waits for retry
settlement (3.4 #6a), exactly one disposition. LoadUnit
producer cites the same form. Item 3 breaker ack
attribution landed Commit-side (nova-docs Commit 3.7):
ack names kind and register, breaker ack never clears a
RAW/RAR hold and vice versa. Item 4 Category B: cluster
A 61 landed, 24 skipped already-fixed, 5 hard. Clusters
B+C judgment fixes landed set-wide (conforms, identity
fields, guards, censuses, semicolons, provenance).
Cross-file conforms: Parent W48 second producer, VSQ
priv field, StoreUnit write_addr payload. Hard residue
posed: Parent C5/H6 credit visibility and frontier
value, VLQ H2 producer rates, PSQ F1/F20 duplicate
forward and credit atomicity, LRQ echo-hold cancel leg,
generation order, L1D notice rate, STE100 long-sentence
sweep. Judgment: retry-settlement gate carries exactly-
one-trap safety, rare case pays wait time.

Human-ruled addendum, hard 1 credit visibility (a),
2027-01-01: registered visibility. Admission and NSQ
promotion sample free_credits, outstanding_credits, and
eorn at the start of the admission cycle. A credit return
in a cycle funds admission from the next cycle only. No
same-cycle return bypass exists. Takes still decrement the
running avail in program order. Sites: Parent 3.1 #2, #3,
3.6; PSQ 3.0. Frontier value (Parent H6): a frontier with
no candidate publishes state_enq_ptr[tid] (PSQ 3.8).
Price: one bubble cycle at a full queue.

Human-ruled addendum, hard 2 VLQ producer rates (b),
2027-01-01: widen the VLQ per-cycle update writes.
Correction on the record: the scalar-port producer-rate
contract first recommended violates bandwidth coherence
(Block I21). A 1-per-cycle VLQ update port throttles a
wider producer on a common-case path. The ruled form
widens the call arity, not entry storage. Each vec
element writes its own entry bit in parallel.
dst_initialised_set carries at most LoadPorts elements,
the MergeBuffer first-arrival rate (MergeBuffer 1.2).
release_amo_hold carries at most VSQ_FREE_NOTIFY_MAX
elements, the VSQ free-notify width (VSQ 3.2 #1a).
Sites: VLQ 1.1, MergeBuffer 1.2, Parent W22 and W38,
Block I21. No producer throttle exists on either edge.

Human-ruled addendum, VSQ producer widths, 2027-01-01:
the hard 2 widen ruling extends to the VSQ. Four scalar
setter ports throttled wider producers. Each widens to
one vec call at producer width. Entry storage does not
widen. Each element writes its own entry bit in
parallel. mark_dest_release_pending carries at most
commitWidth marks, the committing-overwriter rate
(Parent W47). clear_resp_pending carries at most
DcacheWritePorts clears, the store response rate, the
same width set_resp_pending sets at (Parent W37).
set_validated gains its missing VSQ 1.1 port row: one
vec call of at most 8 + storeAddrPorts sets, one
segment chunk group plus the scalar STA lanes (Parent
3.6 rule 7). set_barrier_processed and
set_sc_verdict_pending each carry at most commitWidth
sets, the ROB-head batch width. Sites: VSQ 1.1 and
4.1, Parent W37, W47, 3.3, 3.6 rule 7, Block I21.
clear_sc_verdict_pending stays scalar: the item 16
resolution cap is one per cycle, so no wider producer
exists. No producer throttle exists on the widened
edges.

- VSQ fault detail (human-ruled A, 2027-01-01, write-wire
  audit): per-entry fault bit only; one detailed record per
  thread, oldest fault wins, younger fault does not
  overwrite, older late fault replaces; cancel-mark of the
  owner and trap consumption clear it; head walk consumes
  and asserts owner is the head entry (VSQ 1.1, 2, 3.2 #3,
  3.3; Parent 3.6 rule 7). Judgment calls, strikeable:
  set_validated gains a per-entry fault leg, because the
  probe fault detail had no payload path; a redirect or
  TLBI epoch change clears a probe-faulted entry bit and
  the record if it owns it, and revalidation re-latches a
  live fault. Safety: a cancel range marking the owner
  marks every younger fault-bit entry, so no survivor
  loses detail. Fault field B 181-plus to 1; record write
  at most 1 per thread per cycle.

- LRQ address write location (human-ruled, 2027-01-01,
  write-wire audit): resolved_addr is written only at s1
  by write_resolved_addr, one vec call of at most
  LoadPorts writes, full {vaddr, line_paddr, bank_map}
  plus memory_type. Birth (generation_alloc) writes
  identity only and no address; resolved_addr starts
  invalid. Sites: LRQ 1.1, 2, 3.1; LoadUnit 3.2 #1, #4.
  Write-wire price accepted and waived: B 162 bits,
  W 3 writes per cycle at LoadPorts 3, B x W 486 over
  the 256 budget. No split, bank, or producer reduction.
  Judgment call, strikeable: a born-fault re-issue reads
  no address from resolved_addr; walk_fault is its sole
  fate record. The C_TM hit path uses the same
  write_resolved_addr call, not a second writer.

- PSQ banking (human-ruled A, 2027-01-01, write-wire
  audit): PsqBanks configuration, default 2 at every
  tier. Entry ps_idx is in bank ps_idx mod PsqBanks.
  One free list for each bank. Allocation rotates banks
  first and falls back to another bank, so no capacity
  is lost. Per-bank data-write budget is
  ceil((storeAddrPorts + VStoreAddrPorts +
  storeDataPorts + VStoreDataPorts) / PsqBanks): 3
  writes for each bank at parity, half of the unbanked
  6. Same-bank excess arbitrates: resolution
  write_data first, write_addr next, write_data last,
  older VSQ entry first inside a class, vector lane
  yields first. Each loser stalls one cycle in its
  STA or STD pipeline latch or vstd record and
  presents again. No drop, no partial write, a
  cross-line pair waits whole. A bank stall is not
  free-list-empty: no replay search, no nack.
  Forwarding, drain, replay search, and frontier
  folds read every bank. Sites: Block 2.2, 2.4, 2.6;
  PSQ 0, 1.1, 2, 3.3, 3.5; StoreUnit 1.2; dictionary
  bank sense. Judgment calls, strikeable: budget
  counts data-array writes only, control writes keep
  their bounds; PsqBanks must divide PSQSize.
  Residual price: data B 128 x W 3 for each bank is
  384, still over the 256 budget.

- LRQ uop pc drop (human-ruled, 2027-01-01, write-wire
  audit): no LRQ entry stores pc. The birth uop carries
  no pc. At re-issue selection, pc is read from the ROB
  entry that uop.rob_idx names and rides reissue_out as
  a wire. One uop stands in each ROB entry, so rob_idx
  names one pc. The pass uses this pc for RAW register
  and the RAR violation_req target. Sites: LRQ 1.3, 2,
  3.1; LoadUnit 1.1. Price: uop B 117 to 53 bits, W 6
  writes per cycle, B x W 702 to 318. Judgment call,
  strikeable: the ROB entry is live at selection; a
  commit-gated winner reads pc at its commit edge,
  before the ROB slot is reused.

- Drop pc wire (human-ruled, 2027-01-01, write-wire
  audit; supersedes the pc-wire part of the LRQ uop pc
  drop above): no LSQ execute, re-issue, pending, RAW,
  or violation wire or entry carries pc. Identity is
  rob_idx only. execute_load, execute_store_addr,
  accept_vec_uop, reissue_out, and lrq_reissue drop pc.
  The Parent pending table drops pc; five ordering marks
  ride it. RAW register, entries, and nuke_out drop pc.
  violation_req and violation_signal target rob_idx
  only. Commit resolves the redirect PC from the ROB
  entry that load_rob_idx names. The Parent resolves
  the load PC from that ROB entry before the StoreSet
  training call; the StoreSet violation form keeps
  load_pc inside that boundary. Insert pc stays: dispatch
  check_inst and alloc_store feed the StoreSet predictor
  hash and storeList. Sites: Block 3.1, 3.5; Parent
  1.2a, 1.2b W7, 2, 3.7; LoadUnit 1.1, 1.2, 3.3, 3.4;
  LRQ 1.3, 2; RAW 1.1, 1.3, 2, 3.1, 3.4; RAR 3.4;
  StoreUnit 1.1; VectorLSQ 1.1, 3.2; StoreSetCL 1.2;
  TestbenchInjection 0. External contract change,
  flagged: execute payloads and violation_signal lose
  pc and load_pc; the issue router, Commit, and ROB
  owners must conform. Judgment call, strikeable: the
  ROB entry is live at violation presentation, so the
  PC resolution reads a live entry.

- LRQ walk_fault oldest-only (human-ruled, 2027-01-01,
  write-wire audit): the per-entry walk_fault field is
  a bit only. One state_walk_fault_detail record per
  thread holds owner lrq_idx, owner lq_idx, and
  FaultInfo, oldest wins by lq_idx, ties by lrq_idx.
  A younger fault sets its bit and does not overwrite.
  Only the detail owner is a selection candidate; its
  born-fault re-issue carries FaultInfo on the new
  walk_fault leg and consumes the record. At detail
  loss for any reason (consumption, squash or
  replay_kill of the owner, TLBI epoch squash), every
  surviving younger fault-bit entry clears its bit,
  re-issues as a normal replay, re-translates, and
  re-latches a live fault. Vector sibling faults
  serialize through the one record. Sites: LRQ 1.3, 2,
  3.1, 3.2, 3.3, 3.5; LoadUnit 1.1, 3.2. Price: entry
  B about 69 to 1 bit, W 8, B x W 552 to 8. Judgment
  calls, strikeable: detail-loss re-translate replaces
  stored younger detail (rare-case serialization); no
  separate epoch signal stands in the LRQ, the TLBI
  squash is the epoch clear; trap disposition consumes
  the record at born-fault re-issue, downstream trap
  handling unchanged.

- B x W datapath waives and DTLB tracker depth
  (human-ruled, 2027-01-01, write-wire audit): three
  wide datapath fields stay as ruled, over the
  B x W 256 budget. PSQ forward_resp is B about 156,
  W 3, B x W about 468. MergeBuffer VRF-write data
  is B 128, W 3, B x W 384. Each is one pipeline
  register for each of the 3 load lanes. No decoder
  stands behind either field. The wires are
  lane-local. The B x W model overstates both. No
  split, bank, or narrowing lands for either field.
  The direct data TLB tracker vaddr is B 64, W at
  most DTLBPorts 7, B x W at most 448, waived as
  datapath. The tracker depth was unstated. The
  depth is now the config DtlbTrackerEntries,
  default 16 at every tier. One entry holds one
  outstanding direct-lane translate_req, load and
  store together. A full tracker holds a load lane
  in s0 and makes a store re-issue retry. No
  accepted request drops. Sites: Block 2.2, 2.4,
  2.6; Parent 1.2a row 19a, 2. Judgment calls,
  strikeable: the config name DtlbTrackerEntries;
  the floor DtlbTrackerEntries at least DTLBPorts,
  so each lane can hold one tracked request; the
  tracker stays distinct from the PSQ tlb_txn table,
  whose 16 store-side hint slots are a separate
  value at the same number.

- release_amo_hold drain width and derived allocated
  (human-ruled, 2027-01-01, write-wire audit): the
  release_amo_hold vec narrows from VSQ_FREE_NOTIFY_MAX
  to DcacheWritePorts. An AMO store half frees only by
  drain, so a backlog free (cancel-marked or link-less)
  releases no hold and needs no release width. The
  amo_hold write count falls from W 20 to W 5 at parity
  (enq set 4 plus release 1). Sites: Block I21;
  Parent W38; VLQ 1.1.
  The VSQ and VLQ allocated fields are no longer stored
  bits. VSQ allocated is the derived resident predicate:
  the position lies in [state_dealloc_ptr, state_enq_ptr).
  VLQ allocated is the derived resident predicate: the
  position lies in [state_deq_ptr, state_enq_ptr). In
  both queues allocation is the enqueue pointer advance
  and free is the dealloc or dequeue pointer advance
  alone. A backlog free writes no per-entry allocated
  bit; the pointer advance is the whole edge. Live is
  allocated and not marked in both queues. The VSQ
  marked bit stands unchanged. The VLQ gains the marked
  bit its guards already named: cancel_after sets it
  over its whole range in one broadcast mark, and
  enq_alloc clears it at admission. The VLQ dequeue
  classes, entry_allocated export, and mark guard read
  the derived predicate and the marked bit. The VSQ
  carve drops to 14 admission fields, vsq_free counts
  state_enq_ptr minus state_dealloc_ptr, and the
  liveness-gate sites read the derived predicate.
  Sites: VLQ 1.2, 2, 3.1, 3.2, 3.3, 3.4, 3.5, 4.1, 5;
  VSQ 0, 1.1, 1.2, 1.3, 2, 3.1, 3.2, 3.3, 3.3b, 4;
  LRQ 3.2; LoadUnit 2. Price: VSQ allocated W 20 to 0
  select writes; VLQ allocated backlog clear to 0, the
  cancel mark counts as one broadcast write. Judgment
  calls, strikeable: VLQ logical death moves from the
  allocated clear to the new marked bit, because a
  cancel-marked hole sits inside the pointer window and
  no pointer range alone names it; the free-notify
  pacing width VSQ_FREE_NOTIFY_MAX stands for the
  listeners, only the allocated writes leave.

- PSQ drain widen (human-ruled A, 2027-01-01,
  bandwidth coherence): DcacheWritePorts is now
  storeDataPorts + VStoreDataPorts, 3 at parity,
  not 1. The drain width equals the STD accept
  width. One cycle issues at most DcacheWritePorts
  beats in total and within one VSQ entry. The
  beats are the oldest eligible beats in per-thread
  VSQ program order. A younger uop's beat issues
  in the same cycle only after every older eligible
  beat of its thread has a slot. The shared slots
  stay work-conserving round-robin across threads.
  dcache_store_pa_req carries a vec of at most
  DcacheWritePorts calls in each cycle. The L1D
  Sbuffer absorbs the vec. A maximal 16-cflow uop
  drains in 6 cycles, not 16. Cflow generation at
  1 in each cycle is now the serialization.
  Free and notify bounds re-derived: uop_drained
  vec is at most DcacheWritePorts ids, because
  each id's last beat popped in that cycle; the
  FREE/DEALLOC trigger (a) bound follows. The
  set_resp_pending, clear_resp_pending, and
  release_amo_hold vecs already bound by
  DcacheWritePorts and widen with it: amo_hold
  writes are enq 4 plus release 3, W 7 at parity.
  The free-notify pacing width VSQ_FREE_NOTIFY_MAX
  16 stands and covers the wider drain free rate.
  Sites: Block I21, 2.3, 3.1, 6.4a; PSQ 0, 3.5;
  Parent W10, W20; VSQ 1.1, 3.2, walk bounds.
  External, flagged: L1DCache owns the Sbuffer
  and the store accept width. Its spec still
  states DcacheWritePorts 1 and store width one.
  The L1D owner must conform the accept vec and
  Sbuffer absorb rate. No L1D file changed here.

- Validated chunk range broadcast (human-ruled,
  2027-01-01, write-wire audit): set_validated
  splits into a chunk leg and a scalar leg. The
  chunk leg names [base, base + nf + 1). Chunk
  siblings hold consecutive VSQ positions. One
  range broadcast set validates each fault-free
  entry in the range. No per-entry select exists
  for the chunk leg. Faulting chunk entries take
  no set. They ride fault_offers by offset, set
  the fault bit, and offer the detail oldest-wins.
  The scalar leg stays enumerated at
  storeAddrPorts width. Price: validated writes
  W 16 to 8 at parity. The count is range 1 plus
  scalar 2 plus set_executed 5. The enqueue clear
  rides the shared enqueue select. Sites: VSQ
  1.1, 4; Parent 3.6 rule 7; Block I21. Judgment
  call, strikeable: fault offers stay enumerated
  by offset, because each offer carries its own
  detail. Only the validated set broadcasts.

- L1 hit bypass, miss-only tracker (human-ruled
  option 1, 2027-01-01, write-wire audit): an L1
  DTLB hit or fault bypasses the parent tracker
  and tlb_echo_pending. It is lane-matched at
  fixed latency and drops lane-local if squashed.
  The pass fate gates the slot free, so no alias
  window stands. A miss notice is the load form
  of the store translate Nack. It allocates a
  tracker entry, sets tlb_echo_pending, parks the
  LRQ entry under C_TM at s1, and releases the
  lane. Younger same-lane loads proceed. The
  walk answer lands by tlb_hint match and wakes
  the entry. A hit answer may overtake an older
  miss answer. tlb_echo_landed narrows from
  DTLBPorts to LoadPorts. A full tracker does
  not accept a miss notice: a load lane holds in
  s1 with its walk answer held, and a store
  re-issue retries. No request drops.
  tlb_walk_done counts tracked walks only.
  tlbi_sync_comp adds the lane-held L1 answer
  term for the bypass window. Worst-case write
  bound is unchanged under all-miss. The saving
  is typical rate and tracker occupancy. Sites:
  LoadUnit 1.0, 1.2, 3.1, 3.2, 3.4; LRQ 1.1, 2,
  3.1, 3.5; Parent 1.2a rows 19, 19a, W16, W43,
  W44, 2; Block 2.2, 2.6, 3.1, 3.3, 6.7;
  TestbenchInjection 4 #3. External, flagged:
  MMU owns the miss-notice arm on load lanes and
  its encoding on translate_result. Its spec
  still states the two-way load result. The MMU
  owner must conform. No MMU file changed here.

- Slow walk answer channels (human-ruled,
  2027-01-01): SlowWalkChannels is a config
  parameter. The default is 1 at every tier.
  One channel carries at most one MMU walk
  answer in each cycle. An L1 hit or fault
  answer uses no slow channel. The tracker
  entries bound the channels: 1 to
  DtlbTrackerEntries, config-sweep assert.
  Ready walk answers arbitrate oldest tracked
  walk first, by miss-notice allocation order.
  A younger ready answer holds in the MMU.
  No answer drops. tlb_echo_landed narrows to
  min(LoadPorts, SlowWalkChannels). Sites:
  Block 2.2, 2.3, 2.4, 2.6, 3.1; Parent 1.2a
  row 19a, W44; LoadUnit 1.2, 3.2; LRQ 1.1.
  Judgment call, strikeable: a channel bounds
  answer delivery rate, not concurrent walks.
  Tracked walks still fill the tracker. The
  MMU holds ready answers past the channel
  count. External, flagged: the MMU owns the
  slow channels and the oldest-first answer
  arbitration. Its spec states no slow channel
  count. The MMU owner must conform. No MMU
  file changed here.

- nsLsElem_resv derive (human-ruled, write audit):
  per-VSQ outstanding counter deleted. Only
  necessary facts store: nsLsElem_init, latched
  psLsElem, 2-bit phase reserved/released/closed.
  Remainder derives at read: reserved gives the
  initial take; released gives resident cflows
  plus psLsElem minus addr_arrived unarrived;
  closed gives 0. Cancel, zero-participation,
  replay-free, window-cancel, and eorn retreat
  read the derived remainder. Accept-pops and
  per-entry frees write no credit record; a
  per-entry free after the remainder payment
  pays 0. Sites: PSQ 1.1, 2, 3.0, 3.1, 3.5,
  3.6, 3.7, 4. Price: counter W12 (birth 4,
  release 3, pop 3, cancel/zero) to nsLsElem_init
  W4 birth-only on the shared enqueue select;
  phase rides the birth and psLsElem-latch
  selects, plus one close edge. Judgment call,
  strikeable: resident count is a combinational
  scan of allocated entries by owner key; no
  stored resident counter. The per-thread
  outstanding_credits scalar stays: admission
  reads it registered.
