---
kind: audit
date: 2026-12-25
topic: sail-isa-integration
queue-id: none
blocks: []
supersedes: []
---

# Sail ISA Integration & Single-Source Config Plan

Status: **Pass 1 Complete** (7/7 `riscv-tests` lockstep `--cosim` Green against upstream `sail_riscv_sim 0.16`; Ratchet driver check clean; Pass 2 tracked below).
Scope: Wire Nova's CL pipeline (`src/cl/`) to the Sail-generated ISA layer (`src/isa/gen/phased.rs`), unify ISA configuration under a single `sail.json` source of truth, and close lockstep co-simulation (`nova_run --cosim`) against unmodified upstream `sail_riscv_sim` (`riscv/sail-riscv` tag `0.16`).

---

## 1. Architecture Boundary (uArch vs. ISA)

Nova splits responsibilities cleanly between hand-written Rust microarchitecture and Sail-generated ISA semantics:

| Domain | Owner | Examples |
| :--- | :--- | :--- |
| **Microarchitecture & pipeline datapath** | Hand-written Rust (`src/cl/`, `src/cl/params.rs`) | Fetch, BAC/BPred, Rename, FreeList, ROB, IQ, ReadOperand, LSQ, WriteBack, Commit FSM, CSRFile storage & forwarding, squash/flush timing, widths/depths/latencies |
| **ISA control signals & legality** | Sail-generated (`src/isa/gen/phased.rs`) | 16-bit & 32-bit decode (`Category`, `Tag`, reg specifiers, immediates, illegal encodings), CSR access & privilege legality (`compute_csr`), system/priv checks & return deltas (`compute_system_priv`), exception trap entry (`compute_trap_entry`) |
| **Execution-unit compute** | Sail-generated (`src/isa/gen/phased.rs` + `src/isa/runtime.rs`) | INT ALU / Branch / Jump, Scalar FPU (exact-integer SoftFloat), Atomic / LR-SC, Vector compute & uop planning |
| **ISA configuration** | Single canonical `sail.json` (`config/nova_rv64.sail.json`) | Enabled extensions (`ExtSet`), `misa` reset seed, `pmp.count`/`grain`, `medeleg`/`mideleg` masks, `mtvec`/`stvec` modes, `mstatus.FS`/`VS` states, privileged ISA version |

**Rule:** Microarchitecture configuration stays in Nova's Rust config (`src/cl/params.rs`, etc.). ISA configuration lives **only** in `config/nova_rv64.sail.json` — never duplicated across `nova_enables()`, `MISA_DEFAULT`, and external `sail.json` files.

---

## 2. Decision Record: `sail.json` as Sole Source of ISA Config

**Problem:** ISA configuration previously drifted across three independent places:
1. `sail/model/phased/phased_decode.sail::nova_enables()` (set `smrnmi: true`, `h: true`, `v: true`, etc.).
2. `src/cl/csr_file.rs::MISA_DEFAULT` (`0x8000_0000_0014_112F` = RV64IMAFDCB + S + U, 16 PMPs, no H/V/Smrnmi).
3. External `sail.json` passed to upstream `sail_riscv_sim --config` (and `sail/config/nova_rv64_v128_e64.json`, which uses a pre-0.16 schema + custom extensions rejected by upstream `sail_riscv_sim 0.16`).

**Decision:**
- **`config/nova_rv64.sail.json`** (conforming to upstream `sail-riscv 0.16` JSON schema) is the **sole source of truth** for ISA configuration.
- Upstream `sail_riscv_sim --config config/nova_rv64.sail.json` consumes it directly (default for `nova_run --cosim`).
- A small generator (`tools/gen_isa_config.py`, checked by CI/regen gate) reads `config/nova_rv64.sail.json` and emits `src/isa/gen/isa_config.rs` (`#[cl_pure]`):
  - `default_enables(rv_type, enable_zcd) -> Enables`
  - `MISA_DEFAULT: u64`
  - `PMP_COUNT: usize`
  - `MEDELEG_MASK: u64` / `MIDELEG_MASK: u64`
