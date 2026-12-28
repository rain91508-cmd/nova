//! P4-lite vector interface stubs: decode partition (336 tags,
//! 5 categories), assert-fail compute skeletons, per-register
//! uop plan. No vector semantics and no pyisa comparison (user
//! ruling); legality oracle is Sail encdec itself, reached via
//! `encdec_backwards` in the generated module.

use nova::isa::gen::phased::pure::{encdec_backwards, Instruction};
use nova::isa::pure::*;
use nova::isa::runtime::sys_state_zero;

const OP_V: u32 = 0b1010111;
const OP_LOAD: u32 = 0b0000111;
const OP_STORE: u32 = 0b0100111;

fn enables_sew(sew: i128) -> Enables {
    let mut e = nova_enables(1, true);
    e.sew = sew;
    e
}
fn dec(word: u32, sew: i128) -> Decoded {
    decode_snapshot(word, 1, true, enables_sew(sew))
}
/// OP-V arith word: funct6, vm, vs2/rs2-field, vs1/rs1/imm-field,
/// funct3, vd/rd-field.
fn arith(f6: u32, vm: u32, f2: u32, f1: u32, f3: u32, fd: u32) -> u32 {
    (f6 << 26) | (vm << 25) | (f2 << 20) | (f1 << 15) | (f3 << 12)
        | (fd << 7) | OP_V
}
/// Vector memory word: nf-1, mop, vm, rs2/vs2/lumop field, rs1,
/// width, vd/vs3, opcode.
fn mem(nf: u32, mop: u32, vm: u32, f2: u32, rs1: u32, width: u32,
       fd: u32, op: u32) -> u32 {
    ((nf - 1) << 29) | (mop << 26) | (vm << 25) | (f2 << 20)
        | (rs1 << 15) | (width << 12) | (fd << 7) | op
}
const W8: u32 = 0b000;
const W16: u32 = 0b101;
const W32: u32 = 0b110;
const W64: u32 = 0b111;

