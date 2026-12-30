---
kind: landing
date: 2026-12-30
topic: mmu-tlb-audit
queue-id: B64
blocks: [MMU, ITLB, DTLB, LSQv2]
supersedes: []
---

# MMU parameters, dead state, and tests landing, S6 and B64

Slice S6 of `docs/plans/mmu-b59-b64-implementation.md` on
branch `mmu-s1-b62`, after S5 commit `1013aff`.
This landing is uncommitted. No push, no cosim, and no CI ran.
Spec sections: MMU 2, 4.1, 4.7, 4.12, 4.13, and 4.17.
The instruction port text in section 3.3 is unchanged.
A dual instruction port belongs to the neighbour fetch work.
Its request-rate parameter is neighbour-owned and pending
merge; it is not an MMU section 2 parameter today.

## Per item

- M29 composed geometry: the composed core and the cache
  hierarchy testbench now instantiate the spec section 2
  default geometry. The values are DTLBEntries 64,
  ITLBEntries 16, WalkCacheEntriesPerLevel 32, L2Sets 256,
  L2Ways 8, NumWalkers 4, MissQueueDepth 8, RespQueueDepth
  16, DTLBWays 4, DTLBBanks 8, ITLBWays 4, L2Banks 2,
  L2ReqPerCycle 2, and DTLBPorts 7. A comment at each site
  names each value in parameter order. The small test
  geometries stay explicit, with a parameter-order comment
  on the S1 and S5 harness types. One UVM smoke type named
  as the default geometry held 64 walk-cache entries; it
  now holds the true default, 32.
- M31 names and refusals: each MMU const generic now carries
  its exact spec section 2 name. The standalone form carries
  ITLBEntries, MissQueueDepth, RespQueueDepth, and ITLBWays.
  Its RespQueueDepth default moves from 8 to the spec
  default 16; explicit test sites keep their values. Each
  construction refusal has a message that names the spec
  parameter. Each refusal class has a directed test. The
  naming lint asks for upper-case const parameter names;
  a module-scoped allowance in each of the two form
  modules keeps the spec names. Per-item allowances do
  not reach the macro-generated impls. No rename reverts.
- M32 dead state and headers: the walk-cache entry global
  field is deleted. The fill set it from the stage alone,
  the match read it only where it was always false, and the
  fence sweep read it only where the stage test already
  decided the outcome. The match and the sweep now state
  the stage rule directly. The walk-cache entry type name
  states its role. The composed-core header no longer
  claims Sv48 or Sv57 walkers. The MMU header no longer
  names the walk cache by its old short name. One dead
  constant in the S4 test file is deleted; the like-named
  standalone constant is live and stays.
- M32 live code, not dead: PBMT classification is reachable
  on each answer path and stays. The PMA check enable is
  set by the cache hierarchy testbench and read on each
  answer path; it stays, censused below. The whole-state
  next-state staging copy is the commit mechanism, not dead
  state: each of its 68 fields is read by exactly one
  commit assignment, and no field is write-only. A narrower
  delta form is a restructure, not a deletion, and no spec
  clause asks for it.
- M34 tests: `tests/mmu_b64.rs` holds the refusal tests,
  geometry bound smokes, root-mode asserts, walk-cache
  victim eviction, and the MMU-level end-to-end SFENCE.
  Details stand in the verification section.
- Root modes, section 4.1: mode 9 and mode 10 assert at
  presentation on the data port, the instruction port, and
  the standalone port, for the first-stage root and for
  each guest root of a virtualized request. No mode other
  than bare identity-translates. The data-port canonical
  address assert already had a directed test from S1; the
  instruction-port twin is new here.

## Parameter census

The spec table holds 20 parameters. Fifteen are MMU const
generics. Five are widths, derived in code and not separate
configuration inputs. Each refusal below runs at
construction. Each message names the spec parameter.

