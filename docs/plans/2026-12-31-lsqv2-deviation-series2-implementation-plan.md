---
kind: implementation-plan
date: 2026-12-31
topic: lsqv2-deviation-series2
record: docs/records/adjudication_2026-12-31-lsqv2-deviation-series2-grill.md
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_LoadUnit, LSQv2_StoreUnit, LSQv2_VectorLSQ, LSQv2_MergeBuffer, LSQv2_LoadQueueReplay, LSQv2_LoadQueueRAR, LSQv2_LoadQueueRAW, LSQv2_StoreSetCL, LSQv2_PhysicalStoreQueue, LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue]
---

# Implementation plan — LSQv2 deviation series 2 slices DEV2-S1 to DEV2-S13

Rulings: `adjudication_2026-12-31-lsqv2-deviation-series2-grill.md`
(human-ruled Grills 1-11, semi-auto-ruled 157 groups).
Audit baseline `e03776d`, worktree `nova-lsq-deviation`,
branch `deviation/lsqv2-main-audit`. The Grill 3 aq/rl spec
fold is already landed uncommitted in this worktree
(`landing_2026-12-31-lsqv2-aq-rl-queue-park.md`); preserve it,
do not re-derive it. Queue rows DEV2-S1 to DEV2-S13 are added
to `docs/queue.md` when the owner words implementation start;
the queue state column is then the progress tracker. Resume
from this plan plus queue; reconcile plan versus actual in
each landing record.

Standing rules: one slice per mechanism; `parent.rs` is
touched by nearly every slice, so slices serialize in order
DEV2-S1 to DEV2-S13 unless a slice states it is independent.
Red-first: failing test at the spec seam before the fix,
expected values from spec text. Every LSQ internal update
gets UVM-style block-level tests in `tests/lsqv2_uvm.rs`
(agents/drivers/monitors/sequences/scoreboard/coverage,
spec-derived reference, illegal bins) — owner rule
2026-12-30, no exceptions for internal updates. Landing
record per slice naming ruling source (`human-ruled` versus
`semi-auto-ruled` plus deciding rule), queue row removed,
INDEX regenerated, gates pass (`tools/run_gates.sh`).
Targeted tests locally (`cargo test --release --locked
--test lsqv2_uvm` plus the slice's directed suites,
cachehier TB ELF 8/8 where composed behaviour changes);
full suite and ACT4 to GitHub CI. Commit and push only on
explicit word, exact file list proposed first, grant per
instance. FO4 high tier 8-10: registered ready, no
combinational ready chain; a common-case merge-point
deferral surfaces for ruling, never silent. Pipeline stalls
only on queue-resource exhaustion (Grill 3 direction, applied
series-wide): ordering and pacing waits live in queues.
Stop and ask if the spec proves functionally wrong or a fix
implies large unmandated HW cost; an unsound half of a ruled
option lands the sound half, stops, names the boundary.
Ratchet/UVM framework issues found en route are reported to
the Ratchet chat. Non-LSQ root causes stop and route to
their owner; LSQ adapter/Parent/queues/IQ-lane boundary is
in scope.

Slice order rationale: identity roots first (every later
slice writes meta/slots), producers and frontier next (they
un-vacuum the gates later slices test against), loss paths
and lifetime, then DTLB lanes, load/store/vector mechanism
slices, RAR/RAW/StoreSet, early completion, snoop, and
spec-text/dictionary/TestbenchInjection last (it records the
landed forms). DEV2-S12 depends on the DCache owner's snoop
source readiness; DEV2-S13 neighbour tables may expose a
code delta, priced when they land.

## DEV2-S1 — Identity and incarnation roots

Semi-auto-ruled (spec stands, width by range); J1, J2
strikeable. Groups B1, B3, Q2, Q3, Q4, A2; findings F-5,
F-6, F-7, F-14 identity half.
Work: PSQ slot reserved at `write_addr` preview and returned
`ps_idx` authoritative, park allocations counted in preview,
dropped redirect/replay writes free their reserved slot —
overcommit becomes nack, never silent loss. Every meta/slot
writer carries owner pos/gen check; stale write drops, never
overwrites a live occupant; `write_data` all forms keyed by
owner identity (cflow/resolve `alloc_gen` + owner check,
vec-uop checks `vsq_pos` not `vsq_id`); zero-participation
release sets neither `sta_done` nor `link_head`. Rob identity
extended `ROBIdxW+2` key end to end, `alloc_no & 0xFFFF`
truncation removed. Ring keys `VSQIdW/LQIdW = n+2` with
sign-of-subtraction and liveness gate restored; u64 `pos`
retired from stored/routed state.
Red tests owed: park overcommit nack not data loss; stale
writer onto recycled slot drops; vec-uop same `vsq_id`
different `vsq_pos` does not alias; rob key wrap boundary.
UVM bins: preview/commit divergence, stale-write drop,
ring-key wrap compare.