#[test]
fn vec_decode_directed() {
    // Compute: vadd.vv / .vx / .vi across vm and SEW.
    for sew in [8, 16, 32, 64] {
        for vm in [0, 1] {
            let d = dec(arith(0b000000, vm, 3, 4, 0b000, 5), sew);
            assert_eq!(d.status, DecodeStatus::DecodeAdmitted);
            assert_eq!(d.tag, Tag::TagVaddVv);
            assert_eq!(d.category, Category::CatVecCompute);
            assert_eq!(d.vm, vm == 1);
            assert_eq!(d.nf, 0);
            assert_eq!((d.rs1, d.rs2, d.rd, d.rs3), (4, 3, 5, 0));
            assert_eq!(d.mem_size, 0);
        }
    }
    let d = dec(arith(0b000000, 1, 3, 10, 0b100, 5), 32); // vadd.vx
    assert_eq!(d.tag, Tag::TagVaddVx);
    assert_eq!((d.rs1, d.rs2, d.rd), (10, 3, 5));
    let d = dec(arith(0b000000, 0, 3, 0b11101, 0b011, 5), 32); // vadd.vi -3
    assert_eq!(d.tag, Tag::TagVaddVi);
    assert_eq!(d.imm, (-3i64) as u64);
    assert!(!d.vm);
    // Widening vwadd.vv: SEW<=32 admitted, SEW=64 illegal.
    let w = arith(0b110001, 1, 3, 4, 0b010, 6);
    assert_eq!(dec(w, 32).tag, Tag::TagVwaddVv);
    assert_eq!(dec(w, 64).status, DecodeStatus::DecodeIllegal);
    // FP vfadd.vv: SEW 16 (Zvfh) / 32 (Zve32f) / 64 (Zve64d)
    // admitted, SEW=8 illegal.
    let w = arith(0b000000, 1, 3, 4, 0b001, 5);
    assert_eq!(dec(w, 16).tag, Tag::TagVfaddVv);
    assert_eq!(dec(w, 32).tag, Tag::TagVfaddVv);
    assert_eq!(dec(w, 64).tag, Tag::TagVfaddVv);
    assert_eq!(dec(w, 8).status, DecodeStatus::DecodeIllegal);
    // vmerge.vvm stamps vm=false; vmv.v.v stamps vm=true.
    let d = dec(arith(0b010111, 0, 3, 4, 0b000, 5), 32);
    assert_eq!(d.tag, Tag::TagVmergeVvm);
    assert!(!d.vm);
    let d = dec(arith(0b010111, 1, 0, 4, 0b000, 5), 32);
    assert_eq!(d.tag, Tag::TagVmvVv);
    assert!(d.vm && d.rs1 == 4 && d.rs2 == 0);
    // vredsum.vs (accumulator class) and vrgather.vv (whole-group).
    assert_eq!(dec(arith(0b000000, 1, 3, 4, 0b010, 5), 32).tag,
               Tag::TagVredsumVs);
    assert_eq!(dec(arith(0b001100, 1, 3, 4, 0b000, 5), 32).tag,
               Tag::TagVrgatherVv);
    // vmv<nr>r.v: imm = nreg (unary field 00111 -> 8), nf stays 0 at decode.
    let d = dec(arith(0b100111, 1, 3, 0b00111, 0b011, 8), 32);
    assert_eq!(d.tag, Tag::TagVmvNrV);
    assert_eq!(d.imm, 8);
    assert_eq!((d.rs2, d.rd), (3, 8));

    // Extract: vmv.x.s, vfmv.f.s, vcpop.m, vfirst.m.
    let d = dec(arith(0b010000, 1, 3, 0, 0b010, 10), 32);
    assert_eq!(d.tag, Tag::TagVmvXs);
    assert_eq!(d.category, Category::CatVecExtract);
    assert_eq!((d.rs2, d.rd), (3, 10));
    let d = dec(arith(0b010000, 1, 3, 0, 0b001, 10), 32);
    assert_eq!(d.tag, Tag::TagVfmvFs);
    let d = dec(arith(0b010000, 0, 3, 0b10000, 0b010, 10), 32);
    assert_eq!(d.tag, Tag::TagVcpopM);
    assert!(!d.vm);
    let d = dec(arith(0b010000, 1, 3, 0b10001, 0b010, 10), 32);
    assert_eq!(d.tag, Tag::TagVfirstM);

    // Load: vle32 (nf=1), vlseg3e16, vlsegff, strided, indexed
    // unordered/ordered, whole-register, mask load.
    let d = dec(mem(1, 0, 1, 0, 10, W32, 5, OP_LOAD), 32);
    assert_eq!(d.tag, Tag::TagVlseg);
    assert_eq!(d.category, Category::CatVecLoad);
    assert_eq!((d.nf, d.mem_size, d.rs1, d.rd), (1, 4, 10, 5));
    let d = dec(mem(3, 0, 0, 0, 10, W16, 6, OP_LOAD), 32);
    assert_eq!((d.tag, d.nf, d.mem_size, d.vm), (Tag::TagVlseg, 3, 2, false));
    let d = dec(mem(2, 0, 1, 0b10000, 10, W8, 6, OP_LOAD), 32);
    assert_eq!((d.tag, d.nf, d.mem_size), (Tag::TagVlsegff, 2, 1));
    let d = dec(mem(2, 0b10, 1, 11, 10, W64, 6, OP_LOAD), 32);
    assert_eq!(d.tag, Tag::TagVlsseg);
    assert_eq!((d.rs1, d.rs2, d.mem_size), (10, 11, 8)); // rs2 = stride reg
    let d = dec(mem(1, 0b01, 1, 3, 10, W32, 6, OP_LOAD), 32);
    assert_eq!(d.tag, Tag::TagVluxseg);
    assert_eq!(d.rs2, 3); // index vs2
    let d = dec(mem(4, 0b11, 0, 3, 10, W16, 8, OP_LOAD), 32);
    assert_eq!((d.tag, d.nf), (Tag::TagVloxseg, 4));
    let d = dec(mem(4, 0, 1, 0b01000, 10, W8, 8, OP_LOAD), 32);
    assert_eq!((d.tag, d.nf, d.mem_size), (Tag::TagVlre, 4, 1));
    let d = dec(mem(1, 0, 1, 0b01011, 10, W8, 5, OP_LOAD), 32);
    assert_eq!((d.tag, d.nf, d.mem_size), (Tag::TagVlm, 1, 1));

    // Store: vse16, vsseg2, strided, indexed, whole-reg, mask.
    let d = dec(mem(1, 0, 1, 0, 10, W16, 5, OP_STORE), 32);
    assert_eq!(d.tag, Tag::TagVsseg);
    assert_eq!(d.category, Category::CatVecStore);
    assert_eq!((d.rs1, d.rd, d.rs3, d.mem_size), (10, 0, 5, 2));
    let d = dec(mem(2, 0b10, 0, 11, 10, W32, 6, OP_STORE), 32);
    assert_eq!((d.tag, d.rs2, d.rs3, d.vm), (Tag::TagVssseg, 11, 6, false));
    let d = dec(mem(1, 0b01, 1, 3, 10, W32, 6, OP_STORE), 32);
    assert_eq!(d.tag, Tag::TagVsuxseg);
    let d = dec(mem(1, 0b11, 1, 3, 10, W32, 6, OP_STORE), 32);
    assert_eq!(d.tag, Tag::TagVsoxseg);
    let d = dec(mem(8, 0, 1, 0b01000, 10, W8, 8, OP_STORE), 32);
    assert_eq!((d.tag, d.nf, d.mem_size, d.rs3), (Tag::TagVsre, 8, 0, 8));
    let d = dec(mem(1, 0, 1, 0b01011, 10, W8, 5, OP_STORE), 32);
    assert_eq!((d.tag, d.nf, d.mem_size, d.rs3), (Tag::TagVsm, 1, 1, 5));

    // Config: vsetvli (imm = raw zimm11), vsetivli (imm = raw
    // zimm10, rs1 = uimm), vsetvl.
    let zimm = (2 << 3) | 1; // sew code 2, lmul code 1 in low bits
    let w = (zimm << 20) | (10 << 15) | (0b111 << 12) | (11 << 7) | OP_V;
    let d = dec(w, 64);
    assert_eq!(d.tag, Tag::TagVsetvli);
    assert_eq!(d.category, Category::CatVecConfig);
    assert_eq!((d.imm, d.rs1, d.rd), (zimm as u64, 10, 11));
    let w = (0b11 << 30) | (zimm << 20) | (7 << 15) | (0b111 << 12)
        | (11 << 7) | OP_V;
    let d = dec(w, 64);
    assert_eq!(d.tag, Tag::TagVsetivli);
    assert_eq!((d.imm, d.rs1, d.rd), (zimm as u64, 7, 11));
    let w = (0b1000000 << 25) | (12 << 20) | (10 << 15) | (0b111 << 12)
        | (11 << 7) | OP_V;
    let d = dec(w, 64);
    assert_eq!(d.tag, Tag::TagVsetvl);
    assert_eq!((d.rs1, d.rs2, d.rd), (10, 12, 11));
}

