---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [BACv2]
supersedes: []
---

# Interface BAC M3 M4 M5 M8 L3 L4 L10

Status: **landed, uncommitted.** Baseline `9598857`,
uncommitted stack preserved, stray `=` untouched.
No commit or push. Queue rows B25-B26 added by
consolidation; totals 137 to 146 open, 132 Category B.
B19 widened for the M3 finalized-record leg. The FTQ
`ftq_entry_valid` conform landed in consolidation.

Owner method applied per finding: width by used value
range, field existence by actual usage, encoding
critical path at High tier (8-10 FO4/stage, 5-8 usable
after register overhead), else align code. No finding
needed a hard escalation; every leg was decided by
usage, range, or FO4. Code is nova-docs pyo3
`pymtl3/o3/` unless a file is named.

## M3 finalized record verbatim — ruled, spec conforms, queue n

Evidence: `BPUFinalizedRecord`
(`interfaces/bpu_predict_ifc_v2.py:210-239`) carries
valid, tid, in_flight_id, bb_idx, start/end PC,
pred_target, terminal_idx, is_branch, window_base,
slots_valid — no term kind, no term slot. BAC consume
(`bac_v2_cl.py:1193-1228`) copies carried fields into
`FTQInsertReq` and forms term_kind from
`terminal_idx >= 0` and term_slot from
`(end_pc - window_base)/2 - 1`, the formula spec §3.1
already states as exact.

FO4: term_kind is a sign test, about 1 FO4. Term slot
used range is 0-15 (FT_SIZE 32, 16 granules, 4 bits as
spec states); only end/window low bits enter, a 5-bit
subtract, about 5 FO4 prefix form, inside the usable
budget on the skid-to-FTQ-register path. Carrying
2+4 bits in the skid instead moves the same subtract
to BPU finalize and widens every in-flight entry;
derivation at consume is the cheaper encoding.

Landing: §6.2 now states carried fields insert
verbatim and BAC forms the two term fields at consume,
TAKEN only for a present terminal with a valid target.
Dependency, no new queue item: B19 (target-valid code
fix) must carry target valid on the finalized record
or demote at finalize, else the multi-cycle TAKEN
derivation has no valid input. B19 text widened in
consolidation to carry this leg; no arithmetic change
from the widening.

## M4 is_call forwarding — ruled, spec stands, queue y

Evidence: commit arm hardcodes
`bpu_squash_is_call=False` (`bac_v2_cl.py:1513`),
decode arm forwards `dec_bpu_is_call`
(`bac_v2_cl.py:1649`). No consumer reads the field:
grep over pyo3 `pymtl3/o3/` finds only the two
producers and the serializer in
`interfaces/bpu_squash_ifc.py:76,96,112`. BPU squash
handling keys RAS push on branch_type CallDirect /
CallIndirect and iPred on IndirectCond / IndirectUncond
/ CallIndirect (`bpred_unit_v2_cl.py:5456-5500`).
Spec §3.3 already states no `bc_is_call`, call identity
from `branch_type`.

FO4: deriving call from the 3-bit branch type is two
equality compares, about 3 FO4, if a consumer ever
appears; carrying a bit that one arm hardcodes false
is a wrong-value trap, not a timing saving. Field
existence by actual usage: the field does not exist.

Queue proposal 1 (B25, with L4 drain leg): delete dead
`is_call` chain — `BPUSquashReq.bpu_squash_is_call`,
both BAC producer arms, `dec_bpu_is_call` in
`interfaces/bac_ctrl_ifc.py:99` and its decode/frontend
producers. Spec §3.3 now also states no decode call
field in the normative bundle. Adjacent flag, not in
proposal scope: `bpu_squash_is_uncond` has identical
no-consumer evidence; deleting it also edits the §3.3
payload list, coordinator call.

## M5 type 0 payload, decode inst_size — ruled, spec conforms, queue n

Type 0 evidence: commit arm zeroes pc/branch_type and
defaults size, decode arm forwards full bundle fields
(`bac_v2_cl.py:1487-1650`). BPU type 0 returns after
truncation without reading pc, taken, size, or branch
type (`bpred_unit_v2_cl.py:5446-5450`); only anchor,
tid, type, and the target-field redirect PC are live.
Zeroing gates would add an AND level across the wide
payload on the squash path for fields nobody reads;
carrying bundle values is free wires. §5.5 now states
the simple payload and inert-field rule; no zeroing
gate stands.

Decode size evidence: the audit premise does not
hold. Producer already emits the 0/1 encoding
(`decode_cl.py:1799`, `0 if fd_inst_size == 2 else 1`;
bundle masks `& 0x1`, `bac_ctrl_ifc.py:132`), so BAC
forwarding unconverted is correct and a byte-to-enum
conversion would corrupt 1 to 0. Only commit
`bc_inst_size` is raw bytes and converts at BAC
(`bac_v2_cl.py:1523-1527`). §3.3 now states both forms.

