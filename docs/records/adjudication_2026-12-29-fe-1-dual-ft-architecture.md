---
kind: adjudication
date: 2026-12-29
topic: fe-1-dual-ft
queue-id: FE-1
blocks: [Frontend, FTQ, Fetch, ICache]
supersedes: []
---

# FE-1 dual-FT architecture adjudication

Human-ruled in chat on 2026-12-29, one question at a time.
This record states the rulings, the rejected alternatives,
the staging, and the verification surface. The spec text
states the resulting behavior only. FE-1 stays open.
Implementation has not started. Nothing is committed.

## Rulings

1. Target form: banked dual-port ICache, staged behind a
   two-lane ordered request/response interface with an
   acceptance prefix. Slice 1 accepts at most one lane
   while Fetch dual assembly lands. Slice 2 enables lane 2
   and the banks. No interface change stands between the
   slices. Fetch and ICache stay decoupled.
2. Banks: `NumBanks` is a parameter. The dual-request
   default is 4, not 2. BAC will predict almost two taken
   branches per cycle, so the two FT targets are not
   sequential and a two-bank split conflicts too often.
   Bank granularity is one `FT_SIZE` window. Bank select is
   the window chunk index modulo `NumBanks` (address bits
   `[6:5]` at the default), taken from the virtual address
   in parallel with translation. A line stands as two
   halves in an adjacent bank pair. Tags duplicate across
   the pair. Replacement state is shared per set, with an
   ordered merge on a same-set dual hit. Construction
   refuses a non-power-of-two `NumBanks` and a `NumBanks`
   above `2 * NumSets`. The older lane wins a bank
   conflict. The younger request stays unaccepted, without
   duplication and without prediction replay. Same-bank
   conflict probability is `1 / NumBanks` for uncorrelated
   targets, 25 percent at the default.
3. Translation: dual ITLB lookup is the target in the
   dual-request version only. The single-request version
   keeps one ITLB port. A same-page pair with one context
   shares one translation. A different-page pair takes two
   translations in the target form and serializes in the
   first slice. The page walk stays single. The MMU spec
   is owned by the MMU chat and is not edited here. The
   neighbour contract stands in ICache section 3.4. MMU
   section 3.3 still states one instruction request per
   cycle and needs a coordinated change for slice 3.
4. Version mechanism: one spec set. The shared Frontend
   parameter `maxFetchReqPerCycle` in {1, 2}, default 1,
   drives the conditional dual defaults (lanes,
   `NumBanks` 4, dual ITLB ports, dual resolution,
   response, and fill). It is separate from
   `maxFTPerCycle`, which bounds BAC production.
   Construction refuses other values.
5. Fetch assembly: extend the existing walk across
   AB0 to AB1 past a taken terminal while lane budget and
   queue space remain. Dual fill fills empty-or-used
   stages in order, including both stages in the cycle
   the walk consumes both. Two stages only. A straddle at
   the AB1 edge stalls one cycle for shift and fill.
   Per-lane stamp, fault, and row attribution follows the
   stage. An AB1 fault or resteer surfaces only after the
   AB0 prefix queues. The oldest suspect wins.
6. FTQ: insertion is dual to match the bandwidth. One
   entry holds up to two FTs as a producer pair with a
   count field. Push is atomic and ready needs one free
   entry. Depth stays 8 pair entries in the dual-request
   version, up to 16 FTs. The phase state merges into the
   FTQ: the FTQ internally presents the oldest up-to-two
   unconsumed FTs across entry boundaries, Fetch accepts
   one or two, advance count equals lanes accepted, pop
   count is 0, 1, or 2 from dual fill, and an entry frees
   when both halves have popped. Fetch holds no FT copy.
   No early pop exists.
7. ICache miss path: single miss allocation with older
   priority. A younger different-line miss parks and
   retries. A younger same-line request coalesces as a
   waiter. The memory line port stays single. `TWBSize`
   is 8 and `ResponseDepth` is 40 in the dual-request
   version. Flush and epoch semantics hold across banks.
   Fill and invalidation write both halves of a line pair.
8. Ledger: `maxOutstandingIcacheReqs` stays 8 per thread
   in the dual-request version. The cover-in-cycles
   scaling applied to FTQ capacity and TWB does not apply
   to the ledger.
9. Lane ownership: both request lanes belong to the
   granted thread. No split-lane SMT form exists. The
   existing grant arbitration selects the thread.

## Rejected alternatives

- Single ICache port permanent with dual-FT Fetch only:
  captures bursty pairs, keeps a permanent one-FT-per-cycle
  ceiling under an 8-wide decode.
- Unrestricted dual-port ICache: modeled gain over banked
  is zero on the audit pairs. It buys only unmeasured
  same-bank general cases.
- Same-line dual service only: covers the 20.7 percent
  same-line audit pairs and leaves the rest serialized.
  Same-line coalescing stands inside the banked form.
- Two banks: conflict rate too high for non-sequential
  taken targets, per ruling 2.
- XOR bank hash: breaks clean set placement and the
  victim and replacement invariants for an unmeasured
  aliasing pattern. A bank-conflict counter decides later.
- Shared translation permanent: caps sustained rate at
  `2 / (2 - p)` FT per cycle for same-page fraction `p`.
- Per-lane micro-TLB in ICache: duplicates translation
  state and permission freshness against the ownership
  split.
- Always-two-lane spec with an acceptance cap, and
  version tied to `maxFTPerCycle`: the first carries dead
  dual hardware in the single version, the second couples
  BAC production to Fetch throughput against FE-1
  decoupling.
- Two parallel predecode paths with ordered merge, and
  four assemble stages: duplicated logic and buffering
  the ledger already provides.
- FTQ depth 16 single-FT entries, dual request only
  within a producer pair, and a Fetch-local FT buffer
  with early pop: pair entries plus FTQ-internal phase
  state cover the same ground with one owner.
- Dual miss allocation with a dual memory request, and
  TWB staying 4: rare-case hardware in the first case, a
  common-case throttle in the second.
- Ledger 16 per thread: rejected on cost, ruling 8.
- Split lanes across threads: two contexts per cycle and
  broken grant alignment for a configuration parity does
  not exercise.

## Staging

- Slice 1: two-lane ordered interface, FTQ pair entry and
  internal presentation, Fetch dual scheduler, dual fill,
  and cross-boundary walk. ICache accepts at most one
  lane. Different-page translation serializes.
- Slice 2: ICache lane 2, banked arrays, dual resolution
  and response, TWB 8, response ring 40.
- Slice 3: dual ITLB lookup, coordinated with the MMU
  chat. The walker stays single.

## Verification surface

Per slice, as applicable: partial acceptance, reversed
replies, ordered assembly, faults and squash with
outstanding requests, bank-conflict phase recovery,
AB1-edge straddle stall, dual-fill pop counts, same-line
coalescing, dual-miss parking, same-set replacement
merge, flush across banks, and single-version behavior
unchanged at `maxFetchReqPerCycle` 1.

## Blockers and open items

- FE-2, FE-3, and FE-4 adjudication records and
  `docs/plans/bac-fetch-correction.md`, linked from
  `docs/queue.md`, are absent from the repo. They are not
  invented here. FE-2 to FE-4 rows stay as they stand.
- MMU section 3.3 coordination for slice 3, per ruling 3.
- Implementation of all three slices. FE-1 stays open
  until the slices land and verify.
