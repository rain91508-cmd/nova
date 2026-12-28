//! P5 scalar fringe directed tests: spec-derived vectors for
//! Zcmp/Zcmt, mnret (Smrnmi), sinval alias, ori_hint, M5Op and
//! Zcf. Gate is the RISC-V Zc / privileged specification, not a
//! pyisa differential (pyisa cm.*/mnret semantics diverge; see
//! docs/records/audit_2026-12-23-sail-p5-gate.md).

use nova::isa::pure::*;
use nova::isa::runtime::sys_state_zero;

fn ctx_cm() -> SysState {
    // RV64, enable_zcd=false: the cm.* world.
    sys_state_zero(nova_enables(1, false), Priv::PrivM)
}
fn ctx_zcd() -> SysState {
    sys_state_zero(nova_enables(1, true), Priv::PrivM)
}
fn stack_word(base: u32, rlist: u32, spimm: u32) -> u32 {
    base | (rlist << 4) | (spimm << 2)
}
const PUSH: u32 = 0xb802;
const POP: u32 = 0xba02;
const POPRETZ: u32 = 0xbc02;
const POPRET: u32 = 0xbe02;

#[test]
fn p5_decode_selector_cm_vs_zcd() {
    // cm.push {ra,s0-s1},-32: rlist=6 (nreg 3), spimm=0.
    let w = stack_word(PUSH, 6, 0);
    let d = decode(w, 1, false);
    assert_eq!(d.status, DecodeStatus::DecodeAdmitted);
    assert_eq!(d.tag, Tag::TagCmPush);
    assert_eq!(d.category, Category::CatZcmpStack);
    assert_eq!(d.imm, 32); // align16(3*8)
    assert_eq!(d.mem_size, 8);
    assert_eq!((d.rs1, d.rd), (2, 2));
    assert!(d.is_compressed);
    // Same bits in the Zcd world are c.fsdsp.
    let d = decode(w, 1, true);
    assert_eq!(d.tag, Tag::TagCFsdsp);
    // RV32: frame 3*4=12, stack_adj 16, mem_size 4.
    let d = decode(w, 0, false);
    assert_eq!(d.tag, Tag::TagCmPush);
    assert_eq!(d.imm, 16);
    assert_eq!(d.mem_size, 4);
    // rlist < 4 is reserved: not admitted in the cm world.
    let d = decode(stack_word(PUSH, 3, 0), 1, false);
    assert_ne!(d.status, DecodeStatus::DecodeAdmitted);
    // Table jumps: index 31 = cm.jt, 32 = cm.jalt.
    let jt = 0xa002 | (31 << 2);
    let d = decode(jt, 1, false);
    assert_eq!((d.tag, d.category, d.imm, d.rd),
               (Tag::TagCmJt, Category::CatJumpCj, 31, 0));
    let jalt = 0xa002 | (32 << 2);
    let d = decode(jalt, 1, false);
    assert_eq!((d.tag, d.category, d.imm, d.rd),
               (Tag::TagCmJalt, Category::CatJumpJalr, 32, 1));
    // Double moves: sreg field map 0->x8, 1->x9, 2->x18, 7->x23.
    let mva = 0xac62 | (2 << 7) | (7 << 2); // cm.mva01s a0,a1 = s2,s7
    let d = decode(mva, 1, false);
    assert_eq!((d.tag, d.rs1, d.rs2, d.rd, d.rs3),
               (Tag::TagCmMva01s, 18, 23, 10, 11));
    let mvs = 0xac22 | (0 << 7) | (1 << 2); // cm.mvsa01 s0,s1 = a0,a1
    let d = decode(mvs, 1, false);
    assert_eq!((d.tag, d.rs1, d.rs2, d.rd, d.rs3),
               (Tag::TagCmMvsa01, 10, 11, 8, 9));
    // cm.mvsa01 with identical destinations is reserved.
    let bad = 0xac22 | (3 << 7) | (3 << 2);
    assert_ne!(decode(bad, 1, false).status,
               DecodeStatus::DecodeAdmitted);
}

