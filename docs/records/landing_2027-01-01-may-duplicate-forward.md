---
kind: landing
date: 2027-01-01
topic: may-duplicate-forward
queue-id: LSQ-44
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_StoreUnit, LSQv2_VectorLSQ]
supersedes: []
---

# May-duplicate forwarding incomplete arm

Human-ruled 2027-01-01, round-3
residue Hard3, duplicate-element
forward. The user accepted the
may-duplicate bit form after the
mechanism walk: a same-uop duplicate
element not yet arrived makes a
resident full-cover supplier
premature, and the RAW nuke repair
costs a squash and refetch. Baseline
Nova cf22aea, tree clean. Uncommitted
at landing.

- Mechanism: `may_duplicate[(tid,
  vsq_id)]`, 1 bit for each VSQ
  position in the PSQ per-key record
  (PSQ 2). The StoreUnit computes the
  bit from `vecMode` alone at STA
  (StoreUnit 3.1a). The bit sets for
  `INDEXED`, `SEGMENT_INDEXED`,
  `STRIDED`, and `SEGMENT_STRIDED`.
  The stride is register-sourced, so
  a strided form sets the bit for
  every stride value. Unit-stride,
  segment unit-stride, whole-register,
  and mask forms clear the bit. A
  scalar store clears the bit.
- Carriage: the bit rides every
  `write_addr` slot of the uop
  (PSQ 1.1, StoreUnit 1.2). The first
  accepted call latches the per-key
  bit. Later calls carry the same
  value and write no change. Clears
  match the `sta_done` clears: VSQ
  allocation edge, dispatch admission,
  replay-free, window-cancel walk
  arrival, redirect clean walk. A
  replayed or re-promoted uop
  re-latches at its fresh STA.
- Forwarding arm (PSQ 3.3 rule 2):
  the youngest supplier covers the
  full byte set, its uop holds
  `may_duplicate`, and the uop is not
  `cflow-resident`. The outcome is
  `incomplete`, never `hit`.
  `block_ref` is the supplier VSQ id.
  The wake is the `C_SMF` visibility
  term. The visibility frontier holds
  at the supplier uop while a sibling
  is not resident, so the wake cannot
  fire early. After full residency
  the load re-queries. A resident
  duplicate takes the existing
  duplicate-cover arm and waits for
  the drain. No resident duplicate
  forwards as a hit. A Nacked sibling
  is not resident, so the arm holds
  across the re-issue. The read is
  one direct-index read for each load
  slot at settle, on the accumulator
  youngest supplier key. No scan
  stands. Unit-stride forwarding from
  a partial store is untouched.
- ISA and Sail note (PSQ 3.3): the
  ISA gives an element order to
  ordered indexed stores only. An
  unordered indexed or strided
  duplicate has no ISA-unique result.
  Sail executes elements in ascending
  order for every form, so the later
  element wins in Sail for ordered
  and unordered forms alike. The
  design follows Sail, so the arm
  covers every may-duplicate shape.
- Drain pin, judgment flagged
  strikeable: a may-duplicate uop
  drains in link order, at most 1
  beat per cycle, in the same form as
  an ordered uop (PSQ 3.5, VectorLSQ
  3.4). The pin is the Sail-result
  proof for the duplicate-cover
  drain-wait arm. Without the pin, a
  free unordered drain order can leave
  the earlier element's bytes in
  memory. The cost is drain rate for
  indexed and strided stores. The
  flip is an actual-duplicate
  detection at formation that pins
  only uops with a resident duplicate.
- Residue, stated not solved:
  cross-uop duplicates (chunk
  siblings, segment fields, separate
  instructions) keep the RAW nuke
  repair. The bit is per uop and does
  not name a younger sibling uop. A
  `data_invalid` youngest supplier
  keeps the `C_FF` arm. The replay
  re-query then takes the
  duplicate-pending arm if a sibling
  still pends. No correctness gap
  stands in either residue.