- Baseline profile for Pass 1: **RV64GCB + MSU + 16 PMP** (`S`, `U`, `B`, `Svbare`/`Sv39`/`Sv48`, `stvec`, `pmp.count = 16`, `Privileged_ISA_1_12`; `H = false`, `V = false`, `Smrnmi = false` — matching `MISA_DEFAULT` and upstream `sail-riscv 0.16`).

---

## 3. Baseline Cosim Diagnosis (7-Test Sweep, 2026-12-24)

Tests: `rv64ui-p-add`, `rv64ui-p-and`, `rv64ui-p-beq`, `rv64ui-p-ld`, `rv64ui-p-sd`, `rv64um-p-mul`, `rv64uc-p-rvc` against unmodified upstream `sail_riscv_sim` (`0.16`).

| # | Root Cause | Symptom | Resolution |
| :--- | :--- | :--- | :--- |
| 0 | `src/tb/sail-cosim.rs::parse_sail_trace_line` misparsed pre-step `CSR mip (0x344)` / `mem[X,...]` lines as commit events | Step-0 PC mismatch (`0x80000000` vs `0x344`) | **Fixed** (require single-line text events to start with `0x`/`0X`) |
| 1 | `pyo3-o3cl-rv64/sail.json` disabled `S`, `U`, `B`, and set `pmp.count = 0` | Sail trapped on `satp` (`0x180`, step 41) & `pmpaddr0` (`0x3b0`, step 48) and omitted `UXL`/`SXL` | **Pass 1A:** `config/nova_rv64.sail.json` (MSU + B + 16 PMP) |
| 2 | `fu_pool.rs` fell through to manual `InstCategory::Csr` stub (not calling Sail `compute_csr`), and `nova_enables` had `smrnmi: true` | `csrrwi x0, 0x744, 0x8` (`mnstatus`, step 37) retired without trapping (`mcause = 2`) | **Pass 1A + 1C:** Drive `Enables` from `sail.json` (`smrnmi = false`) and wire `CatCsr` -> `compute_csr` |
| 3 | `decode.rs` manual 32-bit decoder never set `InstSpecialClass::Mret`; `commit.rs` treated all `fault_valid` heads as exceptions (`mtvec`) and hardcoded `MPP = 3`; `sail-cosim.rs` hardcoded `trapped = true` on `TRAP_PENDING` | `mret` (`0x8000018c`, step 71) left `mstatus = 0xa00000000` and `priv = 3` instead of `0xa00000080` and `priv = 0` | **Pass 1B + 1C:** Route 32-bit `decode.rs` through Sail `decode`, wire `CatSystemPriv` -> `compute_system_priv`, add Sail `compute_trap_entry`, fix `commit.rs` return-from-trap & `sail-cosim.rs` |

---

## 4. Implementation Checklist & Tracking

### Pass 1 — Single-Source `sail.json`, Sail Trap/CSR/Decode Wiring, & 7-Test Cosim Green

- [x] **1A. Canonical `sail.json` & config codegen**
  - [x] Add `config/nova_rv64.sail.json` (upstream `sail-riscv 0.16` schema-validated, RV64GCB + MSU + 16 PMP).
  - [x] Add `tools/gen_isa_config.py` to generate `src/isa/gen/isa_config.rs` (`default_enables`, `MISA_DEFAULT`, `PMP_COUNT`, `MEDELEG_MASK`, `MIDELEG_MASK`) from `config/nova_rv64.sail.json`.
  - [x] Wire `src/cl/csr_file.rs` to import `MISA_DEFAULT` / `PMP_COUNT` from `src/isa/gen/isa_config.rs` and default `nova_run --cosim` `--sail-config` to `config/nova_rv64.sail.json`.
- [x] **1B. Sail-generated `compute_trap_entry`**
  - [x] Add pure `$[nova]` entry `compute_trap_entry(fault, pc, tval, ctx) -> TrapEffect` in `sail/model/phased/phased.sail` wrapping `exception_handler` / `trap_handler_inner` (`sys_control.sail`).
  - [x] Regenerate `src/isa/gen/phased.rs` via `tools/sail-rust/regen.sh`, verify `tools/lint-generated.py` and `tools/sail-rust/check-regen.sh`.
