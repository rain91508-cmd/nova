---
kind: landing
date: 2026-12-29
topic: mmu-tlb-audit
queue-id: B59-B64
blocks: [MMU, ITLB, DTLB, TlbiController]
supersedes: []
---

# MMU and TLB spec landing

Spec written: `docs/spec/block/MMU_Block_Spec.md`, in the
ICache spec form (concepts, scope, parameters, interfaces,
mechanisms, timing, prohibitions). STE100 short sentences.
No provenance, ruling ids, or dates stand in the spec text.
Mechanisms from the private PyMTL3 MMU spec are paraphrased,
never copied. Code is unchanged. No item closes here.
B59 to B64 remain open as implementation items.

Sources, per `adjudication_2026-12-29-mmu-tlb-rulings.md`
over `audit_2026-12-29-mmu-tlb-hw-and-functional.md`:

- Human-ruled, in spec: two-stage nested guest walk with
  permission fold, guest requests never walk the first-stage
  tables, and the full fault taxonomy (codes, second address,
  instruction value for implicit fetch and store denials).
  External TLBI in scope: controller instantiated and driven,
  squash trigger, sync aggregation on the three conditions,
  no false sync. Hit timing techniques together, same cycle,
  no merge-point deferral: parallel tag, identity, and allow
  compares; permission pre-decode at fill into allow bits;
  set-associative banked L1 with a bank contention queue and
  retry rule; last-page fast path, invalidated on fence,
  invalidation, and context change. Hit bandwidth matches
  the 7 data lanes, miss path narrower with coalescing.
  L2 TLB requests per cycle parameter 1 to 7, default 2,
  multi-bank with bank-number parameter, bank conflict
  queues and retries, never drops to the walker. Walkers
  parameter 1 to 8, default 4. Walk cache implemented per
  page-table level, capacity parameter default 32 entries
  per level, lookup bandwidth parameter default 1 lookup
  per cycle shared by the walkers. Leaf read, write, and
  execute check against the command before any dirty update
  or success answer, both stages; a store to a read-only
  page faults. Fence gates hits and epoch-kills queued stale
  work; no pre-fence hit, queued response, or miss grant
  delivers after the sweep. The retired probe block stands
  in the spec as prohibition statements only, the queue
  connects directly to the data TLB, and the name is a
  prohibited dictionary term with homes MMU §1 and §6.
- Semi-auto-ruled bulk, in spec by class rule: contradiction
  (spec stands) — accepted requests and walk completions
  hold or park under backpressure, never drop; live identity
  on instruction fill; single-stage fill carries no
  virtual-machine identity; the accessed-dirty wait state
  sets only with a compare-and-swap in flight and not-ready
  retries the issue; standalone instruction TLB checks bare,
  machine mode, privilege, and the user bit before a hit;
  duplicate misses coalesce with per-waiter answers; fill
  overlap dedup so no stale entry shadows a good one; fence
  scope preserved with guest and virtualized fence
  producers, never widened to all-scope; TLBI controller
  stale-sync, in-flight request, and same-cycle request
  forms fix to the sync condition; canonical virtual
  address is a producer contract with assertion. Interface
  (existence and width by usage) — page table and
  accessed-dirty responses are claimable or held, never
  dropped unclaimable; no ignored call results and no panic
  backpressure, protocol violations assert; standalone
  memory read carries a handshake and stall, hits never
  head-of-line block behind one pending slot. Code and spec
  ahead (usage decides) — the L2 TLB read path is live, no
  write-only state; dead page-based memory type classify,
  headers, and whole-state copy do not stand, and an
  unsupported root mode asserts, never identity-translates.
  Parameter (remove unused, defaults align) — geometry and
  port counts align with the census and source defaults,
  widths derive from value ranges, construction refuses bad
  geometry. Timing (hw-design guidelines) — fence sweep is
  a multi-cycle state machine, victim is pseudo-LRU or
  precomputed, walker completions park and serialize one
  fill per cycle.

Judgment calls, named for review:

- L1 geometry: data TLB 64 entries, 4 ways, 8 banks;
  instruction TLB 16 entries, 4 ways. Set index from virtual
  page number low bits. A large-page fill writes one copy
  in each set, so one probe of one set matches at most one
  copy. Bank contention queues the excess lane, oldest
  first, retry next cycle.
- L2 bank count default 2, aligned with the default request
  rate. Walk cache capacity is per stage and level array,
  32 entries each. Lookup contention waits and retries.
- Epoch kill gives the killed request no response. The
  requester issues the request again. The exactly-one
  response invariant names the epoch kill as its one
  exception.
- Compare-and-swap retry bound 4, then a page fault,
  aligned with the code form. Cache block maintenance is
  store class for permission and fault class.
- The standalone instruction TLB is an alternate form in
  the same spec. One form owns the instruction TLB state
  in one composition.
- Dictionary: new MMU terms section, each term used in the
  spec; the retired probe name is prohibited. Registry
  count and reference prefix updated for the new file. The
  old probe sub-block spec file stays until the B63
  implementation landing removes it.

Gates: the MMU spec joins the STE100 scope in
`tools/run_gates.sh`. Record index regenerated by the gate
run. Queue header notes the spec is written and B59 to B64
remain implementation. Tests for the composed geometry and
end-to-end fence ride B64. Nothing is committed or pushed.