| Parameter | Code name | Default | Range and refusal | Derived width |
|---|---|---|---|---|
| `DTLBEntries` | `DTLBEntries` | 64 | multiple of `DTLBWays`, at least `DTLBWays`, power-of-two set count | set index from entry count |
| `DTLBWays` | `DTLBWays` | 4 | 2, 4, or 8 | tree PLRU bits in one byte |
| `DTLBBanks` | `DTLBBanks` | 8 | power of two, 1 to set count, at most 64 | 64-bit bank mask |
| `ITLBEntries` | `ITLBEntries` | 16 | multiple of `ITLBWays`, at least `ITLBWays`, power-of-two set count | set index from entry count |
| `ITLBWays` | `ITLBWays` | 4 | 2, 4, or 8 | tree PLRU bits in one byte |
| `L2Sets` | `L2Sets` | 256 | power of two | set index mask |
| `L2Ways` | `L2Ways` | 8 | 2, 4, or 8 | tree PLRU bits in one byte |
| `L2Banks` | `L2Banks` | 2 | power of two, 1 to `L2Sets`, at most 64 | 64-bit bank mask |
| `L2ReqPerCycle` | `L2ReqPerCycle` | 2 | 1 to 7 | probe grant count |
| `NumWalkers` | `NumWalkers` | 4 | 1 to 8 | walker identity in the request pair |
| `WalkCacheEntriesPerLevel` | `WalkCacheEntriesPerLevel` | 32 | 1 to 256 | one-byte victim index per array |
| `WalkCacheLookupsPerCycle` | `WalkCacheLookupsPerCycle` | 1 | at least 1 | shared lookup grant count |
| `MissQueueDepth` | `MissQueueDepth` | 8 | at least `NumWalkers` | queue index and count |
| `RespQueueDepth` | `RespQueueDepth` | 16 | at least `DTLBPorts + 1` | queue index and count |
| `DTLBPorts` | `DTLBPorts` | 7 | 1 to 16 | lane identity in one byte |
| `AddrWidth` | address fields | 64 | fixed by the port types | `u64` |
| `PageOffsetWidth` | page offset splice | 12 | fixed by the page sizes | low 12 address bits |
| `ASIDWidth` | `asid` fields | 16 | fixed by the root format | `u16` |
| `VMIDWidth` | `vmid` fields | 14 | fixed by the guest root format | 14 bits in `u16`, masked at latch |
| `FaultWidth` | fault code fields | 16 | fixed by the fault taxonomy | code in `u16`; the response carrier field is wider and neighbour-owned |

Neighbour and form parameters complete the census:

| Parameter | Code name | Default | Range and refusal | Note |
|---|---|---|---|---|
| thread count | `NT` on the MMU and the TLBI controller | thread maximum of the composition | at least 1, each form | neighbour-owned name, unchanged |
| standalone entries | `ITLBEntries` | 16 | as the integrated form | one serialized walker |
| standalone miss queue | `MissQueueDepth` | 8 | at least 1 | the walk queue of the standalone form |
| standalone response queue | `RespQueueDepth` | 16 | at least 2 | one instruction lane plus one |
| standalone ways | `ITLBWays` | 4 | 2, 4, or 8 | as the integrated form |
| parent lane queue | `DTLB_QUEUE_DEPTH` | 16 | fixed constant | burst bound, ready backpressure |
| parent tracker | `DTLB_TRACKER_DEPTH` | 32 | fixed constant | admission holds when full |
| parent result burst | result pending batch | 8 | fixed batch width | one more than the 7 data lanes |
| PMA check enable | `pma_check_en` | false | set by the testbench | live state, read on each answer path |

## Judgment calls

- The walk-cache capacity bound 256 is a derived-width
  bound, not a spec bound. The victim index is one byte.
  A larger capacity refuses at construction with that
  reason in the message, in place of silent truncation.
- The bank bound 64 is the same class: the bank mask is
  one 64-bit word. The spec bank rule alone permits a
  larger bank count at a larger set count.
