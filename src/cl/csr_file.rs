//! CSRFile: per-thread RISC-V CSR storage, WARL legalizers, hardware debug
//! triggers (MCONTROL), physical `fflags` SRAM (D9 / ADR 0050), atomic
//! `trap_write` (ADR 0040), `fp_dirty` (F3), and CL-5 base counters,
//! converted from `csr_file_cl.py`.
//!
//! Native Ratchet design:
//! - Read ports (`read`, `read_vm_context`, `read_triggers`, `fflags_read`)
//!   are `#[callee(family)]` so multiple core blocks (Commit, Fetch, 5
//!   ReadOperands) bind cleanly without PyMTL3 fan-out aliases.
//! - Because Ratchet `#[callee]` methods cannot call `#[caller]` ports,
//!   `up_sample_mapped` (`#[once]`) samples `fflags_arch_read` and
//!   `instret_count_read` into `vis = bypass` pending slots at the start of
//!   each cycle, before any `read` callee runs.
//! - Pure WARL legalizers live in `pub mod pure` (`#[ratchet::cl_pure]`) so
//!   both `CSRFile` and downstream blocks (`FUPool`, `Commit`) share one
//!   verified implementation.

use crate::cl::params::{
    FLAT_INDEX_BASE_FFLAGS, MAX_THREADS, NUM_ARCH_INT_REGS, NUM_PHYS_FFLAGS_REGS,
    WRITE_PORTS_FFLAGS,
};
use crate::cl::types::{
    TrapUpdateSet, TriggerData, VMContext, TRAP_UPDATE_SLOTS, TRIGGER_DISABLED,
};
use ratchet::{cl_component, cl_impl, Caller, ClTrace, Pending, PendingBatch};

// ---- CSR address & seed constants ----

pub const MISA_DEFAULT: u64 = crate::isa::gen::isa_config::MISA_DEFAULT;
pub const MISA_MUTABLE_MASK: u64 = crate::isa::gen::isa_config::MISA_MUTABLE_MASK;
pub const MARCHID_DEFAULT: u64 = crate::isa::gen::isa_config::MARCHID;
pub const MISA_DEFAULT_E: u64 = 0x8000_0000_0014_103F;
pub const MISA_WRITE_MASK_LETTERS: u64 = 0x0021_10AF;

pub const MISCREG_PRV_KEY: u32 = 0x8000_0001;

pub const FP_FFLAGS: u32 = 0x001;
pub const FP_FRM: u32 = 0x002;
pub const FP_FCSR: u32 = 0x003;

pub const CSR_CYCLE: u32 = 0xC00;
pub const CSR_TIME: u32 = 0xC01;
pub const CSR_INSTRET: u32 = 0xC02;
pub const CSR_MCYCLE: u32 = 0xB00;
pub const CSR_MINSTRET: u32 = 0xB02;

pub const TRIGGER_TSELECT: u32 = 0x7A0;
pub const TRIGGER_TDATA1: u32 = 0x7A1;
pub const TRIGGER_TDATA2: u32 = 0x7A2;
pub const TRIGGER_TDATA3: u32 = 0x7A3;
pub const TRIGGER_TINFO: u32 = 0x7A4;
pub const TRIGGER_COUNT: usize = 4;

pub const TRIGGER_TYPE_MCONTROL: u64 = 2;
pub const TRIGGER_TYPE_MCONTROL6: u64 = 6;
pub const TRIGGER_TYPE_DISABLED: u64 = 15;

pub const TINFO_DEFAULT: u64 = (1u64 << TRIGGER_TYPE_MCONTROL)
    | (1u64 << TRIGGER_TYPE_MCONTROL6)
    | (1u64 << TRIGGER_TYPE_DISABLED)
    | (1u64 << 24);

pub const PMP_L: u64 = 0x80;
pub const PMP_A: u64 = 0x18;
pub const PMP_TOR: u64 = 0x08;
pub const MSECCFG_RLB: u64 = 0x4;
pub const PMPADDR_WRITE_MASK: u64 = 0x003F_FFFF_FFFF_FFFF;

pub const TRAP_WRITE_KEYS: [u32; TRAP_UPDATE_SLOTS] = [
    0x300,           // 0: mstatus
    0x341,           // 1: mepc
    0x342,           // 2: mcause
    0x343,           // 3: mtval
    0x34A,           // 4: mtinst
    0x34B,           // 5: mtval2
    0x141,           // 6: sepc
    0x142,           // 7: scause
    0x143,           // 8: stval
    0x643,           // 9: htval
    0x64A,           // 10: htinst
    MISCREG_PRV_KEY, // 11: prv
    0xC20,           // 12: vl
    0xC21,           // 13: vtype
    0x00F,           // 14: vcsr
];

pub const TRAP_IDX_MSTATUS: usize = 0;
pub const TRAP_IDX_MEPC: usize = 1;
pub const TRAP_IDX_MCAUSE: usize = 2;
pub const TRAP_IDX_MTVAL: usize = 3;
pub const TRAP_IDX_MTINST: usize = 4;
pub const TRAP_IDX_MTVAL2: usize = 5;
pub const TRAP_IDX_SEPC: usize = 6;
pub const TRAP_IDX_SCAUSE: usize = 7;
pub const TRAP_IDX_STVAL: usize = 8;
pub const TRAP_IDX_HTVAL: usize = 9;
pub const TRAP_IDX_HTINST: usize = 10;
pub const TRAP_IDX_PRV: usize = 11;
pub const TRAP_IDX_VL: usize = 12;
pub const TRAP_IDX_VTYPE: usize = 13;
pub const TRAP_IDX_VCSR: usize = 14;