- Cost: 1 bit for each VSQ position,
  128 bits at parity, one slot field
  on `write_addr`, one direct-index
  read for each load slot at settle,
  and the drain pin above. No new
  port, no scan, no CAM.
- Code conformance and
  duplicate-forward qualification are
  owed to the deviation chat under
  LSQ-44. No external conformance:
  the shape already rides the execute
  port.

## Clarity expansion, same day

User rule 2027-01-01: a spec
landing states enough context for
implementation. Concise text must
not leave the meaning ambiguous.
The landing text above was audited
against that rule before commit.
Six ambiguities were found and
expanded in the spec homes. No
mechanism changed.

1. Shape test, not detection. The
   first text could read as an
   actual-duplicate detector. The
   bit now states its form in PSQ
   2, StoreUnit 3.1a, and the
   dictionary: `vecMode` alone,
   no address, index, stride-value,
   `vl`, or mask input. A set-form
   uop with distinct addresses, or
   one participating element, still
   holds the bit and still takes
   the incomplete arm while a
   sibling pends. `SEGMENT` is
   named as the segment unit-stride
   clear form. A scalar slot carries
   0. A zero-participation uop
   issues no slot and latches
   nothing.
2. Latch timing. "First accepted
   call" now defines accepted: a
   call that allocates its entry,
   in the address, fault, or
   retry-producer arm. A bank
   stall, a no-id return, and a
   dropped call latch nothing. The
   latch does not wait for
   `sta_done` or the streaming
   marked call. A resident supplier
   cflow of a streaming uop
   therefore always reads a latched
   bit at forwarding settle.
3. Operative clear sites. The
   first text named the clears in
   PSQ 2 only. The operative sites
   did not name the bit. The bit
   now stands in each clear list:
   the W1a allocation clear, the
   dispatch-admission
   `reserve_credits` clear, the
   victim replay-free, the
   self-replay free, the
   window-cancel walk arrival, and
   the redirect clean walk. Drain
   completion alone does not clear
   the bit. A recycled position
   starts clear, and a replayed uop
   latches again at fresh STA.
4. Arm precedence. A full-cover
   supplier without `dataValid`
   matched both arm (c) and the
   duplicate-pending arm. Arm (c)
   `data_invalid` now wins first,
   as the residue note above
   intended. The duplicate-pending
   arm requires `dataValid` or
   `cbo_zero`. The replay after
   arm (c) re-queries and can then
   take the duplicate-pending arm.
   A resident duplicate plus a
   pending sibling returns
   `incomplete` either way. The
   visibility wake fires first,
   and the re-query then waits for
   the drain under the
   duplicate-cover arm.
5. Wake and residency scope. The
   first text covered only a
   sibling that has not arrived.
   `cflow-resident` also reads
   false for a Nacked sibling, a
   replay-freed sibling, and a
   partly drained uop. Each state
   now stands in PSQ 3.3 rule 2(d)
   with its wake term. A pending
   sibling registers before the
   visibility frontier passes the
   supplier, so the `C_SMF`
   visibility term stands. A partly
   drained supplier registers after
   visibility passed, so the wake
   stands on the drain term alone.
   Settle is defined as the fold
   of the last verified batch.
6. Scope and drain pin. The bit
   is per uop, never per
   instruction. A chunk sibling and
   a segment field sibling hold
   different VSQ ids. The arm does
   not wait for a sibling uop, and
   a cross-uop duplicate keeps the
   RAW nuke repair. That scope now
   stands in the spec, not only in
   this record. The drain pin
   covers every may-duplicate uop
   with no formation-time duplicate
   detection. VectorLSQ 3.4 now
   states link order and the
   one-beat bound as two facts.
   The pin orders drain issue only,
   not cflow completion or STA
   arrival.