- The lane bound 16 keeps the lane identity in one byte
  with margin over the 7-lane parity form. It was the
  prior bound; S6 names it and tests it.
- The standalone response bound is 2, not `DTLBPorts + 1`.
  The standalone form has one instruction lane. The bound
  is that lane count plus one, the same rule in form.
- The standalone miss queue bound is 1. One serialized
  walker serves the form, so the integrated rule
  `MissQueueDepth` at least `NumWalkers` gives 1.
- The set-count power-of-two refusal stands for each L1
  array. The spec states the entry and way rules and the
  bank rule; the set index mask derives the power of two.
- The next-state staging copy stays whole. Each field is
  read at commit. Splitting it is a restructure with no
  spec clause behind it.
- The fault code carrier stays wider than `FaultWidth`.
  The code values fit 16 bits. The carrier type belongs to
  the shared port types, outside this slice.

## Verification

Directed tests stand with the implementation. The
walk-cache eviction test carries its own control: the
two-entry form keeps both prefixes and reads the leaf only,
so the three-read re-walk in the one-entry form names
eviction, not a harness artifact.

- `tests/mmu_b64.rs`: 56 passed. Eight geometry smokes
  (default, small, walkers 1 and 8, L2 request rate 1 and
  7, walk cache 1 and 2 entries), each miss, hit, and
  fault; MMU-level end-to-end SFENCE; walk-cache victim
  eviction by read count with control; 35 construction
  refusal tests; 11 root-mode and canonical-address
  presentation asserts.
- Preservation: `mmu` 3, `mmu_b59` 10, `mmu_b60` 11,
  `mmu_b61` 17, `mmu_b62` 16, `mmu_b63` 7, `mmu_uvm` 16,
  `itlb` 8, `lsqv2_integration` 4, `o3_cpu` 2,
  `o3_core_cachehier_tb` 8, and `o3_core` 1, all passed.
  The composed suites run the new default geometry.
- Full locked suite, `--no-fail-fast`: 640 passed,
  2 failed, 1 ignored. The failures are the two
  pre-existing failures outside this diff,
  `isa_decode::decode_differential` and the `read_operand`
  routing test. The count reconciles with the 584-pass
  S5 baseline plus the 56 new directed tests.
- Gates: `tools/run_gates.sh` passed; STE100 0 errors.
  The record index regenerated with this record.
- Census: 25 covered, 4 partial, 0 unmatched. Section 2
  and section 4.12 move to covered on the S6 tests.
- Grep: no old parameter name stands in the two form
  modules. No walk-cache global field stands in the code.
  No Sv48 or Sv57 walker claim stands in the composed
  header. The touched form modules compile with no
  warning; pre-existing warnings outside them stand.

## B59 to B64 closure summary

Slices S1 to S6 close queue items B59 to B64. The MMU
spec is implemented in the integrated form and the
standalone instruction form. The census stands at 25
covered, 4 partial, and 0 unmatched of 29 clause rows.

Residue, each item owned outside this closure:

- Paired per-lane fixed-slot contract: not in the MMU
  spec; stays with queue L1D-1.
- Vector-store first translation: the subsystem store path
  presents an identity line address and never raises the
  re-issue condition.
- PMA device-region classification: the MMU classifies by
  PBMT; no PMA region table stands in the MMU.
- Fetch restart PC: unsourced in the composed core; the
  external invalidation completion consumer is a sink.
- Cosim epoch-kill re-issue proof: the directed replay
  test stands at block level; no cosim run proves the
  composed re-issue.
- Virtualized standalone identity: a virtualized request
  identity-translates in the standalone form; two-stage
  translation is owned by the integrated form.
- Multi-hit assert untriggered: the single-hit invariant
  is structural; no test forces a multi-hit.
- Dual instruction port merge: the neighbour dual-fetch
  form owns the second instruction lane and its rate
  parameter; section 3.3 text merges with that work.