## DEV2-S2 — Producers and published frontier

Human-ruled Grill 1 (implement producers now) and Grill 6
(published `visibility` is the frontier); semi-auto B4, B5,
B6 walk, P5, Q1, Q10, S5 skip, S7 gate, A3 `sq_snap`.
Work: build composed producers for `resp_pending` set/clear,
trap/head `apply_grant`, `mark_dest_release_pending`,
`excl_in_flight`, pending `amo_std_done`; adapter drives
`amo_pair_lq_idx` and `strictly_ordered` from pairing/decode
information at the boundary, hard-wires deleted. Frontiers
become spec prefix folds with barrier/placeholder/
zero-participation rules, not min-scans; published
`visibility` is the single frontier consumers read,
`has_stores_to_wb` from the bc count form, min-1 convention
codified. Admission is the full I1 conjunction: eorn
threshold read and insert-room gate added. `sq_snap` captured
at dispatch as pre-own-reserve frontier, stored per
instruction, never recomputed or clamped at execute.
Red tests owed: fence waits on real `resp_pending`; trap/head
grant drains early; NC-SC dest-release fires composed; AMO
STD gate marks; frontier prefix fold with barrier and
zero-participation entries. UVM bins: producer fire/quiet,
frontier shapes, admission gate arms.

## DEV2-S3 — Loss paths: pacing, holds, exactly-once

Semi-auto-ruled (spec stands, bandwidth coherence, rare-case
serial forms); J3 strikeable. Groups B8, P6, S6, Q6 pacing
half, Q8 staging half; C R9, W9, W10, N3, A4, A5 TLBI half.
Work: Root1 pacing extended to staged canWB/redirect, TLB
reissue and deferred-fire outputs — producer blocks or skids
when staged output is unsent, never overwrites; batch over
16 drains multi-cycle from staging. 108 ignored `try_call`
results dispositioned per site: assert where invariant,
stage/backpressure where burst is legal. Violation channel
exactly-once: 1-deep sticky hold per channel in Parent,
breaker queues behind active payload, ack only on consumer
accept; adapter violation hold exactly-once per tid, anchor
by `sre_id`/`pc`, squash clearing a hold acks Parent. Parent
merges site-1 deferred + site-3 STA into one `c_raw_wb`
call, excess deferred items queue, never dropped. Release
serialized 1/cycle end to end with backpressure, batch-4
path removed. TLBI forwards at most 1/cycle into the Parent
pending slot; commit-head cap becomes backpressure.
Red tests owed: staged output overwrite burst; second
violation while held; deferred + STA same-cycle merge over
`P0Slots`; release burst multi-pop. UVM bins: pacing hold,
violation hold/ack, merge queue, release serialization.

## DEV2-S4 — Lifetime, echo hold, queue order

Semi-auto-ruled (spec stands, dedup). Groups P1, P3, P4,
P9, P10, V2-V6, S2, S3, S8, Q7, Q9, A1, A4 squash half,
A5 semi half; findings F-2, F-3, F-4, F-10, F-17, F-18.
Work: `deliver_lq_free_edge` only for cancelled records with
no LRQ residency, LRQ-resident loads free on LRQ echo; AMO
hold releases at the W38 point (VSQ entry free by drain),
not at load s3. Promotion not suppressed by replay-search
fire; NSQ release on `psq_cmt_ptr` pass. Latched heads
cleared on retire; squash filter wrap-aware extended-key
compare. TLBI sync checks the full spec set in Parent,
adapter shadow check removed. Cancel safe arm both queues;
retire-jump and retire-past-enqueue asserts; setter guards
`allocated` and not marked plus window, cancel-hole setters
drop. VSQ intra-pass order cancel, retire, dealloc, enq;
side updates visible next cycle. Retire walk consumes
presented heads only. Whole-window CAM scans removed for
parent-walk/indexed form. Redirect: logical death at mark,
physical free async, credit payment at VSQ free edge.
Replay search per spec incl. data-only park victim and
canWB retreat-range handling. Per-tid insert pos and routing
(NT=1 degenerate case preserved).
Red tests owed: squash free-edge versus echo hold; AMO hold
past s3 to drain-free; stale latched head on recycled rob;
cancel boundary below `deq_ptr`. UVM bins: echo hold arms,
cancel shapes, pass-order visibility.

