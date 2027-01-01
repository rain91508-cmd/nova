---
kind: landing
date: 2027-01-01
topic: psq-preselect
queue-id: LSQ-36
blocks: [LSQv2_PhysicalStoreQueue]
supersedes: []
---

# PSQ re-issue and deferred-fire preselection

Human-ruled 2027-01-01, array read
audit, ordered scans 1-by-1: the
section 3.9 re-issue selection and
deferred-fire arbitration (each
R1, E64, B17, 1,088 endpoints)
pre-select a registered candidate,
so arbitration has a whole cycle.
The pipelined scan endpoints stand
waived: preselection is a timing
fix, not an endpoint reduction.
Baseline Nova 372f017 plus the
uncommitted banking, NSQ ring,
pending-integration, held-dest,
victim presearch, LRQ counter,
DTLB tracker, W46 custody,
retry-index, park-rerun, and
redirect-clean batches.
Uncommitted at landing.

- Form: selection and fire are
  separate cycles on both lanes
  (PSQ 2, 3.9, 4). One candidate
  register serves the re-issue
  lane (`state_reissue_candidate`).
  One register serves each
  deferred-fire port
  (`state_deferred_candidate
  [DeferredFirePorts]`, default 1).
  Each register holds identity
  only: valid, `ps_idx`, `tid`,
  `vsq_id`, `alloc_gen`, about
  20 bits at parity. No register
  holds a payload. The selection
  cycle scans committed entry
  state and registers the winner.
  The next cycle reads the entry
  by direct index, rechecks it,
  reads the payload from the
  entry, and fires. While one
  candidate fires, the scan
  preselects the next and
  excludes every firing `ps_idx`.
  Steady-state throughput is
  unchanged: one re-issue per
  cycle, `DeferredFirePorts`
  deferred fires per cycle. The
  scan shares no cycle with
  payload read, `tlb_txn`
  allocation, the request
  presentation, or the RAW
  presentation.
- Fire recheck, both lanes: the
  candidate drops with no fire
  when the owner VSQ entry is
  cancel-marked, when the slot
  is not allocated, or when
  `tid`, `vsq_id`, or `alloc_gen`
  does not match. The re-issue
  lane also drops when
  `no_valid_translation` is
  clear, when `has_exception` is
  set, or when a `tlb_txn` slot
  is already pending. The
  deferred lane also drops when
  the entry has left the
  pending-fire set or when
  `deferred_fired` is already
  set. A drop idles the lane or
  port for that cycle. No
  fallback scan runs in the fire
  cycle. The next preselected
  candidate fires in the cycle
  after. A same-cycle replay-free
  or window cancel is visible to
  the recheck. A squash emitted
  in the fire cycle itself is
  not yet visible, the same race
  as an unpreselected fire, and
  the response drops under the
  echo hold. The 3-bit
  `alloc_gen` cannot alias a held
  candidate: the candidate is
  rechecked each cycle and drops
  at the first mismatch, and the
  identity triple cannot
  reincarnate without a VSQ-id
  wrap.
- Payload at fire: `vaddr`,
  `force_virt`, and `cmd` on the
  re-issue lane, and the PA and
  byte-present map on the
  deferred lane, read from the
  entry in the fire cycle. A
  fresh result that supersedes an
  unfired older result in place
  fires its newest PA, once.
  Latching payload at
  preselection is prohibited by
  the identity-only register form.
- Blocked candidate: `tlb_txn`
  full holds the re-issue
  candidate registered, presenting
  and rechecked each cycle, with
  entry-driven allocation
  priority over a fresh
  `alloc_tlb_txn` call. A RAW
  bank-queue stall holds the
  deferred candidate the same
  way. No next preselection runs
  on a lane or port until its
  held candidate fires or drops.
- Order: oldest-first becomes
  oldest at preselection. An
  older entry that becomes
  eligible after preselection
  fires after the preselected
  younger entry: at most one
  inversion for each preselection,
  at most one added cycle of
  delay, no starvation at
  pipeline depth 1. Re-issue
  translations are independent
  and match by `tlb_hint`.
  Deferred RAW presentations are
  independent detection runs keyed
  by `vsq_id` age, nuke sets
  union, settle records push in
  actual fire order, and the
  visibility frontier holds at the
  older pending entry. The
  round-robin rotation advances
  only on an actual fire, never
  on a preselection or a stale
  drop. Work-conserving text is
  qualified by the preselection
  cycle, the stale-drop bubble,
  and the blocked hold. The wait
  bound restates to one cycle per
  pending fire ahead, plus the
  preselection cycle. First fire
  is two cycles after the Nack
  mark edge or the fresh-result
  landing edge, absent a queue
  ahead: the scan samples
  committed state only.
- Sites conformed: PSQ 2, 3.9,
  4 (timing rows, intra-pass
  step 8, same-cycle
  compositions); dictionary
  `preselected candidate` added.
  No interface, port, or payload
  width changes. No external
  conformance.
- Judgment calls, flagged
  strikeable: committed-state
  sampling (first fire at mark or
  landing edge plus two cycles)
  over same-cycle step-state
  sampling (plus one); the
  identity-only register fields
  and width; the waive of the
  1,088-endpoint pipelined scan
  on each lane, human-ruled with
  the preselection ruling.
- Residue: code conformance owed
  to the deviation chat,
  stale-candidate qualification
  (squash, replay-free, window
  cancel, retry fault, superseded
  result, blocked hold, rotation
  on fire only, bounded
  inversion).
Clarity expansion (2027-01-01 audit, no mechanism change):
- Notation at Block 0. Each scan is R1, E64, B17:
  1,088 endpoints. The excess over the 512 scan
  budget stands waived on both lanes. Preselection
  is a timing fix. It lowers no endpoint count.
  Residue: at `DeferredFirePorts` above 1, whether
  R counts ports and the waive scales with the
  port count stands in no spec sentence.
- Multiport form stands at PSQ 3.9. One distinct
  candidate stands for each deferred-fire port.
  No `ps_idx` stands in two registers in one
  cycle. The scan excludes every firing `ps_idx`
  on both lanes. Derived reading, flagged: the
  spec states exclusion of firing entries and one
  register for each port. Distinctness across
  ports follows from those two statements.
- Round-robin is across threads, per thread in
  VSQ-id age, a thread's cflows in link order.
  Rotation advances only on an actual fire. A
  preselection, a stale drop, and a blocked hold
  advance nothing. Residue: one shared rotation
  or one rotation for each deferred port stands
  in no spec sentence at ports above 1.
- Visibility and latency: the scan reads committed
  state only. A mark or landing in cycle N scans
  in N+1 and first fires in N+2, absent a queue
  ahead. Steady state fires one re-issue and
  `DeferredFirePorts` deferred fires in each
  cycle, with the next scan in the fire cycle. A
  stale drop bubbles one cycle. The deferred wait
  bound is one cycle for each pending fire ahead,
  plus the preselection cycle. Residue: no matching
  numeric wait bound stands for the re-issue lane.
- Blocked: `tlb_txn` full holds the re-issue
  candidate, with entry-driven priority over a
  fresh `alloc_tlb_txn`. A RAW bank-queue stall
  holds the deferred candidate. Both recheck in
  each cycle. No next preselection runs on that
  lane or port until fire or drop.
- `alloc_gen` is 3 bits. The identity is
  `(ps_idx, tid, vsq_id, alloc_gen)`. The recheck
  runs in each cycle the candidate stands. A
  reallocation ticks the generation. The next
  recheck drops the candidate. No alias span past
  one recheck interval stands. Payload reads from
  the entry at fire, newest value, once.

