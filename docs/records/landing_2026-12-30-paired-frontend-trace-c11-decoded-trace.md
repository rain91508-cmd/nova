---
kind: landing
date: 2026-12-30
topic: paired-frontend-trace
---
# Landing Record: C11 (`FE-8`, `FE-10`) Decoded Trace Delivery & `W4`/`T4` Width Study

- **Date:** 2026-12-30
- **Branch:** `main` (base `4490bd7`)
- **Queue items closed:** `FE-8` and `FE-10` (Plan closure slice `C11`)
- **Spec references:** `TraceCache_SubBlock_Spec.md` §§2–5, `Decode_Block_Spec.md` §§1–4, `Dispatch_Block_Spec.md` §§1–2, `landing_2026-12-30-decoded-trace-delivery.md`

## Changes Landed

- **`FE-8` Decoded Trace Cache & Decode Bypass (`src/cl/trace_cache.rs`, `src/cl/decode.rs`, `src/cl/fetch.rs`, `src/cl/frontend.rs`, `src/cl/o3_core.rs`, `src/cl/o3_cpu.rs`):**
  - Added `DecodedTraceCacheCL<64, 4>` (256-entry, 4-way set-associative decoded-template cache keyed by `(pc, inst_bits)` with local and PL2 invalidation flushes).
  - Parameterized `DecodeCL` with `ORD_DECODE_W` (ordinary decode throughput cap, 4 or 8) and `TRACE_ENABLE`, wiring optional `decoded_trace_lookup` and `decoded_trace_install` ports. On a decoded-trace hit, `DecodeCL` bypasses ordinary `populate_d_fields` and the `ORD_DECODE_W` cap while still delivering up to `W = 8` decoded uops/cycle into the 24-entry (`DR_CAP = 24`) delivery queue.
  - Wired `FetchCL` (`decoded_trace_flush` on `icache_flush`) and `O3Cpu` (`decoded_trace_flush_inv_out` on PL2 back-invalidation) to flush `DecodedTraceCacheCL<64, 4>` coherently on code-sync and physical invalidations.
- **`FE-10` `W4`/`T4` Width Modes & CLI (`src/cl/bpred_unit_v2.rs`, `src/tb/bare_metal_tb.rs`, `src/tb/cachehier_tb.rs`, `src/tb/sail-cosim.rs`, `src/bin/nova_run.rs`):**
  - Added `BpuMode::L2TageScPaired4` (`l2-tage-sc-paired-4` / `w4`, `ORD_DECODE_W = 4`, trace off) and `BpuMode::L2TageScTrace4` (`l2-tage-sc-trace-4` / `t4`, `ORD_DECODE_W = 4`, trace on) alongside `w8` (`L2TageScPaired`) and `t8` (`L2TageScTrace`, default).

## Verification

- **Unit & subsystem tests (12/12 passed, `--release --locked`):** `decode` (3), `delivery_queue` (2), `phase3c_trace_service` (1), `phase3d_delivery` (1), `phase4_trace_replay_and_recovery` (3), `trace_builder` (1), `trace_cache` (1).
- **Sail cosim (`sail-0.16`, 32/32 Green, 0 mismatches):**
  - All four modes (`w8`, `w4`, `t8`, `t4`) x both testbenches (`bare_metal`, `cachehier`) x all four qualifying ELFs:
    - `multiply.riscv` (27,477 commits)
    - `vvadd.riscv` (4,069 commits)
    - `median.riscv` (6,804 commits)
    - `memcpy.riscv` (25,673 commits)
- **Ratchet hardware compiler (`../ratchet/compiler/check.sh --manifest-path Cargo.toml`):** 0 new errors in all 11 C11-touched files (only the 46 pre-existing baseline errors in unrelated legacy files remain).
- **Repo gates:** `python3 tools/record_index.py`, `sh tools/run_gates.sh`, and `(cd docs/plans && python3 -B -m unittest discover)` pass.

## Phase 5B/5C Standalone `cachehier` Cycle Sweep (`W8` / `W4` / `T8` / `T4`)

| Benchmark | Insts | `W8` (`l2-tage-sc-paired`) | `W4` (`l2-tage-sc-paired-4`) | `T8` (`l2-tage-sc-trace`) | `T4` (`l2-tage-sc-trace-4`) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `multiply.riscv` | 27,481 | 30,416 cyc (0 rel) | 30,413 cyc (0 rel) | 30,418 cyc (0 rel) | 30,418 cyc (0 rel) |
| `vvadd.riscv` | 4,073 | 14,771 cyc (17 rel) | 14,824 cyc (17 rel) | 14,773 cyc (17 rel) | 14,773 cyc (17 rel) |
| `median.riscv` | 6,808 | 32,622 cyc (17 rel) | 32,609 cyc (17 rel) | 32,622 cyc (17 rel) | 32,622 cyc (17 rel) |
| `memcpy.riscv` | 25,677 | 174,477 cyc (707 rel) | 174,445 cyc (702 rel) | 174,487 cyc (707 rel) | 174,487 cyc (707 rel) |

`T4` matches `T8` cycle-for-cycle across all four benchmarks (`0` cycle delta), confirming that the decoded-template bypass absorbs the 4-wide ordinary Decode narrowing (`T4` recovers the 53-cycle `W4` regression on `vvadd.riscv`).
