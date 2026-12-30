---
kind: landing
date: 2026-12-29
topic: dcache-spec-freshness-pma-prefetch-irq
queue-id: B
blocks: [PL2CacheCL, L1DCacheCL, ICacheV2CL, O3CpuBridgeCL, AsyncFaultRecorderCL, PrefetchPortCL, CSRFile]
supersedes: []
---

# Nova DCache spec slice B: freshness, PMA class, prefetch wiring, recorder IRQ

Uncommitted slice on detached origin/main 83e865d in
`/Local/chenpeng/nova-dcache-spec`, shared with parallel
scalar/CHI/PTE slices. Closes the four gaps named in
`landing_2026-12-29-neighbour-wiring-composed.md`.

## Freshness (PL2 spec 0, 3.6)

PL2 ICache/MMU/PTE service now observes undrained store bytes.
PL2 holds two synchronous probe callers,
`l1d_undrained_probe` and `bridge_undrained_probe`
(`Caller<u64, UndrainedProbeResp>`, data + byte cover), and
overlays the returned bytes over the PL2-fresh line at the
service emission point (ICache, MMU, and prefetch-to-ICache
sites), L1D first, bridge queue youngest. The probe is the
serialization point: a store still undrained at emission is
visible in the response; a store accepted by PL2 in the same
cycle is already in the PL2 line and is not probed (no
`recent_drain` overlay, so an A/D CAS update cannot be
reverted by a stale probe).

- L1D `undrained_probe` returns only undrained bytes:
  Sbuffer entries, the held store, and same-cycle intake,
  youngest last. The resident array is never probed
  (write-through L1D can be older than PL2, e.g. after an
  A/D CAS).
- Bridge `undrained_probe` returns cacheable, non-exclusive,
  `CBO_NONE`/`CBO_ZERO` store bytes still in the bridge ring
  or this cycle's intake, oldest first. NC/IO, exclusive and
  maintenance stores order through PL2 itself, not the probe.
- A/D CAS (3.6) defers while undrained cover intersects the
  PTE word mask, instead of CASing a value a later drain
  would overwrite; a resident-but-undrained line waits rather
  than acquiring or faulting. Progress relies on drain.
- Standalone PL2 block tests bind both probes to the service
  sink (`undrained_probe_in`, empty answer) via
  `bind_pl2_service_sink`; the composed CPU binds the real
  L1D/bridge callees. `bind_pl2_service_sink_residual` now
  sinks only `order_done`.
- Stores still resident in the LSQ (not yet in the bridge)
  are not probed; that boundary is the LSQ order port,
  owned by the parallel scalar slice.

HW pricing: probe reuses the Sbuffer/bridge-queue compare
that already exists for load forwarding, on the
service/miss path only; no common-case datapath, no new
CAM or fields beyond the cover mask on the probe response.

## PMA access class on `pl2_mem`

`PL2MemReq.access_class`: `MEM_ACCESS_DATA=0`,
`MEM_ACCESS_FETCH=1`, `MEM_ACCESS_STORE=2`,
`MEM_ACCESS_WALKER=3`, alongside `is_write`. Writeback is
STORE; NC write STORE, NC read DATA; fill class is derived
at issue from the merged demand: store merge fill STORE,
IPF FETCH, live ICache service FETCH, MMU service and A/D
entry WALKER, priority FETCH > WALKER > DATA, else DATA.

The cachehier TB responder checks PMA by class: fetch needs
execute permission, store class needs write permission even
for the merge-fill read (store to ROM faults as
`store_merge_fill`, PL2 spec 3.9), walker write needs write,
data/walker read needs read. Faulting writes are not
performed and return `error` with `exok` cleared (writes
were previously unchecked). A fetch fill of a line no
segment loaded returns an error instead of a zero line.
New `CacheHierConfig.mem_pma_check` gates the responder
check alone (MMU PMA off), modelling a platform memory
fault behind a permitting translation; `pma_check` keeps
its meaning (MMU + responder).

## Prefetch source/consumer (PL2 spec 1.3, 1.4, 3.7)

