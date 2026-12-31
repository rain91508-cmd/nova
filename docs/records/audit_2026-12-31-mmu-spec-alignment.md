---
kind: audit
date: 2026-12-31
topic: mmu-spec-alignment
blocks: [MMU]
supersedes: []
---

# MMU spec-alignment re-audit, 2026-12-31

Base: origin/main 2d3964c (gaps 1-6 closure). Read-only audit; this
record and INDEX are the only changes, uncommitted.
Rule applied (user, 2026-12-31): unless the spec is functionally
wrong, align the implementation with the spec; pose only
functionally-wrong clauses. Classes: (i) implementation deviates,
spec correct, align implementation; (ii) spec functionally wrong,
pose; (iii) paperwork or evidence; (iv) neighbour-owned.
Golden reference: in-repo Sail vmem model and nova_rv64 config.

## Verdict

Every mechanism in the spec exists, is wired in the composed
cachehier form, and has directed tests. No absent clause group.
Strict census, 40 clause groups: 29 covered, 11 partial, 0 absent.
The prior 15/25/0 census is superseded: gaps 1, 2, 5 and the
gap-6 amendments are verified closed in code and spec; gaps 3
and 4 are closed in the composed cachehier form (paired lane
bound, platform PMA injected) with the enable caveat below.
The remaining work is not missing features. It is a short list
of implementation deviations to align, and a longer list of
spec clauses that are functionally wrong against the
architecture and need a ruling before either side moves.

## Wiring verdict

Composed form is O3Cpu in the cachehier testbench. The default
bare-metal run has no MMU at all, by design.
- Instantiation: exact spec section 2 defaults.
- D scalar load, store, vector, reissue: wired end to end.
- D paired direct: wired, joint acceptance live. Retry
  re-presentation after a fence or TLBI kill has no 3-per-cycle
  cap, so up to 12 tracker slots can take all 7 lanes for one
  cycle, against the section 3.8 reservation. Class (i),
  direct-lane owned.
- I single and dual: wired. Dual and paired are on in the
  default cachehier mode; the parameter defaults
  (MAX_FETCH_REQ_PER_CYCLE 1, PAIR_ENABLE_DEFAULT false) keep
  them off in other forms. Frontend enable is still owed for
  the production form. Class (iv).
- Fence: producer and completion real. Fetch holds one flush
  slot; a concurrent second fence payload drops. Latent at
  NT=1. Class (iv), fetch owned.
- External TLBI: wired, completion real. Local TLBI has no
  in-core producer and a count-only completion sink.
  Class (iv), platform owned.
- PL2 walk reads and A/D CAS: wired. PMA platform table
  injected composed; pma_check_en on only in Sail cosim.
  Reset restores the all-cacheable default and no composed
  testbench re-injects after reset, against section 4.17.
  Class (iv), testbench owned.
- PBMTE carriage, micro-TLB, L2 TLB, walk cache: live.
- Standalone ITLB: tests only, per spec sections 3.7/4.15.
- Result fanout in the LSQ adapter uses discarding try_call
  with no assert. Bounded by 7 responses per cycle, likely
  unreachable, unproven. Class (iv), LSQ owned.
- Dead constants DTLB_PORTS=5 and ITLB_LANES in params.rs.
  Class (iii).

## Class (i): align implementation, spec correct, ranked

1. Identity CBO escapes pma_check_en. mmu.rs identity path
   computes is_st from store and atomic-write only; CBO is
   store class per section 3.1, so an identity CBO to the
   read-only DT range passes the access check. One-line class
   fix plus directed test.
2. MPRV with MPP=M does not identity-translate. bare requires
   cur_priv M as well as effective M, so the request walks
   with supervisor allow bits. Section 4.1 is correct.
   Trivial, 4 sites including the direct lane.
3. A/D CAS re-read leaf is not revalidated. After a mismatch
   only the PBMT gate and A/D mask are checked; a PTE changed
   to invalid, non-leaf, or permission-revoked can fill with
   stale permission. Re-parse before re-CAS or fill.
   Small to medium.