/// One thread's committed CSR storage (Form B expanded, 94 storage slots).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CSRState {
    pub fcsr: u64,
    pub mstatus: u64,
    pub misa: u64,
    pub medeleg: u64,
    pub mideleg: u64,
    pub mie: u64,
    pub mtvec: u64,
    pub mcounteren: u64,
    pub menvcfg: u64,
    pub senvcfg: u64,
    pub mstatush: u64,
    pub mcountinhibit: u64,
    pub mscratch: u64,
    pub mepc: u64,
    pub mcause: u64,
    pub mtval: u64,
    pub mip: u64,
    pub mtinst: u64,
    pub mtval2: u64,
    pub stvec: u64,
    pub scounteren: u64,
    pub sscratch: u64,
    pub sepc: u64,
    pub scause: u64,
    pub stval: u64,
    pub satp: u64,
    pub vsstatus: u64,
    pub vstvec: u64,
    pub vsepc: u64,
    pub vscause: u64,
    pub vstval: u64,
    pub vsatp: u64,
    pub hstatus: u64,
    pub henvcfg: u64,
    pub htval: u64,
    pub htinst: u64,
    pub hgatp: u64,
    pub pmpcfg0: u64,
    pub pmpcfg1: u64,
    pub pmpcfg2: u64,
    pub pmpcfg3: u64,
    pub mhpmevent: [u64; 29],
    pub pmpaddr: [u64; 16],
    pub vl: u64,
    pub vtype: u64,
    pub vcsr: u64,
    pub vlenb: u64,
    pub marchid: u64,
    pub prv: u64,
    pub miscreg_status: u64,
    pub miscreg_sepc: u64,
    pub miscreg_mcause: u64,
    pub miscreg_mtvec: u64,
    pub present_lo: u64,
    pub present_hi: u64,
}

