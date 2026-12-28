---
kind: landing
date: 2026-12-27
topic: spec-migration-frontend
queue-id: none
blocks: [ICache]
supersedes: []
---

# Interface ICache F3 F5 F6 F7 F8

Status: **landed, uncommitted.** Baseline `9598857`,
uncommitted stack preserved, stray `=` untouched.
No commit or push. Queue rows B27-B30 added by
consolidation; totals 137 to 146 open, 132 Category B.
The Fetch `icache_resp_data` width conform landed in
consolidation.

Owner method applied per finding: width by used value
range, field existence by actual usage, encoding
critical path at High tier (8-10 FO4/stage, 5-8 usable
after register overhead), else align code. No finding
needed a hard escalation; every leg was decided by
usage, range, FO4, or the M10-6 ruling. Code is
nova-docs pyo3 `pymtl3/o3/` unless a file is named.
Parity values: `FT_SIZE` 32, cache line 64 bytes.

## F3 request size default — spec stands, queue y

Evidence: Fetch is the only composed request source
and sends `icache_req_size` = `ft_size` at both send
sites (`fetch_cl.py:1268,1286`; `ft_size` is
`P.FtSize` 32, `params.py:19`). The dataclass default
and `from_dict` default are the whole line,
`P.CacheBlkSize` 64 (`interfaces/fetch_icache_ifc.py:51,91`),
which the ruled field width `log2(FT_SIZE) + 1` = 6
cannot hold (M10-6: byte count, derived width).
Whole-line and two-width traffic exists only in block
tests (`test_icache_v2_sized_read.py`, ICacheV2
conftest `inject_fetch` size 64). The global
`FT_SIZE` leg conforms: the construct check
`cfg_cache_line_width < P.FtSize` refuses
(`icache_v2_cl.py:241-245`) is the spec window
constraint against the shared parameter.

Width by used range: the largest composed count is
`FT_SIZE`, so the 6-bit field stands; widening to the
line would carry a value no composed caller sends.
FO4: coalesce size equality is about 4 FO4 at either
width; range, not timing, decides.

Landing: ICache §2 now states the request byte count
is at most `FT_SIZE`. Queue proposal 1 (B27): request-size
default code fix — default and `from_dict` default
become `P.FtSize`; block-test whole-line legs re-base
to window sizes (two-width coalesce leg uses two
window widths); `_extract_window` range aligns to the
field. Spec normative; code default exceeds the field.

## F5 widths unenforced — spec stands, queue y

Evidence: interface values are plain ints. Serializers
mask addresses and roots (`_u64`), transaction and
fault (`_u16`), and response data (`_uLine`), but
`tid`, `cur_priv`, request and memory `size`,
`mshr_id`, `perm`, and `type` fields serialize
unmasked (`interfaces/fetch_icache_ifc.py:53-71`,
`interfaces/icache_mem_ifc.py:27-34,63-69`,
`interfaces/itlb_ifc.py:73-91,153-164`,
`interfaces/icache_flush_ifc.py:46-63`). Construct
width parameters are mostly dead storage
(`icache_v2_cl.py:184,197-205`); `cfg_fault_width`
defaults to 8 against the ruled `FaultWidth` 16
(`icache_v2_cl.py:159`).

Landing: no spec text change beyond the F6
definitions that complete the width set. The widths
are the contract; plain-int model form does not
redefine them. Queue proposal 2 (B28): width-enforcement
code fix — masks or declared widths at the
serialization boundary for every field in §3, and
`cfg_fault_width` default 16. No behavior change for
in-range values.

## F6 encodings undefined — spec conforms, queue n

Evidence and landing, one leg at a time:

- `TxnIdWidth`: code parameter defaults to 16
  (`icache_v2_cl.py:160`), the reserved flush identity
  is all-ones at that width (`icache_v2_cl.py:205`),
  and serializers mask `_u16`. ICache §2 now homes
  `TxnIdWidth` 16. FO4: a 16-bit equality is about
  5 FO4 against about 3 for a ledger-sized field, but
  the resolution chain already carries tag equality
  (about 7) and data mux (2) past the usable budget,
  so the saving closes nothing; align code. A
  ledger-derived width stays open with the Fetch
  ledger-depth and global-`txn_id` items (audit Fetch
  P1, queue B17).
