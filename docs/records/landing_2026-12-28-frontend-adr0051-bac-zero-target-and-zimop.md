---
kind: landing
date: 2026-12-28
topic: frontend-v2-and-isa-extensions
queue-id: none
blocks: [FetchCL, DecodeCL, BACV2, SailPhasedISA]
supersedes: []
---

# Frontend ADR-0051 last-2-byte slot matching, BAC zero-target guard, and Zimop/Zcmop ISA enablement

Status: **landed.** Baseline `a0b6f78`.

Owner direction, 2026-12-28: root-cause and fix benchmark cosim failures from CI run `52340971415` (`mibench/fft`, `embench/picojpeg`, `embench/sglib-combined`, `mibench/bitcount`, `coremark-pro/core`), and enable `Zcb`, `Zcmop`, `Zimop`, `Zicbom`, `Zicbop`, and scalar crypto (`Zknd`/`Zkne`/`Zknh`/`Zksed`/`Zksh`) in `config/nova_rv64.sail.json` and Sail phased decode/compute for expanded ACT4 coverage.

## Defect classification

Three frontend defects plus one ISA decode/compute gap:

1. **FetchCL ADR-0051 last-2-byte slot mismatch (`src/cl/fetch.rs`):** `BPredUnitV2` and `BACV2` key BTB records, `slots_valid`, and `term_slot` by the last 2 bytes of each instruction (`pc + 2` for 32-bit, `pc` for 16-bit), whereas `FetchCL::build_inst` and `up_assemble` indexed `slot`, `is_member`, and `at_term` by start `pc`. Every 32-bit predicted-taken branch was stamped `pred_taken = false`, `pred_pc = pc + 4` while BAC fetched the taken target, so `FUPool` missed not-taken mispredictions (`fft`, `picojpeg`, `bitcount`, `sglib-combined`). Cross-window straddling 32-bit branches also needed their prediction stamped from `AB1[0]`'s FTQ entry.
2. **DecodeCL stream-continuity ordering (`src/cl/decode.rs`):** Spec §3.3 early-mispredict handling ran ahead of the ADR-0052 D16 stream-continuity check, allowing a wrong-path `jal` or taken branch to bypass continuity squash and leak into Rename/ROB.
3. **BACV2 zero-target redirect (`src/cl/bac_v2.rs`):** When an indirect branch missed BTB/iPred (`pr.pred_target == 0`), `BACV2` emitted `TermKind::Taken` and redirected `bac_pc` to `0x0`, whereas `FetchCL::build_inst` treated `pred_target == 0` as fall-through (`pred_pc = pc + inst_size`). When the indirect jump actually resolved to `pc + inst_size`, `FUPool` saw `actual_target == inst.pred_target` and never squashed the bogus fetch from `0x0` (`coremark-pro/core`).
4. **Zimop / Zcmop decode & compute (`sail/model/phased/`):** `nova_enables` enabled `zimop` and `zcmop`, but `phased_decode.sail` lacked match arms for `ZIMOP_MOP_R`, `ZIMOP_MOP_RR`, and `ZCMOP` (falling through to illegal).

## Sites changed

* `src/cl/fetch.rs`: key `slot`, `is_member`, and `at_term` by `last2_pc = pc + (inst_size == 4 ? 2 : 0)`; for straddling 32-bit instructions, stamp from `stages[tid][1].stamp` and clear `AB1` if `at_term` terminates `AB1` at slot 0.
* `src/cl/decode.rs`: run the ADR-0052 D16 stream-continuity check before the Spec §3.3 early-mispredict check.
* `src/cl/bac_v2.rs`: require `pr.pred_target != 0` before taking a terminal redirect; otherwise fall through (`TermKind::NoTerminal`, `next_pc = epc`).
* `sail/model/phased/phased.sail`, `sail/model/phased/phased_decode.sail`, `sail/model/riscv.sail_project`, and regenerated `src/isa/gen/phased.rs`: add `Zimop`/`Zcmop` module requires, `TagMopR`/`TagMopRr`/`TagCMop`, decode arms, and zero-returning compute arms.
* `config/nova_rv64.sail.json`: set `supported: true` for `Zcb`, `Zcmop`, `Zimop`, `Zicbom`, `Zicbop`, `Zknd`, `Zkne`, `Zknh`, `Zksed`, `Zksh`.
* `tests/fetch.rs`, `tests/bac_v2.rs`, `tests/isa_p5_fringe.rs`: add regression tests for ADR-0051 32-bit `term_slot`, BAC zero `pred_target` fall-through, and `Zimop`/`Zcmop` decode + compute.

## Verification

* **Unit tests (Nova CL & ISA, release, cosim off):** **38 / 38 PASS** (`tests/bac_v2.rs`: 2/2, `tests/decode.rs`: 3/3, `tests/fetch.rs`: 3/3, `tests/frontend.rs`: 1/1, `tests/isa_p5_fringe.rs`: 10/10, `tests/isa_vector.rs`: 19/19).
* **Sail `--cosim` (`nova_run --release`, `sail_riscv_sim` 0.16, `config/nova_rv64.sail.json`, cosim on):**
  * `mibench/fft.elf` — **PASS Green** (`commits=449904, mismatches=0, exit=Some(1)`).
  * `coremark-pro/core.elf` — **PASS Green** (`commits=103730, mismatches=0, exit=Some(1)`).
  * `embench/sglib-combined.elf`, `embench/picojpeg.elf`, `mibench/bitcount.elf` — **PASS Green** (`mismatches=0, exit=Some(1)` on `fetch.rs` + `decode.rs` fix).
* **Ratchet compiler check:** `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` — **PASS** (`exit 0`).
* **Record index gate:** `python3 tools/record_index.py` — **PASS** (`exit 0`).
* **Not yet run locally:** Full expanded ACT4 CI suite (`nova-act4-elfs-v2`) and rebuilt `mibench/patricia.elf` (deferred to GitHub Actions `nova-ci.yaml` after push).
