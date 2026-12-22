//! Hand-written helpers for the ISA seam. The generated code is
//! self-contained; this module carries the decode-parameter
//! convention and a zeroed [`SysState`] constructor for tests and
//! non-CL callers. The owner must fill every field that legality
//! reads (privilege, status/envcfg CSRs, `enables.cur` derived from
//! misa/FS/VS/envcfg, platform pending, seed entropy) before calling
//! the P2 compute entries; zero is a starting point, not a reset
//! state.

use crate::isa::gen::phased::pure::{
    Counteren, Counterin, Enables, Fcsr, HEnvcfg, Hstateen0, Hstateen1,
    Hstateen2, Hstateen3, Hstatus, MEnvcfg, Mcause, Medeleg,
    Minterrupts, Misa, Mstateen0, Mstateen1, Mstateen2, Mstateen3,
    Mstatus, Mtvec, Priv, SEnvcfg, Seccfg, Sstateen0, Sstateen1,
    Sstateen2, Sstateen3, SysState, TControl, TDisabled, TExtra, TInfo,
    Trigger, Vcsr, Vtype,
};
use crate::isa::gen::phased::pure::CountSmcntrpmf;
use crate::isa::gen::phased::pure::{MContext, SContext};

/// `rv_type` encoding used by the decode API: 1 = RV64, 0 = RV32.
pub const RV64: u8 = 1;
/// `rv_type` encoding used by the decode API: 1 = RV64, 0 = RV32.
pub const RV32: u8 = 0;

/// misa bits implied by an `Enables` currentlyEnabled set (MXL=2 for
/// RV64, 1 for RV32; I always present).
pub fn misa_from_enables(enables: &Enables) -> Misa {
    let cur = &enables.cur;
    let mut bits: u64 = if enables.xlen == 32 { 1 << 30 } else { 2 << 62 };
    bits |= 1 << 8; // I
    if cur.a { bits |= 1 << 0; }
    if cur.b { bits |= 1 << 1; }
    if cur.c { bits |= 1 << 2; }
    if cur.d { bits |= 1 << 3; }
    if cur.f { bits |= 1 << 5; }
    if cur.h { bits |= 1 << 7; }
    if cur.m { bits |= 1 << 12; }
    if cur.s { bits |= 1 << 18; }
    if cur.u { bits |= 1 << 20; }
    if cur.v { bits |= 1 << 21; }
    Misa { bits }
}

/// Zeroed snapshot at `priv` with `enables` and the misa they imply.
/// All CSR/status fields are zero; triggers are disabled.
pub fn sys_state_zero(enables: Enables, priv_: Priv) -> SysState {
    let misa = misa_from_enables(&enables);
    SysState {
        priv_,
        enables,
        pc: 0,
        next_pc: 0,
        cur_inst: 0,
        misa,
        mstatus: Mstatus { bits: 0 },
        hstatus: Hstatus { bits: 0 },
        vsstatus: Mstatus { bits: 0 },
        menvcfg: MEnvcfg { bits: 0 },
        senvcfg: SEnvcfg { bits: 0 },
        henvcfg: HEnvcfg { bits: 0 },
        mseccfg: Seccfg { bits: 0 },
        mie: Minterrupts { bits: 0 },
        mip: Minterrupts { bits: 0 },
        hvip: Minterrupts { bits: 0 },
        medeleg: Medeleg { bits: 0 },
        mideleg: Minterrupts { bits: 0 },
        hedeleg: Medeleg { bits: 0 },
        hideleg: Minterrupts { bits: 0 },
        hgeie: 0,
        vsie: 0,
        vsip: 0,
        mcounteren: Counteren { bits: 0 },
        scounteren: Counteren { bits: 0 },
        hcounteren: Counteren { bits: 0 },
        mcountinhibit: Counterin { bits: 0 },
        satp: 0,
        vsatp: 0,
        hgatp: 0,
        fcsr: Fcsr { bits: 0 },
        vcsr: Vcsr { bits: 0 },
        vstart: 0,
        vl: 0,
        vtype: Vtype { bits: 0 },
        mcycle: 0,
        minstret: 0,
        minstret_increment: false,
        mhpmcounter: [0; 32],
        mhpmevent: [0; 32],
        pmpaddr_n: [0; 64],
        pmpcfg_n: [0; 64],
        mscratch: 0,
        sscratch: 0,
        vsscratch: 0,
        mepc: 0,
        sepc: 0,
        vsepc: 0,
        mcause: Mcause { bits: 0 },
        scause: Mcause { bits: 0 },
        vscause: Mcause { bits: 0 },
        mtval: 0,
        stval: 0,
        vstval: 0,
        mtval2: 0,
        htval: 0,
        mtinst: 0,
        htinst: 0,
        mtvec: Mtvec { bits: 0 },
        stvec: Mtvec { bits: 0 },
        vstvec: Mtvec { bits: 0 },
        mvendorid: 0,
        marchid: 0,
        mimpid: 0,
        mhartid: 0,
        mconfigptr: 0,
        htimedelta: 0,
        stimecmp: 0,
        vstimecmp: 0,
        mstateen0: Mstateen0 { bits: 0 },
        mstateen1: Mstateen1 { bits: 0 },
        mstateen2: Mstateen2 { bits: 0 },
        mstateen3: Mstateen3 { bits: 0 },
        hstateen0: Hstateen0 { bits: 0 },
        hstateen1: Hstateen1 { bits: 0 },
        hstateen2: Hstateen2 { bits: 0 },
        hstateen3: Hstateen3 { bits: 0 },
        sstateen0: Sstateen0 { bits: 0 },
        sstateen1: Sstateen1 { bits: 0 },
        sstateen2: Sstateen2 { bits: 0 },
        sstateen3: Sstateen3 { bits: 0 },
        miselect: 0,
        siselect: 0,
        vsiselect: 0,
        mcyclecfg: CountSmcntrpmf { bits: 0 },
        minstretcfg: CountSmcntrpmf { bits: 0 },
        tselect: 0,
        tcontrol: TControl { bits: 0 },
        mcontext: MContext { bits: 0 },
        scontext: SContext { bits: 0 },
        triggers: [Trigger::T_disabled {
            value: TDisabled {
                dmode: false,
                data: 0,
                tdata2: 0,
                textra: TExtra {
                    mhvalue: 0,
                    mhselect: 0,
                    sbytemask: 0,
                    svalue: 0,
                    sselect: 0,
                },
            },
        }; 8],
        tinfos: [TInfo { bits: 0 }; 8],
        ssp: 0,
        elp: 0,
        platform_pending: 0,
        guest_external: 0,
        seed_entropy: 0,
        vmid: 0,
        mtime: 0,
        mtimecmp: 0,
    }
}