fn is_vec_category(c: Category) -> bool {
    matches!(c, Category::CatVecCompute | Category::CatVecExtract
             | Category::CatVecLoad | Category::CatVecStore
             | Category::CatVecConfig)
}

#[test]
fn vec_decode_random_vs_encdec() {
    // Random words in the three vector opcode spaces, SEW sweep:
    // encdec ILLEGAL <=> DecodeIllegal; a vector constructor <=>
    // Admitted with a vector category. (Non-vector constructors
    // cannot appear in these opcode spaces except scalar FP /
    // CSR-adjacent encodings sharing OP-V funct3=111 space is
    // vset only; any admitted non-vector tag is a failure.)
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let (mut checked, mut admitted, mut illegal, mut scalar_fp) =
        (0usize, 0usize, 0usize, 0usize);
    for sew in [8, 16, 32, 64] {
        let e = enables_sew(sew);
        for _ in 0..30_000 {
            let op = [OP_V, OP_LOAD, OP_STORE][(next() % 3) as usize];
            let word = ((next() as u32) & !0x7f) | op;
            let inst = encdec_backwards(word, e);
            let d = decode_snapshot(word, 1, true, e);
            checked += 1;
            match inst {
                Instruction::ILLEGAL { .. } => {
                    illegal += 1;
                    assert_eq!(d.status, DecodeStatus::DecodeIllegal,
                               "word {word:#010x} sew {sew}");
                }
                _ => {
                    admitted += 1;
                    assert_eq!(d.status, DecodeStatus::DecodeAdmitted,
                               "word {word:#010x} sew {sew} tag {:?}",
                               d.tag);
                    if is_vec_category(d.category) {
                        // vector constructor admitted as vector
                    } else {
                        scalar_fp += 1;
                        assert!(matches!(d.category,
                                         Category::CatLsuFloatLoad
                                         | Category::CatLsuFloatStore),
                                "word {word:#010x} sew {sew} cat {:?}",
                                d.category);
                    }
                    assert_ne!(d.tag, Tag::TagUnknown);
                }
            }
        }
    }
    println!("vec random differential: checked={checked} \
              admitted={admitted} illegal={illegal} \
              scalar_fp={scalar_fp}");
    assert!(admitted > 10_000 && illegal > 10_000);
}

fn ctx() -> SysState {
    sys_state_zero(nova_enables(1, true), Priv::PrivM)
}
fn compute_ops() -> VecComputeOperands {
    VecComputeOperands {
        vs1: 0, vs2: 0, vs3: 0, mask: u128::MAX, old_vd: 0, acc: 0,
        scalar: 0, fscalar: 0, imm: 0, uop_idx: 0, elem_lo: 0,
        elem_hi: 4, vm: true, nf: 0, word: 0,
    }
}

#[test]
#[should_panic(expected = "vector not implemented: VEC_COMPUTE")]
fn vec_compute_stub_panics() {
    let mut c = ctx();
    c.mstatus.bits = 0x200; // mstatus.VS = Initial
    c.vtype.bits = 0x10; // e32, m1
    c.vl = 4;
    let _ = compute_vec_compute(Tag::TagVandnVv, compute_ops(), c);
}

#[test]
#[should_panic(expected = "vector not implemented: VEC_COMPUTE_GROUP")]
fn vec_group_stub_panics() {
    let ops = VecComputeGroupOperands {
        vs1: [0; 8], vs2: [0; 8], vs3: [0; 8], mask: u128::MAX,
        old_vd: 0, acc: 0, scalar: 0, fscalar: 0, imm: 0, uop_idx: 0,
        elem_lo: 0, elem_hi: 4, vm: true, nf: 0, word: 0,
    };
    let _ = compute_vec_group(Tag::TagVrgatherVv, ops, ctx());
}

#[test]
fn vec_extract_vfmv_fs_boxes_f32() {
    let mut c = ctx();
    c.mstatus.bits = 0x2200; // FS=Initial, VS=Initial
    c.vtype.bits = 0x10;     // SEW=32, LMUL=1
    c.vl = 4;
    let mut ops = compute_ops();
    ops.vs2 = 0x3f80_0000u128; // 1.0f32 in elem 0
    let out = compute_vec_extract(Tag::TagVfmvFs, ops, c).expect("vfmv.f.s ok");
    assert_eq!(out.result_0, 0xffff_ffff_3f80_0000u64);
}

#[test]
fn vec_load_unit_stride_e32_computes_addrs() {
    let mut c = ctx();
    c.mstatus.bits = 0x200;
    c.vtype.bits = 0x10; // e32, m1
    c.vl = 4;
    let ops = VecLoadOperands {
        base: 0x1000, stride: 0, index: 0, mask: u128::MAX, old_vd: 0,
        uop_idx: 0, elem_lo: 0, elem_hi: 4, field: 0, imm: 0,
        vm: true, nf: 1, eew: 4, word: 1 << 7,
    };
    let eff = compute_vec_load(Tag::TagVlseg, ops, c).expect("vle32 ok");
    assert_eq!(eff.count, 4);
    assert_eq!(eff.elem_size, 4);
    assert_eq!(eff.addrs[0], 0x1000);
    assert_eq!(eff.addrs[3], 0x100C);
}

