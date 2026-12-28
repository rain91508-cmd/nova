---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [Fetch]
supersedes: []
---

# Interface Fetch I1 to I5

Status: **landed, uncommitted.** Baseline `9598857`
plus the uncommitted stack, preserved. No commit or
push. The stray untracked file `=` is untouched.
Queue rows B31-B33 added by consolidation, Q-IF2 and
Q-IF3 as one row B32; totals 137 to 146 open,
132 Category B.

Method (owner, 2026-12-27): width by used value
range, field existence by actual usage, encoding by
critical path at the High tier (8-10 FO4, 5-8 usable)
or align code. No finding needed a hard escalation.
Every finding was determined by that method. Code
evidence is `nova-docs/pyo3/pymtl3/o3/`.

## I1 widths and encodings — determined, spec landed

Fetch §3.3 now states every width and encoding.

- Widths by used range: `fd_inst_seqnum` 48 and
  `fd_inst_fetch_tick` 48 (code masks `_u48`,
  `SeqNumWidth` 48 in `params.py:110`);
  `ThreadIdWidth` 4 (`params.py:113`);
  `fd_inst_size` 3, values 2 or 4 only
  (`per_thread_fetch_cl.py:1653,2977`, fault builds
  carry 4); `fd_inst_static_opcode` 32, the raw
  encoding Fetch carries and Decode preserves
  (`per_thread_fetch_cl.py:2565`,
  `decode_cl.py:1307,2087-2090`);
  `fd_inst_num_srcs` 3 (0 to 4) and
  `fd_inst_num_dests` 2 (0 to 2), the
  `MaxSrcRegs`/`MaxDestRegs` bounds
  (`params.py:41-42`, `decode_cl.py:1399-1411`);
  `fd_inst_flat_dest_reg` is a register class and
  index pair, 4 + 5 (9 classes, index 0 to 31;
  `params.py:79,396`, `interfaces/types.py:183-192`).
  `AddrWidth` and `FaultWidth` keep their shared
  definitions (Frontend §2, ICache §2).
- `fd_inst_bb_idx` is `BBRowIdxWidth`,
  `log2(BBRowDepth)`, parity 6 (BPredUnitv2 §4),
  not 8. Absence is out of band. Validity stands
  apart from the index. Row 0 is a legal row. No
  sentinel states absence. This aligns the FTQ §3
  form. Code carries the same fact as `None`
  (`interfaces/fetch_decode_ifc.py:31-37`). A 9-bit
  sentinel form needs a 9-bit equality decode,
  about 5 FO4, on a consumer path. The out-of-band
  valid fact is one gate, about 1 FO4. High tier
  keeps the valid form.
- `fd_inst_branch_type` encoding stands in §3.3:
  0 `NoBranch`, 1 `Return`, 2 `CallDirect`,
  3 `CallIndirect`, 4 `DirectCond`,
  5 `DirectUncond`, 6 `IndirectCond`,
  7 `IndirectUncond` (one enum in
  `per_thread_fetch_cl.py:92-99` and
  `decode_cl.py:107-115`).
- Operation class: the Decode encoding is the only
  encoding a consumer reads. Values run 0 to 70
  (`decode_cl.py:122-193`), so the width is 7.
  Fetch sets no class in the spec. The unset value
  is 0. The Fetch-side map
  (`per_thread_fetch_cl.py:107-174`, 0 to 67, no
  branch classes, values offset from 14) has no
  reader: Decode overwrites the field before any
  read (`decode_cl.py:1308`, first read at
  `decode_cl.py:2202`). The `& 0x1F` mask
  (`interfaces/fetch_decode_ifc.py:102-103`)
  truncates classes 32 to 70 and aliases vector
  classes onto scalar classes. A 7-bit equality
  decode is about 4 FO4. A 5-bit decode is about
  4 FO4. Width costs no tier. Truncation is a
  functional defect, not a timing form.

Queue proposal Q-IF1 (code, B31): remove
the Fetch operation-class assignment or align its
map with the Decode map, and widen the class mask
to `0x7F` in `fetch_decode_ifc.py`,
`decode_rename_ifc.py:103-104`, and
`rename_types.py:160-164`. The last two files sit
outside the Fetch spec. The encoding is one
encoding, so the fix is one fix.

## I2 is_exit and BB end — determined, spec conforms

`is_exit` is an internal derivation
(`per_thread_fetch_cl.py:2511`). No field carries
it. No BB-end mark exists. The mark and its
propagation were deleted in code; release keys on
`bb_idx` disagreement alone
(`per_thread_fetch_cl.py:2518-2533`, BPredUnitv2
§6.3 already states no discriminator and no
interface field). Fetch §4.8 conformed: the BB-end
paragraph is gone, interior members carry `bb_idx`
only, and `slot`/`is_member`/`is_exit` stand as
internal facts in §3.3 and §4.8. `slot` and
`is_member` have no model consumer past Decode;
tests observe them on the queue
(`frontend_cl.py:412-417` states the attach facts
are Fetch-internal). The one live stamp field,
`fd_inst_ftq_is_branch`, now stands in §3.3.
Decode reads it for BTB miss detection
(`decode_cl.py:2090-2113`). No queue item. A code
deletion of `fd_inst_slot`/`fd_inst_is_member`
would move test observability to the queue poll.
That deletion is not proposed here; A3 owns the
extra-field residue.

## I3 occupancy — determined, spec conforms

