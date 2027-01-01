---
kind: landing
date: 2027-01-01
topic: store-continuation
queue-id: LSQ-12
blocks: [LSQv2_LSQParentCL, LSQv2_Block, LSQv2_MergeBuffer, LSQv2_VirtualStoreQueue]
supersedes: []
---

# Split vector-store replay continuation

Human-ruled 2027-01-01. The user
agreed the frontend-regeneration
framing: regeneration is another
vector store dispatch from the
captured ordinal with `vstart`
context, and the LSQ is not the
owner of re-execution. The LSQ
supplies the boundary, the ordinal,
and the disposition join. Baseline
Nova `ad33306`, tree clean.
Uncommitted at landing.

## Problem, with context

A vector store dispatches as
several uops with ordinals 0 to
`sib_total − 1`. A squash boundary
can fall inside the instruction.
The surviving prefix may already
have retired or drained bytes.
The killed suffix must regenerate
with fresh identities. Replay from
PC plus length skips the suffix.
Complete re-expansion repeats the
prefix, which is wrong after a
prefix drain and duplicates a
device access. The load half landed
earlier as one MergeBuffer record
for each thread (MergeBuffer §3.6).
A split vector store has no
MergeBuffer record, so the store
home, capture form, and disposition
join were the LSQ-12 residue.

## Mechanism

- Home: `state_store_continuation[tid]`
  in the LSQ parent, one register
  for each thread, 158 bits at
  parity: `valid` 1, `template`
  112, `vl` 8, `vstart` 8,
  `next_ordinal` 7, `attempt` 2,
  `owner_base_rob_idx` 10,
  `sib_total` 7, `nf` 3 (Parent §2,
  §3.9). Capture squashes every
  younger instruction of the thread
  and regeneration occupies dispatch
  before new thread dispatch, so
  one register is sufficient. No
  pool, CAM, per-entry field, or
  pinned sibling-0 VSQ entry stands.
  The MergeBuffer stays load-only.
- Capture: squash fan-out order 1b
  classifies the boundary before the
  VSQ and PSQ cancel ranges apply
  (Parent §3.2). The boundary must
  fall inside a split vector store
  with a non-empty surviving prefix
  and no executed fault in that
  prefix. The ROB or Decode template
  source presents template, `vl`,
  `vstart`, `nf`, `sib_total`, and
  the sibling-0 `rob_idx` at the
  nuke. No template latches at
  sibling-0 dispatch. An ordinal-0
  boundary is a whole kill and
  captures nothing.
