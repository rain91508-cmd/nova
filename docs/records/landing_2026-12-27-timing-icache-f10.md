---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [ICache]
supersedes: []
---

# Timing F10 ICache phase order

Status: **landed, uncommitted.** Baseline `9598857`.

## Ruling

Owner, 2026-12-27: code better, spec conforms (audit
ICache F10, phase order permuted). F17 is excluded from
this landing. No ruling on parked-retry count or
starvation stands here.

## Verification against code

PyMTL3 `icache_v2_cl.py` in
`nova-docs/pyo3/pymtl3/o3/`, cited lines checked:

- Memory response and line fill run first
  (`icache_v2_cl.py:797-849`). The fill writes next
  state only. A stale-epoch fill installs nothing
  (`icache_v2_cl.py:813,844-849`).
- Acceptance and translation issue run second
  (`icache_v2_cl.py:851-893`). The request parks in
  next state. Translation issues in the same phase.
- Translation response and lookup run third
  (`icache_v2_cl.py:895-957`). Lookup reads committed
  tags and data (`icache_v2_cl.py:591-620`). A
  just-accepted request can resolve on a same-cycle
  translation response (`icache_v2_cl.py:924-930`).
  Lookup skips a miss entry that a same-cycle fill
  frees. That request parks and retries in the next
  cycle (`icache_v2_cl.py:622-648`).
- Parked retry runs fourth
  (`icache_v2_cl.py:958-968`). Its count rule is F17
  territory and is unchanged here.
- Flush runs fifth (`icache_v2_cl.py:970-1075`).
  Flush acknowledge counts a same-cycle miss-entry
  free (`icache_v2_cl.py:982-991`).
- Memory issue runs sixth
  (`icache_v2_cl.py:1078-1091`). It reads committed
  miss entries only. A same-cycle allocation issues
  in a later cycle, per F12.
- Response send runs seventh
  (`icache_v2_cl.py:1093-1119`). It can carry a
  same-cycle response when the response ring is
  empty.
- State commit is the only state writer
  (`icache_v2_cl.py:1127-1132`). At the edge, flush
  invalidation applies after line fill
  (`icache_v2_cl.py:1216-1224,1302-1311`). Flush
  wins over a same-cycle fill.

## Landing

- ICache spec section 5 conformed. The old order
  (acceptance, translation, hit and allocation,
  memory and fill, response send, flush last) is
  replaced with the code order above.
- The visibility rule is now stated. Each phase
  reads the state at the start of the cycle. Each
  phase writes next state only. State changes at
  the cycle edge. The four same-cycle exceptions
  above are named in the spec.
- FO4 rationale, high tier (8-10 FO4, 5-8 usable):
  a merged order that lets later phases see earlier
  phases in the same cycle chains 57-bit tag
  equality (7 FO4), data mux (2), window shift
  (about 18 as a barrel form), and 64-bit coalesce
  CAM equality (7). That chain is far past the
  usable budget. The code order keeps each phase
  inside one register boundary.
- Cost stated in spec: one parked cycle in the rare
  coincident fill and translation case. No duplicate
  miss entry allocates in that case. Common-case
  latency and throughput do not change.
- No queue item. The queue, the audit record, and
  the records index are untouched in this landing.
  The stray untracked file `=` is untouched. No
  commit or push was made.
