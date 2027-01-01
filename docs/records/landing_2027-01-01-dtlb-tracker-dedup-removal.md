---
kind: landing
date: 2027-01-01
topic: dtlb-tracker-dedup-removal
queue-id: LSQ-31
blocks: [LSQv2_LSQParentCL, LSQv2_Block]
supersedes: []
---

# DTLB tracker dedup removal

Human-ruled 2027-01-01, array read audit:
the parent DTLB tracker's allocation match
(R at most 7 searches, E16, M69 incarnation
compare) is deleted. Duplicate suppression
moves to the MMU. Baseline Nova 372f017
plus the uncommitted banking, NSQ ring,
pending-integration, held-dest, victim
presearch, and LRQ counter batches.
Uncommitted at landing.

- The tracker entry carries `valid`, the
  hint key `(is_sq, tlb_hint)`, the owner
  `tid`, and the allocation age (Parent
  1.2a row 19a, Parent 2). The incarnation
  identity (tag, vaddr, cmd) is deleted.
  No entry field names the request beyond
  its hint.
- Every accepted miss notice allocates a
  fresh free-list entry. No allocation path
  compares the notice against live entries.
  The exact-re-presentation reuse arm and
  the recycled-pair fresh-entry arm are
  both deleted. The allocation CAM is gone.
- The tracker's derived state is count and
  age only: the per-thread outstanding
  count drives `tlb_walk_done[tid]`, the
  total count against `DtlbTrackerEntries`
  drives the full judgment, and the
  allocation age orders slow-channel
  answers, oldest tracked walk first.
- A walk answer frees the oldest entry
  whose hint key it matches. The match is
  narrow: hint width plus `is_sq`, at
  `SlowWalkChannels` answers in a cycle.
  The requester slot that owns the hint
  (LRQ entry or store `tlb_txn` slot) is
  held until its echo is matched and
  dropped, so no two live incarnations
  share one hint key and the oldest-match
  free names the answer's own entry.
- External conformance, MMU-owned, no MMU
  file changed here: the MMU owns duplicate
  suppression. It emits exactly one miss
  notice and exactly one walk answer for
  each accepted request incarnation. A
  re-presentation of a tracked incarnation
  is MMU-internal and emits no second
  notice. This extends the miss-notice and
  slow-channel conformance already owed on
  the MMU side.
- Judgment call, strikeable: the
  oldest-match free form. It rests on the
  hint-slot hold above. If a future form
  recycles a hint before its echo drops,
  the free match needs a generation term
  and this landing's form must be revisited.
- Code conformance is owed by the deviation
  chat (LSQ-31).
Clarity expansion (2027-01-01 audit, no mechanism change):
- Notation is defined once at Block 0: R consumers
  in one cycle, E entries examined, B bits for each
  entry, M the CAM match-key width, endpoints
  R x E x B, and R x E x M for a CAM search. This
  landing's deleted search is at most 7 x 16 x 69,
  at most 7,728 endpoints. R is `DTLBPorts` at
  parity. E is `DtlbTrackerEntries`. M69 is the
  incarnation identity width, tag plus vaddr plus
  cmd. No per-field width split stands in the spec.
- Accepted has three events. A lane accepts a
  `translate_req`. The MMU accepts the incarnation.
  The tracker accepts a miss notice by allocating.
  A full tracker accepts no notice. The load lane
  holds, and the store re-issue retries. No
  accepted request drops. An L1 hit or fault
  allocates no entry and counts in no count.
- Incarnation is one accepted request issue. A
  re-presentation before the walk answer is the
  same incarnation and emits no second notice. A
  new issue after the answer, or after a squash
  kill and refetch, is a new incarnation. Derived
  reading, flagged: the spec states the one-notice
  one-answer contract per accepted incarnation.
  The spec does not name the squash boundary of
  an incarnation in words.
- Hint hold owners are the LRQ entry, under
  `tlb_echo_pending` and the echo hold, and the
  store `tlb_txn` slot, freed only at its result
  landing and never on kill. The hold is why no
  two live incarnations share one hint key, and
  why the oldest-match free names the answer's
  own entry. The hint key is `(is_sq, tlb_hint)`.
  The load hint is `lrq_idx`. The store hint is
  the `tlb_txn` slot id.
- Age is miss-notice allocation order. Age orders
  the oldest-match free and the slow-channel
  arbitration, oldest tracked walk first, at most
  `SlowWalkChannels` answers in one cycle. A
  younger ready answer holds in the MMU. Residue:
  the age field width, its wrap form, and the
  same-cycle allocation order of several notices
  stand in no spec sentence. Code conformance
  must state all three.

