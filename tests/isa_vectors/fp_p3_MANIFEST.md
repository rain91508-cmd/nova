# P3 FP corpus — manifest (stream C)

Status: corpus + oracle expected outcomes complete; phased replay
harness adapted to the landed stream-A API (no frm operand,
`{result_0, flags, delta}`; see `tests/isa_p3_harness.rs` header)
and run unconditionally at P3 integration. Nothing here is ground truth by construction:
every expected outcome was produced by the **original upstream Sail
execute** (pillar 1), unrefactored, under
`sail/config/nova_rv64_v128_e64.json` (F, D, Zfh, Zfa on — so H and
the Zfa forms fli/fround/froundnx/fminm/fmaxm/fleq/fltq/fcvtmod are
in scope; fmvh.x.d/fmvp.d.x are RV32-only and trap illegal on RV64).

## Oracle method

`gen_fp_p3.py` (this directory) builds one drive_p2 job per vector
(`tools/phased-difftest/drive_p2.cpp` protocol: reset, inject
priv/mstatus/vsstatus/misa/fcsr + f1-f3/x1-x2 sources, dest f4/x4
sentinel, execute-only step) and records dest writeback, final
fflags (from the fcsr CSR-write callback), or trap cause. The
driver binary must be built against the original upstream tree
(`tools/phased-difftest/build_p2.sh` with SAIL_SRC/SAIL_BUILD/
SAIL_RUNTIME_INCLUDE pointing upstream, never at `sail/`).
Sequences use the same protocol multi-instruction and record
per-step kind/cause/writes plus final fcsr/mstatus/x/f/mem-writes.

Encoding provenance: canonical base word per class from the pyisa
compute vectors, register fields rewritten to corpus convention,
rs2 canonicalized where the pyisa capture mutated it past Sail
encdec (fmv.x.w/h, fclass), fcvtmod rm fixed to 001. Two encoding
bugs were caught by trap audit during generation (FMA rs2 field,
fmvh rs2=1) and fixed in the generator; directed traps are now
exactly the RV32-only forms.

## Files and counts (seed 20261222)

| file | vectors | traps | bytes |
|---|---:|---:|---:|
| fp_p3_directed.jsonl | 17,763 | 45 | 2,007,200 |
| fp_p3_random.jsonl | 25,152 | 128 | 2,658,958 |
| fp_p3_gates.jsonl | 1,446 | 794 | 156,995 |
| fp_p3_seq.jsonl | 208 seq / 3,222 insts | 3 illegal steps | 571,271 |
| fp_p3_pyisa.jsonl | 2,736 classified | — | 33,948 |
| gen_fp_p3.py | generator + oracle + classifier | | 52,816 |

114 classes (7 FPU categories): FPU_RR 34, FPU_FLOAT_TO_INT 20,
FPU_RI 15, FPU_INT_TO_FLOAT 15, FPU_COMPARE 15, FPU_FMA 12,
FPU_FLI 3. Directed by kind: arith 3,920, cmp 1,550, fma 2,044,
fcvt_fi 2,492, fcvt_ff 1,696, fcvt_if 1,200, fround 1,456,
minmax 1,240, sgnj 930, sqrt 713, fmv_xi 172, fclass 131,
fli 99 (all 32 indices x 3 formats), fmv_ix 72, fcvtmod 44,
fmvp 4. Random per class: 256 (arith/fma/cmp/sqrt/fcvt*),
192 (minmax/sgnj/fround), 128 (fclass/fmv), 0 (fli exhaustive,
fmvp trap-only). Directed traps = fmvh_x_d 41 + fmvp_d_x 4;
random traps = fmvh_x_d 128.