#[test]
fn vec_load_result_packs_e32_elements() {
    let mut c = ctx();
    c.mstatus.bits = 0x200;
    c.vtype.bits = 0x10; // e32, m1
    c.vl = 4;
    let mut data = [0u64; 16];
    data[0] = 0x1111_2222;
    data[1] = 0x3333_4444;
    let out = vec_load_result(Tag::TagVlseg, data, 2, 0, c).expect("vec_load_result ok");
    assert_eq!(out.result as u64, 0x3333_4444_1111_2222u64);
}

#[test]
fn vec_store_unit_stride_e32_computes_addrs_and_data() {
    let mut c = ctx();
    c.mstatus.bits = 0x200;
    c.vtype.bits = 0x10; // e32, m1
    c.vl = 4;
    let ops = VecStoreOperands {
        base: 0x2000, stride: 0, index: 0, data: 0xAABB_CCDD_1122_3344u128, mask: u128::MAX,
        uop_idx: 0, elem_lo: 0, elem_hi: 4, field: 0, imm: 0,
        vm: true, nf: 1, eew: 4, word: 1 << 7,
    };
    let eff = compute_vec_store(Tag::TagVsseg, ops, c).expect("vse32 ok");
    assert_eq!(eff.count, 4);
    assert_eq!(eff.addrs[0], 0x2000);
    assert_eq!(eff.data[0], 0x1122_3344);
    assert_eq!(eff.data[1], 0xAABB_CCDD);
}

#[test]
fn vec_config_vsetvli_computes_vl_vtype() {
    let mut c = ctx();
    c.mstatus.bits = 0x200; // VS = Initial
    // vsetvli x6, x5, e32, m1, ta, ma (zimm = 0xD0, rs1 = 5, rd = 6)
    let word = (0xD0u32 << 20) | (5u32 << 15) | (0b111u32 << 12) | (6u32 << 7) | OP_V;
    let ops = VecConfigOperands {
        src_val_0: 16, src_val_1: 0, imm: 0xD0, word,
    };
    let res = compute_vec_config(Tag::TagVsetvli, ops, c).expect("vsetvli succeeds");
    assert_eq!(res.new_vl, 4); // VLMAX = 128/32 = 4
    assert_eq!(res.new_vtype, 0xD0);
}

#[test]
fn vec_dispatch_integration_vadd_vv() {
    let word = arith(0b000000, 1, 3, 4, 0b000, 5);
    let d = dec(word, 32);
    assert_eq!(d.status, DecodeStatus::DecodeAdmitted);
    let mut e = nova_enables(1, true);
    e.sew = 32;
    let plan = vec_uop_plan(d.tag, (2 << 3) | 1, 4, 0, d.nf).unwrap();
    assert_eq!(plan.split_kind, VecSplitKind::SplitClean);
    let mut sys = sys_state_zero(e, Priv::PrivM);
    sys.mstatus.bits = 0x200;
    sys.vtype.bits = 0xD0; // e32, m1, ta, ma
    sys.vl = 4;
    match d.category {
        Category::CatVecCompute => {
            let ops = VecComputeOperands {
                vs1: 0x0000_0001_0000_0002_0000_0003_0000_0004,
                vs2: 0x0000_000A_0000_000A_0000_000A_0000_000A,
                imm: d.imm, vm: d.vm, nf: d.nf, word,
                elem_hi: plan.elems_per_uop, ..compute_ops()
            };
            let out = compute_vec_compute(d.tag, ops, sys).expect("vadd.vv succeeds");
            assert_eq!(out.result, 0x0000_000B_0000_000C_0000_000D_0000_000E);
        }
        other => panic!("unexpected category {other:?}"),
    }
}

/// vtype bits for (sew, lmul_code): vsew in [5:3], vlmul in [2:0].
fn vtype(sew: u64, lmul_code: u64) -> u64 {
    let vsew = match sew { 8 => 0, 16 => 1, 32 => 2, 64 => 3, _ => 9 };
    (vsew << 3) | lmul_code
}

