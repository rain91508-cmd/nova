---
kind: landing
date: 2027-01-01
topic: park-forwarding-rerun-delete
queue-id: LSQ-34
blocks: [LSQv2_LoadUnit, LSQv2_PhysicalStoreQueue, LSQv2_LSQParentCL, LSQv2_LoadQueueRAR]
supersedes: []
---

# Park forwarding rerun deletion

Human-ruled 2027-01-01, array read
audit: the park-loop forwarding rerun
(potential R6 searches, E64, M44 staged
key: 3 fresh s1 lanes plus 3 park
reruns) is deleted. Baseline Nova
372f017 plus the uncommitted banking,
NSQ ring, pending-integration,
held-dest, victim presearch, LRQ
counter, DTLB tracker, W46 custody,
and retry-index batches. Uncommitted
at landing.

- Park form: a row-5 pass (cacheable
  forward miss, PA read not accepted)
  holds `hold.park` and retries the
  cacheable PA read plus the query-only
  RAR `requery` each cycle (LoadUnit
  3.3 #4, 3.5). No fresh
  `forward_prefilter` and no fresh
  `forward_query` run. The s2 forward
  miss stands for the whole park. The
  forward-hit park exit and the
  `data_invalid` / `incomplete` /
  `cbo_blocked` park replay exit are
  deleted with the rerun. Exits are the
  accepted PA response (row 6), the RAR
  violation fire (row 4, park
  continues), and redirect or RAW nuke
  kill (row 1).
- Sites conformed: LoadUnit stage map,
  1.2 prefilter and query rows, 3.3 #4,
  3.5; PSQ 1.1 `forward_prefilter` row;
  Parent 1.2b W49; RAR 3.4 park
  re-query denied-cycle sentence. The
  RAR `requery` itself stands: it is a
  separate mechanism from the forwarding
  rerun, and its bank-port denial still
  stalls the park iteration and the PA
  attempt together.
- Soundness conditions, stated at
  LoadUnit 3.5: park entry is a miss,
  so no dependent store exists to
  record. Every landing that can turn
  the miss into a hit or an incomplete
  arm is a RAW presentation site (STA
  s1, replay re-STA, PSQ 3.9 deferred
  landing). A registered pass keeps its
  RAW registration across the park, and
  that landing nukes it, `hold.park`
  included, through row 1. An
  unregistered pass stands past the
  visibility frontier for its `sq_snap`,
  every older store is resident or
  drained-visible, and the miss is
  stable. Data-only landings create no
  candidate from a miss. The
  split-sibling partial-write case keeps
  the RAW nuke as its repair, unchanged.
- Judgment call, flagged strikeable:
  the RAR `requery` is kept. Deleting
  it is a separate ruling. The park
  therefore still consumes a RAR bank
  query port each cycle, and a denial
  still delays the PA retry by that
  cycle.
- Residue: code conformance owed to
  the deviation chat, park-nuke
  qualification (registered park nuked
  by a mid-park landing, unregistered
  park stable to PA acceptance).