#[test]
fn p5_zcmp_stack_matrix() {
    let ctx = ctx_cm();
    let regs_order = [1u128, 8, 9, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27];
    for rlist in 4..=15u32 {
        let nreg = if rlist == 15 { 13 } else { rlist - 3 } as u64;
        for spimm in 0..=3u32 {
            let adj = ((nreg * 8 + 15) / 16) * 16 + spimm as u64 * 16;
            let sp = 0x1_0000u64;
            let e = compute_zcmp_stack(
                Tag::TagCmPush,
                ZcmpStackOperands { sp, word: stack_word(PUSH, rlist, spimm) },
                ctx).unwrap();
            assert_eq!(e.count as u64, nreg);
            assert_eq!(e.size, 8);
            assert_eq!(e.stack_adj as u64, adj);
            assert_eq!(e.base, sp - nreg * 8);
            assert_eq!(e.new_sp, sp - adj);
            assert!(e.is_store && !e.return_after && !e.zero_a0);
            assert!(!e.misaligned);
            for i in 0..nreg as usize {
                assert_eq!((e.regs >> (8 * i)) & 0xff, regs_order[i],
                           "rlist {rlist} elem {i}");
            }
            let e = compute_zcmp_stack(
                Tag::TagCmPop,
                ZcmpStackOperands { sp, word: stack_word(POP, rlist, spimm) },
                ctx).unwrap();
            assert_eq!(e.new_sp, sp + adj);
            assert_eq!(e.base, sp + adj - nreg * 8);
            assert!(!e.is_store && !e.return_after && !e.zero_a0);
        }
    }
    // Spec examples: cm.push {ra,s0},-32 (rlist 5, spimm 1);
    // cm.popret {ra,s0},64 (rlist 5, spimm 3).
    let e = compute_zcmp_stack(Tag::TagCmPush, ZcmpStackOperands {
        sp: 0x8000, word: stack_word(PUSH, 5, 1) }, ctx).unwrap();
    assert_eq!((e.count, e.stack_adj, e.base, e.new_sp),
               (2, 32, 0x8000 - 16, 0x8000 - 32));
    let e = compute_zcmp_stack(Tag::TagCmPopret, ZcmpStackOperands {
        sp: 0x8000, word: stack_word(POPRET, 5, 3) }, ctx).unwrap();
    assert_eq!((e.stack_adj, e.base, e.new_sp),
               (64, 0x8000 + 64 - 16, 0x8000 + 64));
    assert!(e.return_after && !e.zero_a0);
    // Reserved rlist, wrong prefix, Zcd world: illegal.
    assert_eq!(compute_zcmp_stack(Tag::TagCmPush, ZcmpStackOperands {
        sp: 0, word: stack_word(PUSH, 3, 0) }, ctx),
        Err(Fault::IllegalInst));
    assert_eq!(compute_zcmp_stack(Tag::TagCmPop, ZcmpStackOperands {
        sp: 0, word: stack_word(PUSH, 5, 0) }, ctx),
        Err(Fault::IllegalInst));
    assert_eq!(compute_zcmp_stack(Tag::TagCmPush, ZcmpStackOperands {
        sp: 0, word: stack_word(PUSH, 5, 0) }, ctx_zcd()),
        Err(Fault::IllegalInst));
    // Misaligned sp: flag only.
    let e = compute_zcmp_stack(Tag::TagCmPush, ZcmpStackOperands {
        sp: 0x8004, word: stack_word(PUSH, 5, 0) }, ctx).unwrap();
    assert!(e.misaligned);
    // RV32 stack: cm.push {ra,s0-s11},-112 (rlist 15, spimm 3:
    // align16(13*4)=64, +3*16=112).
    let ctx32 = sys_state_zero(nova_enables(0, false), Priv::PrivM);
    let e = compute_zcmp_stack(Tag::TagCmPush, ZcmpStackOperands {
        sp: 0x8000, word: stack_word(PUSH, 15, 3) }, ctx32).unwrap();
    assert_eq!((e.count, e.size, e.stack_adj, e.base, e.new_sp),
               (13, 4, 112, 0x8000 - 52, 0x8000 - 112));
}

