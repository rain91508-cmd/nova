---
kind: landing
date: 2026-12-29
topic: neighbour-wiring-composed
queue-id: B3
blocks: [PL2CacheCL, ICacheV2CL, MMUCL, LsqV2ParentCL]
supersedes: []
---

# Nova neighbour wiring (composed): ICache/MMU to PL2, async-fault recorder

Uncommitted slice on main 591b8a7 over the dirty I2-I6 tree.
`src/cl/mmu.rs` untouched; stray `=` untouched.

Slice A: `bind_pl2_service_sink_residual` in `pl2_cache.rs` sinks
only `ic_prefetch_push`, `ipf_feedback`, `dpf_feedback`,
`order_done`; block tests keep the full `bind_pl2_service_sink`.
`O3Cpu` build routes `icache.mem_req -> pl2.ic_mem_req` and
`mmu.mmu_pl2_req` / `mmu.mmu_pl2_ad_write` to the PL2 callees
direct; PL2 `ic_mem_resp` / `mmu_pl2_resp` / `mmu_pl2_ad_resp`
return through new registered `O3CpuBridgeCL` FIFO rings (+1
cycle, house pattern). Sole external memory port is now
`pl2.pl2_mem_req`. `cachehier_tb.rs` drops the ICache/MMU RAM
binds and responders, keeps `pl2_mem`; `last_ptw_writes` is
preserved by tapping the MMU A/D request and PL2 response pair
(successful CAS only, paired by id). `tests/o3_cpu.rs`
SimpleRam serves `pl2_mem` only.

Slice B: Parent `ext_async_fault` is exposed through
`LsqV2CoreBridgeCL` (always-ready pending intake, staged queue,
`async_fault_record` caller; LSQ spec 3.8 fire-and-forget).
`O3CpuBridgeCL::pl2_async_fault_in` converts PL2 `AsyncFault` to
the unified record (`tid` = all-ones hart sentinel, priv M, type
encoding already shared); LSQ and PL2 records merge in one
shared bridge ring and drain to the always-ready
`AsyncFaultRecorderCL` exposed on `O3Cpu` (payload log of 16,
count and overflow probes; ring overflow also probed, producers
never back-pressured). `async_fault` is split out of the service
sink bind. Bare-metal TB and `tests/o3_core.rs` bind the new
core-level `async_fault_record` caller to counting sinks.

Verification (cargo --offline, ratchet env): new
tests/neighbour_wiring.rs 3/3 (fetch miss PL2-served then warm
loop with no service; Sv39 S-mode walk + A/D CAS through PL2,
x4=42; simultaneous LSQ+PL2 records both logged with hart
sentinel); o3_cpu 1/1, o3_core 1/1, iew 1/1; cache/LSQ/MMU
suites 126/126 (pl2_cache, pl2_uvm, pl2_service_uvm,
pl2_chi_uvm, l1dcache, l1d_uvm, l1d_paired_uvm, icache_v2, mmu,
lsqv2_integration, o3_core_cachehier_tb, o3_core_bare_metal_tb).
Full suite 627 pass / 3 fail / 1 ignored vs 615/2/1 baseline:
the 2 baseline failures (decode, read_operand) plus iew
unbound async_fault_record, fixed and re-run green (628/2/1
equivalent; pass delta includes concurrent neighbour slices
in the shared tree). Gates pass (record index, generated
lint, STE100 0 errors). Sail cosim smoke not run (no cheap
asset path); cachehier TB suite covers the composed ELF path.

Named gaps, not papered over:

- Freshness: PL2 service reads overlay PL2-local state only
  (fresh-at-response). Dirty L1D lines, store-buffer entries, and
  bridge-queued stores are no longer overlaid the way the TB
  freshness chain did, so a fill or PTE read racing an undrained
  store to the same line can read stale bytes. Needs an L1D
  coherence probe or a drain-before-service rule (owner: L1D/PL2
  coherence slice).
- PMA: the TB `pl2_mem` responder checks PMA as a data read;
  the legacy port carries no fetch/store class, so fetch PMA
  (execute permission, ROM/MMIO exclusion) and walker-write PMA
  are not distinguished, and the old unloaded-address fetch error
  is gone (unloaded lines read as zeros). Needs a class field or
  PL2-side PMA.
- Recorder IRQ raising is platform integration (spec 3.8 return
  path); the recorder logs and counts only.
- Prefetch push/feedback and order-cut completion remain sunk;
  LSQ order port and prefetchers are separate neighbour slices.
- `ic_mem_latency` / `PYO3_IC_MEM_LAT` is a retained no-op knob.

B3 stays open.
