//! P2 pillar-1b phased-side harness: effect replay against a test MMU.
//!
//! Driven by `tools/phased-difftest/run_p2.py`: when `NOVA_P2_JOBS`
//! and `NOVA_P2_OUT` are set, reads jobs in the shared line protocol
//! (see `tools/phased-difftest/drive_p2.cpp`), replays each
//! instruction through the phased compute API plus a harness-owned
//! test MMU / trap-entry / reservation model (the CL/Commit roles the
//! phased effects are designed for), and writes one JSON outcome per
//! job in the same shape as the upstream driver. Without the env
//! vars it runs a small self-check so `cargo test` stays meaningful.
//!
//! The test MMU implements Bare + Sv39/Sv48/Sv57 (VS-stage and
//! Sv39x4/Sv48x4/Sv57x4 G-stage), PMP (16 entries, grain 0), and the
//! Nova config PMA regions. It is harness code, not Nova model code:
//! divergences here are triaged against the upstream outcome before
//! being attributed to the phased layer.

use nova::isa::pure::*;
use nova::isa::runtime::{misa_from_enables, sys_state_zero};
use std::collections::BTreeMap;

// ---------- small helpers ----------

fn hx(v: u64) -> String { format!("\"0x{v:x}\"") }
fn parse_hex(s: &str) -> u64 {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or(0)
}
fn bit(v: u64, n: u32) -> bool { (v >> n) & 1 == 1 }
fn bits(v: u64, hi: u32, lo: u32) -> u64 {
    (v >> lo) & ((1u64 << (hi - lo + 1)) - 1)
}
fn set_bit(v: u64, n: u32, b: bool) -> u64 {
    if b { v | (1 << n) } else { v & !(1 << n) }
}
fn priv_name(p: Priv) -> &'static str {
    match p {
        Priv::PrivU => "U", Priv::PrivS => "S", Priv::PrivM => "M",
        Priv::PrivVu => "VU", Priv::PrivVs => "VS",
    }
}
fn priv_from(s: &str) -> Priv {
    match s {
        "U" => Priv::PrivU, "S" => Priv::PrivS, "VU" => Priv::PrivVu,
        "VS" => Priv::PrivVs, _ => Priv::PrivM,
    }
}
fn is_virt(p: Priv) -> bool { matches!(p, Priv::PrivVu | Priv::PrivVs) }
fn nominal(p: Priv) -> Priv {
    match p { Priv::PrivVu => Priv::PrivU, Priv::PrivVs => Priv::PrivS, q => q }
}

// ---------- enables derivation (owner obligation) ----------

/// Derive `Enables::cur` (currentlyEnabled) from the snapshot the way
/// the Sail clauses do: misa bits, FS/VS fields, and the extension
/// implications that the P2 categories and CSR legality read. `hs`
/// (hartSupports) is the config set from `nova_enables`.
fn derive_enables(ctx: &SysState) -> Enables {
    let mut en = nova_enables(1, true);
    let hs = en.hs;
    let misa = ctx.misa.bits;
    let fs_on = bits(ctx.mstatus.bits, 14, 13) != 0
        && (!is_virt(ctx.priv_) || bits(ctx.vsstatus.bits, 14, 13) != 0);
    let c = &mut en.cur;
    c.a = hs.a && bit(misa, 0);
    c.b = hs.b && bit(misa, 1);
    c.c = hs.c && bit(misa, 2);
    c.m = hs.m && bit(misa, 12);
    c.s = hs.s && bit(misa, 18) && c.zicsr;
    c.u = hs.u && bit(misa, 20) && c.zicsr;
    c.f = hs.f && bit(misa, 5) && c.zicsr && fs_on;
    c.d = hs.d && bit(misa, 3) && c.f;
    c.zfh = hs.zfh && c.f;
    c.zfhmin = (hs.zfhmin && c.f) || c.zfh;
    c.zfa = hs.zfa && c.f;
    c.zca = hs.zca && (c.c || !hs.c);
    c.zcb = hs.zcb && c.zca;
    c.zcd = hs.zcd && c.d && c.zca && (c.c || !hs.c);
    c.zcf = hs.zcf && c.f && c.zca && (c.c || !hs.c);
    c.zcmop = hs.zcmop && c.zca;
    c.zba = hs.zba || c.b;
    c.zbb = hs.zbb || c.b;
    c.zbs = hs.zbs || c.b;
    c.zmmul = hs.zmmul || c.m;
    c.zaamo = hs.zaamo || c.a;
    c.zalrsc = hs.zalrsc || c.a;
    c.zabha = hs.zabha && c.zaamo;
    c.zacas = hs.zacas && c.zaamo;
    c.ziccamoa = hs.ziccamoa && c.zaamo;
    c.ziccamoc = hs.ziccamoc && c.zacas;
    c.svbare = hs.svbare && c.s;
    c.sv39 = hs.sv39 && c.s;
    c.sv48 = hs.sv48 && c.s;
    c.sv57 = hs.sv57 && c.s;
    c.svnapot = hs.svnapot && c.sv39;
    c.svpbmt = hs.svpbmt && c.sv39;
    c.svrsw60t59b = hs.svrsw60t59b && c.sv39;
    c.svukte = hs.svukte && c.sv39;
    c.ssccptr = hs.ssccptr && c.sv39;
    c.svvptc = hs.svvptc && c.sv39;
    c.h = hs.h && bit(misa, 7) && bit(misa, 8) && c.s && c.sv39;
    c.shcounterenw = hs.shcounterenw && c.h;
    c.shgatpa = hs.shgatpa && c.h;
    c.shtvala = hs.shtvala && c.h;
    c.shvsatpa = hs.shvsatpa && c.h;
    c.shvstvala = hs.shvstvala && c.h;
    c.shvstvecd = hs.shvstvecd && c.h;
    c.sscounterenw = hs.sscounterenw && c.s;
    c.sstvala = hs.sstvala && c.s;
    c.sstvecd = hs.sstvecd && c.s;
    c.ssu64xl = hs.ssu64xl && c.s;
    c.ssstrict = hs.ssstrict && c.s;
    c.ssdbltrp = hs.ssdbltrp && c.s && bit(ctx.menvcfg.bits, 59);
    let vs_on = bits(ctx.mstatus.bits, 10, 9) != 0
        && (!is_virt(ctx.priv_) || bits(ctx.vsstatus.bits, 10, 9) != 0);
    c.zve32x = hs.zve32x && c.zvl32b && c.zicsr && vs_on;
    c.zve32f = hs.zve32f && c.zve32x && c.f;
    c.zve64x = hs.zve64x && c.zve32x;
    c.zve64f = hs.zve64f && c.zve64x && c.zve32f;
    c.zve64d = hs.zve64d && c.zve64f && c.d;
    c.v = hs.v && bit(misa, 21) && c.zvl128b && c.zve64d;
    c.zvfhmin = (hs.zvfhmin && c.zve32f) || c.zvfh;
    en.vm = c.sv32 || c.sv39 || c.sv48 || c.sv57;
    en
}

// ---------- state field access by name ----------

fn set_field(ctx: &mut SysState, k: &str, v: u64) -> bool {
    match k {
        "mstatus" => { set_typed(ctx, "mstatus", v); true }
        "hstatus" => { set_typed(ctx, "hstatus", v); true }
        "vsstatus" => { set_typed(ctx, "vsstatus", v); true }
        "menvcfg" => { set_typed(ctx, "menvcfg", v); true }
        "senvcfg" => { set_typed(ctx, "senvcfg", v); true }
        "henvcfg" => { set_typed(ctx, "henvcfg", v); true }
        "mseccfg" => { set_typed(ctx, "mseccfg", v); true }
        "mie" => { set_typed(ctx, "mie", v); true }
        "mip" => { set_typed(ctx, "mip", v); true }
        "hvip" => { set_typed(ctx, "hvip", v); true }
        "medeleg" => { set_typed(ctx, "medeleg", v); true }
        "mideleg" => { set_typed(ctx, "mideleg", v); true }
        "hedeleg" => { set_typed(ctx, "hedeleg", v); true }
        "hideleg" => { set_typed(ctx, "hideleg", v); true }
        "hgeie" => { set_typed(ctx, "hgeie", v); true }
        "vsie" => { set_typed(ctx, "vsie", v); true }
        "vsip" => { set_typed(ctx, "vsip", v); true }
        "satp" => { set_typed(ctx, "satp", v); true }
        "vsatp" => { set_typed(ctx, "vsatp", v); true }
        "hgatp" => { set_typed(ctx, "hgatp", v); true }
        "mscratch" => { set_typed(ctx, "mscratch", v); true }
        "sscratch" => { set_typed(ctx, "sscratch", v); true }
        "vsscratch" => { set_typed(ctx, "vsscratch", v); true }
        "mepc" => { set_typed(ctx, "mepc", v); true }
        "sepc" => { set_typed(ctx, "sepc", v); true }
        "vsepc" => { set_typed(ctx, "vsepc", v); true }
        "mtval" => { set_typed(ctx, "mtval", v); true }
        "stval" => { set_typed(ctx, "stval", v); true }
        "vstval" => { set_typed(ctx, "vstval", v); true }
        "mtval2" => { set_typed(ctx, "mtval2", v); true }
        "htval" => { set_typed(ctx, "htval", v); true }
        "mtinst" => { set_typed(ctx, "mtinst", v); true }
        "htinst" => { set_typed(ctx, "htinst", v); true }
        "mcycle" => { set_typed(ctx, "mcycle", v); true }
        "minstret" => { set_typed(ctx, "minstret", v); true }
        "marchid" => { set_typed(ctx, "marchid", v); true }
        "mimpid" => { set_typed(ctx, "mimpid", v); true }
        "mhartid" => { set_typed(ctx, "mhartid", v); true }
        "mconfigptr" => { set_typed(ctx, "mconfigptr", v); true }
        "htimedelta" => { set_typed(ctx, "htimedelta", v); true }
        "stimecmp" => { set_typed(ctx, "stimecmp", v); true }
        "vstimecmp" => { set_typed(ctx, "vstimecmp", v); true }
        "mstateen0" => { set_typed(ctx, "mstateen0", v); true }
        "mstateen1" => { set_typed(ctx, "mstateen1", v); true }
        "mstateen2" => { set_typed(ctx, "mstateen2", v); true }
        "mstateen3" => { set_typed(ctx, "mstateen3", v); true }
        "hstateen0" => { set_typed(ctx, "hstateen0", v); true }
        "hstateen1" => { set_typed(ctx, "hstateen1", v); true }
        "hstateen2" => { set_typed(ctx, "hstateen2", v); true }
        "hstateen3" => { set_typed(ctx, "hstateen3", v); true }
        "miselect" => { set_typed(ctx, "miselect", v); true }
        "siselect" => { set_typed(ctx, "siselect", v); true }
        "vsiselect" => { set_typed(ctx, "vsiselect", v); true }
        "mcyclecfg" => { set_typed(ctx, "mcyclecfg", v); true }
        "minstretcfg" => { set_typed(ctx, "minstretcfg", v); true }
        "tselect" => { set_typed(ctx, "tselect", v); true }
        "tcontrol" => { set_typed(ctx, "tcontrol", v); true }
        "mcontext" => { set_typed(ctx, "mcontext", v); true }
        "scontext" => { set_typed(ctx, "scontext", v); true }
        "ssp" => { set_typed(ctx, "ssp", v); true }
        "platform_pending" => { set_typed(ctx, "platform_pending", v); true }
        "guest_external" => { set_typed(ctx, "guest_external", v); true }
        "mtime" => { set_typed(ctx, "mtime", v); true }
        "mtimecmp" => { set_typed(ctx, "mtimecmp", v); true }
        "cur_inst" => { set_typed(ctx, "cur_inst", v); true }
        "mvendorid" => { set_typed(ctx, "mvendorid", v); true }
        "fcsr" => { set_typed(ctx, "fcsr", v); true }
        "vcsr" => { set_typed(ctx, "vcsr", v); true }
        "vstart" => { set_typed(ctx, "vstart", v); true }
        "vl" => { set_typed(ctx, "vl", v); true }
        "elp" => { set_typed(ctx, "elp", v); true }
        "seed_entropy" => { set_typed(ctx, "seed_entropy", v); true }
        "vmid" => { set_typed(ctx, "vmid", v); true }
        "mcounteren" => { set_typed(ctx, "mcounteren", v); true }
        "scounteren" => { set_typed(ctx, "scounteren", v); true }
        "hcounteren" => { set_typed(ctx, "hcounteren", v); true }
        "mcountinhibit" => { set_typed(ctx, "mcountinhibit", v); true }
        "sstateen0" => { set_typed(ctx, "sstateen0", v); true }
        "sstateen1" => { set_typed(ctx, "sstateen1", v); true }
        "sstateen2" => { set_typed(ctx, "sstateen2", v); true }
        "sstateen3" => { set_typed(ctx, "sstateen3", v); true }
        "mcause" => { set_typed(ctx, "mcause", v); true }
        "scause" => { set_typed(ctx, "scause", v); true }
        "vscause" => { set_typed(ctx, "vscause", v); true }
        "mtvec" => { set_typed(ctx, "mtvec", v); true }
        "stvec" => { set_typed(ctx, "stvec", v); true }
        "vstvec" => { set_typed(ctx, "vstvec", v); true }
        "vtype" => { set_typed(ctx, "vtype", v); true }
        "misa" => { set_typed(ctx, "misa", v); true }
        _ => set_indexed(ctx, k, v),
    }
}

