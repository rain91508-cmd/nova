//! Composed S-mode Sv39 paging evidence on the cachehier TB
//! (dual lanes, paired prediction, trace on, real ICache+MMU):
//! M-mode boot sets page tables, drops to S via mret, executes
//! through the ICache under translation. Phases: hot loop with
//! fence.i (trace engagement under paging), 2 MiB megapage leaf
//! offset splice, global page, ASID switch, scoped/global
//! sfence.vma remap, execute-permission removal by fence,
//! fetch faults (no-exec leaf, unmapped, user page from S),
//! self-modifying code with fence.i in S, bare-root identity
//! fetch in S. M boot also executes sfence.vma / hfence.vvma /
//! hfence.gvma and fetches with satp set and MPRV set (fetch
//! uses actual privilege). A second test checks reset clears
//! the neighbour TLBs and the ICache tags.
//!
//! Result registers read at halt: x19 misa, x20 MPRV data
//! fault cause, x21 last M fault pc, x22 last M trap cause
//! (2 = hfence illegal, misa.H clear), x23 M fence marker, x24 stale-remap observation, x25
//! other-ASID sfence observation, x26 global-retention
//! observation, x27 self-modify-before-fence.i observation,
//! x28 phase bitmap, x29 S fault count, x30 last scause,
//! x31 last stval. Exit code 0 iff every in-program check
//! passed; a nonzero code names the failed check.

use std::collections::HashMap;

use nova::cl::bpred_unit_v2::{CPRED_GSHARE, CPRED_TAGE};
use nova::tb::bare_metal_tb::build_minimal_elf;
use nova::tb::cachehier_tb::{CacheHierConfig, O3CoreCachehierTb};

// ---- physical / virtual layout ----
const M_PA: u64 = 0x8000_0000;
const EXIT_PA: u64 = 0x8000_1000;
const S_CODE_PA: u64 = 0x8000_2000;
const MAILBOX_PA: u64 = 0x8000_3000;
const NOEXEC_PA: u64 = 0x8000_4000;
const GLOBAL_PA: u64 = 0x8000_5000;
const ALT_A_PA: u64 = 0x8000_6000;
const HANDLER_PA: u64 = 0x8000_7000;
const ALT_B_PA: u64 = 0x8000_8000;
const IDENTITY_PA: u64 = 0x8000_9000;
const USER_PA: u64 = 0x8000_A000;
const MEGA_PA: u64 = 0x8020_0000; // 2 MiB aligned
const ROOT1_PA: u64 = 0x8001_0000;
const L1A_PA: u64 = 0x8001_1000;
const L0A_PA: u64 = 0x8001_2000;
const ROOT2_PA: u64 = 0x8001_3000;
const L1B_PA: u64 = 0x8001_4000;
const L0B_PA: u64 = 0x8001_5000;
const L1C_PA: u64 = 0x8001_6000;
const L0C_PA: u64 = 0x8001_7000;

const S_VA: u64 = 0x0040_0000; // VPN2=0 VPN1=2 VPN0=0
const NOEXEC_VA: u64 = S_VA + 0x2000;
const EXIT_VA: u64 = S_VA + 0x3000;
const GLOBAL_VA: u64 = S_VA + 0x4000;
const ALT_VA: u64 = S_VA + 0x5000;
const HANDLER_VA: u64 = S_VA + 0x6000;
const PT_L0_VA: u64 = S_VA + 0x9000;
const UNMAPPED_VA: u64 = S_VA + 0xA000;
const USER_VA: u64 = S_VA + 0xB000;
const MEGA_VA: u64 = 0x0060_0000; // VPN1=3 megapage leaf
const IDENTITY_VA: u64 = IDENTITY_PA; // VA == PA mapping

const ASID1: u64 = 1;
const ASID2: u64 = 2;

fn satp(root_pa: u64, asid: u64) -> u64 {
    (8u64 << 60) | (asid << 44) | (root_pa >> 12)
}
fn pte(pa: u64, flags: u64) -> u64 {
    ((pa >> 12) << 10) | flags
}
const F_V: u64 = 1;
const F_R: u64 = 2;
const F_W: u64 = 4;
const F_X: u64 = 8;
const F_U: u64 = 16;
const F_G: u64 = 32;
const F_A: u64 = 64;
const F_D: u64 = 128;

