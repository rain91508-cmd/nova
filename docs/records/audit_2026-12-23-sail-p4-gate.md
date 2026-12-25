---
kind: audit
date: 2026-12-23
topic: sail-p4-gate
queue-id: none
blocks: []
supersedes: []
---

# Sail route P4-lite gate report (vector interface stubs)

Status: P4-lite complete, all gates green, uncommitted for
review. HEAD 519422f (P3). This is the interface-only first
slice of P4: no vector semantics land here.

## User rulings (quoted)

- Vector = integration-compatible interfaces, bodies
  assert-fail.
- Sail phased partition + decode partition in, semantics out.
- No pyisa comparison for vector.
- "Partition phased vector per-register (uop split LMUL>1)":
  Sail execute does whole-group (no uop split); the Nova
  phased partition is on top, one destination register chunk
  (VLEN=128) per uop.

## Census and decode partition

89 Sail vector constructors (`vext_*_insts.sail`), 324 op
forms, 327 funct-expanded tags. Tags expand inner funct/op
matches; memory nf/width do not enter the tag (nf and EEW
ride `Decoded.nf`/`mem_size`). One refinement of the brief's
"mop not in tag": indexed ordered vs unordered are distinct
op forms (vluxei/vloxei, vsuxei/vsoxei), so `indexed_mop`
splits those two constructors — without it the census is 325,
not 327. The mop class proper (unit/strided/indexed) is
already separated by constructor. Segment vs non-segment
(vle vs vlseg) is nf, not tag. Whole-register count is
nf/imm, not tag.

Five categories, assignment by destination/effect class:

| category | tags | assignment |
|---|---|---|
| CatVecCompute | 307 | arith/FP/mask/red/permute/move/group-move (incl. vmv.s.x, vfmv.s.f, vmv<nr>r.v) |
| CatVecExtract | 4 | scalar-dest: vmv.x.s, vfmv.f.s, vcpop.m, vfirst.m |
| CatVecLoad | 7 | unit/strided/indexed segment, fault-first, whole-register, vlm.v |
| CatVecStore | 6 | unit/strided/indexed segment, whole-register, vsm.v |
| CatVecConfig | 3 | vsetvli, vsetivli, vsetvl |

Decode admission rises 383 -> 710 (DECODE metadata classes
710; the 919-class universe counts pyisa classes, vector is
not compared against it). `Decoded` gains `vm: bool` and
`nf: bits(8)`: vm is the encoding mask bit where one exists,
else its fixed encoding value (merge/carry-mask forms false;
move/mask-logical/whole-register true; true for non-vector);
nf is the field count 1..8 for vector memory forms (1 for
vlm/vsm), 0 = not a vector memory form. Slot convention:
rs1 = vs1/x-rs1/fs1 (0 for imm forms; vsetivli uimm rides
rs1 raw), rs2 = vs2 (stride x-register for strided segment
forms, rs2 for vsetvl), rd = vd/x-rd/f-rd, rs3 = vs3 for
stores else 0. imm: simm5 sign-extended, uimm5
zero-extended, vset zimm raw (11-bit vsetvli, 10-bit
vsetivli), nreg for vmv<nr>r.v, else 0. mem_size is EEW
bytes for vector memory forms (1 for vlm/vsm; 0 for vsre,
which has no EEW field, and non-memory forms).

Decode is SEW-faithful: encdec guards read `enables.sew`, so
the owner stamps `enables.sew` from the current vtype before
`decode_snapshot`; the `decode()` wrapper keeps the
nova_enables sew=64 default (documented in mod.rs and the
Sail decode helpers). Zvbb/Zvbc/Zvk vector crypto is pruned
from the model/config, so those encodings decode illegal,
not admitted — no tags exist for them.

## Interface design (per-register uop)

