---
kind: landing
date: 2026-12-31
topic: lsqv2-raw-n1-drained-window
queue-id: none
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_LoadQueueRAW, LSQv2_Block, LSQv2_LoadQueueReplay]
supersedes: []
---

# RAW N-1 drained-window forward exception

Agreed spec/code form (a), refined: a no-candidate forward
query returns `incomplete` (`C_SMF`,
`block_ref = visibility_frontier + 1`) only when
`visibility_frontier` is before `sq_snap` and a drained
store uop stands strictly inside
`(visibility_frontier, sq_snap)`. PSQ §3.3 rule 1 is the
home; RAW §0 states the residence condition (a store STA'd
and drained before load registration presents no later RAW
fire, so forwarding owns it). RAW speculation is preserved:
an invisible pre-STA/Nacked/replay-limbo older store alone
keeps `miss` + registration + nuke repair. Replay bound is
visibility advance, one step per replay, ending at
visibility reaching `sq_snap`. LRQ wake/liveness-gate
exemption, Block `C_SMF` gloss and two forward-miss
restatements conformed. No payload change: the query reads
the PSQ's own committed frontier and drained facts.

Judgment calls: drained predicate is `sta_done` set with
empty link list, placeholder carve-out excluded; a
`has_exception` or `sc_failed` uop drained as a no-op also
counts (conservative, rare replay); window endpoints are
strict, the frontier position itself excluded. Code fix
lands in the deviation chat; this record is spec only.
