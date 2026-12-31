---
kind: adjudication
date: 2026-12-31
topic: lsqv2-deviation-series2
queue-id: DEV2-S1,DEV2-S2,DEV2-S3,DEV2-S4,DEV2-S5,DEV2-S6,DEV2-S7,DEV2-S8,DEV2-S9,DEV2-S10,DEV2-S11,DEV2-S12,DEV2-S13
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_LoadUnit, LSQv2_StoreUnit, LSQv2_VectorLSQ, LSQv2_MergeBuffer, LSQv2_LoadQueueReplay, LSQv2_LoadQueueRAR, LSQv2_LoadQueueRAW, LSQv2_StoreSetCL, LSQv2_PhysicalStoreQueue, LSQv2_VirtualLoadQueue, LSQv2_VirtualStoreQueue]
supersedes: []
---

# LSQv2 deviation series 2 — adjudication record

Semi-auto grill, no HW diagram, 2026-12-31, over the deviation
audit of main versus the LSQv2 spec set at `e03776d`
(worktree `nova-lsq-deviation`, branch
`deviation/lsqv2-main-audit`). Rulings recorded only. No code
landing here; no ADR by owner direction (record only, standing
from series 1). Implementation plan:
`docs/plans/2026-12-31-lsqv2-deviation-series2-implementation-plan.md`.
Each item names its ruling source: `human-ruled` by the owner,
or `semi-auto-ruled` by a named class rule. A later human ruling
on the same item supersedes. Nothing is implemented, committed,
or pushed by this record.

One spec fold is already landed uncommitted in this worktree
under Grill 3: `landing_2026-12-31-lsqv2-aq-rl-queue-park.md`
(9 spec files + INDEX). It is preserved as-is; its code half is
slice DEV2-S6.

## Audit census

194 normative groups: 23 conforms / 116 partial / 13 absent /
42 deviates. Cluster A Block/Parent/VLQ/VSQ/PSQ/adapter 48:
4/26/3/15. Cluster B Load/Store/Vector/MergeBuffer/LRQ 74:
11/49/4/10. Cluster C RAR/RAW/LQSupport/StoreSet/
TestbenchInjection/dictionary/neighbours 72: 8/41/6/17.
The prior 148-group census (22/110/11/5) was a
verification-coverage grouping, not directly comparable.
Series-1, residual, census-slice-1, Root1, Root2 and
commit-head-latch deltas are closed in form; MergeBuffer
restore/cover, park requery, page-cross gate, NC-SC release
and dead-input gaps stand.

Ranked functional deviations: (1) absent composed producers,
fence/frontier vacuous; (2) PSQ returned `ps_idx` not the
committed slot, park overcommit silent data loss, meta and
`write_data` without incarnation (vse candidate); (3) RAW
STA + deferred-fire overwrite, release multi-pop collapse,
squash cannot annul a firing nuke; (4) newborn CAM stale-key
spurious violations, slot-reuse frees newborn registrations;
(5) VSQ staged canWB/redirect overwrite unsent; (6) squash
lq free-edge defeats VLQ echo hold, AMO hold released at s3
not drain-free; (7) PSQ TLB txn alias/deadlock/deferred-fire
loss, 108 ignored `try_call` in Parent; (8) LoadUnit
page-cross gate absent, MergeBuffer restore/hold and sibling
cover absent; (9) AMO NC cause 5 versus 7, `aq_class` and
`amo_std_done` unconsumed, vse `delivered_mask` unread,
SEW not equal EEW routing; (10) `vsq_ref`/requery hard-false,
violation arbiter loss, StoreSet training loss,
`replay_free`/CSR without caller.

## Disposition counts

171 non-conforming groups: 157 semi-auto-ruled, 14
hard-residue groups, plus 2 spec-silent hard items (carry-out
wrap, AMO aq/rl scope). Cluster A 44 non-conforms: 37 semi /
7 hard (3 grills). Cluster B 63: 63 semi / 0 hard groups;
spec-silent 6: 4 semi / 2 hard. Cluster C 64: 57 semi /
7 hard. Every S1/critical finding is semi-auto: spec stands,
code conforms. Nothing is priced large; the medium items are
exactly-once holds/queues on common-case channels (bandwidth
coherence), rare-case serial/mask forms elsewhere.

## Semi-auto class rules

- Width by actual value range; existence by usage; encoding by
  critical path or align with code.
- Parameters: remove unused, deduplicate, defaults align code.
- Contradiction: spec stands unless correctness-free.
  Code/spec-ahead: usage decides.
- Rare case: low HW cost, lower rare-case performance; no
  fields/datapath/CAM for rare cases.