pub const CSR_STATE_ZERO: CSRState = CSRState {
    fcsr: 0,
    mstatus: 0,
    misa: 0,
    medeleg: 0,
    mideleg: 0,
    mie: 0,
    mtvec: 0,
    mcounteren: 0,
    menvcfg: 0,
    senvcfg: 0,
    mstatush: 0,
    mcountinhibit: 0,
    mscratch: 0,
    mepc: 0,
    mcause: 0,
    mtval: 0,
    mip: 0,
    mtinst: 0,
    mtval2: 0,
    stvec: 0,
    scounteren: 0,
    sscratch: 0,
    sepc: 0,
    scause: 0,
    stval: 0,
    satp: 0,
    vsstatus: 0,
    vstvec: 0,
    vsepc: 0,
    vscause: 0,
    vstval: 0,
    vsatp: 0,
    hstatus: 0,
    henvcfg: 0,
    htval: 0,
    htinst: 0,
    hgatp: 0,
    pmpcfg0: 0,
    pmpcfg1: 0,
    pmpcfg2: 0,
    pmpcfg3: 0,
    mhpmevent: [0; 29],
    pmpaddr: [0; 16],
    vl: 0,
    vtype: 0,
    vcsr: 0,
    vlenb: 0,
    marchid: 0,
    prv: 0,
    miscreg_status: 0,
    miscreg_sepc: 0,
    miscreg_mcause: 0,
    miscreg_mtvec: 0,
    present_lo: 0,
    present_hi: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct CsrWriteReq {
    pub tid: usize,
    pub csr_num: u32,
    pub value: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct TrapWriteSlot {
    pub tid: usize,
    pub updates: TrapUpdateSet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ClTrace)]
pub struct FflagsWrite {
    pub phys_idx: usize,
    pub value: u8,
}

#[ratchet::cl_pure]
pub mod pure {
    use super::{
        CSRState, CSR_STATE_ZERO, MARCHID_DEFAULT, MISA_DEFAULT, MISA_DEFAULT_E, MISA_MUTABLE_MASK,
        MISCREG_PRV_KEY, PMPADDR_WRITE_MASK, PMP_A, PMP_L, PMP_TOR, TRIGGER_TYPE_DISABLED,
        TRIGGER_TYPE_MCONTROL, TRIGGER_TYPE_MCONTROL6,
    };
    use crate::cl::params::VEC_DATA_WIDTH;

    pub fn misa_seed_for_num_arch_int_regs(num_arch_int_regs: usize) -> u64 {
        if num_arch_int_regs == 16 {
            MISA_DEFAULT_E
        } else {
            MISA_DEFAULT
        }
    }

    pub fn enables_for_misa(misa_val: u64) -> crate::isa::pure::Enables {
        let mut en = crate::isa::pure::default_enables(1, true);
        en.cur.a = (misa_val & (1u64 << 0)) != 0;
        en.cur.b = (misa_val & (1u64 << 1)) != 0;
        en.cur.c = (misa_val & (1u64 << 2)) != 0;
        en.cur.d = (misa_val & (1u64 << 3)) != 0;
        en.cur.f = (misa_val & (1u64 << 5)) != 0;
        en.cur.h = (misa_val & (1u64 << 7)) != 0;
        en.cur.m = (misa_val & (1u64 << 12)) != 0;
        en.cur.s = (misa_val & (1u64 << 18)) != 0;
        en.cur.u = (misa_val & (1u64 << 20)) != 0;
        en.cur.v = (misa_val & (1u64 << 21)) != 0;
        en.hs.a = en.cur.a;
        en.hs.b = en.cur.b;
        en.hs.c = en.cur.c;
        en.hs.d = en.cur.d;
        en.hs.f = en.cur.f;
        en.hs.h = en.cur.h;
        en.hs.m = en.cur.m;
        en.hs.s = en.cur.s;
        en.hs.u = en.cur.u;
        en.hs.v = en.cur.v;
        en
    }

    pub fn legalize_mstatus_storage(cur: u64, value: u64, misa_val: u64) -> u64 {
        let en = enables_for_misa(misa_val);
        let mut out =
            crate::isa::pure::legalize_mstatus(crate::isa::pure::Mstatus { bits: cur }, value, en)
                .bits;
        if !en.cur.v {
            out &= !0x600;
            if (out & 0x6000) != 0x6000 {
                out &= !(1u64 << 63);
            }
        }
        out
    }

    pub fn legalize_medeleg_storage(value: u64, misa_val: u64) -> u64 {
        let en = enables_for_misa(misa_val);
        crate::isa::pure::legalize_medeleg(crate::isa::pure::Medeleg { bits: 0 }, value, en).bits
            & crate::isa::gen::isa_config::MEDELEG_MASK
    }

    pub fn legalize_mideleg_storage(value: u64, misa_val: u64) -> u64 {
        let en = enables_for_misa(misa_val);
        crate::isa::pure::legalize_mideleg(crate::isa::pure::Minterrupts { bits: 0 }, value, en)
            .bits
            & crate::isa::gen::isa_config::MIDELEG_MASK
    }

    pub fn legalize_senvcfg_storage(value: u64, misa_val: u64) -> u64 {
        let en = enables_for_misa(misa_val);
        crate::isa::pure::legalize_senvcfg(crate::isa::pure::SEnvcfg { bits: 0 }, value, en).bits
    }

    pub fn legalize_misa_storage(cur: u64, value: u64, insn_npc: Option<u64>, max_isa: u64) -> u64 {
        let en = enables_for_misa(max_isa);
        let mut sys = crate::isa::pure::sys_state_zero(en, crate::isa::pure::Priv::PrivM);
        sys.next_pc = match insn_npc {
            Some(npc) => npc,
            None => 0,
        };
        let eff_val = (cur & !MISA_MUTABLE_MASK) | (value & MISA_MUTABLE_MASK);
        let (res, _) =
            crate::isa::pure::legalize_misa(crate::isa::pure::Misa { bits: cur }, eff_val, en, sys);
        res.bits
    }

    pub fn legalize_pmpaddr_storage(
        cur: u64,
        value: u64,
        entry_cfg: u64,
        next_cfg: u64,
        has_next: bool,
        rlb: bool,
    ) -> u64 {
        let locked = (!rlb) && ((entry_cfg & PMP_L) != 0);
        let next_locked_and_tor =
            has_next && (!rlb) && ((next_cfg & PMP_L) != 0) && ((next_cfg & PMP_A) == PMP_TOR);
        if locked || next_locked_and_tor {
            cur
        } else {
            value & PMPADDR_WRITE_MASK
        }
    }

    pub fn legalize_mip_storage(cur: u64, value: u64) -> u64 {
        (cur & !0x222) | (value & 0x222)
    }

    pub fn legalize_tdata1(value: u64) -> u64 {
        let t = (value >> 60) & 0xF;
        if t != TRIGGER_TYPE_MCONTROL && t != TRIGGER_TYPE_MCONTROL6 {
            return (TRIGGER_TYPE_DISABLED << 60) | (((value >> 59) & 1) << 59);
        }
        let dmode = (value >> 59) & 1;
        let hit = (value >> 20) & 1;
        let select = (value >> 19) & 1;
        let execute = (value >> 2) & 1;
        let load = value & 1;
        let timing = if execute != 0 {
            0
        } else if select != 0 && load != 0 {
            1
        } else {
            (value >> 18) & 1
        };
        let action_in = (value >> 12) & 0xF;
        let action = if action_in > 3 || (action_in == 1 && dmode == 0) {
            0
        } else {
            action_in
        };
        let chain = (value >> 11) & 1;
        let match_in = (value >> 7) & 0xF;
        let m_field =
            if match_in == 0 || match_in == 2 || match_in == 3 || match_in == 4 || match_in == 5 {
                match_in
            } else {
                0
            };
        let m = (value >> 6) & 1;
        let s_bit = (value >> 4) & 1;
        let u = (value >> 3) & 1;
        let store = (value >> 1) & 1;
        (t << 60)
            | (dmode << 59)
            | (hit << 20)
            | (select << 19)
            | (timing << 18)
            | (action << 12)
            | (chain << 11)
            | (m_field << 7)
            | (m << 6)
            | (s_bit << 4)
            | (u << 3)
            | (execute << 2)
            | (store << 1)
            | load
    }

    pub fn derive_status_view(val: u64) -> u64 {
        let mut v = val & !0x18000;
        v &= !(1u64 << 63);
        if (v & 0x6000) == 0x6000 || (v & 0x600) == 0x600 {
            v |= 1u64 << 63;
        }
        v
    }

    pub fn trap_write_key(idx: usize) -> u32 {
        match idx {
            0 => 0x300,
            1 => 0x341,
            2 => 0x342,
            3 => 0x343,
            4 => 0x34A,
            5 => 0x34B,
            6 => 0x141,
            7 => 0x142,
            8 => 0x143,
            9 => 0x643,
            10 => 0x64A,
            11 => MISCREG_PRV_KEY,
            12 => 0xC20,
            13 => 0xC21,
            14 => 0x00F,
            _ => 0,
        }
    }

    pub fn is_trans_csr(csr_num: u32) -> bool {
        csr_num == 0x100
            || csr_num == 0x300
            || csr_num == 0x180
            || csr_num == 0x280
            || csr_num == 0x680
            || csr_num == 0x30A
            || csr_num == 0x10A
            || csr_num == 0x60A
            || csr_num == 0x600
            || csr_num == MISCREG_PRV_KEY
    }

    pub fn csr_state_read(state: CSRState, csr_num: u32) -> u64 {
        if csr_num == 0x003 {
            state.fcsr
        } else if csr_num == 0x300 {
            state.mstatus
        } else if csr_num == 0x301 {
            state.misa
        } else if csr_num == 0x302 {
            state.medeleg
        } else if csr_num == 0x303 {
            state.mideleg
        } else if csr_num == 0x304 {
            state.mie
        } else if csr_num == 0x305 {
            state.mtvec
        } else if csr_num == 0x306 {
            state.mcounteren
        } else if csr_num == 0x30A {
            state.menvcfg
        } else if csr_num == 0x310 {
            state.mstatush
        } else if csr_num == 0x320 {
            state.mcountinhibit
        } else if csr_num == 0x340 {
            state.mscratch
        } else if csr_num == 0x341 {
            state.mepc
        } else if csr_num == 0x342 {
            state.mcause
        } else if csr_num == 0x343 {
            state.mtval
        } else if csr_num == 0x344 {
            state.mip
        } else if csr_num == 0x34A {
            state.mtinst
        } else if csr_num == 0x34B {
            state.mtval2
        } else if csr_num == 0x105 {
            state.stvec
        } else if csr_num == 0x106 {
            state.scounteren
        } else if csr_num == 0x10A {
            state.senvcfg
        } else if csr_num == 0x140 {
            state.sscratch
        } else if csr_num == 0x141 {
            state.sepc
        } else if csr_num == 0x142 {
            state.scause
        } else if csr_num == 0x143 {
            state.stval
        } else if csr_num == 0x180 {
            state.satp
        } else if csr_num == 0x200 {
            state.vsstatus
        } else if csr_num == 0x205 {
            state.vstvec
        } else if csr_num == 0x241 {
            state.vsepc
        } else if csr_num == 0x242 {
            state.vscause
        } else if csr_num == 0x243 {
            state.vstval
        } else if csr_num == 0x280 {
            state.vsatp
        } else if csr_num == 0x600 {
            state.hstatus
        } else if csr_num == 0x60A {
            state.henvcfg
        } else if csr_num == 0x643 {
            state.htval
        } else if csr_num == 0x64A {
            state.htinst
        } else if csr_num == 0x680 {
            state.hgatp
        } else if csr_num == 0x3A0 {
            state.pmpcfg0
        } else if csr_num == 0x3A1 {
            state.pmpcfg1
        } else if csr_num == 0x3A2 {
            state.pmpcfg2
        } else if csr_num == 0x3A3 {
            state.pmpcfg3
        } else if csr_num >= 0x323 && csr_num <= 0x33F {
            state.mhpmevent[(csr_num - 0x323) as usize]
        } else if csr_num >= 0x3B0 && csr_num <= 0x3BF {
            state.pmpaddr[(csr_num - 0x3B0) as usize]
        } else if csr_num == 0x009 {
            state.vcsr & 0x1
        } else if csr_num == 0x00A {
            (state.vcsr >> 1) & 0x3
        } else if csr_num == 0x00F {
            state.vcsr & 0x7
        } else if csr_num == 0xC20 {
            state.vl
        } else if csr_num == 0xC21 {
            state.vtype
        } else if csr_num == 0xC22 {
            state.vlenb
        } else if csr_num == 0xF12 {
            state.marchid
        } else if csr_num == MISCREG_PRV_KEY {
            state.prv
        } else if csr_num == 2 {
            state.miscreg_status
        } else if csr_num == 4 {
            state.miscreg_sepc
        } else if csr_num == 5 {
            state.miscreg_mcause
        } else if csr_num == 16 {
            state.miscreg_mtvec
        } else {
            0
        }
    }

    fn mark_present(mut state: CSRState, slot: u32) -> CSRState {
        if slot < 64 {
            state.present_lo |= 1u64.wrapping_shl(slot);
        } else {
            state.present_hi |= 1u64.wrapping_shl(slot.wrapping_sub(64));
        }
        state
    }

    pub fn csr_state_write(mut state: CSRState, csr_num: u32, value: u64) -> CSRState {
        if csr_num == 0x003 {
            state.fcsr = value;
            mark_present(state, 0)
        } else if csr_num == 0x300 {
            state.mstatus = value;
            mark_present(state, 1)
        } else if csr_num == 0x301 {
            state.misa = value;
            mark_present(state, 2)
        } else if csr_num == 0x302 {
            state.medeleg = value;
            mark_present(state, 3)
        } else if csr_num == 0x303 {
            state.mideleg = value;
            mark_present(state, 4)
        } else if csr_num == 0x304 {
            state.mie = value;
            mark_present(state, 5)
        } else if csr_num == 0x305 {
            state.mtvec = value;
            mark_present(state, 6)
        } else if csr_num == 0x306 {
            state.mcounteren = value & crate::isa::gen::isa_config::MCOUNTEREN_WRITABLE_BITS;
            mark_present(state, 7)
        } else if csr_num == 0x30A {
            // Svadu not claimed: ADUE (bit 61) reads clear.
            state.menvcfg = value & !(1u64 << 61);
            mark_present(state, 8)
        } else if csr_num == 0x310 {
            state.mstatush = value;
            mark_present(state, 9)
        } else if csr_num == 0x320 {
            state.mcountinhibit = value;
            mark_present(state, 10)
        } else if csr_num == 0x340 {
            state.mscratch = value;
            mark_present(state, 11)
        } else if csr_num == 0x341 {
            state.mepc = value;
            mark_present(state, 12)
        } else if csr_num == 0x342 {
            state.mcause = value;
            mark_present(state, 13)
        } else if csr_num == 0x343 {
            state.mtval = value;
            mark_present(state, 14)
        } else if csr_num == 0x344 {
            state.mip = value;
            mark_present(state, 15)
        } else if csr_num == 0x34A {
            state.mtinst = value;
            mark_present(state, 16)
        } else if csr_num == 0x34B {
            state.mtval2 = value;
            mark_present(state, 17)
        } else if csr_num == 0x105 {
            state.stvec = value;
            mark_present(state, 18)
        } else if csr_num == 0x106 {
            state.scounteren = value & crate::isa::gen::isa_config::SCOUNTEREN_WRITABLE_BITS;
            mark_present(state, 19)
        } else if csr_num == 0x10A {
            state.senvcfg = value;
            mark_present(state, 94)
        } else if csr_num == 0x140 {
            state.sscratch = value;
            mark_present(state, 20)
        } else if csr_num == 0x141 {
            state.sepc = value;
            mark_present(state, 21)
        } else if csr_num == 0x142 {
            state.scause = value;
            mark_present(state, 22)
        } else if csr_num == 0x143 {
            state.stval = value;
            mark_present(state, 23)
        } else if csr_num == 0x180 {
            // Sv39-only claim: bare (0) and Sv39/Sv39x4 (8)
            // are the legal modes; a write with another
            // mode leaves the register unchanged.
            let mode = (value >> 60) & 0xF;
            if mode == 0 || mode == 8 {
                state.satp = value;
            }
            mark_present(state, 24)
        } else if csr_num == 0x200 {
            state.vsstatus = value;
            mark_present(state, 25)
        } else if csr_num == 0x205 {
            state.vstvec = value;
            mark_present(state, 26)
        } else if csr_num == 0x241 {
            state.vsepc = value;
            mark_present(state, 27)
        } else if csr_num == 0x242 {
            state.vscause = value;
            mark_present(state, 28)
        } else if csr_num == 0x243 {
            state.vstval = value;
            mark_present(state, 29)
        } else if csr_num == 0x280 {
            // Sv39-only claim: bare (0) and Sv39/Sv39x4 (8)
            // are the legal modes; a write with another
            // mode leaves the register unchanged.
            let mode = (value >> 60) & 0xF;
            if mode == 0 || mode == 8 {
                state.vsatp = value;
            }
            mark_present(state, 30)
        } else if csr_num == 0x600 {
            state.hstatus = value;
            mark_present(state, 31)
        } else if csr_num == 0x60A {
            state.henvcfg = value & !(1u64 << 61);
            mark_present(state, 32)
        } else if csr_num == 0x643 {
            state.htval = value;
            mark_present(state, 33)
        } else if csr_num == 0x64A {
            state.htinst = value;
            mark_present(state, 34)
        } else if csr_num == 0x680 {
            // Sv39-only claim: bare (0) and Sv39/Sv39x4 (8)
            // are the legal modes; a write with another
            // mode leaves the register unchanged.
            let mode = (value >> 60) & 0xF;
            if mode == 0 || mode == 8 {
                state.hgatp = value;
            }
            mark_present(state, 35)
        } else if csr_num == 0x3A0 {
            state.pmpcfg0 = value;
            mark_present(state, 36)
        } else if csr_num == 0x3A1 {
            state.pmpcfg1 = value;
            mark_present(state, 37)
        } else if csr_num == 0x3A2 {
            state.pmpcfg2 = value;
            mark_present(state, 38)
        } else if csr_num == 0x3A3 {
            state.pmpcfg3 = value;
            mark_present(state, 39)
        } else if csr_num >= 0x323 && csr_num <= 0x33F {
            let idx = csr_num - 0x323;
            state.mhpmevent[idx as usize] = value;
            mark_present(state, 40 + idx)
        } else if csr_num >= 0x3B0 && csr_num <= 0x3BF {
            let idx = csr_num - 0x3B0;
            state.pmpaddr[idx as usize] = value;
            mark_present(state, 69 + idx)
        } else if csr_num == 0x009 {
            state.vcsr = (state.vcsr & !0x1) | (value & 0x1);
            state
        } else if csr_num == 0x00A {
            state.vcsr = (state.vcsr & !0x6) | ((value & 0x3) << 1);
            state
        } else if csr_num == 0x00F {
            state.vcsr = value & 0x7;
            state
        } else if csr_num == 0xC20 {
            state.vl = value;
            mark_present(state, 85)
        } else if csr_num == 0xC21 {
            state.vtype = value;
            mark_present(state, 86)
        } else if csr_num == 0xC22 {
            state.vlenb = value;
            mark_present(state, 87)
        } else if csr_num == 0xF12 {
            state.marchid = value;
            mark_present(state, 88)
        } else if csr_num == MISCREG_PRV_KEY {
            state.prv = value;
            mark_present(state, 89)
        } else if csr_num == 2 {
            state.miscreg_status = value;
            mark_present(state, 90)
        } else if csr_num == 4 {
            state.miscreg_sepc = value;
            mark_present(state, 91)
        } else if csr_num == 5 {
            state.miscreg_mcause = value;
            mark_present(state, 92)
        } else if csr_num == 16 {
            state.miscreg_mtvec = value;
            mark_present(state, 93)
        } else {
            state
        }
    }

    /// Build the reset-seeded `CSRState` for one thread.
    pub fn reset_csr_state(misa_default: u64) -> CSRState {
        let mut s = CSR_STATE_ZERO;
        s = csr_state_write(s, 0x301, misa_default);
        s = csr_state_write(s, MISCREG_PRV_KEY, 3);
        s = csr_state_write(s, 2, 0);
        s = csr_state_write(s, 4, 0);
        s = csr_state_write(s, 5, 0);
        s = csr_state_write(s, 16, 0);
        s = csr_state_write(s, 0x300, 0x0000_000A_0000_0000);
        s = csr_state_write(s, 0x341, 0);
        s = csr_state_write(s, 0x342, 0);
        s = csr_state_write(s, 0x305, 0);
        s = csr_state_write(s, 0xF12, MARCHID_DEFAULT);
        s = csr_state_write(s, 0xC22, (VEC_DATA_WIDTH / 8) as u64);
        s
    }
}

#[cl_component]
pub struct CSRFile<
    const NUM_THREADS: usize = MAX_THREADS,
    const NUM_PHYS_FFLAGS: usize = NUM_PHYS_FFLAGS_REGS,
    const FFLAGS_WP: usize = WRITE_PORTS_FFLAGS,
> {
    #[state(default = [CSR_STATE_ZERO; NUM_THREADS])]
    pub csr: [CSRState; NUM_THREADS],
    #[state(default = [1; NUM_THREADS])]
    pub tcsr_gen: [u64; NUM_THREADS],

    // CL-5 base counter state.
    #[state(default = 0)]
    pub tick_count: u64,
    #[state(default = false)]
    started: bool,
    #[state(default = [0; NUM_THREADS])]
    cycle_base: [u64; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    cycle_base_tick: [u64; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    instret_base: [u64; NUM_THREADS],
    #[state(default = [0; NUM_THREADS])]
    instret_base_count: [u64; NUM_THREADS],

    // D9 physical fflags SRAM (8-bit fcsr composite).
    #[state(default = [0; NUM_PHYS_FFLAGS])]
    pub fflags_sram: [u8; NUM_PHYS_FFLAGS],

    // Trigger module state (MCONTROL, 4 slots per thread).
    #[state(default = [0; NUM_THREADS])]
    pub tselect: [usize; NUM_THREADS],
    #[state(default = [[TRIGGER_DISABLED; TRIGGER_COUNT]; NUM_THREADS])]
    pub triggers: [[TriggerData; TRIGGER_COUNT]; NUM_THREADS],

    /// True only between a reset tick and the next COMMIT, which installs the
    /// config-derived `misa_default` reset seed.
    #[state(default = true)]
    boot: bool,

    // Registered write buffers.
    #[pending]
    pending_write: Pending<CsrWriteReq>,
    #[pending]
    pending_trap_write: Pending<TrapWriteSlot>,
    #[pending]
    pending_fp_dirty: PendingBatch<usize, 16>,
    // Platform external-interrupt level per thread (MEIP source).
    #[pending]
    pending_ext_irq: PendingBatch<(usize, bool), 16>,
    #[pending]
    pending_fflags_write: [Pending<FflagsWrite>; FFLAGS_WP],

    // Same-cycle bypass snapshots of mapped arch reads (ADR 0050 / CL-5).
    #[pending(vis = bypass)]
    sampled_fflags_flat: Pending<[Option<usize>; NUM_THREADS]>,
    #[pending(vis = bypass)]
    sampled_instret: Pending<[Option<u64>; NUM_THREADS]>,

    // Mapped-read caller ports (wired to RenameMap & Commit in O3Core).
    #[caller]
    pub fflags_arch_read: Caller<usize, Option<usize>>,
    #[caller]
    pub instret_count_read: Caller<usize, Option<u64>>,

    // Construct-time configuration.
    pub misa_default: u64,
}

impl<const NUM_THREADS: usize, const NUM_PHYS_FFLAGS: usize, const FFLAGS_WP: usize>
    CSRFile<NUM_THREADS, NUM_PHYS_FFLAGS, FFLAGS_WP>
{
    pub fn construct(num_arch_int_regs: usize) -> Self {
        let misa_default = pure::misa_seed_for_num_arch_int_regs(num_arch_int_regs);
        let mut s = Self::cl_new(misa_default);
        let seed = pure::reset_csr_state(misa_default);
        let mut tid = 0;
        while tid < NUM_THREADS {
            s.csr[tid] = seed;
            tid += 1;
        }
        s.boot = false;
        s
    }

    pub fn construct_default() -> Self {
        Self::construct(NUM_ARCH_INT_REGS)
    }
}

#[cl_impl]
impl<const NUM_THREADS: usize, const NUM_PHYS_FFLAGS: usize, const FFLAGS_WP: usize>
    CSRFile<NUM_THREADS, NUM_PHYS_FFLAGS, FFLAGS_WP>
{
    fn committed_fflags_composite(&self, flat_opt: Option<usize>) -> u8 {
        match flat_opt {
            None => self.fflags_sram[0],
            Some(flat) => {
                if flat >= FLAT_INDEX_BASE_FFLAGS {
                    let phys_idx = flat - FLAT_INDEX_BASE_FFLAGS;
                    if phys_idx < NUM_PHYS_FFLAGS {
                        self.fflags_sram[phys_idx]
                    } else {
                        0
                    }
                } else {
                    0
                }
            }
        }
    }

    fn committed_inst_count(&self, tid: usize, ir_opt: Option<u64>) -> u64 {
        match ir_opt {
            Some(v) => v,
            None => self.instret_base_count[tid],
        }
    }

    /// Sample mapped arch-read callers once per cycle into bypass slots so
    /// combinational `read` callees and `#[commit]` observe them without
    /// calling caller interfaces from inside a callee.
    #[once]
    pub fn up_sample_mapped(&mut self) {
        let mut ff = [None; NUM_THREADS];
        let mut ir = [None; NUM_THREADS];
        let mut tid = 0;
        while tid < NUM_THREADS {
            if let Some(v) = self.fflags_arch_read.try_call(tid) {
                ff[tid] = v;
            }
            if let Some(v) = self.instret_count_read.try_call(tid) {
                ir[tid] = v;
            }
            tid += 1;
        }
        self.sampled_fflags_flat.set(ff);
        self.sampled_instret.set(ir);
    }

    /// Combinational CSR read (family port for Fetch, Commit, ReadOperands).
    #[callee(family)]
    pub fn read(&self, _port: usize, tid: usize, csr_num: u32) -> u64 {
        if csr_num == FP_FFLAGS || csr_num == FP_FRM || csr_num == FP_FCSR {
            let flat_opt = if self.sampled_fflags_flat.valid() {
                self.sampled_fflags_flat.peek()[tid]
            } else {
                None
            };
            let comp = self.committed_fflags_composite(flat_opt);
            if csr_num == FP_FFLAGS {
                return (comp & 0x1F) as u64;
            }
            if csr_num == FP_FRM {
                return ((comp >> 5) & 0x7) as u64;
            }
            return comp as u64;
        }
        if csr_num == TRIGGER_TSELECT {
            return self.tselect[tid] as u64;
        }
        if csr_num == TRIGGER_TDATA1 {
            return self.triggers[tid][self.tselect[tid]].tdata1;
        }
        if csr_num == TRIGGER_TDATA2 {
            return self.triggers[tid][self.tselect[tid]].tdata2;
        }
        if csr_num == TRIGGER_TDATA3 {
            return self.triggers[tid][self.tselect[tid]].tdata3;
        }
        if csr_num == TRIGGER_TINFO {
            return TINFO_DEFAULT;
        }
        if csr_num == CSR_MCYCLE || csr_num == CSR_CYCLE {
            return self.cycle_base[tid]
                .wrapping_add(self.tick_count.wrapping_sub(self.cycle_base_tick[tid]));
        }
        if csr_num == CSR_TIME {
            return self.tick_count;
        }
        if csr_num == CSR_MINSTRET || csr_num == CSR_INSTRET {
            let ir_opt = if self.sampled_instret.valid() {
                self.sampled_instret.peek()[tid]
            } else {
                None
            };
            let retired = self.committed_inst_count(tid, ir_opt);
            return self.instret_base[tid]
                .wrapping_add(retired.wrapping_sub(self.instret_base_count[tid]));
        }
        if csr_num == 0x100 {
            let mst = pure::csr_state_read(self.csr[tid], 0x300);
            return pure::derive_status_view(mst & 0x8000_0003_000D_E722);
        }
        if csr_num == 0x144 {
            let mip = pure::csr_state_read(self.csr[tid], 0x344);
            let mideleg = pure::csr_state_read(self.csr[tid], 0x303);
            return mip & 0x222 & mideleg;
        }
        if csr_num == 0x104 {
            let mie = pure::csr_state_read(self.csr[tid], 0x304);
            let mideleg = pure::csr_state_read(self.csr[tid], 0x303);
            return mie & 0x222 & mideleg;
        }
        let val = pure::csr_state_read(self.csr[tid], csr_num);
        if csr_num == 0x300 {
            return pure::derive_status_view(val);
        }
        val
    }

    /// Per-request self-contained VM translation context (DECISION 1).
    #[callee(family)]
    pub fn read_vm_context(&self, _port: usize, tid: usize) -> VMContext {
        let st = self.csr[tid];
        let mst = st.mstatus;
        VMContext {
            cur_priv: st.prv as u8,
            mprv: ((mst >> 17) & 1) != 0,
            mpp: ((mst >> 11) & 0x3) as u8,
            sum: ((mst >> 18) & 1) != 0,
            mxr: ((mst >> 19) & 1) != 0,
            // Virtual-supervisor stage controls ride raw
            // from vsstatus; the MMU selects by stage and
            // folds the MXR OR (MMU spec section 4.10).
            vs_sum: ((st.vsstatus >> 18) & 1) != 0,
            vs_mxr: ((st.vsstatus >> 19) & 1) != 0,
            // Raw privilege controls ride the context; the
            // MMU folds them by access class (MMU spec
            // section 4.1): hstatus.SPVP names the
            // force-virtualized effective privilege and
            // mstatus.MPV virtualizes a modified access.
            spvp: ((st.hstatus >> 8) & 1) != 0,
            mpv: ((mst >> 39) & 1) != 0,
            v: (st.hstatus & 1) != 0,
            force_virt: false,
            satp: st.satp,
            vsatp: st.vsatp,
            hgatp: st.hgatp,
            // Svadu is not claimed in this config, so the
            // ADUE bits do not exist in either environment
            // configuration register: the walk updates A/D
            // bits itself in each stage, matching the
            // golden model (MMU spec section 4.10).
            hade_m: true,
            hade_h: true,
            // PBMTE is bit 62 of each environment
            // configuration register (MMU spec 4.8). The
            // raw stored bits ride the context; the MMU
            // applies the stage rule, so the virtual-
            // supervisor stage needs both bits set.
            menvcfg_pbmt: ((st.menvcfg >> 62) & 1) != 0,
            henvcfg_pbmt: ((st.henvcfg >> 62) & 1) != 0,
            size: 0,
            tcsr_gen: self.tcsr_gen[tid],
        }
    }

    /// Combinational hardware-trigger snapshot (MCONTROL, 4 slots).
    #[callee(family)]
    pub fn read_triggers(&self, _port: usize, tid: usize) -> [TriggerData; TRIGGER_COUNT] {
        self.triggers[tid]
    }

    /// Combinational flat-index read of the physical `fflags` SRAM (D9).
    #[callee(family)]
    pub fn fflags_read(&self, _port: usize, flat_index: usize) -> u8 {
        if flat_index >= FLAT_INDEX_BASE_FFLAGS {
            let phys_idx = flat_index - FLAT_INDEX_BASE_FFLAGS;
            if phys_idx < NUM_PHYS_FFLAGS {
                return self.fflags_sram[phys_idx];
            }
        }
        0
    }

    /// Registered per-port write to the physical `fflags` SRAM (D9).
    #[callee(family)]
    pub fn fflags_write(&mut self, port: usize, flat_index: usize, value: u8) {
        if flat_index >= FLAT_INDEX_BASE_FFLAGS {
            let phys_idx = flat_index - FLAT_INDEX_BASE_FFLAGS;
            if phys_idx < NUM_PHYS_FFLAGS {
                self.pending_fflags_write[port].set(FflagsWrite { phys_idx, value });
            }
        }
    }

    /// Single-slot registered CSR write from WriteBack (ADR 0011).
    /// Applies storage-resident WARL legalizers and view folds before buffering.
    #[callee]
    pub fn write(&mut self, tid: usize, mut csr_num: u32, mut value: u64) {
        let st = self.csr[tid];
        if csr_num == FP_FFLAGS {
            let cur = pure::csr_state_read(st, FP_FCSR);
            value = (cur & !0x1F) | (value & 0x1F);
            csr_num = FP_FCSR;
        } else if csr_num == FP_FRM {
            let cur = pure::csr_state_read(st, FP_FCSR);
            value = (cur & !0xE0) | ((value & 0x7) << 5);
            csr_num = FP_FCSR;
        } else if csr_num == FP_FCSR {
            value &= 0xFF;
        } else if csr_num == 0x100 {
            let cur = pure::csr_state_read(st, 0x300);
            let folded = (cur & !0x0000_0003_000C_6722) | (value & 0x0000_0003_000C_6722);
            value = pure::legalize_mstatus_storage(cur, folded, self.misa_default);
            csr_num = 0x300;
        } else if csr_num == 0x144 {
            let cur = pure::csr_state_read(st, 0x344);
            value = pure::legalize_mip_storage(cur, value);
            csr_num = 0x344;
        } else if csr_num == 0x104 {
            let cur = pure::csr_state_read(st, 0x304);
            value = (cur & !0x222) | (value & 0x222);
            csr_num = 0x304;
        } else if csr_num == 0x300 {
            let cur = pure::csr_state_read(st, 0x300);
            value = pure::legalize_mstatus_storage(cur, value, self.misa_default);
        } else if csr_num == 0x301 {
            let cur = pure::csr_state_read(st, 0x301);
            value = pure::legalize_misa_storage(cur, value, None, self.misa_default);
        } else if csr_num == 0x302 {
            let misa_val = pure::csr_state_read(st, 0x301);
            value = pure::legalize_medeleg_storage(value, misa_val);
        } else if csr_num == 0x303 {
            let misa_val = pure::csr_state_read(st, 0x301);
            value = pure::legalize_mideleg_storage(value, misa_val);
        } else if csr_num == 0x10A {
            let misa_val = pure::csr_state_read(st, 0x301);
            value = pure::legalize_senvcfg_storage(value, misa_val);
        } else if csr_num == 0x344 {
            let cur = pure::csr_state_read(st, 0x344);
            value = pure::legalize_mip_storage(cur, value);
        } else if csr_num >= 0x3B0 && csr_num <= 0x3BF {
            let pidx = csr_num - 0x3B0;
            let pcur = pure::csr_state_read(st, csr_num);
            let pcfg_word = pure::csr_state_read(st, 0x3A0 + 2 * (pidx >> 3));
            let pentry_cfg = pcfg_word.wrapping_shr(8 * (pidx & 0x7)) & 0xFF;
            let pnext_word = pure::csr_state_read(st, 0x3A0 + 2 * ((pidx + 1) >> 3));
            let pnext_cfg = pnext_word.wrapping_shr(8 * ((pidx + 1) & 0x7)) & 0xFF;
            let prlb = (pure::csr_state_read(st, 0x747) & MSECCFG_RLB) != 0;
            value =
                pure::legalize_pmpaddr_storage(pcur, value, pentry_cfg, pnext_cfg, pidx < 15, prlb);
        } else if csr_num == TRIGGER_TSELECT {
            if value >= TRIGGER_COUNT as u64 {
                value = self.tselect[tid] as u64;
            }
        } else if csr_num == TRIGGER_TDATA1 {
            value = pure::legalize_tdata1(value);
        }
        self.pending_write.set(CsrWriteReq {
            tid,
            csr_num,
            value,
        });
    }

    /// Atomic multi-CSR trap/return update from Commit (ADR 0040, V-2.6).
    #[callee]
    pub fn trap_write(&mut self, tid: usize, mut updates: TrapUpdateSet) {
        if updates.present[TRAP_IDX_MSTATUS] {
            let cur = pure::csr_state_read(self.csr[tid], 0x300);
            updates.values[TRAP_IDX_MSTATUS] = pure::legalize_mstatus_storage(
                cur,
                updates.values[TRAP_IDX_MSTATUS],
                self.misa_default,
            );
        }
        self.pending_trap_write.set(TrapWriteSlot { tid, updates });
    }

    /// Platform external interrupt input (level): drives `mip.MEIP`
    /// (bit 11), which no CSR write can set or clear
    /// (`legalize_mip_storage` masks it out). Commit captures the
    /// pending interrupt through its ordinary mip/mie path. The
    /// async-fault recorder raises this line (LSQ spec 3.8 return
    /// path); the platform deasserts it after handling.
    #[callee]
    pub fn ext_irq_in(&mut self, tid: usize, level: bool) {
        if tid < NUM_THREADS {
            self.pending_ext_irq.push((tid, level));
        }
    }

    /// Request `mstatus.FS -> Dirty` side-effect on FP retirement (F3).
    #[callee]
    pub fn fp_dirty(&mut self, tid: usize) {
        if tid < NUM_THREADS {
            self.pending_fp_dirty.push(tid);
        }
    }

    #[commit]
    pub fn commit(&mut self) {
        if self.boot {
            let seed = pure::reset_csr_state(self.misa_default);
            let mut tid = 0;
            while tid < NUM_THREADS {
                self.csr[tid] = seed;
                self.tcsr_gen[tid] = 1;
                self.tselect[tid] = 0;
                self.triggers[tid] = [TRIGGER_DISABLED; TRIGGER_COUNT];
                self.cycle_base[tid] = 0;
                self.cycle_base_tick[tid] = 0;
                self.instret_base[tid] = 0;
                self.instret_base_count[tid] = 0;
                tid += 1;
            }
            let mut i = 0;
            while i < NUM_PHYS_FFLAGS {
                self.fflags_sram[i] = 0;
                i += 1;
            }
            self.tick_count = 0;
            self.started = false;
            self.boot = false;
        }

        // Capture last cycle's sampled instret before consuming the bypass slots.
        let sampled_ir = self.sampled_instret.try_consume();
        let _ = self.sampled_fflags_flat.try_consume();

        if !self.started {
            self.started = true;
            // First tick after construct/reset: tick_count stays 0 so cycle-0
            // reads observe 0 (matching PyMTL3 sim_reset semantics).
            return;
        }

        // CL-5: advance tick counter before applying writes so counter rebases
        // anchor at the post-edge tick.
        self.tick_count = self.tick_count.wrapping_add(1);

        // 1. D9 physical fflags SRAM writes.
        let mut w = 0;
        while w < FFLAGS_WP {
            if let Some(fw) = self.pending_fflags_write[w].try_consume() {
                self.fflags_sram[fw.phys_idx] = fw.value;
            }
            w += 1;
        }

        // 2. ADR 0040 atomic trap_write (applied BEFORE WB single-slot write).
        if let Some(slot) = self.pending_trap_write.try_consume() {
            let tid = slot.tid;
            let mut st = self.csr[tid];
            let mut twi = 0;
            while twi < TRAP_UPDATE_SLOTS {
                if slot.updates.present[twi] {
                    let csr_num = pure::trap_write_key(twi);
                    let wval = if twi == TRAP_IDX_VCSR {
                        if (slot.updates.values[twi] & 0x8) != 0 {
                            slot.updates.values[twi] & 0x7
                        } else {
                            (st.vcsr & 0x7) | (slot.updates.values[twi] & 0x1)
                        }
                    } else {
                        slot.updates.values[twi]
                    };
                    st = pure::csr_state_write(st, csr_num, wval);
                    if pure::is_trans_csr(csr_num) {
                        self.tcsr_gen[tid] = self.tcsr_gen[tid].wrapping_add(1);
                    }
                }
                twi += 1;
            }
            self.csr[tid] = st;
        }

        // 3. Single-slot WB CSR write.
        if let Some(req) = self.pending_write.try_consume() {
            let tid = req.tid;
            let csr_num = req.csr_num;
            let value = req.value;
            if csr_num == TRIGGER_TSELECT {
                self.tselect[tid] = value as usize;
            } else if csr_num == TRIGGER_TDATA1 {
                let sl = self.tselect[tid];
                self.triggers[tid][sl].tdata1 = value;
            } else if csr_num == TRIGGER_TDATA2 {
                let sl = self.tselect[tid];
                self.triggers[tid][sl].tdata2 = value;
            } else if csr_num == TRIGGER_TDATA3 {
                let sl = self.tselect[tid];
                self.triggers[tid][sl].tdata3 = value;
            } else if csr_num == CSR_MCYCLE || csr_num == CSR_CYCLE {
                self.cycle_base[tid] = value;
                self.cycle_base_tick[tid] = self.tick_count;
            } else if csr_num == CSR_MINSTRET || csr_num == CSR_INSTRET {
                let cur_retired = match sampled_ir {
                    Some(arr) => match arr[tid] {
                        Some(v) => v,
                        None => self.instret_base_count[tid],
                    },
                    None => self.instret_base_count[tid],
                };
                self.instret_base[tid] = value;
                self.instret_base_count[tid] = cur_retired.wrapping_add(1);
            } else {
                self.csr[tid] = pure::csr_state_write(self.csr[tid], csr_num, value);
                if pure::is_trans_csr(csr_num) {
                    self.tcsr_gen[tid] = self.tcsr_gen[tid].wrapping_add(1);
                }
            }
        }

        // 3b. Platform external interrupt level -> mip.MEIP. Applied
        // after CSR writes so a same-cycle mip write (which cannot
        // name MEIP) never clobbers the platform level.
        for (tid, level) in self.pending_ext_irq.drain() {
            if tid < NUM_THREADS {
                if level {
                    self.csr[tid].mip |= 1u64 << 11;
                } else {
                    self.csr[tid].mip &= !(1u64 << 11);
                }
            }
        }

        // 4. F3 mstatus.FS -> Dirty side-effects (applied LAST, idempotent per tid).
        let mut dirty_seen = [false; NUM_THREADS];
        for tid in self.pending_fp_dirty.drain() {
            if tid < NUM_THREADS {
                dirty_seen[tid] = true;
            }
        }
        let mut tid = 0;
        while tid < NUM_THREADS {
            if dirty_seen[tid] {
                let cur = pure::csr_state_read(self.csr[tid], 0x300);
                let val = pure::legalize_mstatus_storage(cur, cur | 0x6000, self.misa_default);
                self.csr[tid] = pure::csr_state_write(self.csr[tid], 0x300, val);
                self.tcsr_gen[tid] = self.tcsr_gen[tid].wrapping_add(1);
            }
            tid += 1;
        }
    }
}
