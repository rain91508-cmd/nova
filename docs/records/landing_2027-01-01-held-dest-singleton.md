---
kind: landing
date: 2027-01-01
topic: held-dest-singleton
queue-id: LSQ-28
blocks: [LSQv2_LSQParentCL, LSQv2_VirtualStoreQueue, LSQv2_StoreUnit]
supersedes: []
---

# Held-dest singleton edge register

Human-ruled 2027-01-01, array read audit:
the NC SC held-dest publication was a fold
over every live VSQ entry. The list form was
overpromised. Baseline Nova 372f017 plus the
uncommitted RAW, RAR, StoreSet banking, NSQ
ring, and pending-integration batches.
Uncommitted at landing.

- One edge register for each thread,
  `state_nc_sc_held[tid]`, carries `valid`,
  `vsq_id`, `dest_phys_reg`, and `held`
  (Parent 2). The head walk captures the pair
  on the `set_sc_verdict_pending` edge, by
  direct index, only when the register is
  empty or names the same `vsq_id`
  (Parent 3.3).
- The publication rows read the register
  (Parent 3.4). No VSQ fold and no list
  stand. Capture and publication are
  distinct. Capture names the oldest pending
  SC, cacheable or NC. Publication of the
  held destination waits for the `held` bit.
  The `held` bit sets at the NC arm's
  `set_executed` fire, so Commit compares
  the destination from the retire batch
  until the W45 verdict clear. The W45 clear
  that names the register clears it. A head
  SC that reaches the walk while the register
  names an older SC is not captured and not
  dropped. The walk re-runs each cycle and
  captures it after the clear.
- Singleton soundness is by serialization,
  stated in the spec: multiple NC SCs can
  hold the VSQ bit at once, but the poll
  publishes the register entry only. A
  younger head SC takes no `set_executed`
  while the register names an older SC. It
  holds the ROB head until the older verdict
  clears the register. The walk then
  captures it. At most one retired,
  unverdicted NC SC stands for each thread.
- Judgment call, strikeable: the `held` bit
  separates capture from Commit visibility,
  so a cacheable SC in the register never
  marks `dest_release_pending`.
- Code conformance is owed by the deviation
  chat (LSQ-28). Commit reads the same
  publication name. No external file changed.
