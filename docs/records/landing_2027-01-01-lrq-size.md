---
kind: landing
date: 2027-01-01
topic: lrq-size
queue-id: LSQ-18
blocks: [LSQv2_Block, LSQv2_LoadQueueReplay]
supersedes: []
---

# LRQ depth half of VLQ

Human-ruled 2027-01-01: reduce the LRQ to half of
the VLQ. Baseline Nova 14c1741 plus the uncommitted
chunked-walks and staged-PSQ-CAM landings.
Uncommitted at landing.

- Parity: `LRQSize` 120 to 60, half of `VLQSize`
  120 (Block 2.2). Scaled tiers take `VLQSize/2`:
  120 at VLEN 256, 240 at VLEN 512 (Block tier
  table). The old scaled form `8·MaxFlowNum` is
  gone.
- Minimal stays 24 (Block 2.4). The minimal depth
  does not halve. Half of the minimal `VLQSize` is
  12, below `MaxFlowNum` 16.
- SMT capacity floor: `LRQSize ≥ NumEnabledThreads
  × MaxFlowNum` (Block 2.6, config-sweep assert).
  Each enabled thread can hold one maximal uop's
  cflows at the same time. The floor bounds the
  aggregate depth only. The floor is not an
  admission reservation. The LRQ stays one shared
  pool with no per-thread admission floor (LRQ 2).
  Parity 60 admits at most three enabled threads
  at the default depth. Four enabled threads need
  `LRQSize ≥ 64` or the configuration is invalid.
- No mechanism change. Generation backpressure,
  partial accept, replay entry reuse, and the
  full-queue squash-breaker already treat the
  depth as an independent throughput parameter
  (I12). A smaller depth caps concurrently blocked
  cflows at 60 at parity. Excess load uops stay
  ungenerated. The breaker fires sooner under
  pathological mixes. That cost is performance,
  not liveness.
- Read-audit effect: broadcast scans over LRQ
  entries halve. The `block_ref` frontier compare
  is 60 entries by 9 bits, 540 endpoints for each
  consumer at parity. Candidate selection banks
  hold 20 entries each at parity. The entry id
  narrows by one bit at parity.
- Residence cost, stated for revisit: at three
  completions for each cycle, the parity depth
  covers about 20 cycles of mean residence. The
  old depth covered about 40 cycles. Long-latency
  loads and replay waits hold entries. If the L2
  latency lands above about 15 cycles, revisit
  the default toward 64 to 80.

Code conformance is owed in the deviation chat:
depth parameter, tier defaults, and the SMT floor
assert. No interface change. Entry-id width
derives from the depth.

Clarity expansion (2027-01-01 audit, no mechanism change):
- The half form is the tier default, not a
  constraint. A custom depth needs the Block 2.6
  floors and `LRQSize % free_width == 0`. A depth
  of 64 for four threads meets both. A depth of
  65 meets the SMT floor and fails the invariant.
- Bank counts are 20 for each bank at parity and
  8 at minimal, by `bank = lrq_idx mod LoadPorts`.
  A custom depth that `LoadPorts` does not divide
  gives counts that differ by at most one.
- The entry id is `IdxW(LRQSize)` wide: 6 bits
  at parity, one bit below the old depth.