- Bandwidth coherence: return bandwidth aligns with request
  bandwidth end to end; no obvious common-case bottleneck.
- FO4 high tier 8-10 for LSQ paths (series-1 H4 stands):
  wide compares/CAM/min-trees do not sit on a common-case
  path; precompute or register compare results off the issue
  path. A common-case merge-point deferral to the next cycle
  surfaces for ruling, never silent.
- Timing questions are priced by critical path first; where
  timing is equal, the performance-better form is selected
  (owner direction in Grills 8-10, recorded as standing
  disposition practice for this series).

## Human rulings

### Grill 1 — producer ownership: implement producers now

Human-ruled (a) 2026-12-31, against the recommendation.
Store-completion signals have consumers but no composed
producer: `resp_pending`, trap/head grant, dest-release,
`excl_in_flight`, `amo_std_done`, adapter `amo_pair_lq_idx`
and `strictly_ordered` hard-wires. Fence waiting, trap/head
early drain, NC-SC release and AMO store-done gating are
vacuous composed. Owner probes established: tie-off (b) is
not functionally correct, it preserves current behaviour and
is correct only where the mechanism is never needed; the
spec is not wrong, the implementation is not aligned, and
(b) would be the spec conceding. Ruled: build the producers
now, core sources included, in this series. Rejected: (b)
explicit tie-off with spec amendment naming the missing
source; (c) delete dead spec and consumers. Groups B6, P8,
S5, S7, A6 (findings F-1, F-16); semi-auto elements of those
groups stand regardless (head-walk canWB, grant-walk hole
skip, frontier/FENCE gate logic).

### Grill 2 — carry-out wrap: latch forces hi fault

Human-ruled 2026-12-31. A split access at the top of the
address space wraps the hi-fragment VA modulo 2^64; the spec
is silent and "TLB faults the hi fragment" holds only if the
wrapped page is unmapped. Ruled: a 1-bit carry-out latch
beside the hi derivation forces a hi fault, load and store
both. Spec fold owed: StoreUnit split clause plus LoadUnit
twin state modulo derivation and carry-out hi fault. Common
case untouched. Rejected: wrap-and-translate, saturate.
Item SS-1; split form itself semi-auto (LU-16, SU-16).

### Grill 3 — AMO aq/rl ordering: queue-park, spec fold done

Human-ruled 2026-12-31; spec fold landed uncommitted the
same day (record above). Spec covered `aq_class` C_ST
(rl older-store drain) and the aq placeholder anchor
(younger store after aq load); residue not covered, confirmed
by the LSQv2 spec chat: aq younger load, rl store/AMO versus
older ordinary load, no aq bit to StoreUnit. Owner direction:
no pipeline stall for ordering — pipeline stalls only on
queue-resource exhaustion, otherwise following instructions
are blocked; aq/rl ordering is program order with no address
match, so RAR/RAW address CAMs do not implement it; a load
detects a previous unfinished load/store and waits in LRQ;
store-to-store is already program order, store versus older
load needs a load-completion frontier gate. Ruled form:
queue-park — `C_AQ` LRQ park with `aq_ref` wake when
`ld_wb_ptr` passes the ref; rl PSQ drain gate
`is_release` + `lq_snap` versus `ld_wb_ptr`;
`is_acquire` + `lq_snap` carriage on `execute_store_addr`,
`aq_ref{valid,lq_idx}` on `execute_load`. Rejected: pipeline
stall forms, RAW-register + squash repair for the aq younger
side, fence-equivalent full drain, C_ST-only spec limit.
Item SS-3; C_ST wiring itself semi-auto (LU-10, LU-18).

### Grill 4 — DTLB form: dedicated lanes, remove queue

Human-ruled (b) 2026-12-31. Parent text said dedicated
lanes, no parent queue; Block text said parent direct-lane
queue and tracker; code has a 16-deep queue + 32 tracker.
Verified before ruling: `DTLBPorts = 7` = 3 load + 2 STA +
1 vector STA + 1 entry-driven retry, each edge dedicated, no
arbitration; ports match peak request rate exactly, so the
queue is pure cost. Ruled: dedicated lanes stand, queue
removed, tracker sized to lanes in flight; Block queue text
amended to the lane form. The dup `(is_sq, tlb_hint)` tracker
incarnation check is semi-auto regardless. Group P7.
Rejected: (a) queue+tracker stands, amend Parent text.

### Grill 5 — early-completion ownership: keyed hint