/// Typed setters for the narrow fields; plain u64 fields go through
/// the macro table below by name.
fn set_typed(ctx: &mut SysState, k: &str, v: u64) {
    macro_rules! plain {
        ($($name:ident => $field:ident),*) => {
            match k {
                $(stringify!($name) => ctx.$field = v,)*
                _ => {}
            }
        };
    }
    // Only the u64-typed entries of the table are listed here; narrow
    // fields are handled explicitly after.
    plain! {
        hgeie => hgeie, vsie => vsie, vsip => vsip, satp => satp,
        vsatp => vsatp, hgatp => hgatp, mscratch => mscratch,
        sscratch => sscratch, vsscratch => vsscratch, mepc => mepc,
        sepc => sepc, vsepc => vsepc, mtval => mtval, stval => stval,
        vstval => vstval, mtval2 => mtval2, htval => htval,
        mtinst => mtinst, htinst => htinst, mcycle => mcycle,
        minstret => minstret, marchid => marchid, mimpid => mimpid,
        mhartid => mhartid, mconfigptr => mconfigptr,
        htimedelta => htimedelta, stimecmp => stimecmp,
        vstimecmp => vstimecmp, miselect => miselect,
        siselect => siselect, vsiselect => vsiselect,
        tselect => tselect, ssp => ssp,
        platform_pending => platform_pending,
        guest_external => guest_external, mtime => mtime,
        mtimecmp => mtimecmp, cur_inst => cur_inst
    }
    macro_rules! bits64 {
        ($($name:ident),*) => {
            match k { $(stringify!($name) => ctx.$name.bits = v,)* _ => {} }
        };
    }
    bits64!(mstatus, hstatus, vsstatus, menvcfg, senvcfg, henvcfg,
            mseccfg, mie, mip, hvip, medeleg, mideleg, hedeleg, hideleg,
            mstateen0, mstateen1, mstateen2, mstateen3, hstateen0,
            hstateen1, hstateen2, hstateen3, mcyclecfg, minstretcfg,
            tcontrol, mcontext, scontext, mcause, scause, vscause,
            mtvec, stvec, vstvec, vtype, misa);
    match k {
        "mvendorid" => ctx.mvendorid = v as u32,
        "fcsr" => ctx.fcsr.bits = v as u32,
        "vcsr" => ctx.vcsr.bits = v as u8,
        "vstart" => ctx.vstart = v as u8,
        "vl" => ctx.vl = v as u8,
        "elp" => ctx.elp = v as u8,
        "seed_entropy" => ctx.seed_entropy = v as u16,
        "vmid" => ctx.vmid = v as u16,
        "mcounteren" => ctx.mcounteren.bits = v as u32,
        "scounteren" => ctx.scounteren.bits = v as u32,
        "hcounteren" => ctx.hcounteren.bits = v as u32,
        "mcountinhibit" => ctx.mcountinhibit.bits = v as u32,
        "sstateen0" => ctx.sstateen0.bits = v as u32,
        "sstateen1" => ctx.sstateen1.bits = v as u32,
        "sstateen2" => ctx.sstateen2.bits = v as u32,
        "sstateen3" => ctx.sstateen3.bits = v as u32,
        _ => {}
    }
}

fn set_indexed(ctx: &mut SysState, k: &str, v: u64) -> bool {
    for (prefix, is_cfg) in [("pmpcfg", true), ("pmpaddr", false)] {
        if let Some(rest) = k.strip_prefix(prefix) {
            if let Ok(i) = rest.parse::<usize>() {
                if i < 64 {
                    if is_cfg { ctx.pmpcfg_n[i] = v as u8; }
                    else { ctx.pmpaddr_n[i] = v; }
                    return true;
                }
            }
        }
    }
    if let Some(rest) = k.strip_prefix("mhpmcounter") {
        if let Ok(i) = rest.parse::<usize>() {
            if i < 32 { ctx.mhpmcounter[i] = v; return true; }
        }
    }
    if let Some(rest) = k.strip_prefix("mhpmevent") {
        if let Ok(i) = rest.parse::<usize>() {
            if i < 32 { ctx.mhpmevent[i] = v; return true; }
        }
    }
    false
}

fn dump_state(ctx: &SysState, pc: u64, x: &[u64; 32], f: &[u64; 32]) -> String {
    let mut s = format!("\"priv\": \"{}\", \"pc\": {}, \"state\": {{",
                        priv_name(ctx.priv_), hx(pc));
    let mut first = true;
    let mut push = |s: &mut String, k: &str, v: u64| {
        if !first { s.push_str(", "); }
        first = false;
        s.push_str(&format!("\"{k}\": {}", hx(v)));
    };
    macro_rules! dump_plain {
        ($($name:ident),*) => { $(push(&mut s, stringify!($name), ctx.$name);)* };
    }
    macro_rules! dump_bits {
        ($($name:ident),*) => { $(push(&mut s, stringify!($name), ctx.$name.bits);)* };
    }
    dump_bits!(misa, mstatus, hstatus, vsstatus, menvcfg, senvcfg,
               henvcfg, mseccfg, mie, mip, hvip, medeleg, mideleg,
               hedeleg, hideleg, mcause, scause, vscause, mtvec, stvec,
               vstvec, vtype, mstateen0, mstateen1, mstateen2, mstateen3,
               hstateen0, hstateen1, hstateen2, hstateen3, mcyclecfg,
               minstretcfg, tcontrol, mcontext, scontext);
    dump_plain!(hgeie, vsie, vsip, satp, vsatp, hgatp, mscratch,
                sscratch, vsscratch, mepc, sepc, vsepc, mtval, stval,
                vstval, mtval2, htval, mtinst, htinst, mcycle, minstret,
                marchid, mimpid, mhartid, mconfigptr, htimedelta,
                stimecmp, vstimecmp, miselect, siselect, vsiselect,
                tselect, ssp, platform_pending, guest_external, mtime,
                mtimecmp, cur_inst);
    push(&mut s, "mvendorid", ctx.mvendorid as u64);
    push(&mut s, "fcsr", ctx.fcsr.bits as u64);
    push(&mut s, "vcsr", ctx.vcsr.bits as u64);
    push(&mut s, "vstart", ctx.vstart as u64);
    push(&mut s, "vl", ctx.vl as u64);
    push(&mut s, "elp", ctx.elp as u64);
    push(&mut s, "seed_entropy", ctx.seed_entropy as u64);
    push(&mut s, "vmid", ctx.vmid as u64);
    push(&mut s, "mcounteren", ctx.mcounteren.bits as u64);
    push(&mut s, "scounteren", ctx.scounteren.bits as u64);
    push(&mut s, "hcounteren", ctx.hcounteren.bits as u64);
    push(&mut s, "mcountinhibit", ctx.mcountinhibit.bits as u64);
    push(&mut s, "sstateen0", ctx.sstateen0.bits as u64);
    push(&mut s, "sstateen1", ctx.sstateen1.bits as u64);
    push(&mut s, "sstateen2", ctx.sstateen2.bits as u64);
    push(&mut s, "sstateen3", ctx.sstateen3.bits as u64);
    push(&mut s, "minstret_increment", ctx.minstret_increment as u64);
    for i in 0..64 {
        push(&mut s, &format!("pmpcfg{i}"), ctx.pmpcfg_n[i] as u64);
        push(&mut s, &format!("pmpaddr{i}"), ctx.pmpaddr_n[i]);
    }
    for i in 0..32 {
        push(&mut s, &format!("mhpmcounter{i}"), ctx.mhpmcounter[i]);
        push(&mut s, &format!("mhpmevent{i}"), ctx.mhpmevent[i]);
    }
    s.push_str("}, \"x\": [");
    for i in 0..32 {
        if i > 0 { s.push_str(", "); }
        s.push_str(&hx(if i == 0 { 0 } else { x[i] }));
    }
    s.push_str("], \"f\": [");
    for i in 0..32 {
        if i > 0 { s.push_str(", "); }
        s.push_str(&hx(f[i]));
    }
    s.push(']');
    s
}

// ---------- test MMU / PMA / PMP ----------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Acc {
    Load, Store, LoadExec, Atomic, Lr, Sc, Cbo, CboInval, CboZero, Prefetch,
}
impl Acc {
    fn is_store(self) -> bool {
        matches!(self, Acc::Store | Acc::Atomic | Acc::Sc | Acc::CboZero)
    }
}

