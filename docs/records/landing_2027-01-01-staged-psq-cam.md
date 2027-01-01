---
kind: landing
date: 2027-01-01
topic: staged-psq-cam
queue-id: LSQ-17
blocks: [LSQv2_Block, LSQv2_LSQParentCL, LSQv2_LoadUnit, LSQv2_PhysicalStoreQueue]
supersedes: []
---

# Staged PSQ forwarding CAM

Human-ruled 2027-01-01: staged CAM search, with the
s2 selected number configurable. Baseline Nova 14c1741
plus the uncommitted chunked-walks landing. Uncommitted
at landing.

- Config: `ForwardHashBits` default 10 and
  `ForwardSelectWidth` default 8 at every tier
  (Block 2.3, 2.4). Asserts bound the hash width by
  the page address and the select width by `PSQSize`
  (Block 2.6).
- Stage one at load s1: `forward_prefilter` (Parent
  W49) tests line offset bits [11:6] and chunk summary
  overlap. The chunk summary is 8 bits, one bit for
  each 8-byte part of `byte_present`. The full byte
  overlap test waits for verify. The mask latches per
  load slot. A fault, diversion, or gate hit discards
  the mask with no side effect.
- Stage two at load s2: `forward_query` tests
  `fwd_hash` equality on the stage-one mask. The hash
  folds the page physical address by exclusive OR.
  The low segment is exactly `ForwardHashBits` wide.
  Eligibility rechecks at s2: allocated, address
  valid, owner thread, window, owner conjunct,
  intra-uop guard, and the exclusion census.
- Epoch side check: an entry or beat record that
  lands between s1 and s2 bypasses the stage-one
  mask. Stage two tests the record directly for
  offset, chunk summary, and hash. The query epoch
  and visibility stamp stay at s2.
- Select and verify: stage two selects at most
  `ForwardSelectWidth` candidates. Stage three
  verifies the batch at load s3. The verify compare
  tests the higher page segments and excludes the
  low hash segment. Hash equality plus higher
  equality proves low equality. Classification reads
  entry state at verify time.
- Pin: a matched candidate is pinned until its batch
  verifies. Drain pop, cancel free, and replay-free
  of a pinned entry wait. Cancel logical death stays
  immediate. The wait is bounded by the batch count.
- Accumulator: each batch folds into one per-slot
  accumulator. The accumulator holds the youngest
  verified match over all three classes, its class
  and cover, its latched data, and the full-cover
  count of its uop. The count decides the
  duplicate-cover arm. No per-batch decision settles
  the response.
- Overflow: a matched count over the select width
  returns `overflow[slot]` in the s2 cycle. The lane
  stalls in place. Later cycles select and verify
  one batch each, pipelined together. Extra latency
  is the batch count minus one. State is per lane.
  One lane never stalls another lane.
- Early fire: overflow cancels a pending early pop
  at the s2 edge. An early-fired pass takes
  `fu_nack` at the overflow edge. The delayed fate
  never carries the first nack.
- Park: a park pass reruns `forward_prefilter` at
  s2. The rerun replaces the stale s1 mask. Replay
  re-issue enters at s0 and takes the normal path.
- Beat records carry `fwd_hash`, `chunk_present`,
  `byte_present`, `memory_type`, and `cbo_class`,
  copied at drain issue. A beat record is a
  forwarding candidate. Judgment, strikeable: a
  youngest beat match returns `incomplete` at its
  VSQ id, because the beat holds no PSQ data copy
  and the prior text left the outcome unstated.
- Entry fields `fwd_hash` and `chunk_present` write
  at `write_addr` and at the section 3.9 fresh-result
  landing. Both are valid only with `addrValid`.
- Dictionary registers chunk summary and forward
  prefilter. Parent wiring table gains W49 and
  holds 61 rows.

Residual grills from the audit stay open: three CAM
searches per cycle, selected-candidate routing form,
and the youngest-data mux form.

Code conformance is owed in the deviation chat:
prefilter port, hash and summary fields, per-lane
select and accumulator, pin, overflow stall and
nack edge, beat-record fields.

Clarity expansion (2027-01-01 audit, no mechanism change):
- The park bullet above is superseded. LSQ-34
  deletes the park forwarding rerun. A park pass
  fires no fresh `forward_prefilter` and no fresh
  `forward_query`. The s2 miss stands for the
  whole park. Replay re-issue still enters at s0.
- The matched count for overflow is the stage-two
  survivor count, before exact byte overlap.
  False positives count toward overflow.
- The batch partition order is free. Each matched
  candidate enters exactly one batch. The settled
  outcome reads the union over all batches.
- The pin covers every matched candidate from
  the stage-two match, unselected overflow
  candidates included. It releases at that
  candidate's own batch verify. A beat record
  takes no pin.
- The epoch side check covers a landing after
  the stage-one latch and before the stage-two
  committed-state read. A landing after that
  read is a post-s2 landing. RAW and visibility
  own it.
- The accumulator resets for each query. Its
  full-cover count is for the youngest supplier
  uop only. A younger non-supplier match
  discards the count.
- At `ForwardHashBits = PAWidth - 12`, no higher
  segment stands and the verify compare is
  vacuous. Byte overlap still decides.

