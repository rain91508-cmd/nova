---
kind: audit
date: 2026-12-29
topic: l1dcache-audit
queue-id: none
blocks: [L1DCacheCL]
---

# L1DCache HW-friendliness and functional correctness audit

Audit first. Grill is step 2. No code fix is landed here.
No ruling is recorded here. Queue items are proposed only.

Targets at Nova `8a51106`:

- Nova CL: `src/cl/l1dcache.rs`, 1697 lines.
- Types and callers: `src/cl/types.rs`, `src/cl/o3_cpu.rs`,
  `src/cl/lsq_v2/core_adapter.rs`, `src/cl/pl2_cache.rs`.
- PyMTL3 source: `l1dcache_cl.py` in the private source tree.
- Block spec: private source tree. This record paraphrases it.
  No Nova block spec exists yet for L1DCache.
- Method: hw-design-guidelines, High tier. Stage budget is
  8 to 10 FO4. Usable logic is 5 to 8 FO4. Rare-case rule and
  bandwidth coherence apply. Merge-point deferral to the next
  cycle is a ruling item, not a silent choice.

Default geometry: 64 sets, 8 ways, 64 B lines, 3 read ports,
response depth 4, 16 store-buffer lines. The composed CPU uses
16 sets and 4 ways. That gap is queue B11.

## Summary

24 findings: High 8, Medium 12, Low 4.

Class counts: timing 7, contradiction 8, interface 4,
parameter 3, code-ahead 2, spec-ahead 0.

Class key: timing is cycle or critical-path form. Contradiction
is two sides in conflict, or a correctness conflict. Interface
is field, width, or encoding form. Parameter is geometry or
configuration form. Code-ahead is code behavior with no spec
statement. Spec-ahead is spec behavior with no code statement.

Headline: the core hit, miss, store-buffer, and cache-operation
design is a faithful port. It is not HW friendly at High tier as
written. One cycle does up to 10 tag lookups. Return bandwidth
does not match request bandwidth. One probe loss bug is new in
Nova. Several rare paths get parallel ports. That breaks the
rare-case rule.

## Findings

- D1 [timing, High] One cycle does too many lookups. Three loads,
  three probes, refill, two cache-operation paths, and drain each
  do an 8-way tag compare. Loads and probes read 512-bit lines.
  Store-buffer search runs for each reader. Load hit path is
  about 18 to 30 FO4, SRAM excluded. No banking, replication, or
  conflict rule is stated. `src/cl/l1dcache.rs:717-1560`,
  load lookup at `:885-899`, probe lookup at `:1180-1191`.
  Grill item: pipeline, bank with replay, or cut accept width.
  Common-case merge deferral needs a ruling.

- D2 [contradiction, High] Return bandwidth is not coherent.
  The spec form is depth 16, drain 3 probe, 3 load, 1 store,
  and 3 PL2 load responses per cycle. Code has depth 4, probe
  drain 1, and one PL2 load response slot. Enqueue burst can be
  3 loads, 1 store, and 3 probes. Fixed phase order can starve
  probe and PL2 relay traffic. `src/cl/params.rs:138-141`,
  `src/cl/l1dcache.rs:497,1492-1531`. PyMTL3 has the same form.
  Grill item: per-channel queues, or lower accept width.

- D3 [timing, High] Scalar reads merge a full 512-bit line.
  Store-buffer fresh view builds a full line. Overlay merges
  512 bits. Extract then keeps at most 8 bytes. Probe does the
  same for one word. Overlay and extract alone are about 8 to
  11 FO4. `src/cl/l1dcache.rs:363-395,900-922,1192-1198`.
  Forward only the asked bytes. Full-line overlay is for refill
  commit and drain, one per cycle each.

- D4 [timing, High] Store-buffer drain select is a serial chain.
  It compares 16 unbounded 64-bit stamps. It walks 4 dependent
  PLRU levels. It merges a same-cycle absorb. It then does a new
  8-way tag lookup for the merge way. Total is over 20 FO4.
  Drain is common case, one line per cycle. It must stay
  bandwidth coherent. `src/cl/l1dcache.rs:336-360,1388-1470`.
  Precompute and register the victim. Narrow the stamp. Cache
  the merge way in the entry at absorb time.

- D5 [timing, Medium] Rare paths get parallel ports. Refill
  forwarding puts a 512-bit mux on all 6 load and probe readers
  for the rare same-line refill case. Store and control
  cache-operation paths duplicate CAM, tag lookup, and dedup
  compare. Both can invalidate in one cycle.
  `src/cl/l1dcache.rs:800-850,985-1083,1289-1373`.
  Rare-case rule: share one arbitrated lookup. Stall a cycle.