Beat `fd_tid_not_empty` states the queue after the
drain (`fetch_cl.py:1396-1414`). Decode reads that
beat value as has-data (`decode_cl.py:2029-2031`).
The continuous selection signal is the
`get_fd_tid_not_empty(tid)` query
(`fetch_cl.py:469-479`, wired
`frontend_cl.py:172`, read
`decode_cl.py:1862-1884,2271-2272`). Fetch §3.2
states both forms and their timing. The query is
an OR-reduce of the committed count, about 3 FO4,
in front of Decode selection. A continuous count
wire adds no logic and no consumer. A continuous
not-full wire adds a magnitude compare, about
5 FO4, for no consumer. `fd_tid_count` and
`fd_tid_not_full` have no consumer in the model.
One test sets them (`test_decode_cl.py:1936-1937`).
The fields do not exist in the spec.

Queue proposal Q-IF2 (code, B32 with Q-IF3):
delete `fd_tid_count` and `fd_tid_not_full` from
`FetchToDecodeReq` and the drain build, with the
one test fixture. See also Q-IF3.

## I4 beat shape — determined, spec conforms

Fetch §3.2 conformed to the code beat
(`fetch_cl.py:1374-1415`,
`interfaces/fetch_decode_ifc.py:195-235`):

- The beat is `decodeWidth` wide, not `MaxWidth`.
  `fd_size` width is `log2(decodeWidth+1)`. The
  used range is 1 to `decodeWidth`.
- A beat exists on a drain only. A drain of zero
  makes no beat. Decode needs no empty beat; the
  I3 query is the continuous signal.
- Valid bits form a prefix: `fd_valid[i]` is 1 for
  `i < fd_size`, 0 after. Entries at or after
  `fd_size` carry no meaning. Decode reads both
  facts (`decode_cl.py:1997-2005`). Keeping both
  is the High-tier form: a valid bit gates the
  preload push in about 1 FO4. A size-only form
  needs a per-slot magnitude compare against
  `fd_size`, about 4-6 FO4, in the same push path.
  The cost is `decodeWidth` flops and one
  invariant, stated in §3.2.
- Directions stand apart in the table. Selection
  travels Decode to Fetch. Beat fields travel
  Fetch to Decode. No bundle carries both
  directions.
- No beat thread field exists. `fd_tid` has no
  consumer; Decode reads `fd_inst_tid` per entry
  (`decode_cl.py:2003`). All entries in a beat
  share one thread.

Queue proposal Q-IF3 (code, B32 with Q-IF2):
delete `fd_tid` from `FetchToDecodeReq`, and split
the selection fields out of the beat type so one
dataclass carries one direction. Q-IF2 and Q-IF3
are one code slice if the parent queues them
together.

## I5 internal interface — determined, spec landed

Fetch §3.6 states the live per-thread tick
response fields only. Consumer evidence is
`fetch_cl.py:1207-1307`: `pt_activity`,
`pt_icache_req_valid`/`vaddr`/`txn_id`,
`pt_ftq_pop_req`/`pop_end_pc`,
`pt_ftq_peek_advance`, `pt_ftq_peek_reset`, and
`pt_new_num_inst` (width `log2(fetchWidth+1)`,
assembled count in one cycle). Every other
response field in
`interfaces/per_thread_fetch_ifc.py:160-211` has a
producer and no consumer:

- State mirrors: `pt_new_fetch_status`,
  `pt_new_delayed_commit`,
  `pt_new_interrupt_pending`, `pt_new_stalls_decode`,
  `pt_new_fault_pending_valid`,
  `pt_new_fault_pending_data`,
  `pt_new_fetch_queue_size`. The parent reads
  status and queue size by query
  (`fetch_cl.py:1217-1225,1314-1330`).
- Prohibited position fields: `pt_new_pc`,
  `pt_new_fetch_offset`, `pt_new_fetch_buffer_valid`,
  `pt_new_fetch_buffer_pc`. §4.1 states no stored
  assembly PC and no stored fetch offset. A second
  position truth on the boundary invites a second
  decision site.
- Prohibited translation fields:
  `pt_itlb_req_valid`, `pt_itlb_req_vaddr`. No
  producer sets them. No consumer reads them.
  Translation stands in the external memory system
  (§1, §3.4).
- Dead fields: `pt_new_predicted_branch` (retired
  constant, stated in the code),
  `pt_dyninsts` (always empty; the queue drain
  moves instructions), `pt_status_change`.
- The tick request field `pt_interrupt_pending`
  has a producer (`fetch_cl.py:1155-1157`) and no
  consumer in the per-thread block. §3.6 states
  the tick request carries no such field.

Queue proposal Q-IF4 (code, B33):
delete the fields above from
`PerThreadFetchTickResp` and
`PerThreadFetchTickReq`, with their producers in
`per_thread_fetch_cl.py:1127-1198`. Serialized
shape changes with the deletion. That change is
the point of the proposal.

## Overlaps left standing

A3 (extra bundle fields) and S1/S3 (macroop,
`stalls.decode`) were not touched, except the
live `fd_inst_ftq_is_branch` row and the
`slot`/`is_member` internal-fact statement, which
I1/I2 determine. `fd_inst_fetch_tick` and
`fd_inst_is_macroop` keep their rows; I1 states
their widths only.

## Verification

tools/run_gates.sh passed after this landing
(record gate, generated lint, STE100 0 errors).
The record gate regenerated docs/records/INDEX.md.
docs/queue.md md5 was unchanged by this stream;
consolidation added B31-B33. Gates passing does not
prove finding coverage.