- [x] **1C. Pipeline wiring (`src/cl/` + `src/tb/`)**
  - [x] `src/cl/decode.rs`: Route 32-bit instructions through Sail `decode_snapshot(..., enables)` (eliminating the manual 32-bit `match opcode` block); derive `InstCategory`, `InstSpecialClass` (`Mret`/`Sret`), `OpClass`, `imm`, and reg IDs from Sail.
  - [x] `src/cl/fu_pool.rs`: Wire `Category::CatCsr` -> `compute_csr` and `Category::CatSystemPriv` -> `compute_system_priv` via a `#[cl_pure]` `SysState` snapshot helper; remove hand-coded `CSR` / `SystemPriv` / `TVM` / `MRET` / `SRET` stubs.
  - [x] `src/cl/commit.rs`: Handle return-from-trap (`fault_valid && fault_code == 0`) by applying `h0.trap_updates` and redirecting to `h0.fault.fault_addr`; handle exceptions (`fault_code != 0`) by calling Sail `compute_trap_entry`.
  - [x] `src/tb/sail-cosim.rs`: Set `trapped = head_snap.fault_code != 0` on `COMMIT_STATUS_TRAP_PENDING` so `MRET`/`SRET` matches upstream Sail's non-trapping commit log.
- [x] **1D. Verification gate**
  - [x] `cargo test --locked` green.
  - [x] Ratchet rustc driver check clean.
  - [x] `nova_run --cosim` green (`Match`, `halted=true`, `exit=0`) on all 7 `riscv-tests` against unmodified upstream `sail_riscv_sim`.


**Pass 1 Verification Results (2026-12-25):**
- `tools/gen_isa_config.py --check`: **PASS** (`MISA_DEFAULT = 0x800000000014112F`, `PMP_COUNT = 16`, `MEDELEG_MASK = 0xB3FF`, `MIDELEG_MASK = 0x2222`).
- `tools/lint-generated.py`: **PASS** (`phased.rs` regenerated with `TrapEffect` + `compute_trap_entry`; `sail_smt_cache` persisted).
- Ratchet rustc driver check (`/workspace/ratchet/compiler/check.sh --manifest-path Cargo.toml`): **PASS** (0 errors, 0 warnings on `nova`).
- `nova_run --cosim` against unmodified upstream `sail_riscv_sim 0.16` with default `config/nova_rv64.sail.json`: **7/7 Green, 0 mismatches** (`rv64ui-p-add`, `rv64ui-p-and`, `rv64ui-p-beq`, `rv64ui-p-ld`, `rv64ui-p-sd`, `rv64um-p-mul`, `rv64uc-p-rvc`).
- Additional root causes resolved during Pass 1D:
  - `src/cl/dispatch.rs` & `src/cl/write_back.rs`: trap/`MRET` squashes carry `squash_seqnum = 0` with P7 `boundary_pos`, so gating on `sq.seqnum > 0` skipped draining wrong-path FIFO entries and latching WB `squash_pos` (fixing the zombie bypass collision in `rv64um-p-mul`).
  - `src/tb/sail-cosim.rs`: refreshed retired `phys_dest_reg` values from `PhysRegFile` **post-tick** so same-tick `WriteBack` PRF commits are observed (fixing the readout mismatches in `rv64ui-p-and` and `rv64ui-p-ld`).
- `cargo test --locked --release`: **100% PASS** across all unit, block, ISA (`isa_compute`, `isa_decode`, `isa_p2_harness`, `isa_p3_harness`, `isa_p5_fringe`, `isa_vector`, `lint_generated`), `o3_core`, `o3_core_bare_metal_tb`, `o3_cpu`, `sail-cosim`, and fixed standalone testbenches (`tests/decode.rs`, `tests/lq_core.rs`, `tests/lsq_parent.rs`).

### Pass 2 — Remaining Sail Execution-Unit & CSR Legalization Wiring (Tracked Follow-Up)

These already exist in `src/isa/gen/phased.rs` (landed in P2–P5) and are tracked here so `fu_pool.rs` and `csr_file.rs` carry zero duplicated ISA execution stubs:

