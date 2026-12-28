---
kind: audit
date: 2026-12-28
topic: spec-migration-frontend
queue-id: none
blocks: [ICache]
---

# ICacheV2CL HW-friendliness and PyMTL3 / nova-docs parity audit

Target files:
- Nova Ratchet CL: `src/cl/icache_v2.rs`
- PyMTL3 reference: `/workspace/gem5/src/cpu/pyo3/pymtl3/o3/icache_v2_cl.py`
- Upstream spec: `/workspace/nova-docs/block_spec_cl/ICache_Block_Spec.md`
- Nova spec: `docs/spec/block/ICache_Block_Spec.md`
- Method: `hw-design-guidelines` at High tier (**8–10 FO4/stage**, **5–8 FO4 usable logic**, consistent with `analysis_2026-12-27-timing-findings-fo4.md`).

This audit changes no RTL/CL code or specs.

## 1. Already HW-friendly

- **VIPT no-alias geometry (`src/cl/icache_v2.rs:408-412`):** Elaboration-enforced `index_bits + offset_bits <= 12` avoids synonym CAMs and flush machinery.
- **Registered MSHR memory issue (`src/cl/icache_v2.rs:766-783`):** Miss allocation commits before `mem_req` issues the next cycle (~5 FO4 priority encode + addr mux), breaking the >15 FO4 allocate-to-issue chain (F12).
- **O(1) circular response ring & tree-PLRU (`src/cl/icache_v2.rs:219-245, 922-938`):** Head/count ring (no compaction) and `Assoc - 1`-bit tree-PLRU.
- **Small bounded trackers:** `TWB_SIZE = 4`, `NUM_MSHRS = 4` are `<= 8`, keeping parallel scans cheap on the common path.

## 2. HW-friendliness findings

| ID | Area | Location | Issue & HW Cost | Guideline Fix |
|---|---|---|---|---|
| **H1** | Critical path (`vis = bypass` hit + window extract + forward) | `src/cl/icache_v2.rs:365-373, 650-721, 788-801` | All 4 intake slots are `vis = bypass`, chaining `itlb_resp` -> TWB CAM (16b eq, ~5 FO4) -> tag/data SRAM (~5–8 FO4) -> 52b ptag eq (~7 FO4) -> way MUX (2–4 FO4) -> 512b variable shift (`extract_window`, up to ~18 FO4 as barrel shift) -> same-cycle `icache_to_fetch.call(...)`. Exceeds 5–8 FO4 usable logic. | Cut with a `vis = pipe` stage between tag/data read and window-extract/response; restrict `extract_window` to `FT_SIZE`-aligned 4:1/8:1 chunk MUX (~4–6 FO4) instead of a byte barrel shifter. |
| **H2** | Type-2 range flush = full-array tag CAM in 1 cycle | `src/cl/icache_v2.rs:952-966` | `inv.is_range` compares `state_tag_ptag[st][way] == inv.ptag` across all `NUM_SETS * ASSOC` ways in one cycle inside `#[commit]`. At 16 KB (64×4), that implies 256 parallel 52-bit comparators for a rare maintenance op. | Rare-case rule: replace with a multi-cycle set-index counter in `FLUSH_APPLY` (1 set/cycle, reusing the existing `ASSOC`-way tag comparators). |
| **H3** | 9-write-port, 36×512-bit response ring | `src/cl/icache_v2.rs:334, 520-555, 922-938` | `state_resp_q` stores 36 full 512-bit lines (2.3 KB, 4× wider than `FT_SIZE = 16 B`) and pushes up to `MAX_WAITERS + 1 = 9` entries in a single `#[commit]` cycle, implying a 9-write-port ring buffer and 8× parallel 512-bit shifters on a coalesced fill. | Size response payload to `FT_SIZE` (128b), and drain MSHR waiters 1/cycle from a single fill-buffer register rather than multi-porting a 36-entry ring. |
| **H4** | Parked TWB starvation (no skid) | `src/cl/icache_v2.rs:640-648` | Fresh `itlb_resp` always preempts parked TWB entries (`if !resolved`). Under a sustained fetch stream, an older parked request can starve unboundedly (F17). | Give oldest parked TWB entry priority and add a depth-1 resolution skid for the incoming `itlb_resp` (specified in `docs/spec/block/ICache_Block_Spec.md §4.3`). |
| **H5** | Monolithic datapath/control + large `ICacheStepDelta` | `src/cl/icache_v2.rs:124-156, 502-805` | Single `#[once] up_step` mixes SRAM arrays, 512b shifter, TWB/MSHR trackers, and Flush FSM, staging 9×512b responses + 512b fill data in one `#[pending] next_step`. | Partition datapath (tag/data SRAM + window MUX) from control (TWB/MSHR/Flush FSM) and keep `#[pending]` payloads minimal. |
| **H6** | Fill-time PLRU victim read & redundant commit CAMs | `src/cl/icache_v2.rs:826-863` | `plru_replace` runs at fill commit instead of pinning `victim_way` at MSHR allocation; `commit()` also runs 3 separate `txn_id` CAM loops over `state_twb`. | Pin `victim_way` in `MSHREntry` at allocation; pass the matched TWB slot index in `ICacheStepDelta` instead of re-CAMming by `txn_id` in `commit()`. |
| **H7** | Ready-path scan & missing `synth` / width typing | `src/cl/icache_v2.rs:294, 442, 472` | `twb_free_count()` scans `state_twb` inside `#[callee(rdy = ...)]` (~2 FO4 at `TWB_SIZE = 4`, does not scale); component is not `#[cl_component(synth)]`, uses `u64`/`usize` instead of declared `Bits<W>` widths, and uses a runtime `boot: bool` lazy-init (`line 811`). | Maintain a `state_twb_free_count` counter; initialize free-list cleanly on reset; narrow fields to declared `Bits<W>` when moving to `synth`. |