## M8 absent anchor reads row 0 — ruled, spec stands, queue y

Evidence: `bc_bb_idx` defaults to `[0] * MaxThreads`
and `dec_bpu_bb_idx` to 0 (`bac_ctrl_ifc.py:65-67,89`),
from_dict defaults 0, to_dict masks through `_u8` so
the commit producer's absent value -1
(`commit_cl.py:469,1144`) serializes to 255. BAC
`_anchor_or_fail` (`bac_v2_cl.py:613-704`) correctly
fails None/negative/unreachable, but a defaulted
bundle reads legal row 0 and passes if row 0 is
reachable — a silent wrong anchor. Same bundle already
carries the correct precedent: `bc_commit_bb_idx` is
Optional with None absent. Spec §3.6 absent-fails
stands; §3.6 now states absent is none and row 0
never states absence.

Encoding: used row range sits inside the 8-bit field,
so absent needs an out-of-band none (or valid bit),
not a stolen row value. FO4 cost is a valid/sign test
in parallel with the anchor reachability compare,
about 1 FO4, off the critical path.

Queue proposal 2 (B26): absent-anchor encoding fix —
`bc_bb_idx` and `dec_bpu_bb_idx` Optional, default
None, serializer preserves None unmasked, same form
on the backward bus, decode no-squash arms set None
not 0 (`decode_cl.py:1944,2300`). BAC assert already
fails the absent case once the encoding reaches it.

## L3 ftq_entry_valid — ruled, spec conforms, queue n

Evidence: `FTQInsertReq` has no valid field
(`interfaces/ftq_ctrl_ifc.py:39-71`, comment states
valid is separate); FTQ `bac_to_ftq` method buffers
the request on call and `rdy` gates capacity
(`ftq_cl.py:349-375`). Call presence is the valid
strobe; a separate always-true-on-call bit has no
consumer and no encoding value. §3.1 table row
removed; §3.1 states the call is the valid strobe.
FTQ spec restated `ftq_entry_valid`; the same conform
landed in consolidation: row removed, §3.1 states the
call is the valid strobe, §4.3 trigger is the call.

## L4 extra ports/accessors, drain_complete — ruled, spec conforms + queue y leg

Used ports, spec conforms: `resolve_entry_not_younger`
is called at squash issue for the §5.3 selective
train-buffer clear (`bac_v2_cl.py:965,974`;
BPU callee `bpred_unit_v2_cl.py:4746-4770`) but was
absent from §3.4 — row and text added. HW-form flag:
the model walks the history list; the age-order
mechanism and its FO4 form belong to BPredUnitv2
spec, unpriced here. `get_pending_squash(tid)` serves
the forward-progress check (`o3_core_cl.py:395`) —
§3.5 now states it.

Test accessors, spec conforms: `get_pc`, `get_status`,
`get_train_census`, `set_status` have test/census
callers only (block tests; frontend compose test
`test_frontend_v2_compose.py:1126-1127`). §3.5 states
test access only, no hardware port.

Drain leg, queue y: BAC `drain_complete()` takes no
tid, passes None to the per-tid BPU query
(`bac_v2_cl.py:2043-2051` against
`bpred_unit_v2_cl.py:4322`), and has no caller in the
composed model. Spec §3.5 `bpu_drain_complete(tid)`
stands as the caller port; §3.5 now states no BAC
drain wrapper exists. Deletion rides queue proposal 1.

## L10 backward bundle structure — ruled, spec conforms, queue n

Evidence: code nests commit fields in
`commit_info[tid]` (`bac_ctrl_ifc.py:41-43`,
`interfaces/backward_ctrl_ifc.py:24-50`); BAC reads
only `ci.pc`, `ci.branchTaken`, and
`mispredictInst` pc/branch_type/is_uncond/size
(`bac_v2_cl.py:1245,1479-1527`). Spec flat names map
one-to-one, with `bc_commit_pc` and `bc_target` the
same `ci.pc` field. Unread record fields (squash,
doneSeqNum, interrupt/trap flags, icacheFlush) are
shared bus fields, not BAC inputs. Nesting is model
form; hardware wires carry the same bits, no FO4
difference. §3.3 now states the mapping, the shared
target field, and the scalar decode bundle form.

## Verification

Audit disposition notes added under M3, M4, M5, M8,
L3, L4, L10. Queue rows B25-B26 added in consolidation.
Gates run after this
record; result in the batch report. Gates passing
does not prove finding coverage.