struct MemAcc {
    priv_: Priv, kind: String, paddr: u64, width: u64, value: Vec<u8>,
}

struct Hart {
    ctx: SysState,
    pc: u64,
    x: [u64; 32],
    f: [u64; 32],
    mem: BTreeMap<u64, u8>,
    reservation: Option<u64>, // reservation set base (8B)
    mem_reads: Vec<MemAcc>,
    mem_writes: Vec<MemAcc>,
    fs_dirty_applied: bool,
    /// Some(None) = force mtinst/htinst 0 (PTW no-access);
    /// Some(Some(v)) = pseudoinstruction (implicit guest fault).
    excinst_override: Option<Option<u64>>,
    cur_eff_priv: Priv,
    fault_tval2: Option<u64>,
}

impl Hart {
    fn mem_read_byte(&self, paddr: u64) -> u8 {
        self.mem.get(&paddr).copied().unwrap_or(0)
    }
    fn mem_write_byte(&mut self, paddr: u64, v: u8) {
        self.mem.insert(paddr, v);
    }
    fn read_phys(&self, paddr: u64, size: u64) -> Vec<u8> {
        (0..size).map(|i| self.mem_read_byte(paddr + i)).collect()
    }
    fn write_phys(&mut self, paddr: u64, bytes: &[u8]) {
        for (i, b) in bytes.iter().enumerate() {
            self.mem_write_byte(paddr + i as u64, *b);
        }
    }

    /// PMA regions from the Nova config.
    fn pma(&self, paddr: u64) -> Option<Pma> {
        // (base, size, readable, writable, executable, amo, reservable, cbo_zero, pte)
        const REGIONS: [(u64, u64, bool, bool, bool, bool, bool, bool, bool); 3] = [
            (0x1000, 0x1000, true, false, false, false, false, false, false),
            (0x2000000, 0x10000000, true, true, false, false, false, false, false),
            (0x80000000, 0x80000000, true, true, true, true, true, true, true),
        ];
        for (base, size, r, w, x, amo, rsv, cboz, pte) in REGIONS {
            if paddr >= base && paddr < base + size {
                return Some(Pma { r, w, x, amo, rsv, cboz, pte });
            }
        }
        None
    }

    /// PMP check for a physical access of `size` bytes at `paddr`
    /// performed at nominal privilege `priv_` (M bypasses unless L).
    fn pmp_ok(&self, paddr: u64, size: u64, acc: Acc, priv_: Priv) -> bool {
        let mut prev_tor = 0u64;
        for i in 0..16 {
            let cfg = self.ctx.pmpcfg_n[i];
            let addr = self.ctx.pmpaddr_n[i];
            let mode = bits(cfg as u64, 4, 3);
            let matched = match mode {
                0 => false,
                1 => { // TOR
                    let lo = prev_tor << 2;
                    let hi = addr << 2;
                    paddr >= lo && paddr + size <= hi && lo < hi
                        || (paddr >= lo && paddr < hi)
                }
                2 => { // NA4
                    let base = addr << 2;
                    paddr >= base && paddr + size <= base + 4
                }
                _ => { // NAPOT
                    let t = (!addr).trailing_zeros();
                    let sz = 1u64 << (t + 3);
                    let base = (addr & !((1u64 << t) - 1)) << 2;
                    paddr >= base && paddr + size <= base + sz
                }
            };
            // Partial overlap with a TOR range also matches (fault).
            let partial = mode == 1 && {
                let lo = prev_tor << 2;
                let hi = addr << 2;
                paddr < hi && paddr + size > lo && !(paddr >= lo && paddr + size <= hi)
            };
            if matched || partial {
                if priv_ == Priv::PrivM && !bit(cfg as u64, 7) {
                    return true;
                }
                if partial { return false; }
                let (r, w, x) = (bit(cfg as u64, 0), bit(cfg as u64, 1),
                                 bit(cfg as u64, 2));
                return match acc {
                    Acc::Load | Acc::Lr | Acc::Cbo | Acc::Prefetch => r,
                    Acc::Store | Acc::Sc | Acc::CboZero | Acc::CboInval => w,
                    Acc::Atomic => r && w,
                    Acc::LoadExec => x,
                };
            }
            prev_tor = addr;
        }
        priv_ == Priv::PrivM
    }

    /// Physical check (PMP + PMA) for one access; Err(()) = access fault.
    fn phys_ok(&self, paddr: u64, size: u64, acc: Acc, priv_: Priv,
               pte_access: bool) -> bool {
        if paddr >= (1u64 << 56) { return false; }
        // CLINT MMIO (platform model): only register-window
        // accesses of >=4 bytes succeed (msip/mtimecmp/mtime).
        if !matches!(acc, Acc::Cbo | Acc::CboInval)
            && (0x2000000..0x2000000 + 49152).contains(&paddr) {
            let off = paddr - 0x2000000;
            let in_window = [(0u64, 8u64), (0x4000, 0x4008),
                             (0xBFF8, 0xC000)]
                .iter().any(|(lo, hi)| off >= *lo && off + size <= *hi);
            if size < 4 || !in_window {
                return false;
            }
        }
        let Some(pma) = self.pma(paddr) else { return false };
        // Whole range must be inside one region for directed cases;
        // byte-wise callers check per byte.
        if self.pma(paddr + size - 1).is_none() { return false; }
        if pte_access && !pma.pte { return false; }
        let ok = match acc {
            Acc::Load | Acc::Prefetch => pma.r,
            Acc::LoadExec => pma.x,
            Acc::Store => pma.w,
            Acc::Cbo | Acc::CboInval => true, // manage: translation/PMP only
            Acc::CboZero => pma.w && pma.cboz,
            Acc::Atomic => pma.amo && pma.r && pma.w,
            Acc::Lr => pma.rsv && pma.r,
            Acc::Sc => pma.rsv && pma.w,
        };
        ok && self.pmp_ok(paddr, size, acc, priv_)
    }

    fn access_fault(&self, acc: Acc, vaddr: u64) -> Fault {
        match acc {
            Acc::Load | Acc::LoadExec | Acc::Lr | Acc::Prefetch =>
                Fault::LoadAccess { value: vaddr },
            Acc::Store | Acc::CboZero | Acc::Cbo | Acc::CboInval =>
                Fault::StoreAccess { value: vaddr },
            Acc::Atomic | Acc::Sc =>
                if acc == Acc::Sc { Fault::StoreAccess { value: vaddr } }
                else { Fault::SamoAccess { value: vaddr } },
        }
    }
    fn page_fault(&self, acc: Acc, vaddr: u64) -> Fault {
        match acc {
            Acc::Load | Acc::LoadExec | Acc::Lr | Acc::Prefetch =>
                Fault::LoadPage { value: vaddr },
            Acc::Store | Acc::CboZero | Acc::Sc | Acc::Cbo
            | Acc::CboInval => Fault::StorePage { value: vaddr },
            Acc::Atomic => Fault::SamoPage { value: vaddr },
        }
    }
    fn guest_fault(&self, acc: Acc, vaddr: u64, gpa: u64) -> Fault {
        let g = GuestFault { tval: vaddr, tval2: gpa >> 2 };
        match acc {
            Acc::Load | Acc::LoadExec | Acc::Lr | Acc::Prefetch =>
                Fault::LoadGuestPage { value: g },
            Acc::Store | Acc::CboZero | Acc::Sc | Acc::Cbo
            | Acc::CboInval => Fault::StoreGuestPage { value: g },
            Acc::Atomic => Fault::SamoGuestPage { value: g },
        }
    }