- [x] **2A. Scalar FPU in `src/cl/fu_pool.rs`**
  - [x] Wire `CatFpuRr`, `CatFpuRi`, `CatFpuFma`, `CatFpuCompare`, `CatFpuFloatToInt`, `CatFpuIntToFloat`, `CatFpuFli` to `compute_fpu_*` (exact-integer SoftFloat runtime + `fflags` accrual), route `fcsr`/`frm`/`fflags` CSR ops via Sail `compute_csr`, and align `O3Core` (`src/cl/o3_core.rs`) `FreeList`/`RenameMap` sizing to `NUM_PHYS_REGS_PER_CLASS` / `NUM_ARCH_REGS_PER_CLASS`.
  - [x] Verified 6 selected typical `rv64uf-p-*` / `rv64ud-p-*` tests (`rv64uf-p-fadd`, `rv64uf-p-fmadd`, `rv64uf-p-fcvt_w`, `rv64ud-p-fdiv`, `rv64ud-p-fcmp`, `rv64ud-p-ldst`) with `nova_run --cosim` against upstream `sail_riscv_sim 0.16`: **6/6 Green, 0 mismatches** (full `rv64uf`/`rv64ud` sweep deferred to final regression).
- [x] **2B. Atomic & LR/SC in `src/cl/fu_pool.rs` / `src/cl/sq_store.rs`**
  - [x] Wire `CatLsuAtomic` (`compute_lsu_atomic` in `fu_pool.rs` + `amo_result` in `sq_store.rs`) and `CatLsuLrSc` (`compute_lsu_lr_sc` in `fu_pool.rs`), decode `amo_op`/`is_lr`/`aq`/`rl` in `decode.rs`/`rename.rs`, fix SC `strictly_ordered` / `non_spec_release` handoff, `MemIQ`/`LSQParent` slot leaks, and `CommitCL` unconditional `lsq_commit_stores` (for `fence` placeholders).
  - [x] Verified 5 selected typical `rv64ua-p-*` tests (`amoadd_d`, `amoswap_w`, `amomin_d`, `amomaxu_w`, `lrsc` with `sc=1028/1028/0`) with `nova_run --cosim` against upstream `sail_riscv_sim 0.16`: **5/5 Green, 0 mismatches** (full `rv64ua` sweep deferred to final regression).