#[test]
fn vec_uop_plan_table() {
    // LMUL {1,2,4,8} x SEW {8,16,32,64}, vl = VLMAX, vstart = 0.
    for (lmul, code) in [(1u64, 0u64), (2, 1), (4, 2), (8, 3)] {
        for sew in [8u64, 16, 32, 64] {
            let vlmax = (128 / sew * lmul) as u16;
            let vt = vtype(sew, code);
            // Clean elementwise: one uop per dest register.
            let p = vec_uop_plan(Tag::TagVaddVv, vt, vlmax, 0, 0).unwrap();
            assert_eq!((p.uop_count, p.elems_per_uop, p.split_kind),
                       (lmul as u8, (128 / sew) as u16,
                        VecSplitKind::SplitClean), "vadd lmul{lmul} sew{sew}");
            // Reduction: accumulator uop per source chunk.
            let p = vec_uop_plan(Tag::TagVredsumVs, vt, vlmax, 0, 0).unwrap();
            assert_eq!((p.uop_count, p.elems_per_uop, p.split_kind),
                       (lmul as u8, (128 / sew) as u16,
                        VecSplitKind::SplitAccumulator));
            // Gather: whole-group exception, single uop over vl.
            let p = vec_uop_plan(Tag::TagVrgatherVv, vt, vlmax, 0, 0).unwrap();
            assert_eq!((p.uop_count, p.elems_per_uop, p.split_kind),
                       (1, vlmax, VecSplitKind::SplitWholeGroup));
            // Segment load nf=3: uop per (field, chunk).
            let p = vec_uop_plan(Tag::TagVlseg, vt, vlmax, 0, 3).unwrap();
            assert_eq!((p.uop_count, p.split_kind),
                       ((3 * lmul) as u8, VecSplitKind::SplitClean));
            // Mask logical: LMUL=1 dest, no split, elems = vl.
            let p = vec_uop_plan(Tag::TagVmandMm, vt, vlmax, 0, 0).unwrap();
            assert_eq!((p.uop_count, p.elems_per_uop, p.split_kind),
                       (1, vlmax, VecSplitKind::SplitNoSplit));
            // vsetvl: no split regardless of vtype/vl.
            let p = vec_uop_plan(Tag::TagVsetvl, vt, vlmax, 0, 0).unwrap();
            assert_eq!((p.uop_count, p.elems_per_uop, p.split_kind),
                       (1, 0, VecSplitKind::SplitNoSplit));
        }
    }
    // Fractional LMUL: single uop, scaled elems.
    let p = vec_uop_plan(Tag::TagVaddVv, vtype(32, 0b111), 2, 0, 0).unwrap();
    assert_eq!((p.uop_count, p.elems_per_uop), (1, 2)); // LMUL=1/2
    let p = vec_uop_plan(Tag::TagVaddVv, vtype(8, 0b101), 2, 0, 0).unwrap();
    assert_eq!((p.uop_count, p.elems_per_uop), (1, 2)); // LMUL=1/8
    // Widening: dest regs = 2*LMUL, dest elems halved.
    let p = vec_uop_plan(Tag::TagVwaddVv, vtype(16, 1), 16, 0, 0).unwrap();
    assert_eq!((p.uop_count, p.elems_per_uop), (4, 4));
    // vstart > 0: plan shape unchanged for arithmetic; mandatory
    // classes (reduction) fault.
    let p = vec_uop_plan(Tag::TagVaddVv, vtype(32, 1), 8, 3, 0).unwrap();
    assert_eq!((p.uop_count, p.elems_per_uop), (2, 4));
    assert_eq!(vec_uop_plan(Tag::TagVredsumVs, vtype(32, 1), 8, 3, 0),
               Err(Fault::IllegalInst));
    // Snapshot incoherence: vill, reserved vlmul, vl > VLMAX,
    // widening at LMUL=8, segment nf=0.
    assert_eq!(vec_uop_plan(Tag::TagVaddVv, vtype(32, 0) | (1 << 63),
                            4, 0, 0),
               Err(Fault::IllegalInst));
    assert_eq!(vec_uop_plan(Tag::TagVaddVv, vtype(32, 0b100), 4, 0, 0),
               Err(Fault::IllegalInst));
    assert_eq!(vec_uop_plan(Tag::TagVaddVv, vtype(32, 0), 5, 0, 0),
               Err(Fault::IllegalInst));
    assert_eq!(vec_uop_plan(Tag::TagVwaddVv, vtype(16, 3), 64, 0, 0),
               Err(Fault::IllegalInst));
    assert_eq!(vec_uop_plan(Tag::TagVlseg, vtype(32, 0), 4, 0, 0),
               Err(Fault::IllegalInst));
    // Whole-register: vtype ignored (vill set), count = nf.
    let p = vec_uop_plan(Tag::TagVlre, 1 << 63, 0, 0, 4).unwrap();
    assert_eq!((p.uop_count, p.elems_per_uop, p.split_kind),
               (4, 0, VecSplitKind::SplitClean));
}

// ---- P5: Zvbb/Zvbc partial restore (vandn.vv/vx, vwsll.vv/vx/vi,
// vclmul.vv/vx, vclmulh.vv/vx). Same stub contract: CatVecCompute,
// compute_vec_compute assert, vec_uop_plan classification. ----