Human-ruled 2026-12-31, on LSQv2 spec chat suggestion.
Two live producers: adapter age-hold (early pop held at
least 3 cycles, blind, NACK cancels, `seqnum` zeroed, length
underived) versus FUPool boundary early. Ruled: ADR-0006
keyed-hint form — hint carries key, NACK retracts by key,
MemIQ broadcast keyed likewise; age-hold retired, hold falls
out entirely. Grounds: LoadUnit owns early-complete tracking
and compensation in spec, settles `fu_real_complete` at most
once, replays never re-early; age-hold is an unkeyed timing
guess and seqnum zeroing breaks identity; FUPool early moves
ownership away from the spec home. Keyed retract preserves
identity, exactly-once by key, no age constant. Groups C A2,
N2; semi-auto P2, P3 (vector lead path) land with it.
Rejected: keep adapter age-hold; FUPool Q16 ownership.

### Grill 6 — frontier ownership: published visibility

Human-ruled 2026-12-31. Which PSQ value is the visibility
frontier: code `raw_visibility` or spec-named published
`visibility`. Ruled: published `visibility` is the frontier;
consumers read the single publication point; registration
formula already exact, `sq_snap` half semi-auto (A3).
Frontier production itself is the prefix fold (B5, Q10).
Group C W1. Rejected: `raw_visibility` stands, spec renames.

### Grill 7 — snoop E1: implement to spec, LSQ side only

Human-ruled (a) 2026-12-31. Parent always returns true,
adapter ignores the response. Ruled: E1 is a missing
function, implement the snoop response to spec — consistent
with Grill 1. Owner note: the DCache owner is already
working on snoop; this series coordinates with that work and
implements the LSQ side only, no duplicate snoop source.
Semi-auto regardless: Parent authoritative TLBI check,
adapter shadow removed, drain completion by entry identity.
Group A5. Rejected: (b) composed tie-off record, port
retained.

### Grill 8 — pre-selection revoke: selection stands

Human-ruled 2026-12-31, on timing. Background: a load
registers in RAW watching an older store; if the load
replays or faults the registration is revoked; the store
address lands the same cycle the entry was pre-selected for
the match check. Spec does not answer directly; both
readings are defensible from the text (spec chat confirmed;
its recommendation, step order wins, is reasoning from
revoke semantics, not a clause). Timing priced: selection
stands keeps the match path CAM compare to nuke with the
selection registered, no revoke input; revoke-wins merges
the revoke bit into match enable same cycle, about 1-2 FO4
extra on the match path, or registers revoke and delays the
nuke one cycle. Ruled: selection stands, match fires.
Group C W4. Rejected: step order wins, revoke kills match.

### Grill 9 — StoreSet same-index: load-strict overwrites

Human-ruled 2026-12-31. Store and load hash the same SSIT
index: load-strict writes over the store slot, or the store
keeps its slot. Timing priced equal: either priority is one
mux level on the training write path, off the issue path.
Owner direction: timing equal, select the performance-better
form. Ruled: load-strict overwrites the store slot (strict
wait avoids the nuke; store prediction relearns). Group
C S5. Rejected: store keeps slot.

### Grill 10 — intra-bundle threshold order: pre-bundle

Human-ruled 2026-12-31, on timing. A mid-bundle item crosses
the StoreSet clear threshold: later items in the same
`alloc_store` bundle see cleared SSIT or pre-bundle SSIT.
Timing priced: cleared-sequential serializes threshold
compare, clear, and later-item SSIT read inside the bundle,
chain depth grows with bundle width on the alloc path;
pre-bundle snapshot reads one state in parallel, clear
applies next cycle, one snapshot register. Performance
difference negligible (prediction only, threshold rare).
Ruled: later items see pre-bundle SSIT. The multi-thread
bundle half is semi-auto (per-item tid, per-thread counters).
Group C S3. Rejected: later items see cleared SSIT.

### Grill 11 — dictionary boundary: mechanism + identifiers

Human-ruled 2026-12-31, on LSQv2 spec chat suggestion.
Doc management only, no HW or code effect. Ruled: register
mechanism terms (`flushAfter`, threshold clear, settle
channel, release marking) and identifiers (SSIT, LFST,
`storeList`) with homes; gloss generic English in place.
Boundary by semantic load: a coined term carrying mechanism
semantics or identifier spelling registers; compositional
phrases do not. Note for the record: this boundary is
narrower than the hw-dev spec-write skill rule, which says
register every coined term when coined, short names included.
The human ruling stands over the skill for this spec set;
the divergence is recorded here so a later skill-conformance
pass does not silently re-register the glossed set.
Group C D1; D2-D4 semi-auto. Rejected: register all coined
terms; identifiers gloss-only without homes.