No internal prefetcher policy block exists in the core, so
the source is a platform boundary, not invented policy:
new `PrefetchPortCL` in `o3_cpu.rs` takes IPF (depth 8) and
DPF (depth 16) requests from the platform/testbench
prefetcher, which owns translation/permission/cacheability
per 1.4, forwards one per class per cycle to PL2
`ipf_req`/`dpf_req`, and logs `(source_id, event)` feedback
(16 per class, overflow counted; a full feedback queue can
lose a sample, as 1.4 allows). IPF requests destined for
the ICache are stamped with the ICache's current flush
epoch at forward time (`flush_epoch_query` caller).

ICache install consumer: `ic_prefetch_push` callee; the
push installs only if its epoch still matches and no flush
is in flight, else it drops (counters `state_pf_installed`
/ `state_pf_dropped`). Commit applies the install after any
demand fill, refreshing a resident line or taking the PLRU
victim. The push crosses a registered bridge FIFO ring
(+1 cycle, house pattern): direct PL2 -> ICache closes a
once-cycle ICache -> MMU -> PL2 -> ICache. DPF delivery to
L1D already rode the PL2 refill push. The residual sink
shrinks to `order_done` only.

## Recorder IRQ delivery (LSQ spec 3.8, PL2 spec 3.9)

The async-fault recorder holds a level,
`state_irq_pending`, set on any recorded fault including
overflow, re-driven every cycle on `irq_out`, and cleared
by the handler through the `irq_clear` callee (log
retained). The composed CPU binds `irq_out` to a new CSRFile
`ext_irq_in(tid, level)` callee, which sets/clears
`mip` bit 11 (MEIP) after CSR writes in commit. MEIP is
external-only (`legalize_mip_storage` masks software writes
to SSIP/STIP/SEIP), and Commit section 3.11 capture takes
it as an ordinary platform interrupt; MEIP is the
platform-chosen cause 3.8 leaves to integration. No new
cause is defined.

## Verification

New `tests/dcache_spec_b.rs`, 6 composed tests, all pass
(`cargo test --offline --test dcache_spec_b`,
`CARGO_TARGET_DIR=/tmp/dcb-target`, shared tree with
parallel slices):

- `freshness_fetch_sees_undrained_sbuffer_store`: fetch
  observes a poked undrained Sbuffer store over RAM;
  fill carries FETCH class.
- `freshness_walk_and_ad_cas_see_undrained_pte_store`:
  Sv39 data leaf exists only as an undrained store; walk
  observes it, A/D CAS defers then succeeds after drain;
  walker fills carry WALKER class, the leaf merge fill
  STORE class.
- `prefetch_ipf_installs_icache_and_dpf_delivers_l1d`:
  IPF installs in ICache (installed >= 1, dropped 0),
  DPF line resident in L1D, delivered feedback for both
  source ids, prefetched line then fetches with no ICache
  service.
- `recorder_irq_drives_meip_and_handler_takes_it`: level
  drives MEIP, handler taken with mcause
  `(1<<63)|11`, `irq_clear` deasserts level and MEIP.
- `pma_store_to_rom_records_async_fault_and_irq`:
  cachehier TB, responder PMA only; cacheable store to ROM
  records an async fault and raises the IRQ level.
- `pma_fetch_unloaded_line_faults_not_zeros`: fetch of an
  unloaded RAM-region line faults; committed <= 4.

Regression (`--no-fail-fast`, same target dir): csr_file
57, icache_v2 20, l1d_uvm 24, l1dcache 9,
neighbour_wiring 3, pl2_cache 9, pl2_service_uvm 11,
pl2_uvm 20, mmu 3, o3_core_cachehier_tb 8, o3_cpu 1 —
all pass (165 tests). Full suite not run: the tree is
shared with parallel slices mid-flight.

## Residue

- `order_done` still sunk; LSQ order port is the parallel
  scalar slice. Stores resident in the LSQ are not probed.
- NC/IO, exclusive and maintenance stores are not probed;
  they order through PL2.
- No internal prefetcher policy: platform boundary only.
  A future policy block binds the same port callees.
- A merged fetch+walker fill faults both consumers on a
  fetch PMA failure (class priority FETCH).
- A/D CAS defer progress relies on store drain; a wedged
  drain wedges the CAS (same dependency as merge fill).
