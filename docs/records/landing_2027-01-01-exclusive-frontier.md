---
kind: landing
date: 2027-01-01
topic: exclusive-frontier
queue-id: LSQ-49
blocks: [LSQv2_PhysicalStoreQueue, LSQv2_Block, LSQv2_LoadQueueReplay, LSQv2_LoadUnit, LSQv2_StoreUnit, LSQv2_LSQParentCL, LSQv2_VirtualStoreQueue, LSQv2_TestbenchInjection]
supersedes: []
---

# Exclusive frontier F and atomic truth table

Human-ruled 2027-01-01, option (a),
audit blocker 1
(`audit_2027-01-01-nova-lsqv2.md`).
Baseline Nova `e7768f7`.
Uncommitted at landing.

## Problem context

Six per-thread VSQ frontiers
(`st_addr_ready`, `drain`,
`retire_ready`, `visibility`,
`data_ready`, `resp_frontier`)
plus `psq_cmt_ptr` publish how far
store entries have progressed.
A load snapshot `sq_snap` is the
exclusive end of its older stores:
older stores have `vsq_id < sq_snap`,
and an AMO own store half lands at
`vsq_id ≥ sq_snap`.
The old publication was holder
minus one while a holder stood.
Snapshot consumers therefore waited
for the entry at the snapshot too.
Witness: older stores drained,
AMO.aq at VSQ 10, `sq_snap` 10,
own half is the drain holder,
published drain 9, load gate
`drain ≥ 10` fails, store waits
for the load value. Deadlock.
Empty-to-nonempty also retreated
the published value, against the
monotone assert.

## Mechanism as landed

PSQ §3.8 publishes one exclusive
first-unproven position F: the
holder itself, the first unexamined
position when the chunk budget runs
out, or the enqueue position when
no holder stands. No minus-one
adjustment applies in any arm.
A conservative holder is F, never
F plus one. Two predicate forms
stand. Snapshot form
`is_not_before(F, S)`: every entry
strictly older than S passes; the
entry at S need not pass.
Named-store form `is_after(F, X)`:
store X itself passes.
Worked AMO example stands in
PSQ §3.8.

Consumer sweep: snapshot consumers
unchanged in form (`C_ST`, RAW
register/release, `C_RAW`, IO/device
drain term, strict `C_MA`).
Named-store consumers strict:
`C_FF` data-ready wake, non-strict
`C_MA`, both `C_SMF` terms,
drained-window arm
(`block_ref = visibility` itself,
wake `is_after`), `resp_frontier`
named entry, CBO/barrier snapshot
form against own VSQ id,
`psq_cmt_ptr` commit-clear
`is_after(psq_cmt_ptr, X)` with the
gate blocking at F itself.
Dictionary `frontier` conformed.

## Atomic truth table

Block §6.3 states gate D (drain
wait) and gate R (`amo_std_done`
rs2-resident) per form. Plain,
`.aq`, and `.rl` AMO: D and R,
through `is_amo_half`; only `.aq`
also sets `aq_class`. Plain LR:
neither. `.aq` LR and ordinary aq
load: D only. SC: no load half;
head tenure is its order point.
LoadUnit gate form:
`(aq_class ∨ is_amo_half) ∧
(¬D ∨ (is_amo_half ∧ ¬amo_std_done))`.
This closes the contradiction where
LoadUnit gated on `aq_class` alone
while Block included plain and
release AMOs. Judgment flagged:
plain LR takes no drain wait;
if a drain wait for plain LR is
wanted, that is a new ruling, not
a reading of the old text.

## Qualification cases owed

Reset and first insertion.
Empty-to-nonempty publication.
AMO.aq own-half equality
(`sq_snap` equals own vsq_id).
Younger store at a load snapshot.
Chunk-budget exhaustion mid-prefix.
Ring wrap of F and `sq_snap`.
Named-store equality for `C_MA`
non-strict, `C_FF`, `C_SMF`.
Strict `C_MA` snapshot equality.
Drained-window wake after one
visibility advance.
FENCE and CBO resp terms.
Commit-pointer readers at F.
Plain and `.rl` AMO drain plus rs2
gate with `aq_class` clear.

Residue: LSQ-49 code conformance
plus the qualification cases above,
owed to the deviation chat.
No interface or width change.