Directed coverage: qNaN payloads (canonical/max/+1/negative),
sNaN (payload 1/max/negative, each operand position), ±inf, ±0,
subnormal min/2/3/half/max, min/max normal-finite, improper
NaN-boxes for H/S (472 rows), rounding ties at 1.0 and overflow
tie (maxfin + half-ulp), above/below-tie sticky, cancellation to
exact/subnormal, underflow tininess (subnormal tie, below-tie),
div/sqrt specials (0/0, inf/inf, x/±0, negative sqrt), FMA exact
cancellation / overflow-intermediate-exact-final / inf*0 /
inf-inf, conversion saturation + NaN + ±2^31/2^32/2^63/2^64
boundaries + .5 ties, fcvtmod fractional/huge/NaN, fclass all
classes, fli all indices. All rm 0-4 on boundary cases, rm=7 DYN
x frm 0-4 (315 rows), preset-fflags accrual rows, frm-ignored
rows for non-rm ops. Gates: FS=0/1/2/3 x U/S/M for every class,
priv x FS x vsstatus.FS matrix for 9 representative classes
(virtual FS traps illegal cause 2 in this injection, medeleg/
hedeleg=0), misa F/D cleared, rm=5/6, frm=5/6/7 with DYN (trap)
and static rm (retire).

Random: biased bit patterns — exponent uniform / boundary /
near-1.0 / near-emin-emax, fraction uniform / edge / sparse /
dense, 8% improper NaN-box, rm random with 15% DYN+frm.

Sequences: 8 directed (fflags accrual + fflags/frm/fcsr CSR
views, FS-off trap + mstatus restore, FP ld/st all widths +
NaN-box through memory, cvt/cmp/class/sgnj/minmax chain,
fli/fround/fcvtmod, reserved-frm DYN trap, virtual FS gate) +
200 seeded random (8-24 insts: FP ops, fcsr CSR ops, FP ld/st).

## Pyisa secondary classification

All 2,736 pyisa FPU vectors driven through upstream as-encoded:
agree 2,241 + agree@rv32 258; pyisa IllegalInstFault agreeing
with upstream trap 150 (reserved rm); remaining divergences all
classified, none unexplained: result_diff + nan_box_input 7 and
+ rm_source + nan_box_input 5 (pyisa src_val garbage above the
NaN-box, which upstream reads as canonical NaN), pyisa Python
packing exception vs upstream retire 27 (boxed S operand), and
RV32-only fmvh/fmvp upstream-trap@rv32 48. Per-class verdicts + examples in
fp_p3_pyisa.jsonl. Sail wins; these are ledgered, not failures.

## SoftFloat / TestFloat availability (checked 2026-12-22)

- Berkeley SoftFloat 3 source present locally (plus spike copy and the upstream Sail
  build's `libsoftfloat.a` — the oracle already executes through
  it via Sail's riscv_f* externs). `sail/dependencies/softfloat/`
  is only the FetchContent CMake shim (pinned afdc157e).
- TestFloat source present locally but no built testfloat
  binary found. Not needed for pillar 1; available as a third
  oracle for the exact-arithmetic core if A wants TestFloat-style
  directed rounding vectors beyond this corpus.

## Rerun

    # build oracle driver against ORIGINAL upstream (see README)
    tools/phased-difftest/build_p2.sh /tmp/drive_p2   # env per README
    python3 tests/isa_vectors/gen_fp_p3.py --drive /tmp/drive_p2
    python3 tests/isa_vectors/gen_fp_p3.py --drive /tmp/drive_p2 --check
    # corpus self-check + phased replay
    cargo test --test isa_p3_harness -- --nocapture

Full regeneration measured ~76 s (44,361 single-vector jobs at
~1.1 ms reset+execute each, plus seq/pyisa). Harness replay is
44k compute calls + 208 sequences: seconds-scale once compiled
(lib build dominates, as in P2).

Decode differential is unchanged by this stream; re-run as in
P1/P2: `cargo test --test isa_decode -- --nocapture`
(165,536 words x 3 combos). Coordinator note: when FP categories
are admitted, isa_decode's admitted/non-admitted classification
for the 114 FPU classes flips — expect its counts to move, genuine
mismatches must stay 0.
