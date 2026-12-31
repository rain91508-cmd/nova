# Replace functional `seqnum` ordering with bounded hardware tags; retain `seqnum` as debug/checker metadata

The composed O3 core must not use the unbounded 64-bit `seqnum` counter
as a functional ordering, arbitration, ABA-disambiguation, or wakeup-gating
tag. All functional ordering decisions across ROB, IEW, Commit, IQ,
Scoreboard, WriteBack, and LSQv2 are replaced with bounded,
hardware-realizable tags (`RobTag`, per-slot `lq_gen`, and 12-bit packed
IQ `producer_tag`). `seqnum` is explicitly retained strictly as
non-functional debug, FST tracing, Sail cosimulation, and checker
metadata (for example, `debug_assert!` or testbench cross-checks verifying
that hardware tag ordering agrees with `seqnum`).

Admission: hard to reverse (ordering tags cross every backend pipeline
interface between Rename, ROB, IQ, Scoreboard, FU, WB, Commit, and LSQ),
surprising without context (64-bit `seqnum` fields remain present in
payloads for debug/checker use, which looks like functional use unless
the boundary is recorded), and a real trade-off among genuine alternatives.

## Hardware-realizable ordering mechanisms

1. **Circular ROB tag (`RobTag`: 2-bit `rob_gen` + `rob_idx`, 10 bits for `ROB_SIZE = 192`).**
   `ROBCL::rob_insert` already assigns a per-thread circular slot `rob_idx`
   and a 2-bit wrap generation counter `rob_gen` (`state_ckpt_gen[tid]`,
   incrementing mod 4 whenever `tail_ptr` wraps `max_e`). Because `ROBCL`
   drains squashed entries from `head_ptr` rather than rolling `tail_ptr`
   backward, `(rob_gen, rob_idx)` is strictly monotonic across all live
   entries in a thread's ROB window.
   - Linearized position in `[0, 4 * max_e)`:
     `pos(g, i) = (g & 3) * max_e + (i % max_e)`.
   - Strict older-than (`rob_tag_older(a, b, max_e)`):
     `diff = (pos(b) + 4 * max_e - pos(a)) % (4 * max_e)`; true iff
     `0 < diff < 2 * max_e`.
   - Inclusive older-or-equal (`rob_tag_older_or_eq(a, b, max_e)`):
     `diff < 2 * max_e`.
   - Anchor-inclusive predecessor (`rob_tag_prev(a, max_e)`): decrements
     `rob_idx` mod `max_e`, decrementing `rob_gen` mod 4 on underflow. Even
     when the ROB is 100% full (`count == max_e`), `rob_tag_prev(head)`
     has distance `max_e < 2 * max_e` from the youngest entry, so
     `rob_tag_older` never aliases.
   - Replaces functional `seqnum` in:
     - **ROB (`rob.rs`):** `FaultSlot` oldest-fault arbitration (`rob_tag_older`)
       and `rob_find` ABA match (`rob_idx` + `rob_gen`).
     - **IEWBridge (`iew.rs`):** per-source oldest-wins arbitration for
       `pending_lsq_viol` and `pending_mispredict`.
     - **Commit (`commit.rs`):** `lsq` vs. `br` older-wins arbitration,
       `active_sq_tag` supersession (with `rob_tag_prev` for `include_anchor`),
       `rob_find` ABA validation (`inst.rob_gen == req.rob_gen`), and
       `branch_resolves` squash gating (`rob_tag_older_or_eq`).
     - **LSQv2 (`lsq_v2/core_adapter.rs`):** RAW violation oldest-load
       selection (`rob_tag_older`) and RAR younger-load detection
       (`rob_tag_older(e_tag, y_tag, ROB_SIZE)`).

2. **Per-slot LQ generation tag (`lq_gen: [u8; LQ_SZ]`).**
   Each scalar LQ slot maintains an 8-bit wrapping generation counter
   incremented on allocation/squash reuse and packed into
   `LoadToDCacheReq.cflow_hint`. D-Cache load responses match
   `resp.cflow_hint == lq_gen[resp.idx] as usize`, replacing
   `e.seqnum as usize` without needing a 64-bit tag in the cache pipeline.

3. **IQ 12-bit packed producer ROB tag (`producer_tag: u16`).** Current packing uses two generation bits and ten index bits; logical widths for the compact experiment follow ADR-0014's partition configuration.
   `pack_rob_tag(rob_gen, rob_idx) = ((rob_gen & 3) << 10) | (rob_idx & 0x3FF)`
   (`ROB_TAG_NONE = 0xFFFF`). Stored in `Scoreboard` alongside `producer_id`,
   in `DispatchCL`'s intra-batch dependency shadow, and in `IntIQEntry` /
   `MemIQEntry` (`producer_tags: [u16; GLOBAL_IQ_SLOTS]`). Wakeup and nack
   messages (`IQWakeupMsg`) carry `producer_tag: u16` for exact tag matching
   on both intra-batch and cross-cycle producers, replacing functional
   `producer_seqnums: [i64; GLOBAL_IQ_SLOTS]`.