#[test]
fn p5_zcmp_stack_result() {
    let ctx = ctx_cm();
    let e = compute_zcmp_stack(Tag::TagCmPopretz, ZcmpStackOperands {
        sp: 0x8000, word: stack_word(POPRETZ, 5, 0) }, ctx).unwrap();
    assert!(e.return_after && e.zero_a0);
    let r = zcmp_stack_result(Tag::TagCmPopretz, e, 0x9001, true).unwrap();
    assert_eq!(r.new_sp, 0x8010);
    assert!(r.zero_a0 && r.has_return);
    assert_eq!(r.return_target, 0x9000); // bit 0 cleared
    assert!(!r.return_misaligned);
    // Target bit1 without Zca: data flag, pop already committed.
    let r = zcmp_stack_result(Tag::TagCmPopretz, e, 0x9002, false).unwrap();
    assert!(r.return_misaligned);
    let r = zcmp_stack_result(Tag::TagCmPopretz, e, 0x9002, true).unwrap();
    assert!(!r.return_misaligned);
    // Tag/effect inconsistency and unknown tag.
    assert_eq!(zcmp_stack_result(Tag::TagCmPush, e, 0, true),
               Err(Fault::IllegalInst));
    assert_eq!(zcmp_stack_result(Tag::TagAdd, e, 0, true),
               Err(Fault::Uncovered { value: Tag::TagAdd }));
}

#[test]
fn p5_zcmp_moves() {
    let ctx = ctx_cm();
    // Every sreg field maps per spec, both directions.
    let map = [8u8, 9, 18, 19, 20, 21, 22, 23];
    for f in 0..8u32 {
        let w = 0xac62 | (f << 7) | (f << 2); // identical sources ok
        let r = compute_zcmp_mv(Tag::TagCmMva01s, ZcmpMvOperands {
            src_val_0: 0xaa, src_val_1: 0xbb, word: w }, ctx).unwrap();
        assert_eq!((r.result_0, r.result_1, r.rd_0, r.rd_1),
                   (0xaa, 0xbb, 10, 11));
        let d = decode(w, 1, false);
        assert_eq!((d.rs1, d.rs2), (map[f as usize] as i128,
                                    map[f as usize] as i128));
        let g = (f + 1) % 8;
        let w = 0xac22 | (f << 7) | (g << 2);
        let r = compute_zcmp_mv(Tag::TagCmMvsa01, ZcmpMvOperands {
            src_val_0: 0xaa, src_val_1: 0xbb, word: w }, ctx).unwrap();
        assert_eq!((r.rd_0, r.rd_1), (map[f as usize], map[g as usize]));
    }
    // mvsa01 identical destinations illegal; wrong prefix illegal.
    assert_eq!(compute_zcmp_mv(Tag::TagCmMvsa01, ZcmpMvOperands {
        src_val_0: 0, src_val_1: 0, word: 0xac22 | (3 << 7) | (3 << 2) },
        ctx), Err(Fault::IllegalInst));
    assert_eq!(compute_zcmp_mv(Tag::TagCmMva01s, ZcmpMvOperands {
        src_val_0: 0, src_val_1: 0, word: 0xac22 }, ctx),
        Err(Fault::IllegalInst));
}