- Segment chunk-granular capture: a
  boundary inside a segment chunk
  rounds `next_ordinal` down to the
  chunk-start ordinal. The surviving
  fields of that chunk cancel with
  the killed suffix; fan-out orders
  2 and 3 extend to the chunk-start
  VSQ position, and chains, credits,
  and NSQ holders die by existing
  paths exactly once. No field of
  the replaced chunk has drained:
  chunk validation gates every field
  drain (VSQ §3.2 #1b) and the killed
  fields never validate, so no field
  holds `canWB`. Regenerated fields
  take consecutive fresh VSQ
  positions with the original
  `chunk_idx`, so the range
  validation form stands unchanged.
- Faulting prefix: an executed
  prefix fault (`fault` with
  `executed`) blocks capture. The
  instruction takes the trap
  disposition at the head and the
  suffix does not regenerate before
  it; architectural resume
  re-executes from the trap
  `vstart`. A probe fault alone
  (`fault` without `executed`) does
  not block capture: the redirect
  epoch clears it in the same
  fan-out and the regenerated chunk
  revalidates.
- Regeneration: the parent presents
  `(tid, template, vl, vstart,
  next_ordinal, attempt, sib_total,
  nf)` to the frontend. The frontend
  re-expands from `next_ordinal`
  only. Each regenerated uop re-runs
  Rename and takes fresh ROB, VSQ,
  and NSQ identities and fresh PSQ
  credits under ordinary admission
  and NSQ parking. `uop_idx` is the
  ordinal and `sib_total` is the
  original count. The prefix does
  not re-dispatch. Acceptance of
  ordinal `sib_total − 1` clears
  `valid`. Stale trace or IQ work
  cancels by `attempt` mismatch.
- One disposition: prefix and
  regenerated uop retirements are
  internal progress. Architectural
  retirement stands at the last
  sibling retirement, joined by the
  ROB `uop_idx` and `sib_total`
  form. The parent register is not
  the disposition carrier and may
  clear before that retirement. A
  faulting sibling traps at the ROB
  head with VSQ fault detail and
  the chunk `vstart` form.
- Second nuke and whole kill: a
  second boundary inside the suffix
  re-captures with the next
  `attempt`, before or after full
  suffix acceptance. A boundary at
  or before sibling 0 clears `valid`
  and refetches the whole
  instruction; no prefix entry holds
  `canWB` then, because retire, trap
  grant, and head grant each imply a
  boundary inside or after the
  instruction. Reset and thread exit
  clear `valid`.
- Clarity conformance in the same
  landing: Block §3.5(a) point 4 no
  longer states the retired load
  form (fault-record home, sibling-0
  template latch, surviving map).
  It now names both homes, capture
  at the nuke, chunk rounding, and
  the prefix derivation. MergeBuffer
  §3.6 point 4 names the parent
  register as the store home. VSQ
  §3.2 #1b states the regenerated
  chunk form. The dictionary gains
  `store continuation`.

## Judgments flagged strikeable

- `sib_total` and `nf` are stored
  explicitly (7 and 3 bits) instead
  of derived from the template and
  `vl`. The template format is
  external, so derivation would leave
  the acceptance test and the chunk
  rounding ambiguous for the
  implementer.
- No `release_rob_idx` field
  stands. The audit form carried one
  for the disposition join, but the
  register must clear at full suffix
  acceptance so a later capture can
  reuse it, and a disposition-phase
  register would collide with a
  younger capture. The ROB ordinal
  form carries the join instead.
- The presentation tuple has no new
  LSQ port in this landing. The
  frontend port form is owed with
  the external conformance below,
  matching the load-side treatment.
- An executed prefix fault blocks
  capture instead of regenerating
  behind the faulting head. The trap
  disposition and architectural
  resume already cover the suffix,
  so regeneration before the trap
  buys nothing.

## External conformance owed

No ROB, Decode, Rename, or Commit
file changes in this landing.

- ROB/Decode: present template,
  `vl`, `vstart`, `nf`, `sib_total`,
  and sibling-0 `rob_idx` at capture,
  surviving prefix retirement, for
  original and regenerated siblings.
- Frontend: regenerate from
  `next_ordinal` before new thread
  dispatch; cancel stale work by
  `attempt`; define the presentation
  port form.
- Rename: re-rename suffix sources
  at the restored boundary state.
- Commit: one architectural
  retirement or trap by the ordinal
  form on original and regenerated
  siblings.

## Qualification cases owed

With LSQ-12 code conformance:
boundary after a drained prefix;
boundary before any prefix drain;
ordinal-0 whole kill; second nuke
inside the regenerated suffix before
and after full acceptance; whole
kill after capture; executed prefix
fault standing at capture; probe
fault at capture; suffix fault after
regeneration; segment boundary
inside a chunk; segment fault in a
surviving field; NSQ-parked suffix
holders; PSQ credit return and fresh
reservation; stale IQ work by
attempt; SMT thread independence.

## Clarity audit expansion (second audit)

Segment rounding proof was unsound as first stated.
Chunk validation can complete before the boundary.
A surviving field can hold `canWB`, retire, or drain.
Rounding now applies only with no such surviving field.
With a drained surviving field, capture does not round.
Regenerated fields join the surviving chunk validation.
Numeric segment example stands in Parent §3.9.
Rounded-to-zero capture is distinct from whole kill.
Blocked capture clears a standing register. Template is
opaque to LSQ. Captured `vstart` is context, not suffix
start. Acceptance means dispatch admission, including
NSQ-parked acceptance. Matching reads thread, `attempt`,
and expected ordinal sequence. Widths are symbolic:
`vl` and `vstart` are `VlmaxW`. `sib_total` stores count
itself. `owner_base_rob_idx` consumer is stated.

Residue needing ruling: classification sideband form at
fan-out order 1b; extended cancel-start formula for parked
or partly freed prefix; squash-source eligibility table;
same-cycle fault and acceptance races; probe-fault prefix
revalidation owner; attempt wrap proof; frontend port form.
Qualification adds boundary inside fully validated chunk
with field 0 drained.
