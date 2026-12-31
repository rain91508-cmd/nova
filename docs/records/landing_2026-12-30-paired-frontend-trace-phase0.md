---
kind: landing
date: 2026-12-30
topic: paired-frontend-trace
---

# Phase 0 Baseline & Contracts Record (`paired-frontend-trace`)

- **Date:** 2026-12-30
- **Branch:** `impl/paired-frontend-trace` (branched from `main` at `5b703ea7194dd7c9435b2c86a9daedbb644be48a`)
- **Plan:** `docs/plans/2026-12-30-paired-frontend-trace-implementation.md`
- **Tool revisions:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`, `ratchet` workspace `da103188` (Cargo pin `35d25412`), `sail_riscv_sim` `sail-0.16`
- **Effective baseline config (Preset `P`):** `early_ftq=false`, `pair_enable=false`, `dual_fetch=false`, `trace_enable=false`, `max_ft_per_cycle=1`, `max_fetch_req_per_cycle=1`, `ftq_entries=8`, `decode_width=8`, `rename_width=8`, `bpu_mode=l2-tage` (4-stage).

## 0B Baseline Test Counts (on unmodified `5b703ea`)

All 21 targeted frontend/backend suites passed (183/183 tests, 0 failures, 0 ignored):
- `fe1_slice1` (9), `fe1_slice2` (13), `fe1_slice3` (9)
- `bac_v2` (4), `bac_l2` (2), `bpred_transport` (2), `bpred_unit_v2` (1), `bpred_unit_v2_l2` (6), `btb_v2` (27), `cpred_v2` (6)
- `ftq` (14), `fetch` (13), `icache_v2` (20), `icache_uvm` (35), `itlb` (8)
- `frontend` (1), `frontend_l2` (2), `decode` (3), `rename` (2), `rob` (3), `dispatch` (3)
- `sh tools/run_gates.sh`: PASS (`indexed=165`, `lint-generated` PASS, `check_ste100` 0 errors)
- `docs/plans` Python unit tests: PASS (38/38)

## 0B Representative ELF Runs (`~/.cache/nova-test-assets/cosim/`)

| ELF | SHA-256 (prefix) | TB | Cosim Verdict | Cycles | Retired Insts | Notes |
| :--- | :--- | :--- | :--- | ---: | ---: | :--- |
| `multiply.riscv` | `0ad35efc4de1` | `bare_metal` | Green | 31,419 | 27,479 | `commits=27477`, `exit=1` |
| `multiply.riscv` | `0ad35efc4de1` | `cachehier` | Green | 32,182 | 27,479 | `commits=27477`, `releases=0` |
| `vvadd.riscv` | `44e1832cc019` | `bare_metal` | Green | 16,147 | 4,071 | `commits=4069`, `exit=1` |
| `vvadd.riscv` | `44e1832cc019` | `cachehier` | Green | 17,289 | 4,071 | `commits=4069`, `releases=15` |
| `median.riscv` | `cf711b270c08` | `bare_metal` | PASS (standalone) | 37,702 | 6,806 | `exit=1` |
| `median.riscv` | `cf711b270c08` | `cachehier` | PASS (standalone) | 40,066 | 6,806 | `releases=16` |
| `towers.riscv` | `74c396cebafe` | `bare_metal` | Mismatch (pre-existing) | — | — | First mismatch at step 1207 (`pc=0x80002232`, `x14`) |
| `dhrystone.riscv` | `1b66d7c25c61` | `bare_metal` | Error (pre-existing) | — | — | Halted false at `commits=924`, 0 mismatches |

## 0A / 0C / 0D Deliverables Landed

- **0A:** `FrontendBuildPreset`, `FrontendTraceConfig` + validator in `src/cl/params.rs`; bounded hardware token/generation/confirmation/override/retry/TCT/ICache check-only & line-ref/112-bit `TraceTemplate`/credit/capture/event-log contracts in `src/cl/types.rs`; 7 predeclared module shells registered in `src/cl/mod.rs`; verified by `tests/phase0_config_contracts.rs`.
- **0C:** Independent predictor & fetch oracle + 5 required negative fixtures in `tests/phase0_pred_fetch_oracle.rs`.
- **0D:** Independent delivery & backend oracle + 5 required negative fixtures in `tests/phase0_delivery_backend_oracle.rs`.