#[test]
fn p5_table_jump() {
    let mut ctx = ctx_cm();
    ctx.jvt = 0x1_0000;
    let jt31 = 0xa002 | (31 << 2);
    let e = compute_table_jump(Tag::TagCmJt, TableJumpOperands {
        pc_val: 0x8000, npc_val: 0x8002, word: jt31 }, ctx).unwrap();
    assert_eq!((e.addr, e.size, e.index, e.link),
               (0x1_0000 + 31 * 8, 8, 31, false));
    assert_eq!(e.kind, AccessKind::KindLoadExecute);
    let r = table_jump_result(Tag::TagCmJt, e, 0x9001, true).unwrap();
    assert_eq!((r.new_npc, r.link), (0x9000, false));
    // cm.jalt links ra = npc.
    let jalt = 0xa002 | (255 << 2);
    let e = compute_table_jump(Tag::TagCmJalt, TableJumpOperands {
        pc_val: 0x8000, npc_val: 0x8002, word: jalt }, ctx).unwrap();
    assert_eq!((e.addr, e.link, e.link_val),
               (0x1_0000 + 255 * 8, true, 0x8002));
    let r = table_jump_result(Tag::TagCmJalt, e, 0x9000, true).unwrap();
    assert_eq!((r.new_npc, r.result_0, r.link), (0x9000, 0x8002, true));
    // Index range per tag, reserved MODE, Zcd world: illegal.
    assert_eq!(compute_table_jump(Tag::TagCmJt, TableJumpOperands {
        pc_val: 0, npc_val: 0, word: 0xa002 | (32 << 2) }, ctx),
        Err(Fault::IllegalInst));
    assert_eq!(compute_table_jump(Tag::TagCmJalt, TableJumpOperands {
        pc_val: 0, npc_val: 0, word: 0xa002 | (31 << 2) }, ctx),
        Err(Fault::IllegalInst));
    let mut bad = ctx;
    bad.jvt = 0x1_0001; // MODE=1 reserved
    assert_eq!(compute_table_jump(Tag::TagCmJt, TableJumpOperands {
        pc_val: 0, npc_val: 0, word: jt31 }, bad),
        Err(Fault::IllegalInst));
    assert_eq!(compute_table_jump(Tag::TagCmJt, TableJumpOperands {
        pc_val: 0, npc_val: 0, word: jt31 }, ctx_zcd()),
        Err(Fault::IllegalInst));
    // Misaligned target without Zca: illegal, no link.
    assert_eq!(table_jump_result(Tag::TagCmJalt, e, 0x9002, false),
               Err(Fault::IllegalInst));
    // RV32: 4-byte entries, entry zero-extended from low 32 bits.
    let mut ctx32 = sys_state_zero(nova_enables(0, false), Priv::PrivM);
    ctx32.jvt = 0x1_0000;
    let e = compute_table_jump(Tag::TagCmJt, TableJumpOperands {
        pc_val: 0, npc_val: 0, word: jt31 }, ctx32).unwrap();
    assert_eq!((e.addr, e.size), (0x1_0000 + 31 * 4, 4));
    let r = table_jump_result(Tag::TagCmJt, e,
                              0xdead_beef_0000_9000, true).unwrap();
    assert_eq!(r.new_npc, 0x9000);
    // Old jump entries dispatch away: Uncovered by design.
    assert_eq!(compute_jump_cj(Tag::TagCmJt, JumpCjOperands {
        pc_val: 0, imm: 0, jvt: 0x1_0000, zca_enabled: true,
        word: jt31 }),
        Err(Fault::Uncovered { value: Tag::TagCmJt }));
}