Worked example, now in PSQ 3.3:
element 0 of an indexed store
writes data A to one address, and
element 1 writes data B to the
same address. Only the element 0
cflow is resident at query time. A
hit forwards A. B is the Sail
result. The arm returns
`incomplete` with `block_ref` at
the supplier VSQ id, wakes on
visibility, and re-queries. The
re-query finds the resident
duplicate and waits for the drain.
After the link-order drain, memory
holds B, and the load reads B.

Qualification cases owed with the
code conformance under LSQ-44:
pending duplicate never hits;
pending shape with no duplicate
re-queries to a hit; resident
duplicate waits for the drain and
reads the later element;
`data_invalid` wins over
duplicate-pending, then the replay
takes duplicate-pending; a Nacked
sibling holds the arm across
re-issue; a partly drained supplier
waits on the drain term; a partial
unit-stride store still forwards
as a hit; a cross-uop duplicate
keeps the RAW repair; a recycled
VSQ position reads the bit clear;
a replayed uop latches the bit
again at fresh STA; indexed and
strided drains issue in link order
at most one beat per cycle.

Second clarity pass, same day. Five
further ambiguities were found and
expanded in the spec homes. No
mechanism changed. Derived readings
are flagged as derived. Residue is
listed, not invented.

7. Redirect clear operative site. PSQ
   2 named the redirect clean walk as
   a clear site. The operative walk
   text in PSQ 3.7 named sta_done
   only. The walk now clears
   may_duplicate at walk arrival, at
   the same position. The clear does
   not stand at the range latch.
   Before arrival, the VSQ marked bit
   guards every consumer, so the
   standing bit is unread. A position
   with no chain clears the record in
   the same way.

8. Promotion clear. PSQ 3.0 named the
   clear at the dispatch admission
   edge. The NSQ promotion edge calls
   the same reserve_credits. The text
   did not state the clear at
   promotion. PSQ 3.0 now states the
   promotion clear for sta_done and
   may_duplicate. A re-promoted uop
   starts with the bit clear and
   latches again at fresh STA. Derived
   reading, flagged: the promotion
   clear is read from the shared
   reserve_credits call and the re-
   latch sentence. No sentence stated
   the promotion clear before.

9. Resident-not-latched state. The
   first text left one state open to
   reading: a resident supplier whose
   bit stands unlatched. PSQ 2 now
   closes the state. A supplier entry
   allocates only on an accepted
   write_addr call. The first accepted
   call latches the bit at that edge.
   Every resident cflow therefore
   stands after the latch. A streaming
   uop holds the bit before sta_done.
   A Nacked cflow holds the bit from
   its retry-producer call. A drained
   beat record reads the bit after
   drain, and drain does not clear it.
   The one clear-before-latch window
   is the promotion window. That
   window holds no resident supplier
   of the new life.

10. Mask vecMode. PSQ 2 and StoreUnit
   3.1a named mask forms in the clear
   list. No mask vecMode value stands
   on the store path. StoreUnit 3.1a
   now states the form. Decode emits
   vsm.v as UNIT_STRIDE with eew = 8
   and the whole-register overrides
   (VectorLSQ 4.1 #5). The bit clears
   under the UNIT_STRIDE arm.
   UNIT_STRIDE_WHOLE never appears on
   the store path and takes no arm in
   the test.

11. Testbench shape. The
   TestbenchInjection spec did not
   state the may-duplicate stimulus
   form. The spec now states the
   shape. The stub drives no
   may_duplicate field. The bit is
   DUT-internal and follows the
   vecMode value only. The stub
   presents a mask store in the decode
   form, with no mask vecMode value. A
   duplicate-forward case stands on
   stimulus timing: emit the indexed
   or strided store, hold a sibling
   cflow back, and emit the load query
   in that window. The expected
   outcome is the incomplete arm of
   PSQ 3.3 rule 2(d).

Residue: code conformance and
duplicate-forward qualification stand
as before, under LSQ-44. The
promotion-clear derived reading in
item 8 is the one reading in this pass
that no prior sentence stated in
words. A ruling against that reading
reopens item 8 only.