- D6 [code-ahead, High] Vector fields widen every port. Bank map
  is 144 bits as typed, about 48 bits useful. Beat data is
  128 bits. Both ride load, store, PL2 request, PL2 response,
  and each response FIFO entry at about 340 bits. The spec form
  defers this routing and keeps it off the PL2 channel. Code
  carries it. Exclusive success is echoed with no reservation
  state in L1D. `src/cl/types.rs:2313-2446`,
  `src/cl/l1dcache.rs:31-41,916-925`. Grill item: keep vector
  form here, narrow it, or move it out of the scalar FIFO.

- D7 [contradiction, High] Probe PA and cancel can be lost.
  Intake drains at once. If the response FIFO fills in the same
  cycle, no response is pushed. The track entry stays valid for
  ever. Ready checks registered occupancy only. Earlier loads
  can take the last slot. PyMTL3 keeps the slot and retries.
  Unmatched or duplicate tags are silent in Nova. PyMTL3 asserts.
  `src/cl/l1dcache.rs:684-693,1156-1239`. This is a liveness bug.
  Reserve FIFO credit, or add held slots.

- D8 [timing, Medium] VIPT early index is dead state. Probe entry
  stores the virtual index and never reads it. The PA leg does
  the full array lookup in the PA cycle. That loses the HW point
  of two-phase VIPT. PA to response is about 16 to 26 FO4.
  `src/cl/l1dcache.rs:23-27,794-798,1180-1198`.

- D9 [timing, High] Commit writes many ports in one cycle. Data
  array can write twice. Tag valid can write three times.
  Store-buffer absorb, drop, and drain-free can coincide. Up to
  four PLRU touches apply in sequence to the same state.
  Same-set touches form a dependent chain, about 12 to 24 FO4.
  `src/cl/l1dcache.rs:1561-1697`. Compose touches into one
  update. Arbitrate data writes in the open.

- D10 [parameter, Medium] Parameter space is not enforced.
  Response depth and read ports have no power-of-two rule and
  no depth-to-width rule. Index and tag code hardcodes a 6-bit
  block offset. A line size change breaks in silence. Size and
  alignment have no intake check. Stage caps do not scale.
  `src/cl/l1dcache.rs:15-18,150-170,540-548`.

- D11 [interface, Medium] Widths are unbounded. Tag is 64 bits
  for a 52-bit tag. PLRU state is 32 bits for 7 bits. Stamp is
  64 bits. Key and hint are machine words. Fault is 16 bits.
  Each compare and mux pays for the extra bits.
  `src/cl/l1dcache.rs:435-469`, `src/cl/types.rs:2326-2446`.
  Width rule: width by actual used value range.

- D12 [timing, Medium] Ready paths are combinational and broad.
  All intake is bypass visible. Ready depends on same-cycle
  pending length, popcounts, a 16-input OR, and FIFO count.
  That is about 4 to 8 FO4 before producer issue logic. A normal
  store absorb needs evict room it never uses. A merging store
  still needs a free entry. `src/cl/l1dcache.rs:487-503,617-709`.

- D13 [code-ahead, Low] Test surface is not fenced. Peek misses
  staged refill and same-cycle intake store. Patch word writes
  arrays and store buffer outside commit, with no caller.
  Store-buffer-empty ignores held and pending stores. No reset
  path is stated in the module. `src/cl/l1dcache.rs:558-613,
  658-668`. Fence test paths as test only, or delete them.

- D14 [interface, High] Probe trio is dead in composition.
  Probe request, PA, and cancel callees are never bound in the
  composed CPU. Probe response lands in a sink with no consumer.
  Only a unit test uses the leg. `src/cl/l1dcache.rs:676-688`,
  `src/cl/o3_cpu.rs:707-839`. Grill item: wire it, or delete the
  leg, its types, and its track state. Existence by usage.

- D15 [interface, Medium] Exclusive and NC vector store form is
  broken at the PL2 edge. NC store forwards scalar data only.
  Beat data, bank map, and exclusive flag are dropped. PL2 store
  response has no exclusive-success field. Relay hardcodes false.
  Cacheable absorb echoes success with no reservation.
  `src/cl/l1dcache.rs:958-985,1144,1272-1284`,
  `src/cl/types.rs:2403-2439`. Latent today by caller facts.
  The typed contract cannot carry the data or the success.