#[test]
fn p5_mnret_and_csr() {
    let ops = SystemPrivOperands {
        src_val_0: 0, src_val_1: 0, rs1_is_x0: true, rs2_is_x0: true,
        pc_val: 0x8000, word: 0x7020_0073 };
    let d = decode(0x7020_0073, 1, true);
    assert_eq!((d.tag, d.category),
               (Tag::TagMnret, Category::CatSystemPriv));
    // MNPP=S, MNPV=1 -> VS; MPRV cleared; NMIE set; MNPP/MNPV reset.
    let mut ctx = ctx_zcd();
    ctx.mnepc = 0x8000_1000;
    ctx.mnstatus = (0b01 << 11) | (1 << 7);
    ctx.mstatus.bits = 1 << 17; // MPRV
    match compute_system_priv(Tag::TagMnret, ops, ctx).unwrap() {
        SystemEffect::SysReturn { value: r } => {
            assert_eq!(r.target, 0x8000_1000);
            assert_eq!(r.new_priv, Priv::PrivVs);
            assert_eq!(r.delta.priv_, Priv::PrivVs);
            assert_eq!(r.delta.mnstatus, 1 << 3);
            assert_eq!(r.delta.mstatus.bits & (1 << 17), 0);
        }
        other => panic!("expected SysReturn, got {other:?}"),
    }
    // MNPP=M ignores MNPV; MPRV kept.
    ctx.mnstatus = (0b11 << 11) | (1 << 7) | (1 << 3);
    match compute_system_priv(Tag::TagMnret, ops, ctx).unwrap() {
        SystemEffect::SysReturn { value: r } => {
            assert_eq!(r.new_priv, Priv::PrivM);
            assert_eq!(r.delta.mnstatus, 1 << 3);
            assert_eq!(r.delta.mstatus.bits & (1 << 17), 1 << 17);
        }
        other => panic!("expected SysReturn, got {other:?}"),
    }
    // Below M, and Smrnmi off: illegal.
    let s = sys_state_zero(nova_enables(1, true), Priv::PrivS);
    assert_eq!(compute_system_priv(Tag::TagMnret, ops, s),
               Err(Fault::IllegalInst));
    let mut off = ctx_zcd();
    off.enables.cur.smrnmi = false;
    assert_eq!(compute_system_priv(Tag::TagMnret, ops, off),
               Err(Fault::IllegalInst));
    // CSR legality/values: jvt MODE WARL-zero, mnstatus WARL +
    // NMIE sticky, mnepc bit0 legalised, mnscratch/mncause raw.
    let csr = |ctx: SysState, csr: u16, val: u64| {
        compute_csr(Tag::TagCsrrw, CsrOperands {
            src_val_0: val, csr, rd_is_x0: false,
            rs1_imm_is_zero: false, word: 0 }, ctx)
    };
    let r = csr(ctx_cm(), 0x017, 0x1_003f).unwrap();
    assert_eq!(r.delta.jvt, 0x1_0000);
    assert_eq!(r.dest_val, 0);
    assert_eq!(csr(ctx_zcd(), 0x017, 0), Err(Fault::IllegalInst));
    let r = csr(ctx_zcd(), 0x744, u64::MAX).unwrap();
    assert_eq!(r.delta.mnstatus, (0b11 << 11) | (1 << 7) | (1 << 3));
    let mut sticky = ctx_zcd();
    sticky.mnstatus = 1 << 3;
    let r = csr(sticky, 0x744, 0).unwrap();
    assert_eq!(r.delta.mnstatus & (1 << 3), 1 << 3);
    let r = csr(ctx_zcd(), 0x741, 0x8000_1001).unwrap();
    assert_eq!(r.delta.mnepc, 0x8000_1000);
    let r = csr(ctx_zcd(), 0x740, 0x1234).unwrap();
    assert_eq!(r.delta.mnscratch, 0x1234);
    let r = csr(ctx_zcd(), 0x742, 0x8000_0007).unwrap();
    assert_eq!(r.delta.mncause, 0x8000_0007);
    let u = sys_state_zero(nova_enables(1, true), Priv::PrivU);
    assert_eq!(csr(u, 0x740, 0), Err(Fault::IllegalInst));
}