#[test]
fn vec_crypto_decode_directed() {
    // vandn.vv (Zvkb guard, implied by Zvbb): funct6 000001,
    // funct3 000; every SEW, both vm. Slot order rs1=vs1, rs2=vs2
    // even though the Sail constructor is (vm, vs1, vs2, vd).
    for sew in [8, 16, 32, 64] {
        for vm in [0, 1] {
            let d = dec(arith(0b000001, vm, 3, 4, 0b000, 5), sew);
            assert_eq!(d.status, DecodeStatus::DecodeAdmitted, "sew {sew}");
            assert_eq!(d.tag, Tag::TagVandnVv);
            assert_eq!(d.category, Category::CatVecCompute);
            assert_eq!(d.vm, vm == 1);
            assert_eq!((d.rs1, d.rs2, d.rd, d.rs3, d.nf, d.mem_size, d.imm),
                       (4, 3, 5, 0, 0, 0, 0));
        }
    }
    // vandn.vx: funct6 000001, funct3 100; every SEW, both vm,
    // rs1 slot is the x register.
    for sew in [8, 16, 32, 64] {
        for vm in [0, 1] {
            let d = dec(arith(0b000001, vm, 3, 10, 0b100, 5), sew);
            assert_eq!(d.status, DecodeStatus::DecodeAdmitted, "sew {sew}");
            assert_eq!((d.tag, d.category, d.vm),
                       (Tag::TagVandnVx, Category::CatVecCompute, vm == 1));
            assert_eq!((d.rs1, d.rs2, d.rd, d.rs3, d.nf, d.mem_size, d.imm),
                       (10, 3, 5, 0, 0, 0, 0));
        }
    }
    // vwsll.vv/vx/vi (Zvbb widening): funct6 110101,
    // funct3 000/100/011. SEW 8/16/32 admitted; the Sail encdec
    // guard also admits SEW=64 (execute then traps via
    // illegal_variable_width) -- decode pins that verbatim, and
    // vec_uop_plan is where SEW=64 faults (below).
    for sew in [8, 16, 32, 64] {
        for vm in [0, 1] {
            let d = dec(arith(0b110101, vm, 3, 4, 0b000, 5), sew);
            assert_eq!((d.tag, d.category, d.vm),
                       (Tag::TagVwsllVv, Category::CatVecCompute, vm == 1),
                       "vwsll.vv sew {sew} vm {vm}");
            assert_eq!((d.rs1, d.rs2, d.rd), (4, 3, 5));
        }
    }
    let d = dec(arith(0b110101, 0, 3, 10, 0b100, 5), 32); // vwsll.vx
    assert_eq!((d.tag, d.rs1, d.rs2, d.rd, d.vm),
               (Tag::TagVwsllVx, 10, 3, 5, false));
    let d = dec(arith(0b110101, 1, 3, 0b10101, 0b011, 5), 16); // vwsll.vi 21
    assert_eq!((d.tag, d.rs1, d.rs2, d.rd, d.imm, d.vm),
               (Tag::TagVwsllVi, 0, 3, 5, 21, true));
    // vclmul.vv/vx / vclmulh.vv/vx (Zvbc): funct6 001100/001101,
    // funct3 010 (.vv) / 110 (.vx, rs1 slot is the x register),
    // SEW=64 only.
    for (f6, tag_vv, tag_vx) in [(0b001100, Tag::TagVclmulVv, Tag::TagVclmulVx),
                                 (0b001101, Tag::TagVclmulhVv, Tag::TagVclmulhVx)] {
        for vm in [0, 1] {
            let d = dec(arith(f6, vm, 3, 4, 0b010, 5), 64);
            assert_eq!((d.tag, d.category, d.vm, d.rs1, d.rs2, d.rd),
                       (tag_vv, Category::CatVecCompute, vm == 1, 4, 3, 5));
            let d = dec(arith(f6, vm, 3, 10, 0b110, 5), 64);
            assert_eq!((d.tag, d.category, d.vm, d.rs1, d.rs2, d.rd,
                        d.rs3, d.nf, d.mem_size, d.imm),
                       (tag_vx, Category::CatVecCompute, vm == 1, 10, 3, 5,
                        0, 0, 0, 0));
        }
        for sew in [8, 16, 32] {
            for f3 in [0b010, 0b110] {
                assert_eq!(dec(arith(f6, 1, 3, 4, f3, 5), sew).status,
                           DecodeStatus::DecodeIllegal,
                           "f6 {f6:b} f3 {f3:b} sew {sew}");
            }
        }
    }
    // Enables snapshot: Zvbb/Zvbc on in cur+hs, Zvkb cur-only
    // (implied by Zvbb; config Zvkb stays off).
    let e = nova_enables(1, true);
    assert!(e.cur.zvbb && e.cur.zvbc && e.cur.zvkb);
    assert!(e.hs.zvbb && e.hs.zvbc && !e.hs.zvkb);
    // Not restored, still illegal: the rest of Zvbb/Zvkb
    // (vbrev.v, vrol.vv shown) and all of Zvk*.
    for (f6, f3, sew) in [(0b010010, 0b010, 32), (0b010101, 0b000, 32)] {
        assert_eq!(dec(arith(f6, 1, 3, 0b01010, f3, 5), sew).status,
                   DecodeStatus::DecodeIllegal, "f6 {f6:b} f3 {f3:b}");
    }
}

