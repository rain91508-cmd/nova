---
kind: landing
date: 2027-01-01
topic: raw-banking
queue-id: LSQ-23
blocks: [LSQv2_Block, LSQv2_LoadQueueRAW, LSQv2_LQSupport, LSQv2_PhysicalStoreQueue, LSQv2_LSQParentCL, LSQv2_StoreUnit, LSQv2_LoadQueueReplay]
supersedes: []
---

# RAW banked CAM

Human-ruled 2027-01-01: make the RAW bank count
and the ports for each bank configurable. The
total CAM request ports stay unchanged. Default
4 banks, 2 ports for each bank. Baseline Nova
372f017. Uncommitted at landing.

- `RawBanks = 4` and `RawBankPorts = 2` are the
  defaults at every tier (Block 2.3, 2.4). The
  total presentation width stays `P0Slots` = 4
  store slots in each cycle. Config asserts:
  `RawBanks` is a power of two, `RAWSize mod
  RawBanks == 0`, `RAWSize / RawBanks >= 2`, and
  `1 <= RawBankPorts <= P0Slots` (Block 2.6).
- The bank select is the low bits of the compared
  key field `key[23:2]`, never `key[1:0]` (RAW 0).
  One line names one bank on both sides. Each
  bank holds 14 entries at parity, 3 at minimal.
  Each bank has its own FreeList. A registration
  allocates in its own bank only. A full bank
  Nacks with `C_RAW`. The wake reads the own
  bank only (`raw_bank_full[bank]`).
- Three events are distinct. Presentation is a
  slot arriving at its bank in one cycle. Queue
  acceptance is the slot entering the bank FIFO
  queue, reported by the accept mask in the
  presentation cycle. P0 acceptance is the slot
  leaving the queue into the detection pipeline.
  Each bank P0-accepts at most `RawBankPorts`
  queries in each cycle. Excess queries wait in
  the bank FIFO queue, depth `P0Slots`. A slot
  that finds its queue full stalls at its
  presenter, the STA lane or the deferred-fire
  source, and presents again in the next cycle.
  No query drops.
- The `need_check` and bypass snapshot forms at
  presentation and rides the queue record. Queue
  wait therefore keeps the residence semantics.
  A registration after presentation takes no part
  in that query.
- Settle fires at P0 acceptance plus 3 cycles
  for each slot. A presentation settles at its
  last slot. Pulses fire in presentation order
  for each channel. The two channels are the
  site-1 STA channel and the site-3 deferred
  channel. Order is per channel, not global. The PSQ `settle_record` is a
  per-channel FIFO. A pair pushes at queue
  acceptance. The deferred `deferred_fired` bit,
  the StoreSet mark, and the StoreUnit notice
  ride the acceptance edge.
- The entry mask is the 8-bit chunk summary of
  `byte_present`. The query mask is the same
  summary form. Summary intersection is a
  necessary condition, not an exact byte test.
  A summary false positive is a spurious nuke,
  performance only.
- Read-audit effect at parity: one bank search
  is 2 ports by 14 entries by 22 key bits, 616
  endpoints. The mask search is 2 by 14 by 8,
  224 endpoints. Both pass the CAM budget. The
  squash mark and the visibility release stay
  broadcast scans over all 56 entries.

Judgment calls, strikeable: queue depth
`P0Slots` for each bank, derived, not a separate
parameter. The snapshot forms at the successful
presentation, the cycle the slot enters the
queue, not at P0 acceptance. A slot stalled at
its presenter snapshots at its later successful
presentation, so a load that registers during
the stall is inside the snapshot and can take a
spurious nuke. A registration after queue entry
is outside the snapshot, however long the queue
wait runs. That case needs a full
bank queue and a forwarded hit in the stall
window. The cost is performance only.

Code conformance is owed in the deviation chat:
bank partition, per-bank FreeLists and query
queues, accept-mask stall at both presenters,
settle FIFO, and the summary mask. Queue LSQ-23
carries the residue.
