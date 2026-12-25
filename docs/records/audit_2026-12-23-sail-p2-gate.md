---
kind: audit
date: 2026-12-23
topic: sail-p2-gate
queue-id: none
blocks: []
supersedes: []
---

# Sail route P2 gate report (LSU/AMO/CSR/system)

Status: P2 complete, all gates green (genuine mismatches 0),
uncommitted for review. Route: Sail ownership; P0+P1 gate PASS
(docs/records/audit_2026-12-22-sail-p0p1-gate.md), user ruled continue into P2 2026-12-22.
Nova licensed BSD-2-Clause; P0+P1 committed and pushed (c17a024).

## Verification pillars

1. Refactor vs original Sail (primary): pruned fork vs original
   upstream emulator (1a), phased layer + effect replay vs
   original upstream execute (1b). Pyisa secondary.
2. Nova model vs original Sail cosim (standing): P2 effect-replay
   harness is the precursor — state injection, effect/commit
   record schema, sequence generation, test-MMU carry to cosim.

## Scope admitted

10 categories, 103 classes, 98 admissible: LSU_INT_LOAD 26,
LSU_INT_STORE 18, LSU_FLOAT_LOAD 7, LSU_FLOAT_STORE 7,
LSU_ATOMIC 18, LSU_LR_SC 4, CSR 6, SYSTEM_FENCE 1,
SYSTEM_FENCE_I 1, SYSTEM_PRIV 15. FP LSU admitted in P2
(address + FS gate + NaN-box/truncate only, no SoftFloat).
Uncovered (decode tags, compute Fault::Uncovered): mnret and
4 Zcf RV32 forms (c.flw/c.flwsp/c.fsw/c.fswsp) — P5 fringe.
sinval.vma admitted (pyisa name sinval_vvma was a misnomer;
encoding is Sail SINVAL_VMA). hinval takes Sail semantics
(pyisa stub diverges, ledgered). Zabha/Zacas turned OFF in
config to match the 919-class universe (amo.b/h, amocas
illegal in phased and original-with-config); Ziccamoc also
off (upstream validator requires it with Zacas off).

## Effect API and legality boundary

Two-phase memory: request phase returns typed effect
(LoadRequest / StoreWrite / AmoEffect / LrScEffect), completion
transforms own data semantics (load_result extend/NaN-box,
amo_result RMW). CSR: compute_csr reuses check_CSR_result +
scattered read_CSR/write_CSR additively (execute untouched);
backend functionalizes register reads to SysState snapshot
fields and writes to delta fields — phased owns full CSR
legality and value semantics, owner supplies snapshot
(enables.cur derived per call from misa/FS/VS, platform
pending, seed entropy) and applies delta. System:
SystemEffect Fence/FenceI/TlbFlush (operands carried; CL may
ignore initially)/Return (precomputed status deltas)/Wait/
InvalBarrier/Nop. Fault extended: VirtualInst, EnvCall,
Breakpoint, Load/Store/Samo Misaligned/Access/Page/GuestPage
with tval/tval2, IllegalInst, Uncovered; fault_cause maps to
architectural cause.

Boundary: phased checks enables, EA/size/signed/aq-rl/cbo/
prefetch/force_virt/eff_priv (MPRV/MPV/SPVP), FS/TVM/TSR/TW/
HU/virtual gates, CBO envcfg incl. inval-to-flush downgrade,
HLV/HSV legality; LR/SC misaligned is a phased access fault
(config-pinned, cause 5/7). Phased does not fault load/store/
AMO misalignment (flag only), translation/PMP/page faults
(MMU produces Fault variants), reservation/SC success/AMO
atomicity (LSQ/cache), fence/TLB execution (CL), trap entry
(Commit). FS-dirty on FP load retire is an owner commit
obligation (LoadRequest carries no delta), flagged in harness.

## Gates (pillar 1 primary)

