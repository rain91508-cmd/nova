# ADR-0011: One ROB entry per uop

## Status
Accepted 2026-12-30. Supersedes the per-instruction ROB ruling
(D-1=B) and the instruction-granular squash boundary ruling
(G-38) of the LSQv2 design record, and the DEV-02 permanent
deviation in
`docs/records/deviations_2026-12-27-lsqv2-vector-lsu-cutover.md`.

## Context
The spec stated one ROB entry per instruction, sibling uops
sharing one `rob_idx`. The implementation allocates one ROB
entry per split uop, siblings in consecutive slots, recorded
as permanent deviation DEV-02. Audit 2026-12-30 found the
deviation inverts the spec identity assumption: the RAR anchor
bit never fires, squash can land mid-instruction, and sibling
identity for the fault-record index rode on `pc` matching.

## Decision
The spec adopts one ROB entry per uop.

- Sibling **data uops** occupy consecutive ROB slots (index operand
  beats remain local to execution and do not allocate ROB slots or
  mappings). `rob_idx` alone names one data uop. `ROBSize` counts
  data-uop entries; `commitWidth` counts data uops per cycle.
- Ownership ledger: Rename consumes ROB slots, physical registers,
  and Dispatch-FIFO credits once; Dispatch recognizes those
  reservations and atomically consumes IQ and LSQ credits for the
  accepted prefix.
- Squash boundary is uop-granular: a ROB slot naming one uop.
  Partial-instruction squash is a modeled state; cancel ranges
  are uop ranges.
- The RAR anchor bit is deleted. A younger sibling uop holds a
  larger `rob_idx` and lies inside the flush range by position.
  Older-result preservation is single-arm.
- Fault-record sibling identity is range identity: the latch
  holds sibling-0 `rob_idx` as base; a sibling matches when
  `rob_idx == base + uop_idx`. No `pc` matching. For multi-uop
  vector RAW/RAR violations, the producer computes the inclusive
  restart boundary `max_age(rob_head, rob_idx - uop_idx)` from its
  own `uop_idx` so dense ROB slots need no `uop_idx` field.
- Carve-out (ruled 2026-12-30, form a): the AMO pair is one
  uop and holds one ROB entry. Its load half and store half
  are queue entries of that uop, not split uops, so no
  partial-commit state exists for the pair. LR and SC are
  separate instructions, each with its own ROB entry.
- Store retire commit conjunct is the uop's own commit
  release. Trap grant, trap `vstart`, ordered link-order
  drain, and unordered NC/device fault rules are unchanged:
  below-fault siblings drain, the faulting uop writes nothing.

## Consequences
- ROB capacity and commit bandwidth divide by uop count for
  vector instructions. No dest-register widening in the ROB
  entry; each entry holds one uop's dest.
- VectorLSQ now joins sibling fault state by range identity using the
  sibling-0 ROB slot and uop ordinal, including same-cycle acceptance.
  Verify generation, wrap and delayed-consumer ownership under ADR-0014.
  DEV-02's former PC-based matching is not the functional contract.
  Verify the RAR anchor-bit removal and all squash consumers before qualification.

## Homes
- LSQv2 Block §0, §2, §3.1, §3.2, §3.5, §6.6; Parent §0,
  §3.2; VLQ §0, §3.4; VSQ §0, §3.2; PSQ §3.4; RAR §0, §1.2,
  §1.4, §3.4; RAW §0; LoadUnit §0, §1.2; VectorLSQ §2, §3.1,
  §3.3; project dictionary.

## Dependents
- DEV-02 deviation record; RAR response and violation signal
  payloads; Commit boundary reading; MergeBuffer sibling join.