4. Paired retry presentation cap, wiring section above.
5. Hold-queue overflow asserts on the PL2 response path,
   against never-dropped and section 4.16. Outcome holds;
   protocol differs. Same class: ready accepts into the hold
   queue without response credit, against section 4.16
   acceptance wording.
6. Global fold vs_g AND g_g, pointer G ignored. Safe
   direction only: extra misses and over-kill, no wrong
   translation. Small. Spec section 4.9 is silent on the
   fold; state it. Class (iii) for the text.

## Class (ii): spec functionally wrong, pose candidates, ranked

1. G-stage is Sv39x4, spec says Sv39. hgatp mode 8 is a
   41-bit GPA with an 11-bit root index. The root index is
   masked to 9 bits and no GPA canonical check exists, so a
   GPA at or above 2^39 aliases into the low 512 GiB.
   Aligning: root widening, 41-bit canonical check, tag and
   fence-range width audit. Medium, no new state.
2. Guest-stage fault tail fields zeroed. Section 4.11 clears
   the tail on a final guest failure and on a hit fault;
   htval must carry GPA>>2. Entries store GVA tag and SPA,
   so the GPA is not derivable on a hit: needs a GPA-range
   field per combined entry. Two sub-clauses are also wrong:
   implicit denial with GPA>>2 zero must write excinst 0,
   and an implicit access fault takes the implicit access
   class, not the original class.
3. Non-canonical VA asserts instead of page-faulting.
   Section 3.1 makes it a producer protocol violation; no
   producer pre-faults, so ordinary software touching a
   non-canonical address crashes the run. Aligning is cheap:
   fault at intake, as the standalone form already does.
4. Cache-block maintenance permission and A/D. Spec puts
   cmd 3 in store class, needs W, needs and sets D.
   cbo.clean/flush/inval need load or store permission and
   neither check nor set D; only cbo.zero is store-like and
   LSQ already routes it elsewhere. Small: one allow select
   at fill, D exemption for cmd 3.
5. HLVX and HLV/HSV effective privilege unrepresentable.
   One force_virt bit and load/store cmd only: HLVX checks X
   in both stages, HLV/HSV privilege comes from hstatus
   SPVP, and MPV has no field. Needs a load-execute cmd and
   effective-privilege fields, producer wiring neighbour.
6. SUM/MXR source undefined and one field insufficient.
   Producer reads mstatus only. VS-stage SUM is vsstatus,
   VS-stage MXR is mstatus OR vsstatus, G-stage MXR is
   mstatus. One mxr bit cannot encode both stage values.
   Medium: two fields or a stage-tagged fold.
7. hfence.gvma address scope is a GPA, sweep compares GVA
   ranges. Combined entries are GVA-tagged, so the scope
   kills by coincidence and leaves stale entries. Cheap
   align: over-invalidate combined entries on any gvma
   address scope; exact align needs the GPA field of item 2.
   Producer side: sfence.vma in VS-mode presents the
   single-stage form and leaves guest translations stale;
   section 3.5 must state form depends on virtualization.
8. Svadu claim inconsistent. hade_h is live from henvcfg,
   hade_m hardwired, Sail config says Svadu unsupported, in
   which case both stages update A/D unconditionally.
   Clearing henvcfg ADUE faults against the golden. Rule
   the claim either way.
9. Sv48 claimed in Sail config, spec is Sv39-only, satp not
   WARL-legalized. Software writing Sv48 mode reaches the
   MMU assert. If Sv39-only: fix the config claim and
   legalize mode at CSR write, neighbour owned. If Sv48 is
   claimed, this is a first-rank item.
10. A/D CAS retry bound invents a fault. The fifth mismatch
    faults with no architectural basis; under contention a
    valid translation faults. Pose removing the bound.
