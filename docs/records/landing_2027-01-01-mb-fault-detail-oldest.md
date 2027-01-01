---
kind: landing
date: 2027-01-01
topic: mb-fault-detail-oldest
queue-id: LSQ-22
blocks: [LSQv2_Block, LSQv2_MergeBuffer]
supersedes: []
---

# MergeBuffer fault detail oldest-only

Human-ruled 2027-01-01: fault detail
(`FaultInfo`, cause and `tval`) records
for the oldest fault only, one record
for each thread. Baseline Nova 14c1741
plus the uncommitted chunked-walks,
staged PSQ CAM, LRQ-size, fault-slim,
old-vd-drop, and completion-slim
landings. Uncommitted at landing.

- `state_fault_detail[tid]` is the one
  detailed fault record for each thread:
  owner `fs_idx`, owner `rob_idx`, owner
  `fault_elem`, and `FaultInfo`. The slot
  keeps `has_fault` and `fault_elem`
  only. No `FaultInfo` stands on a slot.
- Oldest wins, trap-class offers only.
  A trap-class fault is a non-`fof`
  fault or a `fof` fault at
  architectural element zero. A
  truncation-class fault makes no
  offer. Its disposition needs `vl_new`
  only. A younger trap-class fault sets
  the slot bit and element and sets
  `detail_missing` in its fault record.
  Its detail stands nowhere. An older
  fault that arrives later replaces the
  record. The displaced owner record
  sets `detail_missing`. Same-cycle
  offers resolve to the oldest offering
  instruction first. A lower fault of
  the owner instruction replaces the
  record.
- Detail loss re-latches by
  squash-refetch (judgment call,
  strikeable). A trap completion fires
  only for the detail owner. A
  non-owner trap-class completion holds
  in `complete_pending`. When the detail
  record clears at a truncation carrier
  fire with no truncation squash, the
  oldest fault record with
  `detail_missing` set takes a squash
  request on Parent W13 at its owner
  `rob_idx`, `include_inst = True`.
  Refetch re-executes that instruction
  and every younger instruction. The
  fault latches again as the oldest
  trap-class fault. No younger uop
  retires before the older disposition,
  so the squash kills no retired uop.
  A trap-fire clear and a
  truncation-squash clear fire no
  re-latch squash. Those squashes kill
  the younger faulted instructions. A
  squash that marks the detail owner
  clears the record and marks every
  younger faulted instruction in the
  same range. No survivor loses detail
  on that arm.
- Retry fault offers conservatively
  (judgment call, strikeable). The
  fault record holds no `fof` field, so
  the retry arm treats the fault as
  trap-class and offers its `FaultInfo`
  under the same oldest-wins rule.
- Fault record grows 34 to 35 bits for
  `detail_missing`. The detail record
  stands outside the storage table for
  each thread. Its `FaultInfo` member
  is symbolic.
- `elem_valid` storage deletes.
  Element validity derives from
  `byte_arrived` in each cycle: every
  destination byte of the SEW element
  stands in the arrival bitmap.
  Dropped fault-guard keys set no
  arrival bit. The derived `vl_eff`
  bound excludes those elements from
  participation. Slot data fields fall
  from 48 to 32 bits.
- `vl_eff` storage deletes. The bound
  derives as `min(vl, fault_elem if
  has_fault, vl_new if set)`. The `vl`
  field itself stays latched. No slot
  field derives `vl` from the static
  shape, and the exec-context mask
  carries no `vl` window. That half is
  not sound without a mask-contract
  change, so it does not land.
- Storage: slot 120 to 104 bits at
  parity, 116 to 100 at minimal.
  MergeBuffer sized total 4,037 to
  3,813 bits at parity and 2,981 to
  2,885 at minimal.
- Dictionary registers `fault detail`.

Code conformance is owed in the
deviation chat: detail record and
offer rule, trap-fire ownership gate,
re-latch squash, derived element
validity, and derived `vl_eff`.

Clarity expansion (2027-01-01 audit, no mechanism change):
- The detail owner is an instruction, not a
  slot. The trap fire slot is the sibling with
  the minimum `fault_elem`. It fires with the
  detail `FaultInfo`. Exactly one trap fire
  consumes the record.
- The re-latch scan runs once, in the carrier
  fire pass. It picks the oldest `detail_missing`
  record of the thread. The one squash covers
  every younger `detail_missing` record. A
  carrier fire with a truncation squash in the
  same pass runs no scan.
- The retry fault element rides in internal SEW
  units. The presenter converts before the call.
  The architectural conversion stays at the
  carrier fire alone.
- `elem_valid(e)` for an element outside the
  slot chunk range is not read. Participation
  (MergeBuffer 2) bounds every read to the slot
  window. Dropped fault-guard keys set no
  `byte_arrived` bit, so no dropped element
  reads valid through a partial beat.

