---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: M7
blocks: [BACv2, BPredUnitv2]
supersedes: []
---

# M7-3 update_req payload

Ruling (owner, 2026-12-27): "(a) Minimal payload
{valid, tid, bb_idx}". The `update_req` commit event carries
three fields only. The event releases rows only. Resolve
training is the only training.

Evidence, requested by the owner from the source model: the
source interface definition of the update request carries
exactly a valid flag, an optional BB row index, and a thread
index. The sole caller constructs exactly those three fields.
Member identity derives from the row bitmap in the source
model. No member identity is signalled on the port. The
`pc`, `inst_size`, and `train_taken` rows in BPredUnitv2
section 4.2 were commit-mode residue. No source field backs
them.

## Sites

- BPredUnitv2 section 4.2: `pc`, `inst_size`, and
  `train_taken` rows deleted from the commit update port
  table. The table now states `valid`, `tid`, and `bb_idx`
  only. Release-only and resolve-sole-trainer statements
  stand unchanged.
- BPredUnitv2 section 4.2: the trailing member-identity
  paragraph conformed. The last-2-byte key test sentences at
  this edge are deleted. No address reaches this port, so no
  key conversion runs at this edge. The paragraph now states
  the absence of address, size code, and direction fields.
  Member identity derivation from the row bitmap stands.
- BACv2: the request form `update_req{valid, tid, bb_idx}`
  already stated the minimal payload. No edit needed. The
  commit trigger and chain statements name the row index
  only.
- Queue M7 scope: `update_req` payload item removed.
  Remaining items stay open.

Sweep: `update_req` (8 occurrences in the block set),
`train_taken` (1 occurrence, the deleted row), and
`inst_size` (19 occurrences) checked by occurrence count.
Remaining `inst_size` sites name the squash port, the
resolve port, BTB records, and key derivation. No remaining
site puts an address, size code, or direction on the commit
update port. Commit-event phrasing checked across the
frontend set and dictionary. No other restatement exists.

## Judgment calls

- The key-test sentences in section 4.2 are treated as a
  restatement of the deleted fields, not as a separate
  mechanism. The key derivation home stands elsewhere
  (BACv2 section 0.1, BPredUnitv2 section 0). No mechanism
  statement is lost.
- The absent row index encoding is not stated here. The
  source carries it out of band. The M7 row index width and
  absent-value item stays open and owns that statement.