4. **WriteBack / Dispatch / Rename / LSQv2 cleanup.**
   `WriteBack` already filters squashed completions via position-domain
   `squash_pos` / `squash_max_pos`; remove dead functional `seqnum`
   boundary gates/panics. Legacy `seqnum` fields in `Dispatch`, `Rename`,
   `RenameMap`, and `LSQv2` remain debug-only or unused for control.

5. **Debug / checker carve-out.**
   `FetchCL::state_seq_num_counter`, `DecodeCL` multi-uop seqnum offset,
   payload `seqnum` fields, `CommitCL::state_last_committed_seqnum`, and
   `sail-cosim.rs` commit tracking may remain for waveform correlation,
   cosimulation, and debug checkers. Functional control logic (muxes,
   squash decisions, fault arbitration, wakeup/nack gating, load-response
   matching) must never read `seqnum`; debug checkers may assert
   agreement between `RobTag` / `producer_tag` / `lq_gen` and `seqnum`.

## Considered options

- **Keep 64-bit `seqnum` as the functional ordering tag.** Rejected.
  Requires 64-bit comparators and storage across ROB, IQ (`64 x 64`
  producer table), LSQ, D-Cache `cflow_hint`, IEW, and Commit — not
  representative of synthesizable O3 hardware.
- **Delete `seqnum` completely from every struct and testbench.** Rejected.
  Breaks `sail-cosim.rs` snapshot keying, FST waveform debugging, and
  existing block-level unit test diagnostics without adding hardware
  benefit.
- **Bounded hardware tags for all functional paths; `seqnum` retained
  strictly for debug/checker use (chosen).** Gives exact, wrap-safe
  hardware ordering (10-bit `RobTag`, 8-bit `lq_gen`, 10-bit IQ
  `producer_tag`) while preserving cosimulation, waveform visibility,
  and independent checker verification.

## Consequences

- `rob_gen: u8` must be propagated alongside `rob_idx: usize` from
  `ROBCL::rob_insert` through `Rename` → `Dispatch` → `IntIQ`/`MemIQ`/
  `Scoreboard`/`LSQv2` → `ReadOperand` → `FUPool` → `WriteBack` →
  `IEWBridge` → `Commit` → `ROB`.
- `ROB_SIZE` per thread must remain `<= 1024` for 10-bit `rob_idx` in the
  packed 12-bit `u16` IQ `producer_tag` (current `ROB_SIZE = 192`).
- In SMT configurations, `rob_tag_older` must use the thread's
  `max_entries` (`state_max_entries[tid]`); for single-thread or global
  defaults, `ROB_PARTITION_SIZE` (`ROB_SIZE / MAX_THREADS`) is used.
- Any future functional comparison against `seqnum` in `src/cl/` is a
  spec violation; `seqnum` in `src/cl/` is restricted to propagation,
  debug state, and checker assertions.

## Homes and dependents

- `src/cl/types.rs` — `RobTag` / `pack_rob_tag` / `rob_tag_older` /
  `rob_tag_older_or_eq` / `rob_tag_prev` helpers; `rob_gen` and
  `producer_tag` fields on backend request/response structs.
- `src/cl/rob.rs` — `ROBEntry.rob_gen`, `FaultSlot.rob_gen`, `rob_find`
  `(rob_idx, rob_gen)` ABA check, and oldest-fault `rob_tag_older`.
- `src/cl/rename.rs` & `src/cl/dispatch.rs` — propagate `rob_gen` from
  `rob_insert` to `RenameInstRecord`, `IQDispatchReq`, `LSQInsert*Req`,
  and `Scoreboard::set_producer`.
- `src/cl/scoreboard.rs`, `src/cl/int_iq.rs`, `src/cl/mem_iq.rs`,
  `src/cl/iew.rs` — 10-bit packed `producer_tag` wakeup/nack gating and
  `RobTag` IEW squash arbitration.
- `src/cl/read_operand.rs`, `src/cl/fu_pool.rs`, `src/cl/write_back.rs` —
  propagate `rob_gen` and remove dead functional `seqnum` squash gates.
- `src/cl/commit.rs` — `RobTag` arbitration, `active_sq_tag`, `rob_find`
  validation, and `branch_resolves` gating.
- `src/cl/lsq_v2/core_adapter.rs` — per-slot `lq_gen` for D-Cache
  `cflow_hint` and `RobTag` for RAW/RAR violation ordering.
