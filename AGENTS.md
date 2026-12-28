# Nova Agent Guide (`AGENTS.md`)

This document is the onboarding and operating guide for agents implementing, reviewing, and debugging the **Nova** RV64GCV out-of-order CPU core (written in Ratchet CL Rust with a Sail-generated phased ISA layer).

---

## 1. Related Skills — Read and Follow Before Acting

Before editing specs, Ratchet CL blocks, testbenches, or waveforms, read the matching `SKILL.md` in `/workspace/ratchet/skills/` or `/workspace/hw-dev/skills/` and follow its workflow and gates.

### Ratchet Modeling, Stdlib & Waveform Skills (`/workspace/ratchet/skills/`)

| Skill | Path | When to Use |
| :--- | :--- | :--- |
| `ratchet-cl-modeling` | `/workspace/ratchet/skills/ratchet-cl-modeling/SKILL.md` | Creating or modifying any Ratchet CL component, interface, queue, pipeline, arbiter, or testbench. Always use native Ratchet idioms. |
| `ratchet-library` | `/workspace/ratchet/skills/ratchet-library/SKILL.md` | Selecting reusable `ratchet_stdlib` blocks/pure helpers instead of hand-rolling standard queues, FIFOs, CAMs, arithmetic, or crypto blocks. |
| `ratchet-uvm-verify` | `/workspace/ratchet/skills/ratchet-uvm-verify/SKILL.md` | Writing or debugging `ratchet-verify` UVM-style verification environments (agents, scoreboards, coverage, constrained-random). |
| `ratchet-wellen` | `/workspace/ratchet/skills/ratchet-wellen/SKILL.md` | Inspecting `.fst` waveforms and Ratchet KDB databases with `wellen-cli` (scopes, signal transitions, drivers, fanout, trace paths). |

### Hardware Spec, Design & Implementation Flow (`/workspace/hw-dev/skills/`)

| Skill | Path | When to Use |
| :--- | :--- | :--- |
| `hw-design-guidelines` | `/workspace/hw-dev/skills/hw-design-guidelines/SKILL.md` | Pricing hardware design tradeoffs (rare-case rule, bandwidth coherence, structure reuse, FO4 critical paths, HW-friendly CL pipelining). |
| `spec-flow` | `/workspace/hw-dev/skills/spec-flow/SKILL.md` | Navigating the overall consolidated spec workflow (`docs/spec/`, `docs/queue.md`, `docs/adr/`, `docs/records/`). |
| `spec-write` | `/workspace/hw-dev/skills/spec-write/SKILL.md` | Drafting or editing block specs in ASD-STE100 Simplified Technical English (functionality only; no history in spec text). |
| `spec-review` | `/workspace/hw-dev/skills/spec-review/SKILL.md` | Running independent blind spec reviews, diff-vs-spec checks, or closing a review round. |
| `spec-land` | `/workspace/hw-dev/skills/spec-land/SKILL.md` | Landing rulings from `docs/queue.md`, writing landing records in `docs/records/`, admitting ADRs, and running record gates. |
| `grill` | `/workspace/hw-dev/skills/grill/SKILL.md` | Settling open design choices one decision at a time with the user and recording ADRs. |
| `impl-flow` | `/workspace/hw-dev/skills/impl-flow/SKILL.md` | Planning implementation order from the consolidated spec and todo queue. |
| `impl-slice` | `/workspace/hw-dev/skills/impl-slice/SKILL.md` | Implementing a spec slice block-by-block with gates and a landing record. |
| `impl-verify` | `/workspace/hw-dev/skills/impl-verify/SKILL.md` | Verifying an implementation slice (block tests, golden-reference/Sail cosim, divergence classification, CI enforcement). |
| `impl-review` | `/workspace/hw-dev/skills/impl-review/SKILL.md` | Two-axis implementation diff review (Standards vs. Spec + ADR). |
| `tdd` | `/workspace/hw-dev/skills/tdd/SKILL.md` | Red-green-refactor workflow and writing durable block/integration regression tests. |
| `pymtl3-modeling` | `/workspace/hw-dev/skills/pymtl3-modeling/SKILL.md` | Reading or cross-checking the legacy PyMTL3 O3 reference model in `/workspace/gem5/src/cpu/pyo3`. |

---

## 2. Architecture & Source-of-Truth Seams

1. **Two Distinct Sail Trees — Never Mix Them**
   * **Codegen Sail (`sail/model/`):** Vendored Sail model that generates `src/isa/gen/phased.rs` (decode + pure execution for INT/FPU/VEC/CSR). Never hand-edit `src/isa/gen/phased.rs` (CI enforces byte-identity regen). When adding new Sail extension modules (e.g., `Zimop`, `Zcmop`), update `requires` in `sail/model/riscv.sail_project`.
   * **Cosim Golden Sail (`/workspace/sail-riscv-upstream`):** Upstream `sail_riscv_sim` binary used as the golden reference for `--cosim`. Never point `--sail-sim` at the codegen Sail build.
2. **Single Authoritative ISA Config**
   * `config/nova_rv64.sail.json` is the single source of truth for `src/isa/gen/isa_config.rs`.
   * After **any** edit to `config/nova_rv64.sail.json`, regenerate and verify:
     ```bash
     python3 tools/gen_isa_config.py
     python3 tools/gen_isa_config.py --check
     ```
   * Keep CI's ACT4 Sail config (`/workspace/pyo3-ci/act4-config/nova-rv64gcv/sail.json`) aligned on `misa`, enabled extensions, `pmp.count`, and `misaligned.exceptions`.