## Semi-auto-ruled headline forms

Full per-group form, deciding rule and HW price are in the
disposition cluster tables (A: B1-B8, P1-P10, V2-V6, S2-S8,
Q1-Q10, A1-A6; B: LU-1..LU-18, SU-1..SU-16, V-1..V-12,
MB-1..MB-14, LRQ-1..LRQ-14, SS-2/SS-4/SS-5/SS-6;
C: R1-R10, W2-W11, L4-L8, S2-S11, T1-T12, D2-D4, N1-N4,
P1-P3, U1-U3, A1-A6). Headline forms:

- Identity: PSQ slot reserved at `write_addr` preview, park
  allocations counted, incarnation writer checks on every
  meta/slot writer, rob extended key end to end, newborn
  alloc-mask (no generation field), `n+2` ring keys restored
  over u64 `pos` (saving). Spec stands; width by range.
- Loss paths: Root1 pacing extended to canWB/redirect, TLB
  reissue and deferred-fire staged outputs; merged RAW
  `c_raw_wb` call with deferred queue; release serialized
  1/cycle with backpressure; sticky violation holds;
  overflow fail-loud, silent drops removed, caps sized by
  range or backpressured. Bandwidth coherence.
- Spec stands implemented in the current owner: page-cross
  gate, s2 ordering gate, park refresh/requery, nack form,
  `cbo.zero`, dest-release, MergeBuffer truncation
  restore/segment-hold from latched `old_vd`, sibling cover
  serial 1/cycle, SEW geometry and `sext` single conversion
  at MergeBuffer alloc, vse per-cflow mask-gated delivery
  dedup, AMO.W sign-extension (SS-2, ISA-defined).
- Code stands, spec amended, correctness-equivalent
  Parent-substituted forms named with their owner; dead
  fields removed or wired (`vsq_ref`, `requery`,
  `pair_vsq_ref`, `cbo_zero`, `aq_class`, `amo_std_done`,
  `kill_cflow`, hints); `NUM_FUS_MEM=7` spec amendment.
- Frontier prefix fold replaces min-scans; unordered drain
  pop-on-accept; whole-window CAM scans removed; cancel
  safe arm; sibling `rob_idx` unique per uop (AMO pair
  carve-out the one shared case).
- Neighbour contracts: paired form text conformed (N1, N4),
  release exactly-once end to end (N3), ADR-0005/0006/0008
  edges and hint/keep-cancel tables written into the LSQ spec
  (P1), fence cut pred/succ bits (U1), order arrays
  parameterized by thread count (U2), paired order field and
  PMA/async-fault residue (U3).

## Spec folds owed

- Grill 2: modulo derivation + carry-out hi fault, StoreUnit
  and LoadUnit split clauses.
- Grill 3: done, uncommitted (record above); code in DEV2-S6.
- Grill 4: Block DTLB queue text to dedicated-lane form.
- Grill 6: dictionary frontier entry names published
  `visibility` as the frontier (closes D4 provisional).
- Grill 8: RAW selection-stands clause at the revoke edge.
- Grill 9: StoreSet same-index load-strict priority clause.
- Grill 10: StoreSet pre-bundle snapshot clause.
- Grill 11: dictionary registrations per boundary; D2-D4
  qualification, split and dedup edits.
- Semi-auto CODE forms: spec names the actual owner/form
  (Parent-substituted effects, `NUM_FUS_MEM=7`, payload
  alignments, batch rates, retired clauses with no consumer).
- Neighbour tables P1 from ADR-0005/0006/0008; any code delta
  they expose is priced when the tables land, not assumed.

## Strikeable judgment calls

- J1: ring-key restoration (B3) retires u64 `pos` from
  stored/routed state, probe/debug only if kept at all.
- J2: PSQ reserve-on-preview (Q3) over recount CAM.
- J3: release serialization depth 1 (N3) on the argument the
  producer rate is 1/cycle and the burst was bridge-created.
- J4: MergeBuffer sibling cover serial 1/cycle (MB-12) and
  truncation restore reusing latched `old_vd` (MB-9), no new
  data buffer or write bandwidth.
- J5: dictionary boundary narrower than the spec-write skill
  (Grill 11 note).

## Out of scope / coordination

- E1 snoop source: DCache owner; LSQ side only here.
- Neighbour contract closure order (L1D-1, PL2-1, PL2-4, B2)
  stays with its queue rows; this series lands the LSQ-side
  text and exactly-once forms named above.
- Full Sail lockstep vector ELF, ACT4 and full-suite verdicts
  remain CI-tier; targeted tests locally, per standing rule.