#[test]
fn p5_sinval_alias_and_ori_hint() {
    // Pyisa sinval_vvma encoding is Sail SINVAL.VMA (funct7
    // 0001011); there is no distinct sinval.vvma encoding.
    let w = (0b0001011 << 25) | (11 << 20) | (10 << 15) | 0x73;
    let d = decode(w, 1, true);
    assert_eq!(d.tag, Tag::TagSinvalVma);
    let s = sys_state_zero(nova_enables(1, true), Priv::PrivS);
    match compute_system_priv(Tag::TagSinvalVma, SystemPrivOperands {
        src_val_0: 0x1000, src_val_1: 5, rs1_is_x0: false,
        rs2_is_x0: false, pc_val: 0, word: w }, s).unwrap() {
        SystemEffect::SysTlbFlush { value: t } => {
            assert!(t.inval && t.addr_valid && t.asid_valid);
            assert_eq!((t.addr, t.asid), (0x1000, 5));
        }
        other => panic!("expected SysTlbFlush, got {other:?}"),
    }
    // hinval.vvma is the distinct hypervisor form (funct7 0010011).
    let w = (0b0010011 << 25) | (11 << 20) | (10 << 15) | 0x73;
    assert_eq!(decode(w, 1, true).tag, Tag::TagHinvalVvma);
    // ori_hint: distinct tag at rd=x0, ori semantics, result
    // discarded via rd=x0; prefetch encodings take precedence.
    let hint = (5 << 20) | (10 << 15) | (0b110 << 12) | 0x13;
    let d = decode(hint, 1, true);
    assert_eq!((d.tag, d.rd), (Tag::TagOriHint, 0));
    let ori = (5 << 20) | (10 << 15) | (0b110 << 12) | (11 << 7) | 0x13;
    assert_eq!(decode(ori, 1, true).tag, Tag::TagOri);
    let prefetch_r = (1 << 20) | (10 << 15) | (0b110 << 12) | 0x13;
    assert_eq!(decode(prefetch_r, 1, true).tag, Tag::TagPrefetchR);
    let r = compute_int_alu_ri(Tag::TagOriHint, IntAluRiOperands {
        src_val_0: 0x10, imm: 5, word: hint }).unwrap();
    assert_eq!(r.result_0, 0x15);
}

#[test]
fn p5_m5op_pseudo() {
    // Custom-3 opcode 0x7b, M5FUNC=0x11 in bits 31:25.
    let w = (0x11 << 25) | (11 << 20) | (10 << 15) | (10 << 7) | 0x7b;
    let d = decode(w, 1, true);
    assert_eq!((d.tag, d.category, d.imm, d.rs1, d.rs2, d.rd),
               (Tag::TagM5Op, Category::CatPseudoOp, 0x11, 10, 11, 10));
    let e = compute_pseudo_op(Tag::TagM5Op, PseudoOperands {
        src_val_0: 1, src_val_1: 2, word: w }).unwrap();
    assert_eq!((e.func, e.rs1, e.rs2, e.rd), (0x11, 10, 11, 10));
    assert_eq!(compute_pseudo_op(Tag::TagM5Op, PseudoOperands {
        src_val_0: 0, src_val_1: 0, word: 0x13 }),
        Err(Fault::IllegalInst));
    assert_eq!(compute_pseudo_op(Tag::TagAdd, PseudoOperands {
        src_val_0: 0, src_val_1: 0, word: w }),
        Err(Fault::Uncovered { value: Tag::TagAdd }));
}