3. **Specs, ADRs & Records First**
   * Read `docs/records/INDEX.md`, `docs/adr/`, and `docs/spec/` before changing a subsystem. Architectural decisions (e.g., ADR-0012, ADR-0051, ADR-0052) document non-obvious cross-block invariants.

---

## 3. High-Frequency Pitfalls

* **Dual-site CSR & fault handling:** CSR legalization and memory faults often pass through **both** `FUPoolCL` (`src/cl/fu_pool.rs`) and `CSRFileCL` (`src/cl/csr_file.rs`) or `LsqV2CoreAdapterCL` (`src/cl/lsq_v2/core_adapter.rs`). Patching only a downstream block can be masked if `FUPoolCL` already stamped a different fault code or left `eff_addr = 0` (making `mtval`/`stval` read `0`). Always search for the CSR hex address or `Category::Cat*` across all three files.
* **`#[cl_pure]` summary re-exports (`src/isa/pure.rs`):** Ratchet's `#[ratchet::cl_pure]` macro resolves both `foo` and `__cl_summary_foo` via `crate::isa::pure`. Whenever exposing a Sail-generated helper to CL blocks, re-export **both** symbols in `src/isa/pure.rs`.
* **Frontend ADR-0051 / ADR-0052 invariants:**
  * `BPredUnitV2` and `BACV2` key BTB records, `slots_valid`, and `term_slot` by the **last 2 bytes** of each instruction (`pc + 2` for 32-bit, `pc` for 16-bit). `FetchCL` (`src/cl/fetch.rs`) must index on `last2_pc`, and stamp cross-window straddling 32-bit branches from `AB1[0]`.
  * `BACV2` (`src/cl/bac_v2.rs`) must guard taken redirects with `pr.pred_target != 0` so BTB/iPred misses fall through in lockstep with `FetchCL`.
  * `DecodeCL` (`src/cl/decode.rs`) must run the ADR-0052 D16 stream-continuity check **before** Spec §3.3 early-mispredict handling.
* **NOP absorption lockstep (`decode.rs` <-> `sail-cosim.rs`):** `DecodeCL::is_true_nop` absorbs `rd == x0` ALU-class ops before commit. Any newly enabled ALU-class no-op or hint (`Zimop` with `rd == x0`, `Zcmop`, `Zicbop`) must also be recognized by `adr0012_nop_eligible` in `src/tb/sail-cosim.rs`, or cosim will desync on PC immediately.
* **Mass boot-time ACT4 failures:** If 99%+ of ACT4 ELFs fail at boot, inspect `rvtest_setup.h` and `sail.json` before debugging RTL — it is almost always a boot-prolog CSR legalization (`menvcfg`, `senvcfg`, `medeleg`, `mideleg`) or `pmp.count` mismatch on S/U-mode entry.

---

## 4. Fast Implementation & Debug Loop

1. **Triage CI reports by failure bucket, not by ELF count:**
   * Pull `/workspace/pyo3-ci` (`reports/nova/nova-ci-report.md` and `nova-ci-results.tsv`), group failures by extension/prefix, and reproduce **one** representative ELF per bucket locally.
2. **Diff against `--sail-trace` first:**
   * Run `nova_run --cosim --sail-trace /tmp/case.sail.trace --max-cycles <N>` capped just past the first mismatch cycle. Inspecting the 10–15 Sail steps before the mismatch immediately distinguishes frontend PC divergence, CSR legalization, trap cause/`tval`, and memory/vector data bugs.
3. **Use tiny synthetic RV64 ELFs for fast hypotheses:**
   * To test an isolated instruction, CSR write, or exception priority (e.g., `Zimop`, `Zcmop`, `Zicbop`), emit a minimal 10-instruction ELF in Python and run `nova_run --cosim` in <1 second.
4. **Waveform debugging via `.fst` + `wellen-cli` (never embed debug prints in CL blocks):**
   * Dump simulation waveforms to `.fst` and query signals with `wellen-cli` (following `ratchet-wellen/SKILL.md`). Do not add `println!`/`eprintln!` inside Ratchet CL modules.
5. **Keep local runs narrow; let GitHub CI run full matrices:**
   * Locally run only targeted block tests (`cargo test --release --locked --test <name>`) and 1 representative ELF per failure class. Leave full ACT4 (2,986 ELFs), `riscv-tests`, benchmarks, and random sweeps to `pyo3-ci` (20 shards × 4 parallel workers).

---

## 5. Environment, Workspace & Pre-Push Gate

* **Modal VM persistence:** Only `/workspace` persists across container recycles. Keep SSH keys (`/workspace/.ssh/id_ed25519`), cargo target (`CARGO_TARGET_DIR=/workspace/.target-nova`), and caches under `/workspace`. After a recycle, reinstall `gcc`/`libc6-dev` if `cc` is missing.
* **SSH command for git remotes:**
  ```bash
  GIT_SSH_COMMAND="ssh -i /workspace/.ssh/id_ed25519 -o UserKnownHostsFile=/workspace/.ssh/known_hosts -o IdentitiesOnly=yes"
  ```
* **Long-running commands:** Always run `cargo build --release`, Sail regen, and `check.sh` in background jobs (`job-start` / `job-status`) to avoid command timeouts.
* **Required pre-push verification gate (in order):**
  1. `python3 tools/gen_isa_config.py --check` (whenever `config/nova_rv64.sail.json` changed)
  2. `cargo build --release --locked --bin nova_run`
  3. Targeted `cargo test --release --locked --test <affected_blocks>` + representative `--cosim` ELF(s)
  4. `/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml` (catches Ratchet DSL/purity issues that plain `cargo` misses)
  5. For non-trivial fixes, add a landing record under `docs/records/` and run `python3 tools/record_index.py`
  6. `git fetch origin main && git rebase origin/main && git push origin main`