// ---- mini assembler with labels ----
#[derive(Clone, Copy)]
enum Fix {
    Jal(u32),
    Branch(u32, u32, u32), // rs1 rs2 funct3
    Li64(u32),             // rd, label address
}
struct Asm {
    base: u64,
    words: Vec<u32>,
    labels: HashMap<&'static str, u64>,
    fixups: Vec<(usize, Fix, &'static str)>,
}
impl Asm {
    fn new(base: u64) -> Self {
        Self { base, words: Vec::new(), labels: HashMap::new(), fixups: Vec::new() }
    }
    fn pc(&self) -> u64 {
        self.base + 4 * self.words.len() as u64
    }
    fn label(&mut self, name: &'static str) {
        self.labels.insert(name, self.pc());
    }
    fn emit(&mut self, w: u32) {
        self.words.push(w);
    }
    fn addi(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x13);
    }
    fn ori(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (6 << 12) | (rd << 7) | 0x13);
    }
    fn andi(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (7 << 12) | (rd << 7) | 0x13);
    }
    fn slli(&mut self, rd: u32, rs1: u32, sh: u32) {
        self.emit((sh << 20) | (rs1 << 15) | (1 << 12) | (rd << 7) | 0x13);
    }
    fn add(&mut self, rd: u32, rs1: u32, rs2: u32) {
        self.emit((rs2 << 20) | (rs1 << 15) | (rd << 7) | 0x33);
    }
    fn or(&mut self, rd: u32, rs1: u32, rs2: u32) {
        self.emit((rs2 << 20) | (rs1 << 15) | (6 << 12) | (rd << 7) | 0x33);
    }
    fn mv(&mut self, rd: u32, rs1: u32) {
        self.addi(rd, rs1, 0);
    }
    fn ld(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (3 << 12) | (rd << 7) | 0x03);
    }
    fn sd(&mut self, rs2: u32, rs1: u32, imm: i32) {
        let u = (imm as u32) & 0xFFF;
        self.emit((((u >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (3 << 12) | ((u & 0x1F) << 7) | 0x23);
    }
    fn sw(&mut self, rs2: u32, rs1: u32, imm: i32) {
        let u = (imm as u32) & 0xFFF;
        self.emit((((u >> 5) & 0x7F) << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) | ((u & 0x1F) << 7) | 0x23);
    }
    fn jalr(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit((((imm as u32) & 0xFFF) << 20) | (rs1 << 15) | (rd << 7) | 0x67);
    }
    fn ret(&mut self) {
        self.jalr(0, 1, 0);
    }
    fn jal_label(&mut self, rd: u32, name: &'static str) {
        let idx = self.words.len();
        self.emit(0);
        self.fixups.push((idx, Fix::Jal(rd), name));
    }
    fn branch_label(&mut self, rs1: u32, rs2: u32, funct3: u32, name: &'static str) {
        let idx = self.words.len();
        self.emit(0);
        self.fixups.push((idx, Fix::Branch(rs1, rs2, funct3), name));
    }
    fn beq_label(&mut self, rs1: u32, rs2: u32, name: &'static str) {
        self.branch_label(rs1, rs2, 0, name);
    }
    fn bne_label(&mut self, rs1: u32, rs2: u32, name: &'static str) {
        self.branch_label(rs1, rs2, 1, name);
    }
    /// Load a 64-bit constant by byte chunks (rd only).
    fn li64(&mut self, rd: u32, val: u64) {
        let bytes = val.to_be_bytes();
        let mut started = false;
        for b in bytes {
            if !started && b == 0 {
                continue;
            }
            if !started {
                self.addi(rd, 0, b as i32);
                started = true;
            } else {
                self.slli(rd, rd, 8);
                if b != 0 {
                    self.addi(rd, rd, b as i32);
                }
            }
        }
        if !started {
            self.addi(rd, 0, 0);
        }
    }
    fn li_label(&mut self, rd: u32, name: &'static str) {
        // Reserve worst-case li64 length (8 bytes: 15 words);
        // pad with nops after the real sequence at finish.
        let idx = self.words.len();
        for _ in 0..15 {
            self.emit(0x0000_0013);
        }
        self.fixups.push((idx, Fix::Li64(rd), name));
    }
    fn csrw(&mut self, csr: u32, rs1: u32) {
        self.emit((csr << 20) | (rs1 << 15) | (1 << 12) | 0x73);
    }
    fn csrr(&mut self, rd: u32, csr: u32) {
        self.emit((csr << 20) | (2 << 12) | (rd << 7) | 0x73);
    }
    fn fence_i(&mut self) {
        self.emit(0x0000_100F);
    }
    fn sfence(&mut self, rs1: u32, rs2: u32) {
        self.emit((0x09 << 25) | (rs2 << 20) | (rs1 << 15) | 0x73);
    }
    fn hfence_vvma(&mut self, rs1: u32, rs2: u32) {
        self.emit((0x11 << 25) | (rs2 << 20) | (rs1 << 15) | 0x73);
    }
    fn hfence_gvma(&mut self, rs1: u32, rs2: u32) {
        self.emit((0x31 << 25) | (rs2 << 20) | (rs1 << 15) | 0x73);
    }
    fn mret(&mut self) {
        self.emit(0x3020_0073);
    }
    fn sret(&mut self) {
        self.emit(0x1020_0073);
    }
    fn finish(mut self) -> Vec<u8> {
        for (idx, fix, name) in &self.fixups {
            let target = *self.labels.get(name).unwrap_or_else(|| panic!("label {name}"));
            let pc = self.base + 4 * *idx as u64;
            match *fix {
                Fix::Jal(rd) => {
                    let off = target as i64 - pc as i64;
                    assert!(off % 2 == 0 && off.abs() < (1 << 20), "jal range {name}");
                    let u = off as u32;
                    self.words[*idx] = (((u >> 20) & 1) << 31)
                        | (((u >> 1) & 0x3FF) << 21)
                        | (((u >> 11) & 1) << 20)
                        | (((u >> 12) & 0xFF) << 12)
                        | (rd << 7)
                        | 0x6F;
                }
                Fix::Branch(rs1, rs2, f3) => {
                    let off = target as i64 - pc as i64;
                    assert!(off % 2 == 0 && off.abs() < (1 << 12), "branch range {name} off {off}");
                    let u = off as u32;
                    self.words[*idx] = (((u >> 12) & 1) << 31)
                        | (((u >> 5) & 0x3F) << 25)
                        | (rs2 << 20)
                        | (rs1 << 15)
                        | (f3 << 12)
                        | (((u >> 1) & 0xF) << 8)
                        | (((u >> 11) & 1) << 7)
                        | 0x63;
                }
                Fix::Li64(rd) => {
                    // Re-emit li64 into the reserved 15 words.
                    let mut tmp = Asm::new(0);
                    tmp.li64(rd, target);
                    assert!(tmp.words.len() <= 15);
                    for (i, w) in tmp.words.iter().enumerate() {
                        self.words[idx + i] = *w;
                    }
                }
            }
        }
        let mut bytes = Vec::new();
        for w in &self.words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        bytes
    }
}

// Register names used below: a0=10 a7=17 t0=5 t1=6 t2=7 t3=28? no:
// t3=28 is phase bitmap here, so scratch is t0/t1/t2/a0/a7 only
// plus x22..x31 reserved result registers.
const A0: u32 = 10;
const A7: u32 = 17;
const T0: u32 = 5;
const T1: u32 = 6;
const T2: u32 = 7;
const RA: u32 = 1;
const X22: u32 = 22; // M trap cause
const X23: u32 = 23; // M fence marker
const X24: u32 = 24; // stale remap observation
const X25: u32 = 25; // other-ASID sfence observation
const X26: u32 = 26; // global retention observation
const X27: u32 = 27; // self-modify before fence.i observation
const X28: u32 = 28; // phase bitmap
const X29: u32 = 29; // S fault count
const X30: u32 = 30; // last scause
const X31: u32 = 31; // last stval

fn set_phase(a: &mut Asm, bit: u32) {
    a.li64(A7, 1u64 << bit);
    a.or(X28, X28, A7);
}
static mut CHK_N: u32 = 0;
fn uniq(prefix: &'static str) -> &'static str {
    // Leak a unique label name; test-only.
    let n = unsafe {
        CHK_N += 1;
        CHK_N
    };
    Box::leak(format!("{prefix}_{n}").into_boxed_str())
}
fn check_reg_imm(a: &mut Asm, reg: u32, imm: i64, code: i32) {
    let ok = uniq("ok");
    a.li64(A7, imm as u64);
    a.beq_label(reg, A7, ok);
    a.addi(A0, 0, code);
    a.jal_label(0, "s_fail");
    a.label(ok);
}
fn call_va(a: &mut Asm, va: u64) {
    a.li64(T2, va);
    a.jalr(RA, T2, 0);
}
/// Jump to a faulting VA; handler resumes at the next label.
/// After return, x30/x31 hold cause/stval, x29 incremented.
fn fault_jump(a: &mut Asm, va: u64) {
    let resume = uniq("resume");
    a.li_label(T0, resume);
    a.csrw(0x140, T0); // sscratch = resume
    a.li64(T2, va);
    a.jalr(RA, T2, 0);
    a.label(resume);
}
/// Edit L0A PTE at index: value = new_pte (li64), then sfence
/// with addr/asid operands prepared by caller variant.
fn edit_l0a_pte(a: &mut Asm, index: u64, new_pte: u64) {
    a.li64(T0, PT_L0_VA + index * 8);
    a.li64(T1, new_pte);
    a.sd(T1, T0, 0);
}
fn sfence_addr_asid(a: &mut Asm, va: u64, asid: u64) {
    a.li64(T0, va);
    a.addi(T1, 0, asid as i32);
    a.sfence(T0, T1);
}
fn sfence_addr(a: &mut Asm, va: u64) {
    a.li64(T0, va);
    a.sfence(T0, 0);
}

fn m_program() -> Vec<u8> {
    let mut a = Asm::new(M_PA);
    // x22 = 0 (M trap cause), x23 = 0
    a.addi(X22, 0, 0);
    a.addi(X23, 0, 0);
    a.csrr(19, 0x301); // misa, read at halt (H bit evidence)
    // mtvec = m_handler
    a.li_label(T0, "m_handler");
    a.csrw(0x305, T0);
    // medeleg: delegate instruction page fault (12) to S
    a.li64(T0, 1 << 12);
    a.csrw(0x302, T0);
    a.csrw(0x303, 0); // mideleg = 0
    // satp = root1 ASID1; M fetch continues identity even with
    // MPRV=1, MPP=U (fetch uses actual privilege, no MPRV).
    a.li64(T0, satp(ROOT1_PA, ASID1));
    a.csrw(0x180, T0);
    a.li64(T0, 0x2_0000); // mstatus: MPRV=1, MPP=U
    a.csrw(0x300, T0);
    a.addi(T1, 0, 0x5A); // fetched in M under satp+MPRV
    a.addi(T1, T1, 1);
    // MPRV applies to data: load via satp as U faults (13),
    // while the fetch above used actual M privilege.
    a.li64(T2, EXIT_PA);
    a.ld(T1, T2, 0);
    a.csrw(0x300, 0); // clear MPRV
    a.mv(20, X22);
    a.addi(X22, 0, 0);
    // Fence forms in M: sfence.vma executes; hfence forms
    // trap illegal (misa.H clear in the composed config),
    // recorded in x22/x21 by the handler skip path.
    a.sfence(0, 0);
    a.hfence_vvma(0, 0);
    a.hfence_gvma(0, 0);
    a.addi(X23, 0, 0xF1);
    let ok = uniq("mok");
    a.addi(A7, 0, 2);
    a.beq_label(X22, A7, ok);
    a.addi(A0, 0, 90);
    a.jal_label(0, "m_fail");
    a.label(ok);
    // mstatus: MPP=S (01<<11), MPRV kept (mret clears it)
    a.li64(T0, 0x2_0800);
    a.csrw(0x300, T0);
    a.li64(T0, S_VA);
    a.csrw(0x341, T0); // mepc
    a.mret();
    a.label("m_fail");
    a.li64(T2, EXIT_PA);
    a.sd(A0, T2, 0);
    let spin = uniq("mspin");
    a.label(spin);
    a.jal_label(0, spin);
    a.label("m_handler");
    a.csrr(T0, 0x342); // mcause
    a.mv(X22, T0);
    a.csrr(T0, 0x341); // mepc += 4, skip faulting insn
    a.mv(21, T0);
    a.addi(T0, T0, 4);
    a.csrw(0x341, T0);
    a.mret();
    a.finish()
}

fn s_program() -> Vec<u8> {
    let mut a = Asm::new(S_VA);
    for r in [X24, X25, X26, X27, X28, X29, X30, X31] {
        a.addi(r, 0, 0);
    }
    a.li64(T0, HANDLER_VA);
    a.csrw(0x105, T0); // stvec
    a.csrw(0x140, 0); // sscratch

    // Phase 0: hot loop under paging, fence.i between halves.
    // t0 sum, t1 i, t2 limit (a7 scratch in set_phase only
    // after loop). Filler uses x11..x16.
    a.addi(T0, 0, 0);
    a.addi(T1, 0, 0);
    a.addi(T2, 0, 400);
    a.label("loop");
    for k in 0..6u32 {
        a.addi(11 + k, 11 + k, 1);
    }
    a.addi(T1, T1, 1);
    a.add(T0, T0, T1);
    a.bne_label(T1, T2, "loop");
    a.addi(A7, 0, 800);
    let done = uniq("loopdone");
    a.beq_label(T2, A7, done);
    a.fence_i();
    a.addi(T2, 0, 800);
    a.jal_label(0, "loop");
    a.label(done);
    // sum 1..=800 = 320400
    a.li64(A7, 320_400);
    let sumok = uniq("sumok");
    a.beq_label(T0, A7, sumok);
    a.addi(A0, 0, 1);
    a.jal_label(0, "s_fail");
    a.label(sumok);
    set_phase(&mut a, 0);

    // Phase 1: megapage leaf, offset splice at +0 and +0x8000.
    call_va(&mut a, MEGA_VA);
    check_reg_imm(&mut a, A0, 0x4D, 2);
    call_va(&mut a, MEGA_VA + 0x8000);
    check_reg_imm(&mut a, A0, 0x4E, 3);
    set_phase(&mut a, 1);

    // Phase 2: global + alt stubs under ASID1.
    call_va(&mut a, GLOBAL_VA);
    check_reg_imm(&mut a, A0, 0x61, 4);
    call_va(&mut a, ALT_VA);
    check_reg_imm(&mut a, A0, 0xA1, 5);
    set_phase(&mut a, 2);

    // Phase 3: remap alt A->B; stale observation, then scoped
    // sfence.vma addr+ASID1 must expose B.
    edit_l0a_pte(&mut a, 5, pte(ALT_B_PA, F_V | F_R | F_X | F_A));
    call_va(&mut a, ALT_VA);
    a.mv(X24, A0);
    sfence_addr_asid(&mut a, ALT_VA, ASID1);
    call_va(&mut a, ALT_VA);
    check_reg_imm(&mut a, A0, 0xB2, 6);
    set_phase(&mut a, 3);

    // Phase 4: remap alt B->A; sfence other ASID observation,
    // then sfence.vma x0,x0 must expose A.
    edit_l0a_pte(&mut a, 5, pte(ALT_A_PA, F_V | F_R | F_X | F_A));
    a.addi(T1, 0, ASID2 as i32);
    a.sfence(0, T1);
    call_va(&mut a, ALT_VA);
    a.mv(X25, A0);
    a.sfence(0, 0);
    call_va(&mut a, ALT_VA);
    check_reg_imm(&mut a, A0, 0xA1, 7);
    set_phase(&mut a, 4);

    // Phase 5: global retention under ASID-scoped sfence.
    // Edit global PTE -> B stub; sfence addr+ASID1 must not
    // flush the global entry (observation in x26); addr-only
    // sfence then exposes B; restore and expose 0x61 again.
    edit_l0a_pte(&mut a, 4, pte(ALT_B_PA, F_V | F_R | F_X | F_G | F_A));
    sfence_addr_asid(&mut a, GLOBAL_VA, ASID1);
    call_va(&mut a, GLOBAL_VA);
    a.mv(X26, A0);
    sfence_addr(&mut a, GLOBAL_VA);
    call_va(&mut a, GLOBAL_VA);
    check_reg_imm(&mut a, A0, 0xB2, 8);
    edit_l0a_pte(&mut a, 4, pte(GLOBAL_PA, F_V | F_R | F_X | F_G | F_A));
    sfence_addr(&mut a, GLOBAL_VA);
    call_va(&mut a, GLOBAL_VA);
    check_reg_imm(&mut a, A0, 0x61, 9);
    set_phase(&mut a, 5);

    // Phase 6: ASID switch. Root2 alt -> B, global shared.
    a.li64(T0, satp(ROOT2_PA, ASID2));
    a.csrw(0x180, T0);
    a.sfence(0, 0);
    call_va(&mut a, ALT_VA);
    check_reg_imm(&mut a, A0, 0xB2, 10);
    call_va(&mut a, GLOBAL_VA);
    check_reg_imm(&mut a, A0, 0x61, 11);
    a.li64(T0, satp(ROOT1_PA, ASID1));
    a.csrw(0x180, T0);
    // No sfence: ASID-tagged entry or re-walk both give A.
    call_va(&mut a, ALT_VA);
    check_reg_imm(&mut a, A0, 0xA1, 12);
    set_phase(&mut a, 6);

    // Phase 7: execute-permission removal. Alt resident and
    // executable; clear X, scoped sfence, fetch must fault
    // (cause 12, stval=ALT_VA); restore X, sfence, runs.
    a.li64(T0, PT_L0_VA + 5 * 8);
    a.ld(T1, T0, 0);
    a.andi(T1, T1, -9); // clear X
    a.sd(T1, T0, 0);
    sfence_addr_asid(&mut a, ALT_VA, ASID1);
    fault_jump(&mut a, ALT_VA);
    check_reg_imm(&mut a, X30, 12, 13);
    check_reg_imm(&mut a, X31, ALT_VA as i64, 14);
    a.li64(T0, PT_L0_VA + 5 * 8);
    a.ld(T1, T0, 0);
    a.ori(T1, T1, 8); // set X
    a.sd(T1, T0, 0);
    sfence_addr_asid(&mut a, ALT_VA, ASID1);
    call_va(&mut a, ALT_VA);
    check_reg_imm(&mut a, A0, 0xA1, 15);
    set_phase(&mut a, 7);

    // Phase 8: fetch faults: no-exec leaf, unmapped, user page.
    fault_jump(&mut a, NOEXEC_VA);
    check_reg_imm(&mut a, X30, 12, 16);
    check_reg_imm(&mut a, X31, NOEXEC_VA as i64, 17);
    fault_jump(&mut a, UNMAPPED_VA);
    check_reg_imm(&mut a, X30, 12, 18);
    check_reg_imm(&mut a, X31, UNMAPPED_VA as i64, 19);
    fault_jump(&mut a, USER_VA);
    check_reg_imm(&mut a, X30, 12, 20);
    check_reg_imm(&mut a, X31, USER_VA as i64, 21);
    check_reg_imm(&mut a, X29, 4, 22); // 1 perm + 3 here
    set_phase(&mut a, 8);

    // Phase 9: self-modifying code + fence.i in S.
    a.jal_label(RA, "selfmod");
    check_reg_imm(&mut a, A0, 0x51, 23);
    // store addi a0,x0,0x52 over selfmod first word
    let new_word: u32 = (0x52 << 20) | (A0 << 7) | 0x13;
    a.li_label(T0, "selfmod");
    a.li64(T1, new_word as u64);
    a.sw(T1, T0, 0);
    a.jal_label(RA, "selfmod");
    a.mv(X27, A0); // observation before fence.i
    a.fence_i();
    a.jal_label(RA, "selfmod");
    check_reg_imm(&mut a, A0, 0x52, 24);
    set_phase(&mut a, 9);

    // Phase 10: bare-root identity fetch in S. Identity stub
    // sits at VA==PA, drops satp to 0, fetches identity,
    // restores satp, returns.
    call_va(&mut a, IDENTITY_VA);
    check_reg_imm(&mut a, A0, 0x1D, 25);
    // Paging still works after identity excursion.
    call_va(&mut a, ALT_VA);
    check_reg_imm(&mut a, A0, 0xA1, 26);
    set_phase(&mut a, 10);

    a.addi(A0, 0, 0);
    a.jal_label(0, "s_fail");
    a.label("selfmod");
    a.addi(A0, 0, 0x51);
    a.ret();
    a.label("s_fail");
    a.li64(T2, EXIT_VA);
    a.sd(A0, T2, 0);
    let spin = uniq("sspin");
    a.label(spin);
    a.jal_label(0, spin);
    a.finish()
}

fn handler_program() -> Vec<u8> {
    let mut a = Asm::new(HANDLER_VA);
    a.csrr(T0, 0x142); // scause
    a.mv(X30, T0);
    a.csrr(T0, 0x143); // stval
    a.mv(X31, T0);
    a.addi(X29, X29, 1);
    a.csrr(T0, 0x140); // sscratch = resume
    a.csrw(0x141, T0); // sepc
    a.sret();
    a.finish()
}

fn identity_program() -> Vec<u8> {
    let mut a = Asm::new(IDENTITY_VA);
    a.csrw(0x180, 0); // satp = bare
    a.sfence(0, 0);
    a.addi(A0, 0, 0x1D);
    a.li64(T0, satp(ROOT1_PA, ASID1));
    a.csrw(0x180, T0);
    a.sfence(0, 0);
    a.ret();
    a.finish()
}

fn stub(marker: i32) -> Vec<u8> {
    let mut a = Asm::new(0);
    a.addi(A0, 0, marker);
    a.ret();
    a.finish()
}

fn table(entries: &[(usize, u64)]) -> Vec<u8> {
    let mut t = vec![0u64; 512];
    for (i, v) in entries {
        t[*i] = *v;
    }
    let mut bytes = Vec::new();
    for v in t {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

fn program() -> Vec<u8> {
    let m = m_program();
    let s = s_program();
    assert!(m.len() < 0x1000, "M program overflow {}", m.len());
    assert!(s.len() < 0x1000, "S program overflow {}", s.len());
    let handler = handler_program();
    let identity = identity_program();
    let rx = F_V | F_R | F_X | F_A;
    let rwx = F_V | F_R | F_W | F_X | F_A | F_D;
    let rw = F_V | F_R | F_W | F_A | F_D;
    // L0A: index = VPN0 of S_VA-relative pages
    let l0a = table(&[
        (0, pte(S_CODE_PA, rwx)),
        (1, pte(MAILBOX_PA, rw)),
        (2, pte(NOEXEC_PA, rw)),
        (3, pte(EXIT_PA, rw)),
        (4, pte(GLOBAL_PA, rx | F_G)),
        (5, pte(ALT_A_PA, rx)),
        (6, pte(HANDLER_PA, rx)),
        (7, pte(ROOT1_PA, rw)),
        (8, pte(L1A_PA, rw)),
        (9, pte(L0A_PA, rw)),
        (11, pte(USER_PA, rx | F_U)),
    ]);
    // L0B: same map, alt -> B (ASID2 root)
    let l0b = table(&[
        (0, pte(S_CODE_PA, rwx)),
        (1, pte(MAILBOX_PA, rw)),
        (2, pte(NOEXEC_PA, rw)),
        (3, pte(EXIT_PA, rw)),
        (4, pte(GLOBAL_PA, rx | F_G)),
        (5, pte(ALT_B_PA, rx)),
        (6, pte(HANDLER_PA, rx)),
        (7, pte(ROOT1_PA, rw)),
        (8, pte(L1A_PA, rw)),
        (9, pte(L0A_PA, rw)),
        (11, pte(USER_PA, rx | F_U)),
    ]);
    let l1a = table(&[(2, pte(L0A_PA, F_V)), (3, pte(MEGA_PA, rx))]);
    let l1b = table(&[(2, pte(L0B_PA, F_V)), (3, pte(MEGA_PA, rx))]);
    let root1 = table(&[(0, pte(L1A_PA, F_V)), (2, pte(L1C_PA, F_V))]);
    let root2 = table(&[(0, pte(L1B_PA, F_V)), (2, pte(L1C_PA, F_V))]);
    // Identity VA 0x8000_9000: VPN2=2, VPN1=0, VPN0=9
    let l1c = table(&[(0, pte(L0C_PA, F_V))]);
    let l0c = table(&[(9, pte(IDENTITY_PA, rx))]);

    let global_stub = stub(0x61);
    let alt_a_stub = stub(0xA1);
    let alt_b_stub = stub(0xB2);
    let user_stub = stub(0x55);
    let noexec_stub = stub(0x4E);
    let mega_stub = stub(0x4D);
    let mega_stub2 = stub(0x4E);
    let segs: Vec<(u64, &[u8], usize)> = vec![
        (M_PA, &m, m.len()),
        (S_CODE_PA, &s, s.len()),
        (NOEXEC_PA, &noexec_stub, noexec_stub.len()),
        (GLOBAL_PA, &global_stub, global_stub.len()),
        (ALT_A_PA, &alt_a_stub, alt_a_stub.len()),
        (HANDLER_PA, &handler, handler.len()),
        (ALT_B_PA, &alt_b_stub, alt_b_stub.len()),
        (IDENTITY_PA, &identity, identity.len()),
        (USER_PA, &user_stub, user_stub.len()),
        (MEGA_PA, &mega_stub, mega_stub.len()),
        (MEGA_PA + 0x8000, &mega_stub2, mega_stub2.len()),
        (ROOT1_PA, &root1, root1.len()),
        (L1A_PA, &l1a, l1a.len()),
        (L0A_PA, &l0a, l0a.len()),
        (ROOT2_PA, &root2, root2.len()),
        (L1B_PA, &l1b, l1b.len()),
        (L0B_PA, &l0b, l0b.len()),
        (L1C_PA, &l1c, l1c.len()),
        (L0C_PA, &l0c, l0c.len()),
    ];
    build_minimal_elf(M_PA, &segs)
}

type TraceTb = O3CoreCachehierTb<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, true, 8>;

fn run_large<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("panicked");
}

fn itlb_valid(tb: &TraceTb) -> Vec<(u64, u64, u8, u16, bool, u8)> {
    tb.cpu
        .mmu
        .borrow()
        .state_itlb
        .iter()
        .filter(|e| e.valid)
        .map(|e| (e.vtag, e.ppn, e.size, e.asid, e.global, e.perm))
        .collect()
}
fn icache_valid_tags(tb: &TraceTb) -> usize {
    tb.cpu
        .icache
        .borrow()
        .state_tag_valid
        .iter()
        .flat_map(|b| b.iter())
        .flat_map(|s| s.iter())
        .filter(|v| **v)
        .count()
}

#[test]
fn composed_sv39_paging_cachehier_evidence() {
    run_large(|| {
        let elf = program();
        let cfg = CacheHierConfig { max_cycles: 100_000, ..Default::default() };
        let mut tb = TraceTb::new_configured(cfg);
        tb.load_elf_bytes(&elf).unwrap();
        let rc = match tb.run_until_halt() {
            Ok(rc) => rc,
            Err(e) => {
                let regs: Vec<u64> = (0..32).map(|r| tb.read_xreg(r)).collect();
                eprintln!("HALT-ERR {e} pc={:#x} regs={regs:x?} itlb={:?}", tb.commit_pc(), itlb_valid(&tb));
                panic!("halt error");
            }
        };
        let regs: Vec<u64> = (19..=31).map(|r| tb.read_xreg(r)).collect();
        let fetch = tb.cpu.core.frontend.fetch.borrow();
        let bld = tb.cpu.core.control.trace_builder.as_ref().unwrap().borrow();
        let dir = tb.cpu.core.frontend.trace_dir.as_ref().unwrap().borrow();
        let itlb = itlb_valid(&tb);
        eprintln!(
            "PAGING rc={rc} cycles={} committed={} regs19_31={:x?} check_sent={} check_hits={} \
             check_misses={} revokes={} published={} dir_lookups={} dir_installs={} dir_invs={} \
             icache_valid_tags={} icache_epoch={}",
            tb.cycles,
            tb.committed_inst_count(),
            regs,
            fetch.state_perf_check_only_sent.get(),
            fetch.state_perf_check_hits.get(),
            fetch.state_perf_check_misses.get(),
            fetch.state_perf_line_ref_revokes.get(),
            bld.perf_published.get(),
            dir.perf_lookups.get(),
            dir.perf_installs.get(),
            dir.perf_invalidations.get(),
            icache_valid_tags(&tb),
            tb.cpu.icache.borrow().state_flush_epoch,
        );
        for (vtag, ppn, size, asid, global, perm) in &itlb {
            eprintln!(
                "ITLB vtag={vtag:#x} va={:#x} ppn={ppn:#x} pa={:#x} size={size} asid={asid} global={global} perm={perm:#b}",
                vtag << 12,
                ppn << 12
            );
        }
        assert_eq!(rc, 0, "paging program check failed, regs={regs:x?}");
        assert_eq!(regs[0] & (1 << 7), 0, "misa.H clear composed: {:#x}", regs[0]);
        assert_eq!(regs[1], 13, "MPRV data load page fault");
        assert_eq!(regs[3], 2, "hfence illegal in M: misa.H clear composed");
        assert_eq!(regs[4], 0xF1, "M fence marker");
        assert_eq!(regs[9], 0x7FF, "phase bitmap 0..=10");
        assert_eq!(regs[10], 4, "S fault count");
        assert_eq!(regs[11], 12, "last scause instruction page fault");
        assert_eq!(regs[12], USER_VA, "last stval");
        assert!(bld.perf_published.get() > 0, "trace capture under paging");
        assert!(fetch.state_perf_check_hits.get() > 0, "trace check-hit under paging");
        // Later sfence.vma x0,x0 phases flush megapage/global
        // entries; their evidence is the functional markers in
        // phases 1/5/6. End state keeps ASID1 code/alt/identity.
        assert!(itlb.len() >= 3, "ITLB entries at halt: {itlb:?}");
        assert!(itlb.iter().all(|e| e.3 == ASID1 as u16));
    });
}

#[test]
fn composed_reset_clears_tlb_and_icache() {
    run_large(|| {
        let elf = program();
        let cfg = CacheHierConfig { max_cycles: 100_000, ..Default::default() };
        let mut tb = TraceTb::new_configured(cfg);
        tb.load_elf_bytes(&elf).unwrap();
        let rc = tb.run_until_halt().unwrap();
        assert_eq!(rc, 0);
        let itlb_before = itlb_valid(&tb).len();
        let dtlb_before = tb.cpu.mmu.borrow().state_dtlb.iter().filter(|e| e.valid).count();
        let tags_before = icache_valid_tags(&tb);
        let epoch_before = tb.cpu.icache.borrow().state_flush_epoch;
        eprintln!(
            "RESET before itlb={itlb_before} dtlb={dtlb_before} icache_tags={tags_before} epoch={epoch_before}"
        );
        assert!(itlb_before > 0 && tags_before > 0);
        tb.sim_reset();
        let itlb_after = itlb_valid(&tb).len();
        let dtlb_after = tb.cpu.mmu.borrow().state_dtlb.iter().filter(|e| e.valid).count();
        let l2_after = tb
            .cpu
            .mmu
            .borrow()
            .state_l2_valid
            .iter()
            .flat_map(|s| s.iter())
            .filter(|v| **v)
            .count();
        let tags_after = icache_valid_tags(&tb);
        let repl_after: u32 = tb.cpu.icache.borrow().state_repl_bits.iter().sum();
        let epoch_after = tb.cpu.icache.borrow().state_flush_epoch;
        eprintln!(
            "RESET after itlb={itlb_after} dtlb={dtlb_after} l2={l2_after} icache_tags={tags_after} repl={repl_after} epoch={epoch_after}"
        );
        assert_eq!(itlb_after, 0, "neighbour ITLB reset");
        assert_eq!(dtlb_after, 0, "neighbour DTLB reset");
        assert_eq!(l2_after, 0, "neighbour L2 TLB reset");
        assert_eq!(tags_after, 0, "ICache tag reset");
        assert_eq!(repl_after, 0, "ICache replacement reset");
    });
}