- [ ] **2C. Vector & Zcmp/Zcmt in `src/cl/fu_pool.rs`**
  - [x] **2C-1 (Vector Integer Arithmetic, LMUL=1, SEW∈{8,16,32,64}):** Enabled `V` (`Full`, `vlen_exp=7`, `elen_exp=6`, `vs_legal_states=ExtContext_FourState`) in `config/nova_rv64.sail.json`, derived `VEC_DATA_WIDTH`/`VEC_ELEM_DATA_WIDTH`/`MAX_DATA_WIDTH` in `src/cl/params.rs` from `isa_config::{VLEN,ELEN}`, implemented `compute_vec_config`, `compute_vec_extract` (`vmv.x.s`), and integer arithmetic/moves/merges/compares in `compute_vec_compute` in `sail/model/phased/phased.sail` + regenerated `src/isa/gen/phased.rs`, wired pipeline (`decode.rs`, `rename.rs`, `dispatch.rs`, `read_operand.rs`, `fu_pool.rs`, `csr_file.rs`, `commit.rs`) and 128-bit `--trace-vreg` lockstep comparison in `src/tb/sail-cosim.rs`. Verified directed RV64GCV ELF (`tests/isa_vectors/vec_int_arith.S`) **Green** (`133/133` commits, `93/93` 128-bit vector writes, `0` mismatches) against upstream `sail_riscv_sim 0.16`.
  - [x] **2C-2a (LMUL > 1 & Fractional LMUL Integer Arithmetic via Multi-Cycle Uop Splitting):** Added multi-cycle split-uop FSM in `DecodeCL` (`csr_read` port bound to `CSRFile::read_ref(7)`), propagated `uop_idx`/`is_last_uop` through `Rename`/`Dispatch`/`ROB`/`Commit`/`sail-cosim`, and updated Sail's `compute_vec_compute` for global element indexing, fractional-LMUL `VLMAX` clamping, chained LMUL > 1 compares, and alignment/`v0` overlap checks. Verified `tests/isa_vectors/vec_lmul_arith.S` (`LMUL ∈ {mf8, mf4, mf2, m2, m4, m8}`) **Green** (`40/41` commits, `76` 128-bit `vreg` writes, `0` mismatches) against upstream `sail_riscv_sim 0.16`.
  - [x] **2C-2b (RVV Integer Carry, MAC, Div/Rem & Whole-Register Move — 32 tags):** Implemented `vadc`/`vsbc`, `vmadc`/`vmsbc`, `vmacc`/`vnmsac`/`vmadd`/`vnmsub`, `vdiv*`/`vrem*`, and `vmv<nr>r.v` in `sail/model/phased/phased.sail` + regenerated `src/isa/gen/phased.rs`, wired `TagVmvNrV` splitting and carry-out mask-dest handling in `DecodeCL` (plus fixed `early_misp` `seqnum` offset). Verified `tests/isa_vectors/vec_int_ext.S` **Green** against upstream `sail_riscv_sim 0.16`.
  - [x] **2C-2c (RVV Fixed-Point & Saturating Arithmetic + `vxrm`/`vxsat`/`vcsr` — 26 tags):** Implemented `vsaddu`/`vsadd`/`vssubu`/`vssub`, `vaaddu`/`vaadd`/`vasubu`/`vasub`, `vsmul`, and `vssrl`/`vssra` across all 4 `vxrm` rounding modes in `sail/model/phased/phased.sail` + regenerated `src/isa/gen/phased.rs`, wired `vcsr`/`vxrm`/`vxsat` (`0x00F`/`0x00A`/`0x009`) and `TRAP_IDX_VCSR` sticky saturation accrual across `CSRFile`/`ReadOperand`/`FUPool`/`ROB`/`Commit`. Verified `tests/isa_vectors/vec_fixed_pt.S` **Green** against upstream `sail_riscv_sim 0.16`.
  - [x] **2C-2d (RVV Widening, Narrowing & Integer Extensions — 47 tags):** Implemented `vwadd*`/`vwsub*`/`vwmul*`/`vwmacc*` (`.vv`/`.vx`/`.wv`/`.wx`), `vnsrl*`/`vnsra*`/`vnclipu*`/`vnclip*` (`.wv`/`.wx`/`.wi` with `vxrm`/`vxsat`), and `vzext.vf{2,4,8}`/`vsext.vf{2,4,8}` in `sail/model/phased/phased.sail` + regenerated `src/isa/gen/phased.rs`; generalized `DecodeCL` split-uop FSM (`state_split_mode`) for mixed-EMUL widening/narrowing/ext indexing and 1-source `VEXTTYPE` decoding. Verified `tests/isa_vectors/vec_wide_narrow.S` **Green** against upstream `sail_riscv_sim 0.16`.
  - [x] **2C-2e (RVV Mask Ops, Integer Reductions, Slides, Gather & Compress — 36 tags):** Implemented mask logical (`vmand*`/`vmor*`/`vmxor*`/`vmxnor`), `vmsbf`/`vmsif`/`vmsof`, `viota.m`/`vid.v`, `vcpop.m`/`vfirst.m` (`compute_vec_extract`), integer reductions (`vred*`/`vwredsum*`, including `LMUL > 1` chaining), and `LMUL <= 1` slides/gather/compress (`vslide*`/`vrgather*`/`vcompress`) in `sail/model/phased/phased.sail` + regenerated `src/isa/gen/phased.rs`, and extended `DecodeCL` (`split_mode` 8/9/10 + 0/1-src decode for `vid`/`viota`/`vms*f`). Verified `tests/isa_vectors/vec_mask_perm_red.S` **Green** against upstream `sail_riscv_sim 0.16`.
  - [x] **2C-2f-1 (Base Vector Floating-Point + `fscalar`/`fflags` Plumbing — 56 tags):** Implemented single-width vector FP ALU/FMA/unary1/compare/merge/mv/slide1 (`vfadd*`/`vfsub*`/`vfrsub*`/`vfmul*`/`vfdiv*`/`vfrdiv*`/`vfmin*`/`vfmax*`/`vfsgnj*`, `vfmadd*`/`vfnmadd*`/`vfmsub*`/`vfnmsub*`/`vfmacc*`/`vfnmacc*`/`vfmsac*`/`vfnmsac*`, `vfsqrt`/`vfrsqrt7`/`vfrec7`/`vfclass`, `vmfeq*`/`vmfle*`/`vmflt*`/`vmfne*`/`vmfgt*`/`vmfge*`, `vfmerge.vfm`/`vfmv.v.f`/`vfmv.s.f`/`vfslide1*`, plus `vfmv.f.s` in `compute_vec_extract`) in `sail/model/phased/phased.sail` + regenerated `src/isa/gen/phased.rs`, wired `REG_CLASS_FLOAT` scalar packing and D9 `REG_CLASS_FFLAGS` lane-8 accrual across `DecodeCL`/`ReadOperandCL`/`FUPool`. Verified `tests/isa_vectors/vec_fp_base.S` **Green** against upstream `sail_riscv_sim 0.16`.
  - [x] **2C-2f-2 (Widening/Narrowing Vector FP, Conversions & FP Reductions — 45 tags):** Implemented widening FP ALU/FMA (`vfwadd*`/`vfwsub*`/`vfwmul*`/`vfwmacc*`/`vfwnmacc*`/`vfwmsac*`/`vfwnmsac*` across `.vv`/`.vf`/`.wv`/`.wf`), single/widening/narrowing FP conversions (`vfcvt*`/`vfwcvt*`/`vfncvt*` including `rtz` and `rod` modes), and FP reductions (`vfredosum`/`vfredusum`/`vfredmax`/`vfredmin`/`vfwredosum`/`vfwredusum`, including `LMUL > 1` chaining and `vl=0` preservation) in `sail/model/phased/phased.sail` + regenerated `src/isa/gen/phased.rs`, and extended `DecodeCL` `split_mode` (`2`/`3`/`4`/`8`) with `REG_CLASS_FFLAGS`-aware `vs1`/`vs2` indexing. Verified `tests/isa_vectors/vec_fp_ext.S` **Green** against upstream `sail_riscv_sim 0.16`.
  - [x] **2C-2g (Vector LSQ — 13 tags):** Implemented `compute_vec_load`, `vec_load_result`, and `compute_vec_store` in `sail/model/phased/phased.sail` + regenerated `src/isa/gen/phased.rs`, decoded/split `CatVecLoad`/`CatVecStore` in `DecodeCL`/`RenameCL`/`DispatchCL`/`MemIQCL`/`ReadOperandMemCL`/`FUPoolCL`, and wired `LSQParentCL`/`LQCoreCL`/`SQStoreCL`/`CommitCL` element-by-element vector load/store execution, store-to-load ordering, and `mstatus.VS = Dirty`. Verified `tests/isa_vectors/vec_lsu.S` **Green** against upstream `sail_riscv_sim 0.16`.