| gate | cells/jobs | genuine |
|---|---|---|
| Directed class x priv x gates x misalign x Sv39/48+G faults | 2,398 | 0 |
| Effect-replay sequences (22 directed + 200 random, 2,634 insts) | 222 seq | 0 |
| CSR legality base 0..4095 x priv5 x {R,W,RW} | 61,440 | 0 |
| CSR targeted profiles (TVM/VTVM/FS/VS/misa/seed/...) | 54,243 | 0 |
| CSR value (136 live CSRs x 10 values) | 1,360 | 0 |
| Pillar 1a pruned vs upstream, P2 config | 28 programs, 143,753 trace lines | 0 |
| Decode differential | 165,536 words x 3 combos | 0 |

Comparison exact on kind/cause/tval/tval2/excinst/gva/next-PC/
priv, register writes, memory-write byte effects, final
architectural state. Classified residuals are upstream
csr_write tracing callbacks (final state is the stronger
criterion) and the FS-dirty owner obligation.

Model gates: cargo test 50 passed / 1 ignored, 0 warnings;
Ratchet driver exit 0 incl. generated code; regen
byte-identity pass; Sail typecheck pass.

Bugs caught by gates, fixed at source: invalid config
(Ziccamoc), backend sign_extend width (cause-CSR legalization),
stale enables after misa write (rederive_enables), platform
pending mask leaking MSIP into mip. Earlier core stage also
fixed signed-compare/signed() widths, full-width subrange
mask, unknown-extension enables collapse (now lint error).

Pyisa secondary: 2,472 P2 vectors, 892 divergences classified,
genuine 0 — noncanonical encodings 405, non-RV64 combo 228,
CSR numbering 144, misaligned-AMO fault policy 91, hinval
stub and naming items. Ledger in
tools/phased-difftest/divergence_report.md.

## Measurements

| item | P1 | P2 |
|---|---|---|
| phased Sail | 883 lines | 2,066 lines |
| backend OCaml | 973 | 2,307 (register functionalization, enables 152-field ExtSet cur/hs, scattered dispatch, config-pin table) |
| generated Rust | 11,924 lines formatted | 11,936 long lines, 1.41 MB, 422 functions (unformatted; rustfmt pass dropped, minutes-scale on dispatch) |
| harness | difftest P1 | +3,719 lines (drive_p2.cpp, run_p2.py, isa_p2_harness.rs) |
| build | ~62 s incremental | ~85 s incremental lib, cargo test ~1m24 |

Build time remains the main price; own-crate split for
generated code still undecided and now more pressing before
FP/vector growth.

## Re-priced remaining (estimates)

| phase | was | re-priced | basis |
|---|---|---|---|
| P3 FP SoftFloat | 2-4 wks | 2-4 wks | unchanged; CSR fflags/frm views already functionalized |
| P4 vector + 122 boundary | 2.5-4 | 2.5-4 | register functionalization reusable; variable-width lowering unproven |
| P5 fringe + CI | 1-2 | 1-2 | mnret/Zcmp/Zcmt/sinval already partly settled; Zvbc/Zvbb decision |
| total | 7-12.5 | 5.5-10 wks | P2 landed inside 1.5-2.5 wk envelope |

## Risks and unverified

- Execute-only stepping both sides: no fetch, interrupt
  dispatch, triggers, minstret increment. G-stage random
  sequences and random CSR value fuzz not run; directed
  Sv39/G-stage + seeded sequences are the claimed coverage.
- SysState owner burden: enables.cur derivation, platform
  pending, seed entropy per call; sys_state_zero is a starting
  point, not reset state. CL consumption must stamp snapshot
  at execute (serialize-after coherence).
- Helper reading only misa would rebuild from Enables instead
  of snapshot; none observed, not proven absent. Stateful-call
  argument evaluation order observed pure, not proven.
- Config-pin table baked from JSON (457 leaves); config
  changes require updating it + regen.
- envcfg CBIE=2 reserved: upstream internal_error, excluded;
  phased treats as flush.
- Generated file unformatted long lines; compile time grows.

## Recommendation

Continue into P3 (FP). CSR — the priced hard core — landed
with zero semantic duplication and exact 115k-cell legality
matrix; effect-replay precursor for pillar-2 cosim exists.

Open decisions: (1) generated code own crate vs lib module
(build time; decide before P3/P4 growth); (2) Zvbc/Zvbb
admission (P5); (3) commit P2 in slices + push, as P0+P1.
