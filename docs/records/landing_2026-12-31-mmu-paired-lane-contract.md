---
kind: landing
date: 2026-12-31
topic: mmu-paired-lane-contract
blocks: [MMU, LSQv2]
supersedes: []
---

# MMU paired lane contract landing

Branch mmu-s1-b62, base origin/main 26f2240. This
landing is uncommitted. Docs only. It closes ranked
gap 3 of audit_2026-12-31-mmu-spec-wiring.md by user
ruling 2026-12-31: close gap 3, paperwork slice. No
census row changes: the paired clause is new contract
text for a landed mechanism, and this slice re-audits
no clause group.

## Verdict

The audit base predated the composed enable 609388b.
The paired direct lane is bridged, bound, and firing
composed: DirectDtlbLaneCL merges the Parent direct
stream with the legacy stream, three of seven MMU data
lanes are reserved, joint acceptance refuses with no
obligation, and the scalar fallback keeps the legacy
path. Evidence stands in
landing_2026-12-31-paired-vipt-composed-enable.md and
tests/dcache_paired_composed_uvm.rs. Direct-bind and
retire options were priced and not taken: direct-bind
saves no lanes and re-opens joint-acceptance timing;
retire contradicts ADR-0005 and ADR-0010.

## Paperwork

- MMU spec section 3.8 states the paired contract:
  reserved lanes, disjoint tag space, joint acceptance
  and fallback, context and epoch sampling, hit
  continuation and fast-miss, fence and external
  invalidation forwarding with epoch-kill re-presentation.
- LSQ Block spec section 3.1 row and section 3.4: the
  stale no-producer-until-L1D-1 text now names the
  composed form, cache prologue plus direct data TLB
  lane. The VA probe direct form still has no composed
  producer; the text says so.
- LSQ testbench injection spec section 4 item 2,
  LoadUnit spec section 1, and Parent spec section 1:
  same correction at each restatement site.
- Queue: B63 and B64 paired residue closed; L1D-1
  residue is LSQ, Parent, LoadUnit, and injection spec
  conformance plus paired echo and wakeup tables.
- Audit record disposition closes gap 3. Gaps 4 and 6
  stand.