#[test]
fn vec_crypto_uop_plan() {
    // vandn.vv/vx: elementwise SplitClean (dest EMUL = LMUL),
    // one uop per dest register.
    for tag in [Tag::TagVandnVv, Tag::TagVandnVx] {
        for (lmul, code) in [(1u64, 0u64), (2, 1), (4, 2), (8, 3)] {
            let p = vec_uop_plan(tag, vtype(32, code),
                                 (4 * lmul) as u16, 0, 0).unwrap();
            assert_eq!((p.uop_count, p.elems_per_uop, p.split_kind),
                       (lmul as u8, 4, VecSplitKind::SplitClean),
                       "{tag:?} lmul {lmul}");
        }
    }
    // vclmul/vclmulh .vv/.vx: elementwise SplitClean at SEW=64 (NOT
    // widening: dest EMUL = LMUL, 2 elems per chunk), LMUL to 8.
    for tag in [Tag::TagVclmulVv, Tag::TagVclmulVx,
                Tag::TagVclmulhVv, Tag::TagVclmulhVx] {
        for (lmul, code) in [(1u64, 0u64), (2, 1), (4, 2), (8, 3)] {
            let p = vec_uop_plan(tag, vtype(64, code),
                                 (2 * lmul) as u16, 0, 0).unwrap();
            assert_eq!((p.uop_count, p.elems_per_uop, p.split_kind),
                       (lmul as u8, 2, VecSplitKind::SplitClean),
                       "{tag:?} lmul {lmul}");
        }
    }
    // vwsll.*: widening SplitClean (dest EMUL = 2*LMUL), same
    // shape as vwadd: SEW=16 LMUL=2 -> 4 dest uops, 4 elems each.
    for tag in [Tag::TagVwsllVv, Tag::TagVwsllVx, Tag::TagVwsllVi] {
        let p = vec_uop_plan(tag, vtype(16, 1), 16, 0, 0).unwrap();
        assert_eq!((p.uop_count, p.elems_per_uop, p.split_kind),
                   (4, 4, VecSplitKind::SplitClean), "{tag:?}");
        // Fractional LMUL=1/2, SEW=32: single dest uop, 2 elems.
        let p = vec_uop_plan(tag, vtype(32, 0b111), 2, 0, 0).unwrap();
        assert_eq!((p.uop_count, p.elems_per_uop), (1, 2), "{tag:?}");
        // Widening past EMUL=8 (LMUL=8) and SEW=64 fault in plan
        // even though SEW=64 decodes (Sail encdec guard, above).
        assert_eq!(vec_uop_plan(tag, vtype(16, 3), 64, 0, 0),
                   Err(Fault::IllegalInst), "{tag:?} lmul8");
        assert_eq!(vec_uop_plan(tag, vtype(64, 0), 2, 0, 0),
                   Err(Fault::IllegalInst), "{tag:?} sew64");
    }
}

#[test]
#[should_panic(expected = "vector not implemented: VEC_COMPUTE")]
fn vec_crypto_dispatch_reaches_stub() {
    // Decode vclmul.vv at SEW=64, plan, dispatch by category:
    // reaching the VEC_COMPUTE stub panic is the contract.
    let word = arith(0b001100, 1, 3, 4, 0b010, 5);
    let d = dec(word, 64);
    assert_eq!((d.tag, d.category),
               (Tag::TagVclmulVv, Category::CatVecCompute));
    let plan = vec_uop_plan(d.tag, vtype(64, 0), 2, 0, d.nf).unwrap();
    assert_eq!(plan.split_kind, VecSplitKind::SplitClean);
    let ops = VecComputeOperands {
        imm: d.imm, vm: d.vm, nf: d.nf, word,
        elem_hi: plan.elems_per_uop, ..compute_ops()
    };
    let mut c = ctx();
    c.mstatus.bits = 0x200;
    c.vtype.bits = vtype(64, 0);
    c.vl = 2;
    let _ = compute_vec_compute(d.tag, ops, c);
}

#[test]
#[should_panic(expected = "vector not implemented: VEC_COMPUTE")]
fn vec_crypto_vx_dispatch_reaches_stub() {
    // Same contract for a restored .vx form: decode vandn.vx,
    // plan, dispatch by category into the VEC_COMPUTE stub.
    let word = arith(0b000001, 1, 3, 10, 0b100, 5);
    let d = dec(word, 32);
    assert_eq!((d.tag, d.category, d.rs1),
               (Tag::TagVandnVx, Category::CatVecCompute, 10));
    let plan = vec_uop_plan(d.tag, vtype(32, 0), 4, 0, d.nf).unwrap();
    assert_eq!(plan.split_kind, VecSplitKind::SplitClean);
    let ops = VecComputeOperands {
        imm: d.imm, vm: d.vm, nf: d.nf, word,
        elem_hi: plan.elems_per_uop, ..compute_ops()
    };
    let mut c = ctx();
    c.mstatus.bits = 0x200;
    c.vtype.bits = vtype(32, 0);
    c.vl = 4;
    let _ = compute_vec_compute(d.tag, ops, c);
}

#[test]
fn vec_vfmv_fs_dirties_mstatus_fs() {
    // vfmv.f.s f1, v2 at SEW=32 with mstatus.FS=Clean (0b10), mstatus.VS=Clean (0b10).
    let word = arith(0b010000, 1, 2, 0, 0b001, 1);
    let d = dec(word, 32);
    assert_eq!((d.tag, d.category), (Tag::TagVfmvFs, Category::CatVecExtract));
    let mut c = ctx();
    c.mstatus.bits = (0b10 << 13) | (0b10 << 9); // FS=Clean, VS=Clean
    c.vtype.bits = vtype(32, 0);
    c.vl = 4;
    let ops = VecExtractOperands {
        vs1: 0, vs2: 0x3f80_0000u128, vs3: 0, mask: u128::MAX, old_vd: 0, acc: 0,
        scalar: 0, fscalar: 0, imm: 0, uop_idx: 0, elem_lo: 0, elem_hi: 4,
        vm: true, nf: 0, word,
    };
    let res = compute_vec_extract(Tag::TagVfmvFs, ops, c).expect("vfmv.f.s ok");
    assert_eq!(res.result_0, 0xffff_ffff_3f80_0000);
    // mstatus.FS must become Dirty (0b11) and SD=1.
    assert_eq!((res.delta.mstatus.bits >> 13) & 0b11, 0b11);
    assert_eq!((res.delta.mstatus.bits >> 63) & 1, 1);
}