Phased compute unit = one destination register chunk
(VLEN=128, ELEN=64). `VecComputeOperands` carries vs1/vs2/
vs3/mask/old_vd/acc chunks (bits(128) each; never
bits(1024)), scalar/fscalar/imm bits(64), uop_idx,
elem_lo/elem_hi ([lo,hi) already intersected with
[vstart, vl) by dispatch; compute trusts it), vm, nf, word.
Result: result chunk + flags bits(8) + SysState delta
(vl/vtype/vstart/vcsr already in SysState; config also
returns new_vl/new_vtype for commit-ordered update).
Extract reuses the compute bundle (`VecExtractOperands`
alias) and returns a scalar result_0. Memory is two-phase:
`compute_vec_load/store` return per-uop effects with up to
16 element addresses/data slots (VLEN/EEW8), field, uop_idx,
elem range, mask/old_vd chunks, misaligned flag, and the
partial-progress contract `fault_elem`/`vstart_restart`
(on a fault at element e the owner records
vstart_restart = e, architecturally vstart; elements below
e are complete); `vec_load_result` owns completion.

Consumer compatibility evidence (gem5-side shape): VLEN=128
chunks match the 128-bit VecValue; mask is the v0 chunk for
the uop range and old_vd is the side value tail/mask policy
reads; vl/vtype commit order is served by the config
result + delta; the vec-LSU list-walker shape
(eff_addrs/elem_size/store_data/old_vd) maps onto
VecMemEffect/VecStoreEffect addrs/elem_size/data/old_vd.

EMUL mapping (uop_idx = destination chunk index):
elementwise EMUL=LMUL, source chunk = uop_idx; widening
dest EMUL=2*LMUL, source chunk = uop_idx/2 with half select
uop_idx%2; narrowing source EMUL=2*LMUL, widened source
chunk = uop_idx; extension (vzext/vsext) source
EMUL=LMUL/2, source chunk = uop_idx/2; fractional LMUL<1
single uop, elements in the low part; mask-dest LMUL=1
single uop; reductions accumulator-threaded (below).

Group legality boundary: register-group alignment, overlap
rules, illegal-vstart policy and reserved encodings are
checked once at decode/dispatch partition, not per-uop.
`vec_uop_plan(tag, vtype, vl, vstart, nf) -> VecUopPlan
{ uop_count, elems_per_uop, split_kind }` is real (not a
stub): it depends only on tag class + vtype fields
(vill/vsew/vlmul decoded from vtype bits) and returns
`Err(Fault::IllegalInst)` for snapshot incoherence (vill
except config/whole-register, reserved vsew/vlmul, vl above
VLMAX, widening/narrowing past EMUL=8 or SEW=64, segment/
whole-register nf outside 1..8, nonzero vstart for the
mandatory-trap classes). Alignment/overlap/configurable
arithmetic-vstart policy need register numbers/config the
helper does not take and stay dispatch checks.

## Splitability classification

| class group | split kind | interface |
|---|---|---|
| elementwise ALU/FP, widening, narrowing, extension, FMA, compare-to-mask input forms, moves | SplitClean (294 compute tags via compute_vec_compute) | chunk bundle |
| reductions (int/FP, widening red.) 16 | SplitAccumulator | chunk bundle + acc in/out; final uop writes vd |
| permute/gather/slide/compress 13 | SplitWholeGroup | VecComputeGroupOperands (whole groups vector(8,bits(128)), old_vd chunk), compute_vec_group |
| mask-dest (compare, carry-out, mask logical, mask-prefix) 46 of the 307 | SplitNoSplit | chunk bundle, elems_per_uop = vl |
| extract 4, config 3, vlm/vsm | SplitNoSplit | extract/config bundles |
| segment/unit/strided/indexed load/store 9 | SplitClean | uop per (field, chunk), uop_idx = field*dest_regs+chunk, field in bundle |
| whole-register load/store/move | SplitClean | per-register, nf = nreg, vl/vtype ignored |
| vector crypto (Zvbb/Zvbc/Zvk) | n/a | pruned/illegal, no tags |

Whole-group reason: gather/slide/compress sources cross
chunk boundaries, so a per-register source chunk cannot
name the input elements; the exception bundle carries whole
groups instead of a second uop indexing scheme.

## Skeletons and backend

`compute_vec_compute` (294 classes), `compute_vec_group`
(13), `compute_vec_extract` (4), `compute_vec_load` (7),
`vec_load_result` (7), `compute_vec_store` (6),
`compute_vec_config` (3): bodies are
`internal_error(__FILE__, __LINE__, "vector not implemented:
<CATEGORY>")`. The sail-rust backend now threads a literal
internal_error message into the generated `panic!` (escaped
for Rust; non-literal concatenated messages keep the
generic "sail internal_error" text), so a dispatch into a
stub names its category. No other backend change. Regen
ENTRIES gain the eight vector entries (seven stubs +
vec_uop_plan).