    /// One stage of translation. `root_ppn`, `levels`, `vaddr`,
    /// nominal privilege, SUM/MXR, and whether this is the G-stage
    /// (guest pages must have U=1; faults are guest-page faults with
    /// tval = original VA, tval2 = faulting GPA >> 2).
    /// On success returns the translated address (PA, or GPA for the
    /// VS-stage) and may update PTE A/D bits in memory (logged).
    #[allow(clippy::too_many_arguments)]
    fn walk(&mut self, root_ppn: u64, levels: u32, vaddr: u64, acc: Acc,
            priv_: Priv, sum: bool, mxr: bool, g_stage: bool,
            orig_vaddr: u64, adue: bool) -> Result<u64, Fault> {
        self.walk_inner(root_ppn, levels, vaddr, acc, priv_, sum, mxr,
                        g_stage, orig_vaddr, adue, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_inner(&mut self, root_ppn: u64, levels: u32, vaddr: u64,
                  acc: Acc, priv_: Priv, sum: bool, mxr: bool,
                  g_stage: bool, orig_vaddr: u64, adue: bool,
                  implicit_g: bool) -> Result<u64, Fault> {
        let va_bits = 12 + 9 * levels;
        // Canonical check: bits above va_bits-1 must replicate sign.
        let sign = bit(vaddr, va_bits - 1);
        let high = vaddr >> va_bits;
        let expect = if sign { (1u64 << (64 - va_bits)) - 1 } else { 0 };
        if !g_stage && high != expect {
            return Err(self.page_fault(acc, orig_vaddr));
        }
        if g_stage && vaddr >= (1u64 << (va_bits + 2)) {
            // GPA wider than SvNNx4: guest page fault, tval2 = GPA>>2
            // truncated to the implemented width in Sail; directed
            // cases keep GPAs in range.
            return Err(self.guest_fault(acc, orig_vaddr, vaddr));
        }
        let mut ppn = root_ppn;
        for level in (0..levels).rev() {
            let shift = 12 + 9 * level;
            let idx_bits = if g_stage && level == levels - 1 { 11 } else { 9 };
            let idx = bits(vaddr, shift + idx_bits - 1, shift);
            let pte_gpa = (ppn << 12) + idx * 8;
            // PTE read: physical, S-privilege for PMP, PMA pte
            // support. In the VS-stage the PTE address is a GPA and
            // the implicit access itself goes through G-stage
            // translation (guest fault + pseudoinstruction on
            // failure).
            let pte_addr = if implicit_g {
                self.ptw_gpa(pte_gpa, false, orig_vaddr, acc)?
            } else if self.phys_ok(pte_gpa, 8, Acc::Load,
                                     Priv::PrivS, true) {
                pte_gpa
            } else {
                self.excinst_override = Some(None);
                return Err(if g_stage {
                    self.guest_fault(acc, orig_vaddr, pte_gpa)
                } else {
                    self.page_fault(acc, orig_vaddr)
                });
            };
            let pte = u64::from_le_bytes(
                self.read_phys(pte_addr, 8).try_into().unwrap());
            self.mem_reads.push(MemAcc {
                priv_: Priv::PrivS, kind: "load:pte".into(),
                paddr: pte_addr, width: 8,
                value: pte.to_le_bytes().to_vec(),
            });
            let (v, r, w, x, u) = (bit(pte, 0), bit(pte, 1), bit(pte, 2),
                                   bit(pte, 3), bit(pte, 4));
            let a = bit(pte, 6);
            let d = bit(pte, 7);
            let pbmt = bits(pte, 62, 61);
            let n = bit(pte, 63);
            let leaf = r || w || x;
            let bad = !v || (!r && w) || (pbmt == 3)
                || (n && level != 0)
                || (leaf && level > 0 && bits(pte, 12 + 9 * level - 1, 10) != 0);
            if bad {
                return Err(if g_stage {
                    self.guest_fault(acc, orig_vaddr, vaddr)
                } else {
                    self.page_fault(acc, orig_vaddr)
                });
            }
            if !leaf {
                if level == 0 || a || d || u {
                    return Err(if g_stage {
                        self.guest_fault(acc, orig_vaddr, vaddr)
                    } else {
                        self.page_fault(acc, orig_vaddr)
                    });
                }
                ppn = bits(pte, 53, 10);
                continue;
            }
            // Leaf permission checks.
            let perm_ok = if g_stage {
                // Guest leaf: U must be 1; VS/VU nominal privilege
                // is checked against R/W/X directly.
                u && match acc {
                    Acc::Load | Acc::Lr | Acc::Cbo | Acc::Prefetch =>
                        r || (mxr && x),
                    Acc::LoadExec => x,
                    Acc::Store | Acc::Sc | Acc::CboZero | Acc::CboInval => w,
                    Acc::Atomic => r && w,
                }
            } else {
                let priv_ok = match priv_ {
                    Priv::PrivU => u,
                    Priv::PrivS => !u || (sum && acc != Acc::LoadExec),
                    _ => true,
                };
                priv_ok && match acc {
                    Acc::Load | Acc::Lr | Acc::Cbo | Acc::Prefetch =>
                        r || (mxr && x),
                    Acc::LoadExec => x,
                    Acc::Store | Acc::Sc | Acc::CboZero | Acc::CboInval => w,
                    Acc::Atomic => r && w,
                }
            };
            if !perm_ok {
                return Err(if g_stage {
                    self.guest_fault(acc, orig_vaddr, vaddr)
                } else {
                    self.page_fault(acc, orig_vaddr)
                });
            }
            // A/D update (Svadu) or fault.
            let need_d = acc.is_store() || acc == Acc::Sc;
            if !a || (need_d && !d) {
                if adue {
                    let new_pte = pte | (1 << 6) | if need_d { 1 << 7 } else { 0 };
                    let waddr = if implicit_g {
                        self.ptw_gpa(pte_gpa, true, orig_vaddr, acc)?
                    } else { pte_addr };
                    self.write_phys(waddr, &new_pte.to_le_bytes());
                    self.mem_writes.push(MemAcc {
                        priv_: Priv::PrivS, kind: "store:pte".into(),
                        paddr: waddr, width: 8,
                        value: new_pte.to_le_bytes().to_vec(),
                    });
                } else {
                    return Err(if g_stage {
                        self.guest_fault(acc, orig_vaddr, vaddr)
                    } else {
                        self.page_fault(acc, orig_vaddr)
                    });
                }
            }
            let page_mask = (1u64 << shift) - 1;
            let pa = ((bits(pte, 53, 10) << 12) & !page_mask)
                | (vaddr & page_mask);
            return Ok(pa);
        }
        unreachable!()
    }

    /// Translate `vaddr` for `acc` at effective privilege `eff`
    /// (force_virt = HLV/HSV). Returns physical address.
    fn translate(&mut self, vaddr: u64, acc: Acc, eff: Priv,
                 force_virt: bool) -> Result<u64, Fault> {
        let virt = force_virt || is_virt(eff);
        if eff == Priv::PrivM && !force_virt {
            return Ok(vaddr & ((1u64 << 56) - 1));
        }
        if virt {
            // VS-stage (vsatp) then G-stage (hgatp).
            let vsatp = self.ctx.vsatp;
            let vs_mode = bits(vsatp, 63, 60);
            let gpa = if vs_mode == 0 {
                vaddr
            } else {
                let levels = match vs_mode { 8 => 3, 9 => 4, 10 => 5,
                    _ => return Err(self.page_fault(acc, vaddr)) };
                let sum = bit(self.ctx.vsstatus.bits, 18);
                let mxr = bit(self.ctx.vsstatus.bits, 19);
                let adue = bit(self.ctx.henvcfg.bits, 61)
                    && bit(self.ctx.menvcfg.bits, 61)
                    && acc != Acc::Prefetch;
                let implicit_g = bits(self.ctx.hgatp, 63, 60) != 0;
                match self.walk_inner(bits(vsatp, 43, 0), levels, vaddr,
                                      acc, nominal(eff), sum, mxr,
                                      false, vaddr, adue, implicit_g) {
                    Ok(gpa) => gpa,
                    Err(f) => {
                        if matches!(f, Fault::LoadPage { .. }
                                    | Fault::StorePage { .. }
                                    | Fault::SamoPage { .. }) {
                            self.fault_tval2 = Some(0);
                        }
                        return Err(f);
                    }
                }
            };
            let hgatp = self.ctx.hgatp;
            let g_mode = bits(hgatp, 63, 60);
            if g_mode == 0 {
                return Ok(gpa & ((1u64 << 56) - 1));
            }
            let levels = match g_mode { 8 => 3, 9 => 4, 10 => 5,
                _ => return Err(self.guest_fault(acc, vaddr, gpa)) };
            let mxr = bit(self.ctx.mstatus.bits, 19);
            let adue = bit(self.ctx.menvcfg.bits, 61)
                && acc != Acc::Prefetch;
            // G-stage permission privilege: the guest nominal mode.
            self.walk(bits(hgatp, 43, 0), levels, gpa, acc,
                      nominal(eff), true, mxr, true, vaddr, adue)
        } else {
            let satp = self.ctx.satp;
            let mode = bits(satp, 63, 60);
            if mode == 0 {
                return Ok(vaddr & ((1u64 << 56) - 1));
            }
            let levels = match mode { 8 => 3, 9 => 4, 10 => 5,
                _ => return Err(self.page_fault(acc, vaddr)) };
            let sum = bit(self.ctx.mstatus.bits, 18);
            let mxr = bit(self.ctx.mstatus.bits, 19);
            let adue = bit(self.ctx.menvcfg.bits, 61)
                && acc != Acc::Prefetch;
            self.walk(bits(satp, 43, 0), levels, vaddr, acc, eff,
                      sum, mxr, false, vaddr, adue)
        }
    }

    /// Implicit VS-stage PTW access to a GPA: G-stage translation
    /// plus physical PTE check. Failure is a guest-page fault for
    /// the original access with a pseudoinstruction excinst
    /// (0x3000 read / 0x3020 write on RV64).
    fn ptw_gpa(&mut self, gpa: u64, write: bool, orig_vaddr: u64,
               acc: Acc) -> Result<u64, Fault> {
        let hgatp = self.ctx.hgatp;
        let g_mode = bits(hgatp, 63, 60);
        let levels = match g_mode { 8 => 3, 9 => 4, 10 => 5,
            _ => return Ok(gpa) };
        let mxr = bit(self.ctx.mstatus.bits, 19);
        let adue = bit(self.ctx.menvcfg.bits, 61);
        let pacc = if write { Acc::Store } else { Acc::Load };
        let pa = self.walk(bits(hgatp, 43, 0), levels, gpa, pacc,
                           Priv::PrivS, true, mxr, true, orig_vaddr,
                           adue);
        let pa = match pa {
            Ok(pa) if self.phys_ok(pa, 8, pacc, Priv::PrivS, true) => pa,
            _ => {
                self.excinst_override = Some(Some(
                    if write { 0x3020 } else { 0x3000 }));
                return Err(self.guest_fault(acc, orig_vaddr, gpa));
            }
        };
        Ok(pa)
    }

    /// Full data access: translate + physical check, byte-wise when
    /// the access is misaligned or crosses a page (Sail splits;
    /// fault tval is the original VA in directed cases).
    /// Returns (paddr_of_first_byte, per-byte paddrs).
    fn access_paddrs(&mut self, vaddr: u64, size: u64, acc: Acc,
                     eff: Priv, force_virt: bool)
        -> Result<Vec<u64>, Fault> {
        self.cur_eff_priv = if force_virt && !is_virt(eff) {
            eff
        } else { eff };
        if acc == Acc::Atomic
            && (vaddr & !0xFFF) != ((vaddr + size - 1) & !0xFFF) {
            // Misaligned AMO crossing a page boundary faults
            // (Sail split-access check), even in Bare RAM.
            return Err(Fault::SamoAccess { value: vaddr });
        }
        let aligned = vaddr % size.max(1) == 0;
        let same_page = (vaddr & !0xfff) == ((vaddr + size - 1) & !0xfff);
        if aligned && same_page {
            let pa = self.translate(vaddr, acc, eff, force_virt)?;
            if !self.phys_ok(pa, size, acc, nominal(eff), false) {
                return Err(self.access_fault(acc, vaddr));
            }
            return Ok((0..size).map(|i| pa + i).collect());
        }
        let mut out = Vec::new();
        for i in 0..size {
            let va = vaddr.wrapping_add(i);
            let pa = self.translate(va, acc, eff, force_virt)
                .map_err(|f| retarget_fault(f, vaddr))?;
            if !self.phys_ok(pa, 1, acc, nominal(eff), false) {
                return Err(self.access_fault(acc, vaddr));
            }
            out.push(pa);
        }
        Ok(out)
    }
}

#[derive(Clone, Copy)]
struct Pma { r: bool, w: bool, x: bool, amo: bool, rsv: bool, cboz: bool, pte: bool }

fn retarget_fault(f: Fault, vaddr: u64) -> Fault {
    match f {
        Fault::LoadPage { .. } => Fault::LoadPage { value: vaddr },
        Fault::StorePage { .. } => Fault::StorePage { value: vaddr },
        Fault::SamoPage { .. } => Fault::SamoPage { value: vaddr },
        Fault::LoadGuestPage { value: g } =>
            Fault::LoadGuestPage { value: GuestFault { tval: vaddr, tval2: g.tval2 } },
        Fault::StoreGuestPage { value: g } =>
            Fault::StoreGuestPage { value: GuestFault { tval: vaddr, tval2: g.tval2 } },
        Fault::SamoGuestPage { value: g } =>
            Fault::SamoGuestPage { value: GuestFault { tval: vaddr, tval2: g.tval2 } },
        other => other,
    }
}

// ---------- trap entry (Commit role, mirrors Sail trap_handler) ----------

struct TrapInfo {
    cause: u64, tval: u64, tval2: Option<u64>, excinst: Option<u64>,
    gva: bool,
}

impl Hart {
    fn trap_entry(&mut self, info: &TrapInfo) {
        let cur = self.ctx.priv_;
        let idx = info.cause as u32;
        let medeleg = bit(self.ctx.medeleg.bits, idx);
        let hedeleg = bit(self.ctx.hedeleg.bits, idx) && is_virt(cur);
        let en = derive_enables(&self.ctx);
        let mut del = if en.cur.s && medeleg {
            if en.cur.h && hedeleg { Priv::PrivVs } else { Priv::PrivS }
        } else { Priv::PrivM };
        // Cannot delegate to a less privileged mode.
        let rank = |p: Priv| match p {
            Priv::PrivU | Priv::PrivVu => 0, Priv::PrivS | Priv::PrivVs => 1,
            Priv::PrivM => 3,
        };
        if rank(del) < rank(cur) { del = cur; }
        // Double-trap (Ssdbltrp/Smdbltrp are config-off in Nova;
        // ssdbltrp cur can only be set via menvcfg DTE with hs on --
        // hs.ssdbltrp is false in the Nova config, so no MDT/SDT).
        let pc = self.pc;
        match del {
            Priv::PrivM => {
                self.ctx.mcause.bits = info.cause;
                let ms = self.ctx.mstatus.bits;
                let mut ms = set_bit(ms, 7, bit(ms, 3)); // MPIE=MIE
                ms = set_bit(ms, 3, false); // MIE=0
                ms = (ms & !(0b11 << 11))
                    | ((match nominal(cur) {
                        Priv::PrivU => 0, Priv::PrivS => 1, _ => 3,
                    }) << 11);
                ms = set_bit(ms, 39, is_virt(cur)); // MPV
                ms = set_bit(ms, 38, info.gva); // GVA
                self.ctx.mstatus.bits = ms;
                self.ctx.mtval = info.tval;
                self.ctx.mtval2 = info.tval2.unwrap_or(0);
                self.ctx.mtinst = info.excinst.unwrap_or(0);
                self.ctx.mepc = pc;
                self.ctx.priv_ = Priv::PrivM;
                self.pc = self.ctx.mtvec.bits & !0b11;
            }
            Priv::PrivS => {
                self.ctx.scause.bits = info.cause;
                let ms = self.ctx.mstatus.bits;
                let mut ms = set_bit(ms, 5, bit(ms, 1)); // SPIE=SIE
                ms = set_bit(ms, 1, false);
                ms = set_bit(ms, 8, nominal(cur) == Priv::PrivS);
                self.ctx.mstatus.bits = ms;
                let hs = self.ctx.hstatus.bits;
                let mut hs = set_bit(hs, 7, is_virt(cur)); // SPV
                if is_virt(cur) {
                    hs = set_bit(hs, 8, bit(ms, 8)); // SPVP=SPP
                }
                hs = set_bit(hs, 6, info.gva); // GVA
                self.ctx.hstatus.bits = hs;
                self.ctx.stval = info.tval;
                self.ctx.htval = info.tval2.unwrap_or(0);
                self.ctx.htinst = info.excinst.unwrap_or(0);
                self.ctx.sepc = pc;
                self.ctx.priv_ = Priv::PrivS;
                self.pc = self.ctx.stvec.bits & !0b11;
            }
            Priv::PrivVs => {
                self.ctx.vscause.bits = info.cause;
                let vs = self.ctx.vsstatus.bits;
                let mut vs = set_bit(vs, 5, bit(vs, 1));
                vs = set_bit(vs, 1, false);
                vs = set_bit(vs, 8, cur == Priv::PrivVs);
                self.ctx.vsstatus.bits = vs;
                self.ctx.vsepc = pc;
                self.ctx.vstval = info.tval;
                self.ctx.priv_ = Priv::PrivVs;
                self.pc = self.ctx.vstvec.bits & !0b11;
            }
            _ => unreachable!(),
        }
    }
}

// ---------- instruction replay ----------

struct StepOut {
    kind: &'static str,
    cause: i64,
    tval: u64,
    tval2: Option<u64>,
    excinst: Option<u64>,
    gva: bool,
    effect: String,
    xwrites: Vec<(u64, u64)>,
    fwrites: Vec<(u64, u64)>,
    csr_reads: Vec<(u64, u64)>,
    csr_writes: Vec<(u64, u64)>,
    fs_dirty: bool,
}

fn fault_info(f: &Fault, enc: u64, pc: u64, ctx: &SysState,
              eff: Priv) -> TrapInfo {
    let cause = fault_cause(*f).map(|v| v.result_0).unwrap_or(2);
    let (tval, tval2, gva) = match f {
        Fault::IllegalInst | Fault::VirtualInst => (enc, None, false),
        Fault::Breakpoint { value } => (*value, None, is_virt(ctx.priv_)),
        Fault::EnvCall { .. } => (0, None, false),
        Fault::LoadMisaligned { value } | Fault::LoadAccess { value }
        | Fault::LoadPage { value } | Fault::StoreMisaligned { value }
        | Fault::StoreAccess { value } | Fault::StorePage { value }
        | Fault::SamoMisaligned { value } | Fault::SamoAccess { value }
        | Fault::SamoPage { value } => (*value, None, is_virt(eff)),
        Fault::LoadGuestPage { value: g } | Fault::StoreGuestPage { value: g }
        | Fault::SamoGuestPage { value: g } =>
            (g.tval, Some(g.tval2), true),
        Fault::Uncovered { .. } => (enc, None, false),
    };
    let _ = pc;
    TrapInfo { cause, tval, tval2, excinst: None, gva }
}

/// Transformed instruction for mtinst/htinst (Sail
/// transformed_inst.sail): mem-op encodings with rs1 zeroed then
/// replaced by the fault offset (imm low bits); compressed forms
/// expand then clear bit 1. Only for mem faults with H enabled.
fn excinst_for(word: u32, dec: &Decoded, fault: &Fault) -> Option<u64> {
    // Sail allows_transformed_instruction: load/SAMO align/access/
    // page/guest-page only (not store faults); excinst_offset is
    // always zero in this Sail version, imm is zeroed.
    // Sail exception types: store faults are SAMO faults, so every
    // load/store/AMO mem fault is in the allows list.
    let allowed = matches!(fault,
        Fault::LoadMisaligned { .. } | Fault::LoadAccess { .. }
        | Fault::LoadPage { .. } | Fault::LoadGuestPage { .. }
        | Fault::StoreMisaligned { .. } | Fault::StoreAccess { .. }
        | Fault::StorePage { .. } | Fault::StoreGuestPage { .. }
        | Fault::SamoMisaligned { .. } | Fault::SamoAccess { .. }
        | Fault::SamoPage { .. } | Fault::SamoGuestPage { .. });
    if !allowed { return None; }
    let expanded: u32 = if dec.is_compressed {
        expand_compressed_mem(word, dec)?
    } else {
        match dec.category {
            Category::CatLsuIntLoad | Category::CatLsuIntStore
            | Category::CatLsuFloatLoad | Category::CatLsuFloatStore
            | Category::CatLsuAtomic | Category::CatLsuLrSc =>
                word & !(0xFFF << 20) & !(0x1F << 15)
                    & !(0x7F << 25) & !(0x1F << 7) | (word & 0x7F)
                    | ((word >> 12 & 0x7) << 12),
            _ => return None,
        }
    };
    // Rebuild cleanly per format: keep opcode/funct3/rd/rs2/aq/rl,
    // zero imm and rs1. For S-type the imm fields overlap funct7/
    // imm[4:0]; for AMO/LR/SC funct5/aq/rl must survive.
    let clean = if dec.is_compressed {
        match dec.category {
            Category::CatLsuIntStore | Category::CatLsuFloatStore =>
                expanded & !(0x7F << 25) & !(0x1F << 15) & !(0x1F << 7),
            _ => expanded & !(0xFFF << 20) & !(0x1F << 15),
        }
    } else {
        match dec.category {
            Category::CatLsuAtomic | Category::CatLsuLrSc =>
                word & !(0x1F << 15),
            // HLV/HSV/CBO: imm field is funct, keep it.
            _ if matches!(dec.tag,
                Tag::TagHlvB | Tag::TagHlvBu | Tag::TagHlvH
                | Tag::TagHlvHu | Tag::TagHlvW | Tag::TagHlvWu
                | Tag::TagHlvD | Tag::TagHlvxHu | Tag::TagHlvxWu
                | Tag::TagHsvB | Tag::TagHsvH | Tag::TagHsvW
                | Tag::TagHsvD | Tag::TagCboClean | Tag::TagCboFlush
                | Tag::TagCboInval | Tag::TagCboZero) =>
                word & !(0x1F << 15),
            Category::CatLsuIntStore | Category::CatLsuFloatStore =>
                word & !(0x7F << 25) & !(0x1F << 15) & !(0x1F << 7),
            _ => word & !(0xFFF << 20) & !(0x1F << 15),
        }
    };
    let _ = expanded;
    Some(if dec.is_compressed {
        (clean & !0b10) as u64
    } else {
        clean as u64
    })
}

fn expand_compressed_mem(word: u32, dec: &Decoded) -> Option<u32> {
    let rs1 = dec.rs1 as u32;
    let rs2 = dec.rs2 as u32;
    let rd = dec.rd as u32;
    let imm = dec.imm as u32;
    let enc_i = |imm: u32, f3: u32, rd: u32, op: u32|
        ((imm & 0xfff) << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op;
    let enc_s = |imm: u32, f3: u32, op: u32|
        (((imm >> 5) & 0x7f) << 25) | (rs2 << 20) | (rs1 << 15)
            | (f3 << 12) | ((imm & 0x1f) << 7) | op;
    let _ = word;
    Some(match dec.tag {
        Tag::TagCLw | Tag::TagCLwsp => enc_i(imm, 2, rd, 0x03),
        Tag::TagCLd | Tag::TagCLdsp => enc_i(imm, 3, rd, 0x03),
        Tag::TagCLbu => enc_i(imm, 4, rd, 0x03),
        Tag::TagCLhu => enc_i(imm, 5, rd, 0x03),
        Tag::TagCLh => enc_i(imm, 1, rd, 0x03),
        Tag::TagCSw | Tag::TagCSwsp => enc_s(imm, 2, 0x23),
        Tag::TagCSd | Tag::TagCSdsp => enc_s(imm, 3, 0x23),
        Tag::TagCSb => enc_s(imm, 0, 0x23),
        Tag::TagCSh => enc_s(imm, 1, 0x23),
        Tag::TagCFld | Tag::TagCFldsp => enc_i(imm, 3, rd, 0x07),
        Tag::TagCFsd | Tag::TagCFsdsp => enc_s(imm, 3, 0x27),
        Tag::TagCFlw | Tag::TagCFlwsp => enc_i(imm, 2, rd, 0x07),
        Tag::TagCFsw | Tag::TagCFswsp => enc_s(imm, 2, 0x27),
        _ => return None,
    })
}

impl Hart {
    fn snapshot(&mut self, word: u32, enc_len: u64) -> SysState {
        let mut ctx = self.ctx;
        ctx.pc = self.pc;
        ctx.next_pc = self.pc + enc_len;
        ctx.cur_inst = word as u64;
        ctx.enables = derive_enables(&ctx);
        // SGEI/VSEI in platform_pending are owner-derived from
        // guest_external (hgeip) with hgeie / hstatus.VGEIN,
        // mirroring sig_external_interrupts_pending.
        if ctx.guest_external & ctx.hgeie != 0 {
            ctx.platform_pending |= 1 << 12;
        }
        let vgein = (ctx.hstatus.bits >> 12) & 0x3f;
        if vgein != 0 && (ctx.guest_external >> vgein) & 1 == 1 {
            ctx.platform_pending |= 1 << 10;
        }
        // vmid is derived from hgatp VMID by the owner.
        ctx.vmid = bits(ctx.hgatp, 57, 44) as u16;
        ctx
    }

    fn step(&mut self, word: u32, enc_len: u64) -> StepOut {
        self.mem_reads.clear();
        self.mem_writes.clear();
        self.excinst_override = None;
        self.fault_tval2 = None;
        self.cur_eff_priv = self.ctx.priv_;
        self.fs_dirty_applied = false;
        let pc0 = self.pc;
        let dec = decode(word, 1, true);
        let mut out = StepOut {
            kind: "retire", cause: -1, tval: 0, tval2: None,
            excinst: None, gva: false, effect: String::new(),
            xwrites: Vec::new(), fwrites: Vec::new(),
            csr_reads: Vec::new(), csr_writes: Vec::new(),
            fs_dirty: false,
        };
        let ctx = self.snapshot(word, enc_len);
        let rs1 = dec.rs1 as usize;
        let rs2 = dec.rs2 as usize;
        let rd = dec.rd as usize;
        let result: Result<(), Fault> = (|| {
            match dec.status {
                DecodeStatus::DecodeIllegal => {
                    out.effect = "decode_illegal".into();
                    return Err(Fault::IllegalInst);
                }
                DecodeStatus::DecodeNonAdmitted => {
                    out.kind = "non_admitted";
                    out.effect = "decode_non_admitted".into();
                    self.pc = pc0 + enc_len;
                    return Ok(());
                }
                DecodeStatus::DecodeAdmitted => {}
            }
            match dec.category {
                Category::CatLsuIntLoad => {
                    let req = compute_lsu_int_load(dec.tag,
                        LsuIntLoadOperands { src_val_0: self.x[rs1],
                            imm: dec.imm, word }, ctx)?;
                    out.effect = format!("load_req vaddr={:#x} size={} signed={} kind={:?} eff={} force_virt={} suppress={} misaligned={}",
                        req.vaddr, req.size, req.signed, req.kind,
                        priv_name(req.eff_priv), req.force_virt,
                        req.suppress_fault, req.misaligned);
                    self.do_load(&req, dec.tag, rd, false, &mut out)?;
                }
                Category::CatLsuFloatLoad => {
                    let req = compute_lsu_float_load(dec.tag,
                        LsuFloatLoadOperands { src_val_0: self.x[rs1],
                            imm: dec.imm, word }, ctx)?;
                    out.effect = format!("fp_load_req vaddr={:#x} size={} eff={}",
                        req.vaddr, req.size, priv_name(req.eff_priv));
                    self.do_load(&req, dec.tag, rd, true, &mut out)?;
                    self.mark_fs_dirty(&mut out);
                }
                Category::CatLsuIntStore => {
                    let w = compute_lsu_int_store(dec.tag,
                        LsuIntStoreOperands { src_val_0: self.x[rs1],
                            src_val_1: self.x[rs2], imm: dec.imm, word },
                        ctx)?;
                    out.effect = format!("store vaddr={:#x} size={} data={:#x} kind={:?} cbo={:?} eff={} force_virt={} misaligned={}",
                        w.vaddr, w.size, w.data, w.kind, w.cbo,
                        priv_name(w.eff_priv), w.force_virt, w.misaligned);
                    self.do_store(&w, &mut out)?;
                }
                Category::CatLsuFloatStore => {
                    let w = compute_lsu_float_store(dec.tag,
                        LsuFloatStoreOperands { src_val_0: self.x[rs1],
                            src_val_1: self.f[rs2], imm: dec.imm, word },
                        ctx)?;
                    out.effect = format!("fp_store vaddr={:#x} size={} data={:#x} eff={}",
                        w.vaddr, w.size, w.data, priv_name(w.eff_priv));
                    self.do_store(&w, &mut out)?;
                }
                Category::CatLsuAtomic => {
                    let e = compute_lsu_atomic(dec.tag,
                        LsuAtomicOperands { src_val_0: self.x[rs1],
                            src_val_1: self.x[rs2], aq: dec.aq, rl: dec.rl,
                            word }, ctx)?;
                    out.effect = format!("amo vaddr={:#x} size={} op={:?} operand={:#x} aq={} rl={} eff={} misaligned={}",
                        e.vaddr, e.size, e.op, e.operand, e.aq, e.rl,
                        priv_name(e.eff_priv), e.misaligned);
                    let paddrs = self.access_paddrs(e.vaddr, e.size as u64,
                        Acc::Atomic, e.eff_priv, false)?;
                    let old_bytes: Vec<u8> = paddrs.iter()
                        .map(|p| self.mem_read_byte(*p)).collect();
                    let old = le_u64(&old_bytes);
                    self.mem_reads.push(MemAcc {
                        priv_: e.eff_priv,
                        kind: format!("amo:{},aq={},rl={}:data",
                            amo_op_name(e.op), e.aq as u8, e.rl as u8),
                        paddr: paddrs[0], width: e.size as u64,
                        value: old_bytes,
                    });
                    let r = amo_result(e.op, e.size, old, e.operand)?;
                    let new_bytes = r.mem_val.to_le_bytes()
                        [..e.size as usize].to_vec();
                    for (p, b) in paddrs.iter().zip(&new_bytes) {
                        self.mem_write_byte(*p, *b);
                    }
                    self.mem_writes.push(MemAcc {
                        priv_: e.eff_priv,
                        kind: format!("amo:{},aq={},rl={}:data",
                            amo_op_name(e.op), e.aq as u8, e.rl as u8),
                        paddr: paddrs[0], width: e.size as u64,
                        value: new_bytes,
                    });
                    if rd != 0 {
                        self.x[rd] = r.rd_val;
                        out.xwrites.push((rd as u64, r.rd_val));
                    }
                }
                Category::CatLsuLrSc => {
                    let e = compute_lsu_lr_sc(dec.tag,
                        LsuLrScOperands { src_val_0: self.x[rs1],
                            src_val_1: self.x[rs2], aq: dec.aq, rl: dec.rl,
                            word }, ctx)?;
                    match e {
                        LrScEffect::LrReq { value: req } => {
                            out.effect = format!("lr vaddr={:#x} size={} aq={} rl={} eff={}",
                                req.vaddr, req.size, req.aq, req.rl,
                                priv_name(req.eff_priv));
                            let paddrs = self.access_paddrs(req.vaddr,
                                req.size as u64, Acc::Lr, req.eff_priv,
                                false)?;
                            let bytes: Vec<u8> = paddrs.iter()
                                .map(|p| self.mem_read_byte(*p)).collect();
                            self.mem_reads.push(MemAcc {
                                priv_: req.eff_priv,
                                kind: format!("lr:aq={},rl={}:data",
                                    req.aq as u8, req.rl as u8),
                                paddr: paddrs[0], width: req.size as u64,
                                value: bytes.clone(),
                            });
                            self.reservation = Some(paddrs[0] & !7);
                            let raw = le_u64(&bytes);
                            let v = load_result(dec.tag, req.size,
                                                req.signed, raw)?.result_0;
                            if rd != 0 {
                                self.x[rd] = v;
                                out.xwrites.push((rd as u64, v));
                            }
                        }
                        LrScEffect::ScReq { value: w } => {
                            out.effect = format!("sc vaddr={:#x} size={} data={:#x} aq={} rl={} eff={}",
                                w.vaddr, w.size, w.data, w.aq, w.rl,
                                priv_name(w.eff_priv));
                            let paddrs = self.access_paddrs(w.vaddr,
                                w.size as u64, Acc::Sc, w.eff_priv, false)?;
                            let hit = self.reservation
                                == Some(paddrs[0] & !7);
                            self.reservation = None;
                            if hit {
                                let bytes = w.data.to_le_bytes()
                                    [..w.size as usize].to_vec();
                                for (p, b) in paddrs.iter().zip(&bytes) {
                                    self.mem_write_byte(*p, *b);
                                }
                                self.mem_writes.push(MemAcc {
                                    priv_: w.eff_priv,
                                    kind: format!("sc:aq={},rl={}:data",
                                        w.aq as u8, w.rl as u8),
                                    paddr: paddrs[0],
                                    width: w.size as u64, value: bytes,
                                });
                            }
                            if rd != 0 {
                                let v = if hit { 0 } else { 1 };
                                self.x[rd] = v;
                                out.xwrites.push((rd as u64, v));
                            }
                        }
                    }
                }
                Category::CatCsr => {
                    let e = compute_csr(dec.tag, CsrOperands {
                        src_val_0: self.x[rs1], csr: dec.imm as u16,
                        rd_is_x0: rd == 0, rs1_imm_is_zero: rs1 == 0,
                        word }, ctx)?;
                    out.effect = format!("csr {:#x} dest={:#x} read={} write={}",
                        e.csr, e.dest_val, e.read, e.write);
                    if e.read && !e.write {
                        out.csr_reads.push((e.csr as u64, e.dest_val));
                    }
                    if e.write {
                        out.csr_writes.push((e.csr as u64, e.dest_val));
                    }
                    let mut delta = e.delta;
                    // Snapshot inputs are not delta state.
                    delta.platform_pending = self.ctx.platform_pending;
                    delta.guest_external = self.ctx.guest_external;
                    delta.seed_entropy = self.ctx.seed_entropy;
                    delta.pc = self.ctx.pc;
                    delta.next_pc = self.ctx.next_pc;
                    delta.cur_inst = self.ctx.cur_inst;
                    delta.priv_ = self.ctx.priv_;
                    self.ctx = delta;
                    if rd != 0 {
                        self.x[rd] = e.dest_val;
                        out.xwrites.push((rd as u64, e.dest_val));
                    }
                }
                Category::CatSystemFence => {
                    let imm = dec.imm;
                    let e = compute_system_fence(dec.tag,
                        SystemFenceOperands {
                            pred: bits(imm, 7, 4) as u8,
                            succ: bits(imm, 3, 0) as u8,
                            fm: bits(imm, 11, 8) as u8,
                            tso: dec.tso, word }, ctx)?;
                    out.effect = format!("{e:?}");
                }
                Category::CatSystemFenceI => {
                    let e = compute_system_fence_i(dec.tag,
                        SystemFenceIOperands { word }, ctx)?;
                    out.effect = format!("{e:?}");
                }
                Category::CatSystemPriv => {
                    let e = compute_system_priv(dec.tag,
                        SystemPrivOperands {
                            src_val_0: self.x[rs1], src_val_1: self.x[rs2],
                            rs1_is_x0: rs1 == 0, rs2_is_x0: rs2 == 0,
                            pc_val: pc0, word }, ctx)?;
                    out.effect = format!("{e:?}");
                    match e {
                        SystemEffect::SysReturn { value: r } => {
                            let mut delta = r.delta;
                            delta.platform_pending = self.ctx.platform_pending;
                            delta.guest_external = self.ctx.guest_external;
                            delta.seed_entropy = self.ctx.seed_entropy;
                            delta.pc = self.ctx.pc;
                            delta.next_pc = self.ctx.next_pc;
                            delta.cur_inst = self.ctx.cur_inst;
                            self.ctx = delta;
                            self.pc = r.target;
                            return Ok(());
                        }
                        SystemEffect::SysWait => { out.kind = "wait"; }
                        _ => {}
                    }
                }
                _ => {
                    out.kind = "non_admitted";
                    out.effect = format!("category {:?}", dec.category);
                    self.pc = pc0 + enc_len;
                    return Ok(());
                }
            }
            self.pc = pc0 + enc_len;
            Ok(())
        })();
        match result {
            Ok(()) => out,
            Err(f) => {
                let mut info = fault_info(&f, word as u64, pc0, &ctx,
                                      self.cur_eff_priv);
                if info.tval2.is_none() {
                    info.tval2 = self.fault_tval2;
                }
                if derive_enables(&ctx).cur.h {
                    info.excinst = match self.excinst_override {
                        Some(v) => v,
                        None => excinst_for(word, &dec, &f),
                    };
                }
                out.kind = match f {
                    Fault::IllegalInst | Fault::Uncovered { .. } => "illegal",
                    Fault::VirtualInst => "virtual",
                    _ => "trap",
                };
                if matches!(f, Fault::Uncovered { .. }) {
                    out.effect = format!("uncovered {:?}", dec.tag);
                }
                out.cause = info.cause as i64;
                out.tval = info.tval;
                out.tval2 = info.tval2;
                out.excinst = info.excinst;
                out.gva = info.gva;
                self.trap_entry(&info);
                out
            }
        }
    }

    fn mark_fs_dirty(&mut self, out: &mut StepOut) {
        // Commit-role obligation the phased effect does not carry:
        // FP load/store retire sets FS=Dirty (and SD) in the
        // applicable status register. Applied here and flagged so
        // the comparison counts it as a classified boundary.
        let dirty = |v: u64| {
            let v = (v & !(0b11 << 13)) | (0b11 << 13);
            v | (1u64 << 63)
        };
        if is_virt(self.ctx.priv_) {
            self.ctx.vsstatus.bits = dirty(self.ctx.vsstatus.bits);
        }
        self.ctx.mstatus.bits = dirty(self.ctx.mstatus.bits);
        out.fs_dirty = true;
        self.fs_dirty_applied = true;
    }

    fn do_load(&mut self, req: &LoadRequest, tag: Tag, rd: usize,
               is_fp: bool, out: &mut StepOut) -> Result<(), Fault> {
        let acc = match req.kind {
            AccessKind::KindLoadExecute => Acc::LoadExec,
            AccessKind::KindPrefetchI | AccessKind::KindPrefetchR
            | AccessKind::KindPrefetchW => Acc::Prefetch,
            _ => Acc::Load,
        };
        if req.suppress_fault {
            // Prefetch: translation/PMA/PMP faults suppressed, no
            // architectural effect. Attempt translation only to
            // mirror the upstream callback stream (none observed).
            let _ = self.access_paddrs(req.vaddr, req.size as u64, acc,
                                       req.eff_priv, req.force_virt);
            self.mem_reads.retain(|m| m.kind == "load:pte");
            return Ok(());
        }
        let paddrs = self.access_paddrs(req.vaddr, req.size as u64, acc,
                                        req.eff_priv, req.force_virt)?;
        let bytes: Vec<u8> = paddrs.iter()
            .map(|p| self.mem_read_byte(*p)).collect();
        self.mem_reads.push(MemAcc {
            priv_: req.eff_priv,
            kind: if acc == Acc::LoadExec { "load_exec:data".into() }
                  else { "load:data".into() },
            paddr: paddrs[0], width: req.size as u64, value: bytes.clone(),
        });
        let raw = le_u64(&bytes);
        let v = load_result(tag, req.size, req.signed, raw)?.result_0;
        if is_fp {
            self.f[rd] = v;
            out.fwrites.push((rd as u64, v));
        } else if rd != 0 {
            self.x[rd] = v;
            out.xwrites.push((rd as u64, v));
        }
        Ok(())
    }

    fn do_store(&mut self, w: &StoreWrite, out: &mut StepOut)
        -> Result<(), Fault> {
        let _ = out;
        match w.cbo {
            CboKind::CboCleanK | CboKind::CboFlushK | CboKind::CboInvalK => {
                // Permission check only; no data write, no upstream
                // mem callback. Sail checks load permission for
                // clean/flush and store permission for inval.
                let acc = if w.cbo == CboKind::CboInvalK {
                    Acc::CboInval
                } else { Acc::Cbo };
                let _ = self.access_paddrs(w.vaddr & !63, 64, acc,
                                           w.eff_priv, w.force_virt)?;
                self.mem_reads.retain(|m| m.kind == "load:pte");
                Ok(())
            }
            CboKind::CboZeroK => {
                let base = w.vaddr & !63;
                let paddrs = self.access_paddrs(base, 64, Acc::CboZero,
                                                w.eff_priv, w.force_virt)?;
                for p in &paddrs { self.mem_write_byte(*p, 0); }
                self.mem_writes.push(MemAcc {
                    priv_: w.eff_priv, kind: "cbo_zero".into(),
                    paddr: paddrs[0], width: 64, value: vec![0; 64],
                });
                Ok(())
            }
            CboKind::CboNone => {
                let paddrs = self.access_paddrs(w.vaddr, w.size as u64,
                    Acc::Store, w.eff_priv, w.force_virt)?;
                let bytes = w.data.to_le_bytes()[..w.size as usize].to_vec();
                for (p, b) in paddrs.iter().zip(&bytes) {
                    self.mem_write_byte(*p, *b);
                }
                self.mem_writes.push(MemAcc {
                    priv_: w.eff_priv, kind: "store:data".into(),
                    paddr: paddrs[0], width: w.size as u64, value: bytes,
                });
                Ok(())
            }
        }
    }
}

fn le_u64(bytes: &[u8]) -> u64 {
    let mut v = 0u64;
    for (i, b) in bytes.iter().enumerate() {
        v |= (*b as u64) << (8 * i);
    }
    v
}
fn amo_op_name(op: AmoOp) -> &'static str {
    match op {
        AmoOp::AmoSwap => "swap", AmoOp::AmoAdd => "add",
        AmoOp::AmoXor => "xor", AmoOp::AmoAnd => "and",
        AmoOp::AmoOr => "or", AmoOp::AmoMin => "min",
        AmoOp::AmoMax => "max", AmoOp::AmoMinu => "minu",
        AmoOp::AmoMaxu => "maxu",
    }
}

// ---------- job protocol + JSON output ----------

fn mem_acc_json(m: &MemAcc) -> String {
    let hex: String = m.value.iter().map(|b| format!("{b:02x}")).collect();
    format!("[\"{}\", \"{}\", {}, {}, \"{}\"]",
            priv_name(m.priv_), m.kind, hx(m.paddr), m.width, hex)
}
fn writes_json(w: &[(u64, u64)]) -> String {
    let parts: Vec<String> = w.iter()
        .map(|(r, v)| format!("[{r}, {}]", hx(*v))).collect();
    format!("[{}]", parts.join(", "))
}

fn run_jobs(text: &str) -> String {
    let mut out = String::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let line = line.trim();
        if line.is_empty() { continue; }
        let Some(id) = line.strip_prefix("job ") else { continue };
        let id = id.trim().to_string();
        let mut hart = Hart {
            ctx: sys_state_zero(nova_enables(1, true), Priv::PrivM),
            pc: 0x8000_0000, x: [0; 32], f: [0; 32],
            mem: BTreeMap::new(), reservation: None,
            mem_reads: Vec::new(), mem_writes: Vec::new(),
            fs_dirty_applied: false, excinst_override: None,
            cur_eff_priv: Priv::PrivM, fault_tval2: None,
        };
        hart.ctx.misa = misa_from_enables(&nova_enables(1, true));
        let mut insts: Vec<(u32, u64)> = Vec::new();
        for l in lines.by_ref() {
            let l = l.trim();
            if l == "end" { break; }
            if let Some(rest) = l.strip_prefix("state ") {
                for kv in rest.split_whitespace() {
                    let Some((k, v)) = kv.split_once('=') else { continue };
                    match k {
                        "priv" => hart.ctx.priv_ = priv_from(v),
                        "pc" => hart.pc = parse_hex(v),
                        _ => { set_field(&mut hart.ctx, k, parse_hex(v)); }
                    }
                }
            } else if let Some(rest) = l.strip_prefix("x ") {
                for kv in rest.split_whitespace() {
                    if let Some((k, v)) = kv.split_once('=') {
                        let i: usize = k.parse().unwrap_or(0);
                        if i < 32 { hart.x[i] = parse_hex(v); }
                    }
                }
            } else if let Some(rest) = l.strip_prefix("f ") {
                for kv in rest.split_whitespace() {
                    if let Some((k, v)) = kv.split_once('=') {
                        let i: usize = k.parse().unwrap_or(0);
                        if i < 32 { hart.f[i] = parse_hex(v); }
                    }
                }
            } else if let Some(rest) = l.strip_prefix("mem ") {
                for kv in rest.split_whitespace() {
                    if let Some((a, hex)) = kv.split_once(':') {
                        let base = parse_hex(a);
                        let bytes = (0..hex.len() / 2).map(|i| {
                            u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
                                .unwrap_or(0)
                        });
                        for (i, b) in bytes.enumerate() {
                            hart.mem.insert(base + i as u64, b);
                        }
                    }
                }
            } else if let Some(rest) = l.strip_prefix("inst ") {
                let mut it = rest.split_whitespace();
                let w = parse_hex(it.next().unwrap_or("0")) as u32;
                let len: u64 = it.next().unwrap_or("4").parse().unwrap_or(4);
                insts.push((w, len));
            }
        }
        hart.x[0] = 0;
        let mut steps = Vec::new();
        for (w, len) in &insts {
            let pc0 = hart.pc;
            let s = hart.step(*w, *len);
            hart.ctx.cur_inst = *w as u64;
            hart.x[0] = 0;
            let mr: Vec<String> = hart.mem_reads.iter().map(mem_acc_json).collect();
            let mw: Vec<String> = hart.mem_writes.iter().map(mem_acc_json).collect();
            steps.push(format!(
                "{{\"kind\": \"{}\", \"cause\": {}, \"tval\": {}, \
                 \"tval2\": {}, \"excinst\": {}, \"gva\": {}, \
                 \"execute_as\": null, \"pc\": {}, \"next_pc\": {}, \
                 \"priv\": \"{}\", \"xwrites\": {}, \"fwrites\": {}, \
                 \"mem_reads\": [{}], \"mem_writes\": [{}], \
                 \"csr_reads\": {}, \"csr_writes\": {}, \
                 \"redirects\": [], \"effect\": {:?}, \"fs_dirty\": {}}}",
                s.kind, s.cause, hx(s.tval),
                s.tval2.map(hx).unwrap_or_else(|| "null".into()),
                s.excinst.map(hx).unwrap_or_else(|| "null".into()),
                s.gva, hx(pc0), hx(hart.pc), priv_name(hart.ctx.priv_),
                writes_json(&s.xwrites), writes_json(&s.fwrites),
                mr.join(", "), mw.join(", "),
                writes_json(&s.csr_reads), writes_json(&s.csr_writes),
                s.effect, s.fs_dirty));
        }
        out.push_str(&format!(
            "{{\"id\": \"{id}\", \"steps\": [{}], \"final\": {{{}}}}}\n",
            steps.join(", "),
            dump_state(&hart.ctx, hart.pc, &hart.x, &hart.f)));
    }
    out
}

#[test]
fn isa_p2_harness() {
    // SysState is large and CSR compute copies it; the default test
    // thread stack overflows on the 61k-cell CSR matrix.
    std::thread::Builder::new()
        .stack_size(512 << 20)
        .spawn(isa_p2_harness_inner)
        .expect("spawn harness thread")
        .join()
        .expect("harness thread");
}

fn isa_p2_harness_inner() {
    if let (Ok(jobs), Ok(out)) = (std::env::var("NOVA_P2_PYISA_JOBS"),
                                  std::env::var("NOVA_P2_PYISA_OUT")) {
        let text = std::fs::read_to_string(&jobs).expect("read pyisa jobs");
        std::fs::write(&out, run_pyisa(&text)).expect("write pyisa out");
        return;
    }
    if let (Ok(jobs), Ok(out)) = (std::env::var("NOVA_P2_JOBS"),
                                  std::env::var("NOVA_P2_OUT")) {
        let text = std::fs::read_to_string(&jobs).expect("read jobs");
        std::fs::write(&out, run_jobs(&text)).expect("write out");
        return;
    }
    // Self-check: ld + sd + amoadd + csrrw + ecall in M-mode RAM.
    let jobs = "\
job self
state priv=M pc=0x80000000 mstatus=0x6000 menvcfg=0xff senvcfg=0xff henvcfg=0xff mtvec=0x80002000 medeleg=0 mideleg=0
x 5=0x80001000 7=0x1122334455667788
mem 0x80001000:8877665544332211
inst 0x0002b303 4
inst 0x0072b423 4
inst 0x0072b22f 4
inst 0x3403d3f3 4
inst 0x00000073 4
end
";
    let out = run_jobs(jobs);
    assert!(out.contains("\"kind\": \"retire\""), "{out}");
    assert!(out.contains("0x1122334455667788"), "{out}");
    assert!(out.contains("\"cause\": 11"), "{out}");
}

// ---------- pyisa secondary mode ----------
//
// Lines: `pyisa <cat> <class> <enc> <combo> <op0> <op1> ...`
// (operands in the vector header order). Emits one JSON object per
// line with the phased effect summary for classification against
// the pyisa result fields. Snapshot: M-mode, FS/VS on, envcfg CBO
// bits on, HU on; SYSTEM_PRIV overrides priv/mepc/sepc/mstatus from
// its operands; CSR seeds fcsr from csr_val (vectors use csr 0).

fn run_pyisa(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 5 || parts[0] != "pyisa" { continue; }
        let (cat, class) = (parts[1], parts[2]);
        let enc = parse_hex(parts[3]) as u32;
        let ops: Vec<u64> = parts[5..].iter()
            .map(|s| parse_hex(s.trim_start_matches('-'))).collect();
        let op = |i: usize| ops.get(i).copied().unwrap_or(0);
        let mut ctx = sys_state_zero(nova_enables(1, true), Priv::PrivM);
        ctx.mstatus.bits = 0xa0000_6000 | (1 << 9);
        ctx.vsstatus.bits = 0x200000000 | 0x6000 | (1 << 9);
        ctx.hstatus.bits = 0x200000000 | (1 << 9);
        ctx.menvcfg.bits = 0xd1;
        ctx.senvcfg.bits = 0xd1;
        ctx.henvcfg.bits = 0xd1;
        ctx.mepc = 0x8000_0100;
        ctx.sepc = 0x8000_0200;
        ctx.vsepc = 0x8000_0300;
        ctx.pc = 0x8000_0000;
        ctx.next_pc = 0x8000_0004;
        ctx.cur_inst = enc as u64;
        if cat == "SYSTEM_PRIV" {
            ctx.priv_ = match op(0) {
                0 => Priv::PrivU, 1 => Priv::PrivS, _ => Priv::PrivM,
            };
            ctx.mepc = op(1);
            ctx.sepc = op(2);
            ctx.mstatus.bits = op(3);
            if op(4) != 0 { ctx.mstatus.bits |= 1 << 22; }
        }
        if cat == "CSR" {
            ctx.fcsr.bits = op(1) as u32;
        }
        ctx.enables = derive_enables(&ctx);
        let dec = decode(enc, 1, true);
        let rs1 = dec.rs1 as usize;
        let rd = dec.rd as usize;
        let mut status = "ok";
        let mut eff_addr = 0u64;
        let mut size = 0u64;
        let mut data = 0u64;
        let mut dest = 0u64;
        let mut cause: i64 = -1;
        let mut effect = String::new();
        macro_rules! handle {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(f) => {
                        status = if matches!(f, Fault::Uncovered { .. }) {
                            "uncovered"
                        } else { "fault" };
                        cause = fault_cause(f).map(|v| v.result_0)
                            .unwrap_or(2) as i64;
                        effect = format!("{f:?}");
                        out.push_str(&format!(
                            "{{\"cat\": \"{cat}\", \"class\": \"{class}\", \
                             \"status\": \"{status}\", \"cause\": {cause}, \
                             \"effect\": {:?}}}\n", effect));
                        continue;
                    }
                }
            };
        }
        if dec.status == DecodeStatus::DecodeIllegal {
            status = "decode_illegal";
        } else if dec.status == DecodeStatus::DecodeNonAdmitted {
            status = "non_admitted";
        } else {
            match cat {
                "LSU_INT_LOAD" => {
                    let r = handle!(compute_lsu_int_load(dec.tag,
                        LsuIntLoadOperands { src_val_0: op(0),
                            imm: dec.imm, word: enc }, ctx));
                    eff_addr = r.vaddr; size = r.size as u64;
                    effect = format!("{:?}", r.kind);
                }
                "LSU_FLOAT_LOAD" => {
                    let r = handle!(compute_lsu_float_load(dec.tag,
                        LsuFloatLoadOperands { src_val_0: op(0),
                            imm: dec.imm, word: enc }, ctx));
                    eff_addr = r.vaddr; size = r.size as u64;
                }
                "LSU_INT_STORE" => {
                    let w = handle!(compute_lsu_int_store(dec.tag,
                        LsuIntStoreOperands { src_val_0: op(0),
                            src_val_1: op(1), imm: dec.imm, word: enc },
                        ctx));
                    eff_addr = w.vaddr; size = w.size as u64; data = w.data;
                    effect = format!("{:?}", w.cbo);
                }
                "LSU_FLOAT_STORE" => {
                    let w = handle!(compute_lsu_float_store(dec.tag,
                        LsuFloatStoreOperands { src_val_0: op(0),
                            src_val_1: op(1), imm: dec.imm, word: enc },
                        ctx));
                    eff_addr = w.vaddr; size = w.size as u64; data = w.data;
                }
                "LSU_ATOMIC" => {
                    let e = handle!(compute_lsu_atomic(dec.tag,
                        LsuAtomicOperands { src_val_0: op(0),
                            src_val_1: op(1), aq: dec.aq, rl: dec.rl,
                            word: enc }, ctx));
                    eff_addr = e.vaddr; size = e.size as u64;
                    effect = format!("{:?} misaligned={}", e.op, e.misaligned);
                }
                "LSU_LR_SC" => {
                    let e = handle!(compute_lsu_lr_sc(dec.tag,
                        LsuLrScOperands { src_val_0: op(0),
                            src_val_1: op(1), aq: dec.aq, rl: dec.rl,
                            word: enc }, ctx));
                    match e {
                        LrScEffect::LrReq { value: r } => {
                            eff_addr = r.vaddr; size = r.size as u64;
                            effect = "lr".into();
                        }
                        LrScEffect::ScReq { value: w } => {
                            eff_addr = w.vaddr; size = w.size as u64;
                            data = w.data; effect = "sc".into();
                        }
                    }
                }
                "CSR" => {
                    let e = handle!(compute_csr(dec.tag, CsrOperands {
                        src_val_0: op(0), csr: dec.imm as u16,
                        rd_is_x0: rd == 0, rs1_imm_is_zero: rs1 == 0,
                        word: enc }, ctx));
                    dest = e.dest_val;
                    data = e.delta.fcsr.bits as u64;
                    effect = format!("csr={:#x} read={} write={}",
                                     e.csr, e.read, e.write);
                }
                "SYSTEM_FENCE" => {
                    let e = handle!(compute_system_fence(dec.tag,
                        SystemFenceOperands { succ: op(0) as u8,
                            pred: op(1) as u8, fm: op(2) as u8,
                            tso: dec.tso, word: enc }, ctx));
                    effect = format!("{e:?}");
                }
                "SYSTEM_FENCE_I" => {
                    let e = handle!(compute_system_fence_i(dec.tag,
                        SystemFenceIOperands { word: enc }, ctx));
                    effect = format!("{e:?}");
                }
                "SYSTEM_PRIV" => {
                    let e = handle!(compute_system_priv(dec.tag,
                        SystemPrivOperands { src_val_0: 0, src_val_1: 0,
                            rs1_is_x0: rs1 == 0, rs2_is_x0: dec.rs2 == 0,
                            pc_val: ctx.pc, word: enc }, ctx));
                    effect = format!("{e:?}");
                    if let SystemEffect::SysReturn { value: r } = e {
                        dest = r.target;
                    }
                }
                _ => { status = "unknown_cat"; }
            }
        }
        out.push_str(&format!(
            "{{\"cat\": \"{cat}\", \"class\": \"{class}\", \
             \"status\": \"{status}\", \"cause\": {cause}, \
             \"eff_addr\": {}, \"size\": {size}, \"data\": {}, \
             \"dest\": {}, \"effect\": {:?}}}\n",
            hx(eff_addr), hx(data), hx(dest), effect));
    }
    out
}