#[test]
fn p5_zcf_rv32_only() {
    // c.flw encoding decodes as Zcf on RV32, c.ld on RV64.
    assert_eq!(decode(0x6108, 0, true).tag, Tag::TagCFlw);
    assert_eq!(decode(0x6108, 1, true).tag, Tag::TagCLd);
    let mut ctx32 = sys_state_zero(nova_enables(0, true), Priv::PrivM);
    ctx32.mstatus.bits = 1 << 13; // FS=Initial
    let r = compute_lsu_float_load(Tag::TagCFlw, LsuFloatLoadOperands {
        src_val_0: 0x1000, imm: 8, word: 0x6108 }, ctx32).unwrap();
    assert_eq!((r.vaddr, r.size), (0x1008, 4));
    // Completion NaN-boxes the single-precision value.
    assert_eq!(load_result(Tag::TagCFlw, 4, false, 0x3f80_0000)
               .unwrap().result_0, 0xffff_ffff_3f80_0000);
    let r = compute_lsu_float_store(Tag::TagCFsw, LsuFloatStoreOperands {
        src_val_0: 0x1000, src_val_1: 0x3f80_0000, imm: 8, word: 0 },
        ctx32).unwrap();
    assert_eq!((r.vaddr, r.size, r.data), (0x1008, 4, 0x3f80_0000));
    // RV64: illegal even with FS on.
    let mut ctx64 = ctx_zcd();
    ctx64.mstatus.bits = 1 << 13;
    assert_eq!(compute_lsu_float_load(Tag::TagCFlw, LsuFloatLoadOperands {
        src_val_0: 0, imm: 0, word: 0 }, ctx64),
        Err(Fault::IllegalInst));
    assert_eq!(compute_lsu_float_store(Tag::TagCFswsp,
        LsuFloatStoreOperands {
            src_val_0: 0, src_val_1: 0, imm: 0, word: 0 }, ctx64),
        Err(Fault::IllegalInst));
    // RV32 with Zcf snapshot off: illegal.
    let mut off = ctx32;
    off.enables.cur.zcf = false;
    assert_eq!(compute_lsu_float_load(Tag::TagCFlwsp,
        LsuFloatLoadOperands { src_val_0: 0, imm: 0, word: 0 }, off),
        Err(Fault::IllegalInst));
}

#[test]
fn zimop_and_zcmop_decode_and_return_zero() {
    use nova::isa::pure::*;
    let en = nova_enables(1, true);
    // mop.r.0 x5, x6: 0b1_0_00_00_0111_00_00110_100_00101_1110011 = 0x81c3_42f3
    let mop_r: u32 = (1 << 31) | (0b0111 << 22) | (6 << 15) | (0b100 << 12) | (5 << 7) | 0b1110011;
    let d_r = decode_snapshot(mop_r, 1, true, en);
    assert_eq!((d_r.status, d_r.tag, d_r.category, d_r.rs1, d_r.rd),
               (DecodeStatus::DecodeAdmitted, Tag::TagMopR, Category::CatIntAluRi, 6, 5));
    let out_r = compute_int_alu_ri(Tag::TagMopR, IntAluRiOperands {
        src_val_0: 0xdead_beef, imm: d_r.imm, word: mop_r,
    }).expect("mop.r ok");
    assert_eq!(out_r.result_0, 0);

    // mop.rr.0 x5, x6, x7: 0b1_0_00_00_1_00111_00110_100_00101_1110011
    let mop_rr: u32 = (1 << 31) | (1 << 25) | (7 << 20) | (6 << 15) | (0b100 << 12) | (5 << 7) | 0b1110011;
    let d_rr = decode_snapshot(mop_rr, 1, true, en);
    assert_eq!((d_rr.status, d_rr.tag, d_rr.category, d_rr.rs1, d_rr.rs2, d_rr.rd),
               (DecodeStatus::DecodeAdmitted, Tag::TagMopRr, Category::CatIntAluRr, 6, 7, 5));
    let out_rr = compute_int_alu_rr(Tag::TagMopRr, IntAluRrOperands {
        src_val_0: 0x1111, src_val_1: 0x2222, word: mop_rr,
    }).expect("mop.rr ok");
    assert_eq!(out_rr.result_0, 0);

    // c.mop.1: 0b01100_000_100000_01 = 0x6081
    let cmop: u32 = 0x6081;
    let d_c = decode_snapshot(cmop, 1, true, en);
    assert_eq!((d_c.status, d_c.tag, d_c.category, d_c.rd, d_c.is_compressed),
               (DecodeStatus::DecodeAdmitted, Tag::TagCMop, Category::CatIntAluRi, 0, true));
    let out_c = compute_int_alu_ri(Tag::TagCMop, IntAluRiOperands {
        src_val_0: 0, imm: d_c.imm, word: cmop,
    }).expect("c.mop ok");
    assert_eq!(out_c.result_0, 0);
}
