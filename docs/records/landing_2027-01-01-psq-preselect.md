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