- [x] **2D. CSRFile WARL legalization cleanup (`src/cl/csr_file.rs`)**
  - [x] Replaced hand-coded `legalize_mstatus_storage`, `legalize_medeleg_storage`, and `legalize_misa_storage` with Sail's generated `legalize_mstatus`, `legalize_medeleg`, and `legalize_misa` in `src/cl/csr_file.rs`, and wired `src/cl/fu_pool.rs` (`CatCsr` / `CatSystemPriv`) to consume `CsrEffect.delta.{mstatus,misa,medeleg}` and `ReturnEffect.delta.mstatus` directly.

---

## 5. CI Notes for Upstream `sail_riscv_sim` Cosim

- `sail-cosim` uses **unmodified** upstream `riscv/sail-riscv` (`0.16`), enforced by `validate_upstream_sail_bin()`.
- Building `sail_riscv_sim` from source takes ~25 min (22.6 min in single-threaded `sail` + Z3 C++ codegen emitting `sail_riscv_model.cpp`, 2.6 min compiling `sail_riscv_model.cpp.o`).
- **Recommended CI flow:** Download the prebuilt `sail-riscv-Linux-x86_64.tar.gz` from the official `riscv/sail-riscv` `0.16` GitHub Release (or cache the `59 MB` `sail_riscv_sim` binary keyed on `0.16`). No OCaml, Sail, Z3, or C++ build is required for cosim CI.
- If building from source in a restricted environment, cache `build/sail_riscv_model.{cpp,h}` + `build/sail_riscv_config_schema.json` (skips the 22.6 min Sail+Z3 step) or `build/model/sail_smt_cache` (`432 KB`).