- `MissIdWidth`: code derives
  `max(1, (cfg_num_mshrs - 1).bit_length())`
  (`icache_v2_cl.py:197`), 2 at 4 entries, identities
  0-3. §2 now states `log2(NumMissEntries)`, parity 2.
- Data width: response data is declared
  `Int[P.CacheBlkSize * 8]` and masked `_uLine`
  (`interfaces/fetch_icache_ifc.py:108,119`); the
  memory response carries the whole line into fill
  and window extract (`icache_v2_cl.py:831-848`).
  `CacheLineWidth` counts bytes, so both data rows
  now state `CacheLineWidth * 8` bits. Fetch §3.4
  restated `icache_resp_data` as `CacheLineWidth`; the
  same conform landed in consolidation.
- Permission bits: constants are R 0x1, W 0x2, X 0x4
  (`interfaces/itlb_ifc.py:36-38`); ICache tests the
  execute bit only (`icache_v2_cl.py:943`). §3.4 now
  states the bit order. FO4: the execute test is one
  bit, about 1 FO4; an encoded class would add decode
  for no saving.
- Waiter count: `num_waiters` runs 0 to `MaxWaiters`
  (`icache_v2_cl.py:641,1232-1234,1259`). §2 now
  states `WaiterCountWidth` = `log2(MaxWaiters) + 1`,
  parity 4, the smallest width that holds 8.

No queue item. The memory-data serializer leg is F7.

## F7 ready form and memory data — spec conforms + queue y leg

Ready evidence: ready is the `rdy()` mechanism on
every port (`icache_v2_cl.py:692-752` callee forms,
caller `rdy()` checks at issue, forward, and flush
dispatch). The ready data fields in the fetch and
translation dataclasses are never read; the memory
dataclasses carry no ready field at all. Field
existence by actual usage: the ready mechanism
exists, the ready data field does not. The flush
port is the one spec denial that usage contradicts:
a flush request waits in a depth-1 port slot,
`_flush_req_rdy` falls while it waits
(`icache_v2_cl.py:723-731`), and Fetch holds and
re-presents on that ready (`fetch_cl.py` flush
dispatch). Landing: §3.5 gains `flush_req_ready`,
the one-waiting-request rule, and §6 drops the
no-flush-ready prohibition. FO4: ready is a
pending-valid test, about 1-2 FO4, on a rare-event
port; the depth-1 skid is the cheap form.

Memory-data evidence: `mem_resp_data` serializes
through `_u64` (`interfaces/icache_mem_ifc.py:66`),
truncating the 512-bit line to 64 bits on the
round-trip path, the same defect class the response
path already fixed with `_uLine`
(`interfaces/types.py` `_uLine`). The model attribute
path is unaffected, so no composed behavior shows it.

Queue proposal 3 (B29): memory-data and ready-form code
fix — `mem_resp_data` carries the full line
(`_uLine` mask and declared line width, the response
form); dead ready data fields leave the fetch and
translation dataclasses and their call sites, ready
standing as the `rdy()` mechanism only.

## F8 stale VIVT interface — spec conforms, queue y

Evidence: `interfaces/icache_itlb_ifc.py` is the
miss-only, `mshr_id`-keyed VIVT port. Its only model
consumer is the v1 `ICacheCL` (`icache_cl.py:33`);
the v2 cache uses the `txn_id`-keyed
`interfaces/itlb_ifc.py` (`icache_v2_cl.py:70-75`),
and that file already records the stale file as
v1-only. Landing: §3.4 now states the transaction
identity names each translation pair and no
miss-entry identity stands on the translation ports.
Queue proposal 4 (B30): delete `icache_itlb_ifc.py` with
the v1 `ICacheCL` retirement, block-test imports
included. Until then it has no v2 consumer.

## Verification

Audit disposition notes added under F3, F5, F6, F7,
F8. Queue rows B27-B30 added in consolidation.
Gates run after this record;
result in the batch report. Gates passing does not
prove finding coverage.