## DEV2-S5 — DTLB dedicated lanes

Human-ruled Grill 4 (b); semi-auto P7 incarnation check.
Work: remove the Parent 16-deep DTLB queue; seven dedicated
lanes (`DTLBPorts = 7`: 3 load, 2 STA, 1 vector STA,
1 entry-driven retry), no arbitration; tracker sized to
lanes in flight; dup `(is_sq, tlb_hint)` tracker reuse gets
incarnation check. Block spec queue text amended to the
lane form; Parent row stands. PSQ TLB/deferred-fire spec
form lands here where it touches the lanes: entry-driven
reissue in oldest VSQ/link order with priority over fresh
alloc, nack leaves retryable state, settle pipe 3 stages,
STA settle push on nack/fault arms (Q8 remainder).
Red tests owed: peak-rate cycle, one request per lane, no
queueing delay; retry lane contention fresh alloc gets
no-id; tracker dup hint incarnation. UVM bins: lane census,
retry priority, nack retry liveness.

## DEV2-S6 — Load ordering, page-cross, aq/rl code, carry-out

Human-ruled Grill 2 (carry-out latch, load half), Grill 3
(aq/rl queue-park code half; spec fold already landed
uncommitted); semi-auto LU-3 gate, LU-5, LU-9, LU-10,
LU-15, LU-16, LU-18, SS-2.
Work: page-crossing gate (`state_split_head_type` latched,
tail-type compare, device head faults, `scalar_crosses_page`
wired); split only per spec classes, NC/device in-page
crossing does not split. Full s2 ordering gate: `aq_class`
wired to C_ST drain, `ss_dep` C_MA only on frontier/liveness
compare. Generation ordering gate with registered ready bit.
Park refresh: fresh FWD/RAR requery + PA retry on park wake.
AMO-DRAIN/STD gate consumes `amo_std_done` (producer from
DEV2-S2); NC-AMO cause unified to 7; `amo_is_capture`
driven; AMO.W rd sign-extension. Carry-out latch forces hi
fault on split load; spec fold modulo + carry-out clause.
Aq/rl code: `C_AQ` LRQ park, `aq_ref` carriage and wake on
`ld_wb_ptr` past ref; rl drain gate is DEV2-S7 store half —
land the load half here, store half there, one record each.
No pipeline stall: waits park in LRQ.
Red tests owed: device head page-cross fault; aq younger
load parks and wakes on AMO completion; top-of-space split
load hi fault, wrapped page mapped; NC-AMO cause both
paths. UVM bins: page-cross arms, C_AQ park/wake, carry-out.

## DEV2-S7 — Store, vse, NC-SC, rl drain gate

Human-ruled Grill 2 (carry-out latch, store half), Grill 3
(rl drain gate store half); semi-auto SU-2, SU-4, SU-5,
SU-6, SU-7, SU-8, SU-9, SU-10, SU-11, SU-14, SU-15, SU-16,
Q5, Q6 drain half.
Work: nack form per spec — StoreUnit emits Nacked PSQ entry,
walk-hold retired, TLB miss does not occupy the STA lane.
Ordered vec-STA per-cflow order enforced; `elem_set`
park-reuse set; mark per cflow; `cbo.zero` wired true,
writes zeros not data, CBO `byte_present` excludes cbo.zero.
Smallest-elem `fault_latch`, unordered-vec NC/device fault.
NC-SC dest-release field, reader and push on async verdict
(producer side DEV2-S2). One authoritative vse data route:
per-cflow delivery gated by `delivered_mask` read at free,
VStd record freed only when mask complete, once-per-cflow
by mask, whole-uop route kept only where usage proves need.
PSQ forwarding per spec (double-cover, `sc_failed`
fall-through, type/byte gate order); drain defers ineligible
head, unordered progress, pop/credit on downstream accept.
Rl drain gate: PSQ drain-issue `ld_wb_ptr >= lq_snap` for
`is_release` entries, parks in PSQ; `is_acquire` + `lq_snap`
carriage on `execute_store_addr`. Carry-out latch hi fault
on split store; spec fold twin clause.
Red tests owed: TLB-miss STA lane free next cycle; vse
mask-incomplete record not freed; rl store held behind
older unfinished load, drains on completion; top-of-space
split store hi fault. UVM bins: nack form, vse mask arms,
rl gate park/release, forwarding matrix.

