---
kind: landing
date: 2026-12-29
topic: mmu-tlb-audit
queue-id: B63
blocks: [MMU, ITLB, DTLB, LSQv2]
supersedes: []
---

# MMU direct data TLB and standalone ITLB landing, S5 and B63

Slice S5 of `docs/plans/mmu-b59-b64-implementation.md` on branch
`mmu-s1-b62`, after S4 commit `0839888`.
This landing is uncommitted. No push, no cosim, and no CI ran.
Spec sections: MMU 1, 3.1, 3.2, 3.3, 3.7, 4.15, 4.16, and 6.
The instruction port keeps one request in one cycle. A dual
instruction port belongs to a future dual-fetch-request form.

## Per item

- M16 and M18, human-ruled retirement: both probe blocks are
  deleted, with the probe sub-block spec. No block stands
  between the queue and the data TLB. The parent owns the
  direct lane queue (depth 16) and the outstanding tracker
  (depth 32, keyed by `(is_sq, tlb_hint)` with `tid`).
  Load lanes present at most seven requests in one cycle,
  oldest first, while the MMU side is ready.
- M17 dropped calls and panic backpressure: every direct
  interface call has ready discipline. A load lane holds in
  s0 until the parent acknowledges queue acceptance. A store
  re-issue is accepted only with queue and tracker room, and
  load admission reserves that room. The core bridge accepts
  a lane request only with queue room and holds results
  under backpressure. A scalar translation that backpressure
  held at execute time retries from its entry, for the low
  and high fragments. Admission overflow asserts; no
  accepted request, result, or completion drops silently.
- M28 context and attribution: superseded by retirement.
  The result echoes `tag`, `tlb_hint`, and `is_sq` from the
  request. The tracker frees a key on its result, and a
  same-cycle key reuse is not freed by the older result.
  `tlb_walk_done[tid]` holds when no tracked request for
  the thread is outstanding.
- Miss arm: removed. The MMU has no miss-notification port;
  a miss answers after its walk and the lane holds in s1.
  Exactly one result answers each accepted request, except
  an epoch-killed request, which the requester replays.
- `l1_hit` and `memory_type`: the result carries the MMU
  values. `l1_hit` names the data TLB as the answer source
  (MMU section 3.2), not a VA probe hit. The reserved
  `l1_data` field is driven zero. PBMT classification now
  reaches the vector path; the retired probe classified
  with a fixed PBMT value and lost it.
- M15 standalone privilege: regime and privilege checks
  precede each hit. A bare root and a machine-mode fetch
  identity-translate with full permission and fill nothing.
  Each entry stores the user bit, page size, and allow bits
  pre-decoded at fill. A cached supervisor page faults a
  user fetch and a cached user page faults a supervisor
  fetch, each with no walk.
- M26 superpage fill: a large-page fill keeps its native
  size, writes one copy in each set, and evicts each
  overlapping same-scope entry first. A base-page fill
  writes its one set. A duplicate miss queues behind the
  walk and answers from the filled entry, or from the fill
  itself in the fill cycle, so one walk fills once and each
  answer recomposes its own offset.
- M27 memory handshake: the standalone memory port has a
  request handshake and a response handshake. A read stalls
  until the memory accepts it. A response is accepted only
  while the walker waits for it. A page-table read fault
  answers with the fetch access-fault code and fills
  nothing. A hit answers behind a pending walk. Responses
  hold under backpressure.
- Replacement: tree pseudo-LRU in the set. No timestamp
  array and no wide minimum tree exist.

## Paired-load contract: stopped

The DCache paired form expects a per-lane answer at a fixed
slot: hit physical address, fault, or fast miss. That
contract shape is not in the MMU spec. The MMU answer is
variable-latency, out of order, exactly one result, with
`l1_hit` as the answer source and no fixed slot, no
fast-miss notice, and no paired acceptance rule. ADR-0005
requests the interface update; it does not land it. This
slice invents no port. The item stays with queue L1D-1.
Options for the owner: amend the MMU spec with a fixed-slot
and fast-miss contract and then implement it; keep the
paired responder standalone until L1D-1; or rule silence
semantics for a queue-side deadline, with epoch and fence
interaction stated.

## Consumer census