- D16 [contradiction, Medium] CLEAN and staged refill diverge.
  Nova installs the refill and can evict a victim. PyMTL3
  suppresses the refill for any cache operation, CLEAN included.
  Spec intent is not clear. `src/cl/l1dcache.rs:832-851`.
  Grill item: rule CLEAN form.

- D17 [contradiction, Medium] Evict queue overflow is silent.
  Room is checked at accept time only. A held cache operation
  can push after refills take the room. Nova wraps the ring and
  loses notify entries. PyMTL3 asserts. `src/cl/l1dcache.rs:
  651-654,1585-1594`. Re-check room at issue, or assert.

- D18 [interface, Medium] Bad encodings are absorbed in silence.
  Bad cache-operation type falls into absorb. Bad memory type
  takes the NC path. Bad control op is acked. Size zero load
  hits on an empty span. Line-crossing access truncates and
  completes. Bank address over 3 drops a lane with success.
  PyMTL3 asserts at receive. `src/cl/l1dcache.rs:670-715,
  857-922,223-291`. Overlap: queue B7 diagnostic asserts.

- D19 [contradiction, Medium] Dual INVAL can lose a drop. One
  drop slot serves store and control triggers. Same-cycle INVAL
  of two lines keeps only the second drop. Buffered bytes of
  the first line drain after the INVAL beat. PyMTL3 has the
  same defect. `src/cl/l1dcache.rs:1000,1303`.

- D20 [contradiction, Medium] Absorb can resurrect after control
  INVAL or FLUSH. Absorb to a line with no entry, plus control
  operation in the same cycle: ack issues, absorb commits, bytes
  drain later. PyMTL3 has the same defect. System serialization
  is assumed, not stated. `src/cl/l1dcache.rs:1118-1150,
  1293-1375`.

- D21 [contradiction, Medium] NC load has no store-buffer gate.
  NC store waits for an empty store buffer. NC load forwards at
  once. It can read stale data past buffered stores to the same
  line. Relay overlay can mix buffered bytes into an NC
  response. PyMTL3 has the same form.
  `src/cl/l1dcache.rs:857-871,1245-1267`.

- D22 [contradiction, Medium] Drain fault is unreportable.
  Absorb completes with fault zero. Drain is fire-and-forget.
  Entry frees at PL2 accept. A later fault has no channel back.
  PyMTL3 has the same form. `src/cl/l1dcache.rs:1140-1150,
  1436-1470`. Grill item: accept the contract, or add a fault
  return path. Rare-case cost applies.

- D23 [parameter, Medium] Composed geometry is below source.
  Defaults match source: 64 sets, 8 ways, 16 store-buffer
  lines, 3 read ports, depth 4. Composed CPU is 16 sets and
  4 ways, 4 KiB against 32 KiB. `src/cl/o3_cpu.rs:634,648`.
  Overlap: queue B11. No new item.

- D24 [interface, Low] Small field residue. Index and hint are
  machine words; 16 bits cover the used range. Probe request
  memory type is unread. Want-refill equals cacheable on every
  emitted beat, so it is derivable. Store-buffer count is a
  generic with one test use. Ack depth 2 against source 1 is
  unexplained. `src/cl/types.rs:622-646,2381`,
  `src/cl/l1dcache.rs:19,424-430`. Overlap: B3 for ack depth.

## HW-friendly already

No dirty state and no writeback port. No MSHR and no fill
request; refill is push only. One store absorb and one 512-bit
drain write per cycle keep the write side bandwidth coherent.
Tree PLRU is small. Evict and ack staging is bounded with
credit-style intake guards. The narrow payload overlay form is
the form D3 should copy.

## Parity verified

Hit rule, miss forward, store-buffer CAM merge, drain victim
and ordered gate, drain merge into a valid line, refill overlay,
PLRU touch points, dual cache-operation triggers, response FIFO
order, fault pass-through, and cacheable vector beat form match
PyMTL3. No divergence was found in those paths.

## Proposed queue items, not landed

- Proposed A: D1, D2, D6, D14 architecture rulings.
- Proposed B: D3, D4, D5, D7, D8, D9, D12 timing and liveness.
- Proposed B: D15, D16, D17, D19, D20, D21, D22 correctness.
- Existing overlap, do not duplicate: B11 for D23, B7 for D18,
  B3 for ack depth and construct checks in D10 and D24,
  A6 for same-tick issue and CLEAN suppression context in D16.
- Tests: 4 Nova tests against 73 PyMTL3 block tests. No test at
  default or composed geometry. One test covers the dead probe
  leg. Proposed B with D14.

## Next step

Grill step 2, after the user picks semi-auto or manual, with
diagram or not. Rule findings first. Land after ruling.