#[test]
fn vec_vfncvt_rod_f_f_w_rounds_odd_and_clamps_overflow() {
    // vfncvt.rod.f.f.w v4, v2 at SEW=32 (f64 -> f32 with round-to-odd):
    // 1. Overflow above FLT_MAX (1.0e39_f64) must clamp to FLT_MAX (0x7f7f_ffff), not +inf (0x7f80_0000).
    // 2. Exact f64 -> f32 value (1.0_f64) stays even (0x3f80_0000).
    // 3. Inexact f64 slightly above 1.0_f64 (1.0 + 2^-50) jams LSB to odd (0x3f80_0001).
    let word = arith(0b010010, 1, 2, 0b10101, 0b001, 4);
    let d = dec(word, 32);
    assert_eq!(d.tag, Tag::TagVfncvtRodFFV);
    let mut c = ctx();
    c.mstatus.bits = (0b11 << 13) | (0b11 << 9);
    c.vtype.bits = vtype(32, 0);
    c.vl = 2;
    let big_f64: u64 = (1.0e39_f64).to_bits();
    let inexact_f64: u64 = (1.0_f64 + f64::from_bits(0x3cd0_0000_0000_0000)).to_bits();
    let ops = VecComputeOperands {
        vs2: (big_f64 as u128) | ((inexact_f64 as u128) << 64),
        word, elem_hi: 2, ..compute_ops()
    };
    let res = compute_vec_compute(Tag::TagVfncvtRodFFV, ops, c).expect("vfncvt.rod ok");
    let lo = (res.result & 0xffff_ffff) as u32;
    let hi = ((res.result >> 32) & 0xffff_ffff) as u32;
    assert_eq!(lo, 0x7f7f_ffff, "ROD overflow must produce FLT_MAX");
    assert_eq!(hi, 0x3f80_0001, "ROD inexact must jam LSB to 1");
}

#[test]
fn vec_vi_shifts_zero_extend_uimm5_for_sew64() {
    // For SEW=64, uimm5=0b10000 (16) must zero-extend to 16 (NOT sign-extend to -16 => 48).
    let f6s = [
        (0b100101u32, Tag::TagVsllVi),
        (0b101000u32, Tag::TagVsrlVi),
        (0b101001u32, Tag::TagVsraVi),
        (0b101010u32, Tag::TagVssrlVi),
        (0b101011u32, Tag::TagVssraVi),
    ];
    for (f6, tag) in f6s {
        let word = arith(f6, 1, 2, 0b10000, 0b011, 4);
        let d = dec(word, 64);
        assert_eq!(d.tag, tag);
        assert_eq!(d.imm, 16u64, "shift .vi uimm5=16 must zero-extend, not sign-extend");
    }
    // Verify execution of vsll.vi v4, v2, 16 at SEW=64: 1 << 16 == 0x1_0000.
    let word = arith(0b100101, 1, 2, 0b10000, 0b011, 4);
    let d = dec(word, 64);
    let mut c = ctx();
    c.mstatus.bits = 0b11 << 9;
    c.vtype.bits = vtype(64, 0);
    c.vl = 1;
    let ops = VecComputeOperands {
        vs2: 1u128, imm: d.imm, word, elem_hi: 1, ..compute_ops()
    };
    let res = compute_vec_compute(Tag::TagVsllVi, ops, c).expect("vsll.vi ok");
    assert_eq!(res.result & 0xffff_ffff_ffff_ffff, 1u128 << 16);
}

#[test]
fn vec_slide1down_in_place_lmul2_preserves_shifted_lanes() {
    // vslide1down.vx v4, v4, x10 at SEW=64, LMUL=2, vl=4 (vd == vs2):
    // v4 = [0x11, 0x22], v5 = [0x33, 0x44], scalar = 0x55.
    // Expected: v4 = [0x22, 0x33], v5 = [0x44, 0x55].
    // Previously s == 0 wrote 0x55 into v5[1] on uop 2 (d=1,s=0) before uop 3 (d=1,s=1) read v5[1].
    let word = arith(0b001111, 1, 4, 10, 0b110, 4);
    let d = dec(word, 64);
    assert_eq!(d.tag, Tag::TagVslide1downVx);
    let mut c = ctx();
    c.mstatus.bits = 0b11 << 9;
    c.vtype.bits = vtype(64, 1); // e64, m2
    c.vl = 4;
    let mut regs = [0x0000_0000_0000_0011u128 | (0x22u128 << 64),
                    0x0000_0000_0000_0033u128 | (0x44u128 << 64)];
    for k in 0u8..4u8 {
        let di = (k >> 1) as usize;
        let si = (k & 1) as usize;
        let ops = VecComputeOperands {
            vs2: regs[si], old_vd: regs[di], scalar: 0x55,
            uop_idx: k, word, elem_hi: 4, ..compute_ops()
        };
        let r = compute_vec_compute(Tag::TagVslide1downVx, ops, c).expect("vslide1down ok");
        regs[di] = r.result;
    }
    assert_eq!(regs[0], 0x22u128 | (0x33u128 << 64));
    assert_eq!(regs[1], 0x44u128 | (0x55u128 << 64));
}
