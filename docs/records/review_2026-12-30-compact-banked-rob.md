# Independent review of ADR-0014

Baseline: fb765e5. Scope: design review of the proposal and existing unbanked implementation. No banked RTL has been qualified by this review.

## Verdict

**Needs revision before implementation experiment.** The geometry and common-case compression are promising. Specify the missing ownership, side-effect and flow-control contracts before treating 50 bits as a complete implementation budget.

## Findings

### Blocker — retirement must preserve LSQ frontiers

ADR-0014:224–230 removes load classification and proposes advancing the LSQ bound from normal retirement. Commit currently exposes separate load/store commit calls and non-speculative release (src/cl/commit.rs:491–497); ROB retains classification at src/cl/rob.rs:93–101. A mixed load/store prefix with an intervening squashed uop can advance a frontier across an operation that must never commit. A head-only release can also deadlock if the release is emitted only after retirement. Define inclusive/exclusive bounds, generation and thread checks, and the release of a live unready head independently of normal retirement. Prove LSQ filtering and squash ordering against the current interface.

### Blocker — bounded shared results need an admission and cancellation protocol

ADR-0014:173–215 explicitly conditions a single fault record on definitive reports and proposes shared serialized results. Current entries contain fault, trap updates and fence state (src/cl/rob.rs:88–106). If a selected fault is revoked on replay while a younger fault survives, the younger report has been lost. Vector partial retirement can require vstart or vl changes at the trap boundary. Define definitive versus speculative reports, same-cycle oldest selection, replacement, invalidation and retention of younger effects. Reserve result capacity or backpressure without blocking the oldest producer. Keep precise fault address, cause, privilege and vector effects.

### High — tag aliasing and update ordering

The ROB sends index and generation on insert (src/cl/rob.rs:848–850); the WB update path begins at src/cl/rob.rs:1501. ADR-0014:73–97 gives a valid generation formula only for contiguous occupancy with no tail rewind. A delayed response surviving four wraps can match a replacement with a two-bit generation. A same-edge retire and allocate can also direct an old update into the new owner. Establish a bounded lifetime or cancellation/drain protocol, and specify old-owner validation before new-owner publication. Include thread partition boundaries, full rings and simultaneous updates. The mathematical check alone cannot establish this.

### High — PC ownership and frontend progress

ADR-0014:101–142 requires a new immutable base and forced splits. The existing ROB stores PC and BB identity (src/cl/rob.rs:81–83). A 32-bit instruction crossing a fetch boundary needs the last-halfword stamp and subtraction of two; a stale BB row after reuse reconstructs a different PC. A branch-less stream can exceed the offset span while all rows are occupied. Specify reference lifetime, split credit acquisition and release, and a progress path under backpressure. Test BTB misses, multiple branches, actual fallthrough and trace delivery. A speculative predictor classification cannot substitute for decoded branch type.

### High — precise effects and serialization

Commit has distinct serialize-after phases (src/cl/commit.rs:693–742). Preventing younger allocation must cover all siblings and all admission lanes. A CSR or fence owner that faults must not perform its normal post-retirement action. Specify acknowledgement and cancellation for xRET, translation fences and frontend invalidation. FOF, vstart, sticky VXSAT and fflags need ordered effects including explicit CSR clears. One dense flag cannot represent arbitrary CSR writes. Verify the full producer/consumer contract before removing the generic envelope.

### High — mapping ownership across vector siblings

Current entries carry destination arrays and allocation qualifiers (src/cl/rob.rs:89–92). ADR-0014:155–169 permits repeated architectural destinations across vector expansion. If two successive uops write the same register and the second faults, freeing the first mapping on squash or freeing the second on commit corrupts the free list. Preserve per-uop map updates, independent fflags ownership, and reverse recovery ordering. Check flags-only instructions and allocation-free mappings. Check checkpoint release against the exact normally retired range and generation (src/cl/rename_map.rs:543–551).

### Medium — bank conflicts and timing

The eight consecutive slots are conflict-free within one aligned partition window, but WB, indexed branch queries and recovery are arbitrary. Two completions to the same bank and a simultaneous allocation can exceed the assumed ports. ADR-0014:263–276 acknowledges extra reads and pipeline cuts. Specify arbitration, buffering, forwarding, fairness and backpressure, including simultaneous threads. Measure sustained bandwidth and redirect latency after staging the head read, PC lookup and prefix selection. Logical bits cannot predict physical area.

## Budget

ADR-0014:35–61 sums to 50 bits: status 3, PC/control 21, mappings 24, vector effects 2. The eight-bit offset covers 256 halfwords. The eight-bit physical index requires at most 256 registers per normal class and six bits requires at most 64 fflags registers. Recheck configured class bounds and branch encodings at elaboration. The 32/192-entry totals of 1,600/9,600 bits exclude shared state. Add per-thread ring pointers/count/generation, LSQ frontier state if not already retained, fault and serial/result records, BB stable bases and lifetime tracking, checkpoint comparisons, update queues and RAM replication. No physical area estimate is established.

## Owner decisions

* Choose a bounded completion lifetime with drain versus wider tags. Wider tags reduce alias frequency but still require a lifetime bound.
* Choose definitive-only fault publication versus retaining multiple revocable reports. The former requires a reliable finality point.
* Choose extra mapping read ports versus bounded recovery stalls. Measure recovery latency and commit interference.
* Choose forced BB breaks versus independently retained PC anchors. Compare frontend pressure and lookup cost.
* Decide whether 50 bits is a target or a hard constraint. Correctness may require additional frontier or side-effect state.

## Verification and dependencies

| Area | Directed tests | Differential checks |
| --- | --- | --- |
| Ring | Full/empty, wrap, squash, simultaneous reuse, four-generation delay, SMT | Tag ownership and accepted updates against unbanked ROB |
| PC | 16/32-bit straddle, BTB miss, multiple branches, offset exhaustion, row reuse, trace | Exact PC, successor and trap address |
| Effects | Concurrent faults, replay, interrupt, CSR clear, xRET, fence acknowledgement, FOF | Ordered architectural state and trap state against Sail |
| Rename | Repeated destination, segment fault, flags-only, checkpoint release and restore | Map and free-list equivalence after every recovery |
| LSU | Mixed load/store retirement, squashed gaps, unready head release | No premature commit or deadlock |
| Banks | Same-bank WB bursts, concurrent head/tail and recovery, SMT contention | No lost updates; bounded progress under fair service |

Implement the frontend lifetime/split contract, tagged result protocol, LSQ frontier interface and rename ownership checks before banked integration. Run randomized differential traffic against the unbanked model, Sail co-simulation and Ratchet driver checks. Synthesize both 32- and 192-entry experiments with actual port structures and measure area, critical paths, IPC, recovery and queue pressure.

## Retain

One entry per uop, static partitioning, independently renamed fflags, stable rather than mutable BB bases, explicit generation-qualified ownership and separation of observation from functional state are sound directions. ProbeVal must never drive functional decisions. The proposal correctly treats the configurations as experiments and preserves the unbanked reference.