11. Assert scope wording, sections 3.1/4.1: canonical and
    root-mode asserts are scoped to operative requests in
    code, unqualified in text. Asserting on inoperative
    roots or M-mode identity would be wrong. Text fix;
    merges with item 3.

## Class (iii) paperwork and evidence

- L2 probe fairness: side order flips only on walker grant;
  sustained D misses with walkers full can starve I probes.
  Spec states no fairness rule. Silence, not deviation.
- FO4 figures are targets with no synthesis evidence.
- AMO checks W only in the MMU; R is enforced because the
  load half presents separately. Worth one spec sentence.
- CBO cmd has no composed producer; MMU handles it, unit
  test only. Class (iv), LSQ owned.

## Checked correct, no finding

Fault code table and denying-stage taxonomy; PBMT reserved
and pointer faults, per-stage PBMTE gates, hit-refusal
re-walk, VS-over-G select fold; PTE reserved bits, N bit,
pointer A/D/U/PBMT faults, W-without-R, misaligned
superpage; ASID and VMID widths; G-stage U-bit; two-stage
permission and A/D intersection; implicit fetch and store
checks; fence scope and stage separation; standalone
carve-outs as specified.

## Disposition

No code or spec change in this audit. Class (i) items are
ready to land as an alignment slice on instruction. Class
(ii) items each need a ruling; items 1, 2, and 7 share the
GPA-field decision and should be grilled together first.

## Disposition update, 2026-12-31: GPA cluster

Items 1, 2, and 7 of class (ii) are closed under the
human ruling of option C: no guest physical address
field in a combined entry, a guest denial on a hit, L2
answer, or waiter answer re-walks to re-derive the
tail, and a guest fence address scope
over-invalidates combined entries. Options A and B,
the field-carrying forms, do not land. The landing
record is `landing_2026-12-31-mmu-gpa-cluster.md`,
uncommitted with this record. Each other item above
stands as written; no census row changes in this
slice, because no clause group is re-audited.

## Disposition update, 2026-12-31: class (i) alignment

Class (i) items 1 to 6 are closed in the uncommitted
alignment slice on the GPA cluster diff. Item 2 was
already correct as written: effective machine privilege
identity-translated before the slice, and a directed
test now pins the form; the code states the spec form
at each site with no behaviour change. Items 1, 3, 4,
5, and 6 align the implementation with the spec, with
spec text added where the spec was silent or where the
burst form needed a statement: sections 3.8, 4.7, 4.8,
4.9, 4.10, and 4.16. The landing record is
`landing_2026-12-31-mmu-alignment-class-i.md`,
uncommitted with this record. Each class (ii) item
past the GPA cluster stands as written, and no census
row changes in this slice, because no clause group is
re-audited.

## Disposition update, 2026-12-31: class (ii) batch

Class (ii) items 3, 4, 6, 8, 9, 10, and 11 are closed
in the uncommitted class (ii) batch slice on the GPA
cluster head. Each disposition is semi-auto-ruled with
its deciding rule in
`landing_2026-12-31-mmu-class-ii-batch.md`. Item 5
(HLVX and HLV/HSV effective privilege) stops as hard
residue: a new command and privilege contract with a
neighbour-owned producer, priced options in the landing
record, awaiting a human ruling. With items 1, 2, and
7 closed by the GPA cluster, item 5 is the one class
(ii) item still open. No census row changes in this
slice, because no clause group is re-audited.

## Disposition update, 2026-12-31: item ii.5

Item 5 is closed in the uncommitted HLVX/SPVP/MPV
carriage slice on the class (ii) batch. The human
ruling of 2026-12-31 chose option (a), implement the
carriage, over option (b), an MMU-side contract only,
and option (c), a claimed exclusion with a trap at
decode; (b) and (c) do not land. The design, hardware
price, judgment calls, and evidence stand in
`landing_2026-12-31-mmu-hlvx-spvp-mpv.md`. No class
(ii) item stands open. No census row changes in this
slice, because no clause group is re-audited.
