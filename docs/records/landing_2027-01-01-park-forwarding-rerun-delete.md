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
Clarity expansion (2027-01-01 audit, no mechanism change):
- Notation at Block 0. The deleted rerun is
  potential R6, E64, M44: 6 x 64 x 44, 16,896
  potential endpoints. R6 is 3 fresh s1 lanes plus
  3 park reruns at parity. M44 is the staged
  forwarding key width. The word potential stands:
  the rerun cost stands only in park cycles.
- Rows: row 1 kill, row 2 fault, row 3 replay,
  row 4 RAR violation fire and continue, row 5
  park, rows 5c and 5d split partial writes, row 6
  complete, row 6b no visibility park. Priority is
  in row order. Row 4 is orthogonal to rows 5, 5c,
  5d, and 6. A row-5 pass cleared rows 1 to 3.
  Hit, incomplete, `data_invalid`, and
  `cbo_blocked` outcomes take no park exit. Those
  outcomes stand at s2 and take their s3 rows.
- Timeline stands at LoadUnit 3.5. Prefilter at
  s1. Query bundle and first PA attempt at s2.
  Row 5 at s3 takes `hold.park`. Each park cycle
  scans the RAR `requery` and attempts the PA
  read, unless the bank port denies the cycle. A
  denied cycle attempts no PA read and owes no
  RAR response. A granted requery at N registers
  `resp[slot]` at N+1. The fate consumes the
  latest response. PA acceptance ends the attempts.
  The pass holds in s3, not in `hold.park`, until
  the matched response lands at row 6.
- Definitions stand at LoadUnit 3.5: forward miss,
  registered pass, unregistered pass,
  candidate-creating landing, data-only landing.
  Park names four mechanisms in the set. This
  landing deletes the rerun in the D-Cache-wait
  park only. The `C_TM` walk park, the LRQ replay
  wait, and the PSQ data-only park stand.
- RAR order: the requery is query-only. It
  allocates nothing and re-registers nothing. The
  registration persists across the park. A younger
  registration or a release mid-park is seen by
  the next granted requery, visibility at Q at or
  after N+1 for an entry allocated at N (RAR 4).
  Each re-presentation supersedes the prior scan.
  A violation response fires row 4 once, sticky,
  and the park continues. Derived reading,
  flagged: once is the first violating response.
  A later violating response adds no second fire
  for the same pass. No spec sentence states the
  repeat arm in words.