## DEV2-S8 — SEW geometry, one conversion site

Semi-auto-ruled (spec stands, width by range). Groups V-1,
V-8, MB-2, MB-6, MB-14, LU-2, SS-6; vse lane width in
SU-15.
Work: `flowNum = VLEN/max(EEW,SEW)`; vl/vstart and dest
offsets converted EEW to SEW units once at the MergeBuffer
alloc latch, `vl_eff` in SEW units at coalesce input;
`sext` consumed, EEW-to-SEW sign/zero extension in the
MergeBuffer write path; below-vstart detection in SEW
units. Widening no longer over-reserves or over-generates.
Red tests owed: SEW wider and narrower than EEW vle/vse lane
placement; widening flow count; sext sign arm. UVM bins:
SEW/EEW relation cross, conversion site single-count.

## DEV2-S9 — MergeBuffer completion integrity

Semi-auto-ruled (spec stands; truncation/fault rare-case
serial forms); J4 strikeable. Groups MB-4, MB-5, MB-8,
MB-9, MB-11, MB-12, MB-13, V-4, V-11, V-12.
Work: same-cycle beat merge; batch-full write never silently
dropped — grant/backpressure so state-set implies write
accepted. Fault/truncation guards completed. Slack serve
order context-edge, not slot-index. Truncation restore +
segment hold: completion held until lanes at or above
`vl_new` restored from latched `old_vd`, live lanes do not
survive, `dest_alias_old` consumed. Sibling cover:
first-fault fill covers sibling destinations, fire gated on
cover grant, cover writes serial 1 sibling/cycle on the
existing VRF write port; sib gate resolved and
cover-granted. Staged VRF writes squash-cleared by their
owner, named in spec. `fs_idx` latch overwritten at next
sibling-0, not squash-cleared.
Red tests owed: batch-full beat write accepted or granted;
truncation restore lanes; sibling cover grant gating.
UVM bins: merge arms, restore shapes, cover sequence.

## DEV2-S10 — RAR/RAW/LQSupport/StoreSet

Human-ruled Grill 8 (selection stands), Grill 9 (load-strict
overwrite), Grill 10 (pre-bundle snapshot); semi-auto
R1, R4-R10, W2, W3, W5-W8, W11, L4-L8, S2, S4, S6, S7, S8,
S10, S11, A6 composition.
Work: newborn invisibility by snapshot mask both queues —
query/`need_check` scans entries allocated before the call,
same-call newborn checked only via same-pass bypass;
free/revoke arms mask same-cycle allocations, already-freed
revoke no-op, no generation field. Requery `alloc_id`
validated against live entry. Park re-query producer in
LoadUnit (`requery=1` on release wake). Same-cycle squash
annuls firing P3 nuke, compare parallel, no added cycle.
`vsq_ref`/`pair_vsq_ref` wired from pair identity.
StoreSet: strict arm `sq_idx = producer_sq_idx`, waits on
`sq_snap` frontier; vector LFST CSR gate wired; threshold
exemption snapshot; `mdp_wakeup` same-pass, mark cap
queue/backpressure, duplicate mark idempotent;
`replay_free` Parent caller wired; decay/threshold
parameterizable for TB, defaults unchanged; batch rates
aligned in spec text, `StoreSetEnable` parameter default
true. Human forms: pre-selected entry match fires despite
same-cycle revoke (spec clause); same-index load-strict
priority mux; threshold clear applies next cycle, bundle
reads pre-bundle snapshot (spec clauses). LQSupport:
`prior_confirmed` forwarded, duplicate free-mask bits assert,
newborn free rejected, `EntryMask` 128 config assert.
Red tests owed: newborn stale-key spurious violation gone;
revoke same cycle as selection, match fires; same-index
strict overwrite; mid-bundle threshold, later items
pre-bundle; strict wait on producer frontier. UVM bins:
newborn mask arms, revoke/selection cross, SSIT priority,
threshold bundle shapes.

## DEV2-S11 — Early completion keyed hint, neighbour lanes

