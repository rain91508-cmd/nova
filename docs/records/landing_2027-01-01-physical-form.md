---
kind: landing
date: 2027-01-01
topic: physical-form
queue-id: LSQ-63
blocks: [LSQv2_Block, LSQv2_PhysicalStoreQueue, LSQv2_LoadQueueRAW, LSQv2_StoreSetCL, LSQv2_MergeBuffer]
supersedes: []
---

# Physical form statements

Auto-ruled 2027-01-01 under the user
auto rule: adopt the reviewer
recommendation when hardware cost is
low under the hardware guidelines.
Stop for user judgment if an array,
CAM, scan, or index port is added.
Audit physical review
(`audit_2027-01-01-nova-lsqv2.md`),
spec-only form items only.
Baseline Nova `9a08c02` plus
uncommitted LSQ-49 to LSQ-62.
This landing is uncommitted.
Structure items stand held below.

## Problem context

The physical review priced wide
candidate, compare, and write paths.
Several savings need no structure.
Losing operands still toggle compares.
Selection still reads as one flat form.
LFST reads can present on SSIT miss.
Identical dispatch queries can
consume separate bank grants.
The fill read can present with
no policy bytes owed.
PSQ write producers had no one
grant matrix with loser rules.
Wide fields had no one schedule.

## Hardware cost check

No array storage stands added.
No CAM stands added.
No scan stands added.
No index port stands added.
No register stands added.
Each item states a form constraint
on existing structures and ports.
Operand isolation gates inputs.
Bank-local forms partition selects.
The SSIT hit gates the LFST read.
Coalescing shares one dispatch read.
Clock gating stops an idle read.
The matrix and schedule state
existing bounds and loser rules.
Cost is low.
The auto rule therefore applies.

## Mechanism

Operand isolation.
Homes: PSQ 3.3, RAW 3.3,
StoreSetCL 3.1.
Verify operands stand isolated
for every unselected candidate.
Data preselection reads selected
candidates only.
A losing lane drives no winner
data mux input.
RAW compare operands stand isolated
outside `need_check`.
A bank with no accepted query
drives no CAM compare input.
LFST operands stand isolated
on SSIT miss or denial.
Isolation changes no result.

Bank-local candidate form.
Home: PSQ 3.3.
Stage two partitions matched
entry candidates by PSQ bank.
Each bank presents its local list.
One batch fills in fixed bank order.
Beat records enter as one list.
Overflow continuation is exact.
Every candidate verifies once.
The outcome reads verified union.

Bank-local RAW reduce form.
Home: RAW 3.3.
Each contributor reduces its own
bank match mask first.
The result is the oldest match
for each thread in that bank.
Merge reads at most
`RawBanks × RawBankPorts`
candidates for each thread.
No flat cross-bank tree stands.
Every contributor still finishes
its settle member at P3.
LRQ banked preselection already
holds the same local form.
That form stands at LRQ 3.3.

SSIT-hit LFST gate.
Home: StoreSetCL 3.1.
The LFST read stands gated
on a granted SSIT hit.
An SSIT miss requests no grant.
An SSIT denial requests no grant.
That arm consumes no LFST port.

Coalesce identical `check_inst`.
Home: StoreSetCL 3.1.
Identical `(tid, pc)` queries
in one cycle share one SSIT read.
On a hit, they share one LFST read.
The result fans out to each query.
Bank grant counts distinct keys.
No coalesce state stands
past the cycle.

Clock-gate fill read.
Home: MergeBuffer 1.2.
The `vrf_fill_read` port stands
clock-gated with no fill owed.
The gate term is `fill_pending`
with a non-empty owed byte set.
No speculative read fires
at `alloc_slot`.
No read fires for an empty
non-participating set.

PSQ write grant matrix.
Home: PSQ 0.
Rows name resolution write,
`write_addr`, cflow write,
early park write, repair write,
and control-only frees.
Each row states cycle bound,
bank charge, priority, loser rule.
Resolution wins first.
`write_addr` wins second.
Data writes win third.
A cross-line pair grants whole
or waits whole.
Both halves reserve together.
Repair fields commit in one edge.
The RAW fire follows that commit.
At parity, six writes can present.
One bank grants at most three.

Port schedule table.
Home: Block 2.3a.
Rows state per-cycle bounds for
load PA, LRQ re-issue, RAR, RAW,
forwarding select, PSQ write,
drain beat, StoreSet read,
fill read, VRF write, completion,
VSQ head setters, and walks.
Each row cites its mechanism home.
No row adds a port.

Sites: PSQ 0, 3.3.
Sites: RAW 3.3.
Sites: StoreSetCL 3.1.
Sites: MergeBuffer 1.2.
Sites: Block 2.3a.
Sites: dictionary two terms.
Queue row LSQ-63 stands open.

## Held structure residue

These parts need user judgment.
Each part adds structure, a stage,
or a wider port form.
None of them lands here.

- S4 forwarding data form.
  A winner data register or
  ownership extension across batches.
  Early wakeup repricing stands owed.
- PSQ candidate data network.
  More select width or data ports.
  A replicated candidate data plane.
- Frontier ready planes.
  Per-owner ready bit storage.
  A saved cleanup chain cursor.
  Bounded node consumption state.
- VLQ metadata cross-reads.
  A stored local age field.
  Or added VLQ read ports.
  Purge readout restructuring.
- RAR release form.
  A local registration kill bit.
  Or added RAR search ports.
  A different line hash form.
- LRQ selection bandwidth.
  Restored depth or wider select.
  Split local winner registers
  past the banked form in force.
- SSIT and LFST replication.
  A replicated hot read plane.
  Training write charge per replica.
  A bounded training update queue.
- MergeBuffer fill bandwidth.
  An old-value cache.
  An extra VRF read port.
  Local winner trees or a
  per-thread completion queue.
- RAW service widening.
  More bank service ports.
  A finer summary field.
  Exact mask storage on survivors.
- PSQ repair write path.
  A separate repair write port.
  Reserve space before response
  launch for nonstallable forms.
- Composition structure items.
  The list stands in LSQ-62 record
  `landing_2027-01-01-composition-low-hw.md`.

## Judgment calls, strikeable

- Bank-local batch order is fixed
  bank order, then beat list.
  Batch membership can differ
  from a flat matched-mask order.
  Outcome reads verified union,
  so no outcome arm changes.
- Early park write charges the
  data-write class in the matrix.
  Its free-list Nack form stands.
  A bank loser retries the park.
- Repair write takes no data
  bank charge in the matrix.
  It writes control fields only.
  A separate path stands held.
- The schedule table restates
  bounds at one census home.
  Mechanism homes stay normative
  for grant and denial rules.
- Clock gating states the enable
  term only.
  Clock tree form stands with
  the physical implementation.

## Qualification owed

- Unselected candidate toggle check.
- Losing lane mux input check.
- Bank-local batch overflow exactness.
- Beat candidate in overflow batch.
- RAW oldest identity per bank.
- Settle count with local reduce.
- SSIT miss LFST grant count zero.
- Identical query grant count one.
- Fill read idle grant count zero.
- Empty policy set read count zero.
- Six-write same-bank matrix case.
- Cross-line pair whole grant case.
- Resolution loser drain hold case.
- Schedule bound assertion sweep.

Code and physical form conformance
owed deviation chat.
Placed timing and energy evidence
stands outside this spec landing.
Gates prove no physical saving.

## Gates

Gate results stand in the
landing report for this batch.