## 3. Differences: Nova `src/cl/icache_v2.rs` vs. PyMTL3 (`icache_v2_cl.py`) & `nova-docs`

| Dimension | Nova `src/cl/icache_v2.rs` | PyMTL3 `icache_v2_cl.py` | `nova-docs` / `nova/docs/spec` |
|---|---|---|---|
| Default & CPU geometry | Default `4 sets × 2 ways = 512 B`; `O3Cpu` instantiates this 512 B default (`src/cl/o3_cpu.rs:624`) | Default `2 sets × 2 ways = 256 B`; `O3CoreCachehierTbCL` instantiates 16 KB (`64 sets × 4 ways`) | `nova-docs` VIPT target is 16 KB (64×4); `nova/docs/spec` parity default is 4×2 (512 B) |
| Action structure | Single `#[once] up_step` + `#[commit] commit` (derived Ratchet schedule) | Three `@update_once` blocks (`up_process < up_issue < up_forward`) + `@update_ff up_commit` with manual `add_constraints` | Phase order (fill -> accept -> translate -> retry -> flush -> issue -> forward) |
| Fault tail fields | Passes through `fault_addr2` and `fault_inst` from `ITLBResp` to `ICacheToFetchResp` (zeroed on synthesized faults) | Only carries `fault` and `fault_addr` (no `fault_addr2` / `fault_inst`) | `docs/spec/block/ICache_Block_Spec.md §3.2/§3.4` requires `fault_addr2` & `fault_inst`; `nova-docs` §1.2/§1.6 omits them |
| Type-2 flush staging | Passes compact `FlushInvOp { is_range, index, ptag }`; runs `NUM_SETS * ASSOC` tag-compare loop inside `commit()` | Runs tag-compare loop in `up_process`, stages up to `NUM_SETS * ASSOC` `(st, way)` pairs in `_next_flush_inv`, clears in `up_commit` | Functional equivalence; both do 1-cycle full-array scan per page |
| Invalid / reserved `txn_id` intake | `icache_from_fetch` ignores `!req.valid \|\| req.txn_id == 0xFFFF` (`flush_req` ignores `!req.valid`) | Stores in `_pending_*`; `_icache_req_rdy` / `_flush_req_rdy` ignore `valid=0`; `up_process` asserts `txn_id != 0xFFFF` | Both specs prohibit accepting `0xFFFF` from Fetch |
| Reset / free-list init & query port | Adds `boot: bool` in `commit()` to rebuild `state_mshr_free_list` after `tick_reset()`, plus `#[callee] twb_free_query()` | Rebuilds `_state_mshr_free_list` directly inside `if s.reset:` | Internal implementation detail |
| Type-0 `mmu_fence` handoff | Not implemented (cache lines only; Commit drives `mmu.mmu_fence` directly in `O3Cpu`) | Not implemented (same; Q19 retired ICache->MMU fence) | `nova-docs` §1.7 & `docs/spec` §3.5/§4.7 still specify `flush_req_fence_form` / `flush_req_fence_scope` on ICache |
| Newer `docs/spec` rulings not yet in code | Missing: (1) parked-priority + depth-1 resolution skid (§4.3), (2) TWB `flush_epoch` recording & void/retranslate on epoch change (§4.3), (3) MSHR-stored `victim_way` at allocation (§4.4–§4.5), (4) duplicate-tag guard at fill (§4.5) | Same 4 items absent (PyMTL3 predates those spec rulings) | All 4 are normative in `docs/spec/block/ICache_Block_Spec.md` |

## 4. Recommended next actions

1. Decide whether `O3Cpu` should instantiate 16 KB (64×4) instead of the 512 B (4×2) parity default.
2. Replace the Type-2 range-flush full-array CAM (H2) with a multi-cycle set counter, and implement the 4 newer `docs/spec` rulings (parked-priority + depth-1 skid, TWB `flush_epoch` void/retranslate, MSHR `victim_way`, duplicate-tag fill guard).
3. Price pipelining the `vis = bypass` hit/extract path (H1) and narrowing the response ring to `FT_SIZE` (H3).