Human-ruled Grill 5 (keyed hint, retire age-hold);
semi-auto C P2, P3, U1, U2, U3, A1, A3 insert half;
LU-1, LU-11, LU-12, LU-13, LU-17, SU-1, SU-13 capacity and
dead-field halves.
Work: hint carries key, NACK retracts by key at IQ, MemIQ
broadcast keyed likewise; adapter age-hold and seqnum
zeroing deleted; LoadUnit settles `fu_real_complete` at most
once, replays never re-early. Vector lead path in paired
candidate generation, same hint form as scalar. Fence cut
pred/succ bits applied per class; order-position arrays
parameterized by thread count; paired prologue/continuation
carry order field, PMA class and async-fault IRQ residue per
queue. `sre_id` valid-bit + id, aliasing removed. Lane
arbitration per spec with queue-16 ready/credit
backpressure both units, silent drop removed; dead fields
removed or wired (`pair_vsq_ref` done DEV2-S10, `requery`
done DEV2-S10, `kill_cflow`, hints, `cbo_zero` done
DEV2-S7); orphan excl release; SC poll/resolution owner
named in spec.
Red tests owed: NACK retract by key, younger same-lane entry
untouched; replay does not re-early; vector lead paired
candidate; queue-16 full backpressure not drop. UVM bins:
keyed retract arms, lead class cross, capacity full.

## DEV2-S12 — Snoop E1, LSQ side

Human-ruled Grill 7 (implement to spec); coordination: the
DCache owner is already working on the snoop source — this
slice implements the LSQ side only and starts when the
source interface is named, no duplicate snoop source.
Semi-auto A5 remainder already in DEV2-S3/S4.
Work: Parent E1 snoop response to spec semantics (not
constant true), adapter consumes the response; composed
test against the DCache owner's source or its named stub
contract. Spec E1 semantics pinned to the implemented form.
Red tests owed: snoop response false arm consumed; true arm
unchanged. UVM bins: E1 response arms.
Stop condition: if the source interface is not named when
this slice is reached, land the LSQ-side consumer against
the spec contract, record the source as the named blocker,
and proceed to DEV2-S13 — do not invent a snoop source.

## DEV2-S13 — Spec text, dictionary, TestbenchInjection, neighbours

Human-ruled Grill 11 (dictionary boundary); semi-auto
D2-D4, T1-T12, N1, N4, P1, B2, B7 text half, and every
CODE/nil spec-amendment-only group (LU-4, LU-6, LU-8, LU-17
text, SU-3, SU-13 text, V-2, V-3, V-5, V-6, V-7, V-10,
V-12 text, MB-1, MB-7, MB-11 naming, LRQ-1, LRQ-2, LRQ-9,
LRQ-13, LRQ-14, SS-4 assert, LRQ-10/11/12 caps if not
landed with DEV2-S3 pacing).
Work: dictionary registrations per Grill 11 boundary
(mechanism terms + SSIT/LFST/`storeList` with homes, generic
glossed; divergence from the spec-write skill register-all
rule recorded in the adjudication, not re-litigated);
D2 qualification/splits, D3 dedup, D4 frontier entry closed
by Grill 6. Neighbour text: paired form conformed, ADR-0005/
0006/0008 edges and hint/keep-cancel tables written into the
LSQ spec with composed evidence cited; a code delta the
tables expose is priced and queued, not landed silently.
`NUM_FUS_MEM=7` amendment; payload/batch-rate alignments;
retired clauses with no consumer removed. TestbenchInjection
named surfaces T1-T12 built, inline duplicates retired as
scenarios migrate, poke sites removed, explicit seed
parameter with default recorded per run. LRQ kill/free caps
sized to LRQSize/VLQSize or backpressured, overflow assert.
Verification: gates pass, STE100 check over the LSQ set
manually (gate scope excludes it), dictionary census
reconciled against Grill 11 boundary.
Red tests owed: TBI named-surface scenarios (release
injector zero-release negative, classifier table oracle,
frontier sampler); LRQ cap overflow assert. UVM bins: TBI
surface arms. No DUT change in this slice except asserts
and cap sizing named above.

## Closure

Series closes when every slice landing record exists, queue
rows DEV2-S1 to DEV2-S13 are removed, and a closure record
reconciles the 194-group census: conforms recount, residue
named with owner. Census slices 2-7 from series 1 overlap
this series (MergeBuffer pack, LRQ/RAR/RAW pack, PSQ/VSQ
pack, random NT=2, Sail lockstep); reconcile at closure, do
not duplicate — random NT=2 and Sail vector lockstep remain
separate verification work, not closed by this series.
