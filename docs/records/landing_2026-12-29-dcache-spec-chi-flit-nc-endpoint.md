---
kind: landing
date: 2026-12-29
topic: l1d-pl2-uvm-verification
queue-id: B3
blocks: [PL2CacheCL]
supersedes: []
---

# Nova DCache slice C: CHI flit encoding and NC endpoint map

Slice C of the DCache spec work on base 83e865d, uncommitted.
Scope: CHI flit encoding for the REQ/RSP/DAT/SNP channels
(PL2 spec 5.1/5.2, Q3a profile defaults) and the NC platform
endpoint map with order domains (spec 1.5, 6.1-6.2;
ADR-0007, ADR-0008). Ruling source: Q3 CHI profile from PL2
spec defaults, human-ruled 2026-12-29 (landing I3-I6 record);
the judgment calls below are semi-auto under spec-stands and
the hw-design-guidelines rare-case/merge-point rules.

`src/cl/pl2_chi.rs` is under active parallel edit (PTE CAS
slice), so this slice lands as a new module
`src/cl/pl2_flit.rs` plus one registration line in
`src/cl/mod.rs`. The control plane is unchanged.

## Flit encoding

Opcode values, Resp/RespErr, Size, MemAttr bit positions and
Order values are the CHI-E.b encodings, stated as literals in
the tests. Field widths are the Q3a profile bound in
`PRODUCTION_PROFILE`: NodeID 7, TxnID 10, DBID 10, PA 50,
F = 32 data bytes per beat, DataID 0b00/0b10 for the two
beats of a line. REQ covers every `ChiReqOp` plus
ReqLCrdReturn; RSP covers SnpResp/CompAck/RetryAck/Comp/
CompDBIDResp/DBIDResp/PCrdGrant/ReadReceipt/SnpRespFwded/
RespSepData/DBIDRespOrd plus RespLCrdReturn; DAT covers
SnpRespData/CopyBackWrData/NonCopyBackWrData/CompData/
SnpRespDataPtl/SnpRespDataFwded/WriteDataCancel/DataSepResp/
NCBWrDataCompAck plus DataLCrdReturn; SNP covers every
`SnoopOp` with its forward variant where CHI-E.b defines one,
plus SnpLCrdReturn and the DVM snoop opcode. TagMatch,
Persist, StashDone and CompCMO are outside the PL2 profile
and decode as protocol errors.

Judgment call (semi-auto, spec 7.2): packed bit positions are
the Nova link profile, LSB-first in declaration order into
64-bit words with reserved bits zero. Section 7.2 leaves the
link configuration to the platform, so bit positions re-bind
at fabric integration exactly as the ID widths do; fields,
opcodes and encoding values do not change. Encode refuses a
field past its width; decode refuses an unknown opcode and
any nonzero reserved bit. Nothing truncates.

Resp encoding keeps the raw 3-bit code in the flit
(PassDirty is bit 2; I/SC/UC-UD/SD are 00/01/10/11), so
pack/unpack is exact; `encode_resp`/`decode_resp` give the
state interpretation, with retained UD sharing the UC code
as CHI-E.b defines.

Link credits: `LinkCreditBank` holds TX and RX credits for
all channels independently, so a full REQ queue cannot block
a snoop response or CompAck (5.1). TX consume at send,
replenish on the peer LCrdReturn, clamp surplus grants; RX
arrival consumes granted capacity, slot release returns one
credit and reports the LCrdReturn owed. RXSNP capacity is
granted only for available snoop slots by the caller (5.3).
Protocol credits stay in the transaction tracker (5.2).

## NC endpoint map and order domains

`EndpointMap<N = 16>` holds platform ranges
`[base, limit)` per address space with home node, order
domain, permitted width, snoopability, exclusive support and
a force-endpoint-order flag (1.5). Install rejects empty or
wrapping ranges, a home node past the profile, a width past
the 16-byte slot payload (7.2), and overlap in one space:
one address names one endpoint (6.2).

Lookup classifies one NC transfer by effective memory type.
Device/IO classes (010/101/111) take Endpoint Order
`Order=0b11` and `Device=1`; normal NC (001) takes
`Order=0b00`, `Device=0` unless the range forces endpoint
order; MemAttr SnpAttr/Cacheable/Allocate/EWA stay 0 (6.1).
Fault before side effect (`UnsupportedNcTarget`) on a
cacheable or invalid memory type, a transfer wider than the
slot or the endpoint permits, a span crossing the range
limit, an unsupported exclusive, and any NC route into a
snoopable range: an NC type alone cannot authorize a
non-snoopable route to a coherent alias (6.1).

The endpoint key folds the order domain with the ordering
source (hart), bit 63 tagging a platform-mapped domain
(6.2). Two ranges may share one order domain, forming one
ordered stream per source; distinct domains overlap.
`strong_io_cross_endpoint_blocks` states the cross-endpoint
strong-IO rule (010/111 block each other across endpoints
until completion; 101 and normal NC do not).

An address no range covers falls back to the pre-map seam,
flagged `range: None`: normal NC by 4 KiB page, device/IO
one conservative domain, exclusive verdict left to the
system monitor (6.3). A platform range therefore only
refines ordering; it cannot widen a transfer. The fallback
relation is test-pinned against `pl2_cache::pure::
endpoint_key`.

HW pricing: lookup is 16 range compares (50-bit) plus a
select, once at NC acceptance, off the cacheable common
path. Priced as an accept-cycle lookup whose result the
slot consumes from the next cycle (merge-point rule); the
compare depth (~12 FO4 prefix) never joins the load-return
path, and no CAM or datapath is bought for the rare NC
case. Flit pack/unpack is field routing plus width checks
on the link boundary, no arithmetic datapath.

## Tests

`tests/pl2_chi_uvm.rs` gains six tests and a 12-bin
coverpoint with illegal bins for truncated flits and widened
NC transfers, closure asserted: REQ opcode literals and
roundtrip for every op, NC MemAttr form, Size table,
refusals; RSP/DAT/SNP opcode literals and roundtrip, Resp
and RespErr tables, forward-variant refusal, SnoopReq
bridge; TX/RX credit independence and clamping; endpoint
mapped/fault/fallback classification; order-domain sharing,
source folding, mapped/fallback non-aliasing, strong-IO
rule; 512-case random REQ/DAT roundtrip and endpoint lookup
against an independent linear reference scan.

Verification state at record time is in the slice report:
the shared tree lib does not compile under parallel slices,
so the six test bodies were also run isolated against the
83e865d `pl2_chi.rs`. Main-tree `cargo test --test
pl2_chi_uvm` must be re-run at integration.

Residue: wiring `EndpointMap` into the `PL2CacheCL` NC
scheduler (the `pure::endpoint_key` seam keeps fallback
behaviour until then), the link controller driving credits
and activation on the wire, and fabric re-binding of packed
bit positions. B3 stays open until L1 re-audit. Nothing
committed or pushed.