## Gates

| gate | result |
|---|---|
| Sail typecheck + regen | pass, 4m26; generated 13,455 lines / 1,586,874 B (P3: 12,817 / 1,518,246; +638 lines, +68,628 B) |
| check-regen byte-identity | pass, 5m07 |
| cargo test | 76 passed / 1 ignored, 0 warnings (lib 12, storage 42, isa_compute 5, isa_decode 2, isa_p2_harness 1, isa_p3_harness 3, isa_vector 11) |
| Ratchet driver | exit 0 (release check, 1m18) |
| Directed decode (tests/isa_vector.rs) | per-category representatives x funct x vm x SEW {8,16,32,64}, memory nf/width/mop, vset forms: tag/category/status/vm/nf/regs/mem_size asserted |
| Random decode differential vs encdec_backwards | 120,000 words (3 vector opcode spaces x SEW sweep): admitted 66,163 (vector 36,003 + scalar FP load/store sharing the opcodes 30,160), illegal 53,837, 0 mismatches |
| Assert-fires | 7 should_panic tests (one per stub clause incl. vec_load_result), expected substring "vector not implemented: <CATEGORY>" |
| Integration dispatch proof | decode vadd.vv at SEW=32, vec_uop_plan, bundle from Decoded fields, dispatch reaches VEC_COMPUTE stub panic |
| Uop plan table | LMUL {1,2,4,8} x SEW {8,16,32,64} at vl=VLMAX for clean/reduction/gather/segment-load/mask/vsetvl, fractional LMUL, widening, vstart>0 (plan unchanged; reduction faults), vill/reserved/vl>VLMAX/nf=0 faults, whole-register vill-ignored |
| Existing decode differential | genuine 0; vector admissions exempted and counted 1,638 per combo x 3 |


## Explicitly non-functional / unverified

- Every vector compute body is an assert-fail skeleton:
  calling one panics. No vector semantics, legality beyond
  decode + uop plan, or trap behavior is implemented or
  verified. Decode and vec_uop_plan are the only real
  vector code.
- The memory effect shape (16-slot addrs/data,
  fault_elem/vstart_restart) is provisional until the full
  P4 memory bodies and the LSQ consumer pin it.
- flags bits(8) layout (fflags/vxrm accrual) is owned by
  the full P4 bodies; the field exists so the shape does
  not change.
- vec_uop_plan elems_per_uop for memory uops is the
  SEW-element chunk span; EEW scaling of elem_lo/elem_hi is
  dispatch work. Plan legality is snapshot coherence only
  (above).
- No pyisa comparison for vector (ruling); the existing
  decode differential exempts vector admissions and counts
  them (1,638 per combo rows).

## What full P4 replaces

Clause bodies only: the seven stub bodies, plus dispatch
legality (alignment/overlap/vstart policy) on the owner
side. Tags, categories, Decoded vm/nf, bundle/effect
shapes, vec_uop_plan and the decode partition are the
contract full P4 fills in; the memory effect shape is the
one provisional-flagged piece. Verification then follows
the standing pillars (phased vs original Sail execute,
grouped back to whole-register results for comparison;
owner cosim), with the uop split itself differentially
checked by reassembling uop results against execute.

## Re-priced remaining (estimates)

| phase | was | re-priced | basis |
|---|---|---|---|
| P4 vector semantics (bodies + dispatch legality + differential) | 2.5-4 wks (with 122 boundary) | 2-3.5 wks | partition/decode/plan landed here; bodies are the bulk (327 tags, FP vector reuses the 54-val SoftFloat subset, no new runtime entry points); memory effect shape provisional |
| P5 fringe + CI | 1-2 wks | 1-2 wks | unchanged: Zcmp/Zcmt absent from Sail (cm.jt/cm.jalt Uncovered), mnret Uncovered, Zcf four forms Uncovered, Zvbc/Zvbb admission decision, BF16 if Zfbfmin admitted |
| total | 3.5-6 wks | 3-5.5 wks | P4-lite interface slice landed inside the P4 envelope |