- Load lanes, including vector cflows: migrated. Three
  LoadUnit s0 lanes queue through the parent.
- Store re-issue lane: migrated. The PSQ entry-driven
  re-issue queues through the parent as a store request.
- Scalar load and store: already direct; backpressure
  retry added so no call drops.
- Vector store first translation: residue. The subsystem
  store path still presents an identity line address to the
  PSQ and never raises the re-issue condition. The scalar
  store path is direct in the core adapter.
- Paired VA probe: residue, stopped above. The composed
  form had a synthesized false probe response; that join is
  deleted with the probe.
- PMA device-region classification: residue. The MMU
  classifies by PBMT; no PMA region table moved into the
  MMU. The LSQ classifier helper and its unit test remain.
- CSR path: no probe consumer existed.
- Tests: the v1 probe test file is deleted with its block.
  Pipeline and integration tests use the direct result
  port. Directed coverage is in `tests/mmu_b63.rs`.

## Timing estimate

Structural FO4 only; nothing is measured. The retired probe
join was about 18 to 30 FO4 and is gone. The parent lane
path is a queue head mux and ready fold, about 4 to 6 FO4,
off the hit path. The standalone instruction TLB was a
16-entry fully-associative masked compare at about 11 to 14
FO4. It is now a 4-way set lookup with parallel tag,
identity, and allow select and one physical-address mux,
about 8 to 10 FO4, inside the high tier. The data TLB hit
path is unchanged from S2 at about 8 to 12 FO4.

## Judgment calls

- Queue depth 16 and tracker depth 32 are burst bounds with
  ready backpressure, not correctness-sized structures.
- A duplicate tracker key reuses its slot. The older
  request was epoch-killed or squashed before reuse.
- Scalar retry reads the current virtual-memory context and
  checks the entry epoch against the current epoch first.
- Duplicate standalone misses coalesce at grant re-check,
  not by waiter attachment to the in-flight walker. The
  observable contract is one walk, one fill, one answer
  each; the duplicate answer can be later.
- A full standalone miss queue backpressures the single
  pending ingress slot. A hit behind a pending walk still
  answers; no unbounded hit bypass is claimed.
- Execute permission returns in the standalone `perm`
  field for the instruction cache, as before; the
  standalone form does not fault on a non-execute leaf.
- A virtualized standalone request identity-translates.
  Two-stage translation is owned by the integrated form.
- The MMU prohibition mentions of the retired block and the
  dictionary term for that prohibition remain. Historical
  records, plans, and ADR text remain, with superseded
  notes on the live ADRs.

## Verification

Directed tests were written with the implementation; no
red-before run is claimed. Two directed failures during
bring-up each exposed a real defect and now guard it: a
duplicate standalone miss started a second walk when grant
ran in the fill cycle, and the walk result was overwritten
by the duplicate answer in that cycle.

- `tests/mmu_b63.rs`: 7 passed. Direct lane miss, hit, and
  fault; seven concurrent lanes; response backpressure
  with no drop and no duplicate; replay after epoch kill;
  parent queue backpressure, tracker, and fan-out;
  standalone privilege, user, and bare before hit;
  superpage dedup and duplicate coalescing.
- `tests/itlb.rs`: 8 passed. `tests/lsqv2_integration.rs`:
  4 passed. `tests/lsqv2_pipelines.rs`: 3 passed.
- Preservation: `mmu` 3, `mmu_b59` 10, `mmu_b60` 11,
  `mmu_b61` 17, `mmu_b62` 16, `mmu_uvm` 16,
  `o3_core_cachehier_tb` 8, `o3_cpu` 2, all passed.
- Full locked suite, `--no-fail-fast`: 584 passed, 2 failed,
  1 ignored. The failures are the two pre-existing failures,
  `isa_decode::decode_differential` and the `read_operand`
  routing test. The count reconciles with the 601-pass
  baseline: 26 deleted probe tests, 2 added standalone
  tests, and 7 added directed tests.
- Gates: `tools/run_gates.sh` passed; STE100 0 errors.
- Census: 23 covered, 6 partial, 0 unmatched.
- Grep: no probe reference remains in code or tests. In the
  spec set only the MMU prohibition and its dictionary term
  remain.
