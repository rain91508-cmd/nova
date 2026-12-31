//! Upstream RISC-V Sail lockstep co-simulation for Nova's `O3CoreBareMetalTb`
//! (ADR 0013 parity with PyMTL3 `tools/cosim/cosim.py` + `cosim_cl_readout.py`).
//!
//! Design invariants:
//! - **Zero new caller/callee interfaces (D13/D14):** All DUT state is read
//!   between ticks via testbench `.borrow()` on existing `CompHandle`s
//!   (`ROBCL`, `CommitCL`, `PhysRegFile`, `CSRFile`, `BareMetalAgentCL`).
//!   No CL component is modified and the derived Ratchet schedule is untouched.
//! - **Original upstream RISC-V Sail only:** `validate_upstream_sail_bin()`
//!   rejects paths inside Nova's in-tree codegen Sail fork (`nova/sail`,
//!   `tools/sail-rust`).
//! - **Full comparison pipeline:**
//!   1. Pre-tick `capture_retire_window()` (N-wide batch commit safe)
//!   2. D11/D12 true-NOP absorption (`adr0012_nop_eligible`)
//!   3. PC / `mask_encoding` / `insn_len` / fetch-fault suppression / `priv` (M2)
//!   4. D8 trap composite (`trapped`, `cause`, `tval`, `tval2`, `tinst`, no dests)
//!   5. D1/D10 raw 64-bit Int + FP register writes, M5 `x0` guard, D19 SC check,
//!      M14 counter-CSR read taint propagation
//!   6. D9 CSR write-set compare with M1 counter exclusion, M2 priv drop,
//!      M3 3-view `fflags`/`frm`/`fcsr` reconciliation, P19 R-A `sstatus`/`sie`/`sip`
//!      alias views, and M11 one-sided committed-state settlement
//!   7. D3/D16/D17 ordered store byte-lane stream with bounded skew window and
//!      magic `exit_addr` cell exclusion
//!   8. Termination bound check (`term_bound`) and structured mismatch report.

use ratchet::ProbeVal;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cl::csr_file::{MISCREG_PRV_KEY, TRAP_WRITE_KEYS};
use crate::cl::rob;
use crate::cl::bpred_unit_v2::{BpuMode, CPRED_BIMODAL, CPRED_GSHARE, CPRED_TAGE};
use crate::cl::iew::IEW;
use crate::cl::o3_control::O3Control;
use crate::cl::params::{COMMIT_WIDTH, NUM_PHYS_INT_REGS};
use crate::cl::types::{
    StoreToDCacheReq, COMMIT_STATUS_TRAP_PENDING, REG_CLASS_FFLAGS, REG_CLASS_FLOAT, REG_CLASS_INT,
    REG_CLASS_VEC,
};
use crate::tb::bare_metal_tb::{BareMetalConfig, O3CoreBareMetalTb};
use crate::tb::cachehier_tb::{CacheHierConfig, O3CoreCachehierTb};

/// Common testbench surface for lockstep Sail co-simulation across both
/// `O3CoreBareMetalTb` (core-only) and `O3CoreCachehierTb` (full memory hierarchy).
pub trait CosimTestbench {
    fn control(&self) -> &O3Control<1, 32, COMMIT_WIDTH, 8, NUM_PHYS_INT_REGS>;
    fn iew(&self) -> &IEW<1, 16, 16>;
    fn sim_tick(&mut self);
    fn exit_addr(&self) -> u64;
    fn max_cycles(&self) -> u64;
    fn halted(&self) -> bool;
    fn exit_code(&self) -> Option<u64>;
    fn last_ptw_writes(&self) -> &[(u64, u64)];
    fn last_store_reqs(&self) -> Vec<StoreToDCacheReq>;
}

impl<
        const L2_ENABLE: bool,
        const LATENCY: usize,
        const L1_CPRED: u8,
        const L2_CPRED: u8,
        const LANES: usize,
        const PAIR_ENABLE: bool,
        const FTQ_N: usize,
        const TRACE_ENABLE: bool,
        const ORD_DECODE_W: usize,
    > CosimTestbench for O3CoreBareMetalTb<L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>
{
    fn control(&self) -> &O3Control<1, 32, COMMIT_WIDTH, 8, NUM_PHYS_INT_REGS> {
        &self.core.control
    }
    fn iew(&self) -> &IEW<1, 16, 16> {
        &self.core.iew
    }
    fn sim_tick(&mut self) {
        O3CoreBareMetalTb::sim_tick(self);
    }
    fn exit_addr(&self) -> u64 {
        self.cfg.exit_addr
    }
    fn max_cycles(&self) -> u64 {
        self.cfg.max_cycles
    }
    fn halted(&self) -> bool {
        self.halted
    }
    fn exit_code(&self) -> Option<u64> {
        self.exit_code
    }
    fn last_ptw_writes(&self) -> &[(u64, u64)] {
        &self.last_ptw_writes
    }
    fn last_store_reqs(&self) -> Vec<StoreToDCacheReq> {
        let ag = self.agent.borrow();
        let len = ag.st_st_len.min(ag.st_st_reqs.len());
        ag.st_st_reqs[..len].to_vec()
    }
}

impl<
        const L2_ENABLE: bool,
        const LATENCY: usize,
        const L1_CPRED: u8,
        const L2_CPRED: u8,
        const LANES: usize,
        const IC_TWB: usize,
        const IC_RESP: usize,
        const IC_BANKS: usize,
        const IC_BANK_SETS: usize,
        const PAIR_ENABLE: bool,
        const FTQ_N: usize,
        const TRACE_ENABLE: bool,
        const ORD_DECODE_W: usize,
    > CosimTestbench
    for O3CoreCachehierTb<
        L2_ENABLE,
        LATENCY,
        L1_CPRED,
        L2_CPRED,
        LANES,
        IC_TWB,
        IC_RESP,
        IC_BANKS,
        IC_BANK_SETS,
        PAIR_ENABLE,
        FTQ_N,
        TRACE_ENABLE,
        ORD_DECODE_W,
    >
{
    fn control(&self) -> &O3Control<1, 32, COMMIT_WIDTH, 8, NUM_PHYS_INT_REGS> {
        &self.cpu.core.control
    }
    fn iew(&self) -> &IEW<1, 16, 16> {
        &self.cpu.core.iew
    }
    fn sim_tick(&mut self) {
        O3CoreCachehierTb::sim_tick(self);
    }
    fn exit_addr(&self) -> u64 {
        self.cfg.exit_addr
    }
    fn max_cycles(&self) -> u64 {
        self.cfg.max_cycles
    }
    fn halted(&self) -> bool {
        self.halted
    }
    fn exit_code(&self) -> Option<u64> {
        self.exit_code
    }
    fn last_ptw_writes(&self) -> &[(u64, u64)] {
        &self.last_ptw_writes
    }
    fn last_store_reqs(&self) -> Vec<StoreToDCacheReq> {
        self.last_store_reqs.clone()
    }
}

// ---------------------------------------------------------------------------
// Architectural constants & view helpers (M1 / M2 / M3 / P19 / D8 / D16)
// ---------------------------------------------------------------------------

pub const CSR_FFLAGS: u32 = 0x001;
pub const CSR_FRM: u32 = 0x002;
pub const CSR_FCSR: u32 = 0x003;
pub const CSR_SSTATUS: u32 = 0x100;
pub const CSR_SIE: u32 = 0x104;
pub const CSR_SIP: u32 = 0x144;
pub const CSR_MSTATUS: u32 = 0x300;
pub const CSR_MIDELEG: u32 = 0x303;
pub const CSR_MIE: u32 = 0x304;
pub const CSR_MIP: u32 = 0x344;

const SSTATUS_VIEW_MASK: u64 = 0x8000_0003_000D_E722;
const PA32_MASK: u64 = 0xFFFF_FFFF;

/// D16/D17 physical address normalization (matches `O3CoreBareMetalTb::norm_addr`).
pub fn norm_pa(addr: u64) -> u64 {
    addr & PA32_MASK
}

/// Mask raw 32-bit fetch word to actual instruction length (16-bit RVC vs 32-bit).
pub fn mask_encoding(inst_word: u32, inst_size: u8) -> u32 {
    if inst_size == 2 {
        inst_word & 0xFFFF
    } else {
        inst_word
    }
}

/// P25: map internal `FaultInfo::fault_code` sentinels to architectural `mcause`.
pub fn arch_trap_cause(fault_code: u64) -> u64 {
    match fault_code {
        0x100 => 0,    // FAULT_TYPE_MISALIGNED_FETCH sentinel
        0xFF => 0x13,  // MCE noCapableFU sentinel
        other => other,
    }
}

/// Fetch-side faults have no architectural instruction encoding (`insn_len == 0`).
pub fn is_fetch_fault_code(fault_code: u64) -> bool {
    matches!(fault_code, 0x001 | 0x00C | 0x014 | 0x100)
}

/// M1 / D9: timing & counter CSRs excluded on both sides.
pub fn is_counter_csr(csr_num: u32) -> bool {
    matches!(
        csr_num,
        0xC00..=0xC1F | 0xB00..=0xB1F | 0xB80 | 0xB82
    )
}

/// P19 R-A: `sstatus` read view derived from `mstatus` (XS hard-wired 0, SD derived from FS).
pub fn sstatus_read_view(mstatus_val: u64) -> u64 {
    let mut v = mstatus_val & SSTATUS_VIEW_MASK;
    v &= !0x18000; // XS = 0
    v &= !(1u64 << 63); // SD derived
    if (v & 0x6000) == 0x6000 || (v & 0x600) == 0x600 {
        v |= 1u64 << 63;
    }
    v
}

/// Normalize one side of a derived-view CSR compare (M3 / P19).
pub fn view_value(csr_num: u32, val: u64) -> u64 {
    match csr_num {
        CSR_FFLAGS => val & 0x1F,
        CSR_FRM => val & 0x07,
        CSR_FCSR => val & 0xFF,
        CSR_SSTATUS => sstatus_read_view(val),
        CSR_SIE | CSR_SIP => val & 0x222,
        _ => val,
    }
}

/// D11/D12: ADR-0012 true-NOP elimination predicate.
pub fn adr0012_nop_eligible(insn_bits: u32, insn_len: u8) -> bool {
    if insn_len == 4 {
        let op = insn_bits & 0x7F;
        let rd = (insn_bits >> 7) & 0x1F;
        // IntAlu / IntMult / IntDiv / LUI / AUIPC / Zimop classes with rd == x0.
        let is_alu_op = matches!(op, 0x13 | 0x1B | 0x33 | 0x3B | 0x37 | 0x17);
        let is_zimop = op == 0x73
            && ((insn_bits >> 12) & 0x7) == 4
            && ((insn_bits >> 31) & 1) == 1
            && ((insn_bits >> 28) & 0x3) == 0
            && ((((insn_bits >> 22) & 0xF) == 0b0111) || (((insn_bits >> 25) & 1) == 1));
        return (is_alu_op || is_zimop) && rd == 0;
    }
    if insn_len == 2 {
        // Zcmop c.mop.{1,3,5,7,9,11,13,15}: 0110 0xxx 1000 0001
        if (insn_bits & 0xF8FF) == 0x6081 {
            return true;
        }
        let rd = (insn_bits >> 7) & 0x1F;
        if rd != 0 {
            return false;
        }
        // c.addi (0x0001), c.addiw (0x2001), c.li (0x4001), c.lui (0x6001)
        if matches!(insn_bits & 0xE003, 0x0001 | 0x2001 | 0x4001 | 0x6001) {
            return true;
        }
        // c.mv (0x8002), c.add (0x9002) with rd==0 and rs2!=0 (excluding c.jr/c.jalr)
        if matches!(insn_bits & 0xF003, 0x8002 | 0x9002) {
            return (insn_bits & 0x007C) != 0;
        }
        return false;
    }
    false
}

/// M14: return destination `rd` if this instruction reads a counter CSR.
pub fn counter_read_rd(enc: u32, insn_len: u8) -> Option<u32> {
    if insn_len != 4 || (enc & 0x7F) != 0x73 {
        return None;
    }
    let funct3 = (enc >> 12) & 0x7;
    if !matches!(funct3, 1 | 2 | 3 | 5 | 6 | 7) {
        return None;
    }
    let csr = (enc >> 20) & 0xFFF;
    if !is_counter_csr(csr) {
        return None;
    }
    Some((enc >> 7) & 0x1F)
}

/// M14: integer source registers whose values feed an integer ALU result.
pub fn int_value_sources(enc: u32, insn_len: u8) -> [Option<u32>; 2] {
    if insn_len == 4 {
        let op = enc & 0x7F;
        let rs1 = (enc >> 15) & 0x1F;
        let rs2 = (enc >> 20) & 0x1F;
        return match op {
            0x13 | 0x1B => [Some(rs1), None],
            0x33 | 0x3B => [Some(rs1), Some(rs2)],
            _ => [None, None],
        };
    }
    if insn_len == 2 {
        let quad = enc & 0x3;
        let funct3 = (enc >> 13) & 0x7;
        let rd_rs1 = (enc >> 7) & 0x1F;
        let rs2 = (enc >> 2) & 0x1F;
        let rs1_p = 8 + ((enc >> 7) & 0x7);
        let rs2_p = 8 + ((enc >> 2) & 0x7);
        return match (quad, funct3) {
            (1, 0) | (1, 1) => [Some(rd_rs1), None], // c.addi / c.addiw
            (1, 4) => {
                let sub = (enc >> 10) & 0x3;
                if sub == 3 {
                    [Some(rs1_p), Some(rs2_p)]
                } else {
                    [Some(rs1_p), None]
                }
            }
            (2, 0) => [Some(rd_rs1), None], // c.slli
            (2, 4) if rs2 != 0 => {
                if ((enc >> 12) & 1) == 0 {
                    [Some(rs2), None] // c.mv
                } else {
                    [Some(rd_rs1), Some(rs2)] // c.add
                }
            }
            _ => [None, None],
        };
    }
    [None, None]
}

// ---------------------------------------------------------------------------
// CL-side Readout (Zero-perturbation `.borrow()` snapshots — no new interfaces)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CLRegWrite {
    pub reg_class: usize, // REG_CLASS_INT (0), REG_CLASS_FLOAT (1), or REG_CLASS_VEC (2)
    pub arch_num: u32,
    pub value: u64,
    pub vec_value: u128,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CLCsrWrite {
    pub csr_num: u32,
    pub value: u64,
    pub source: &'static str, // "misc_dest", "entry_fflags", "trap_update", "alias_view"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CLStoreKind {
    Store,
    CboZero,
    CboHint,
    Exit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CLStoreEvent {
    pub seq: usize,
    pub pa_norm: u64,
    pub size: usize,
    pub data: u64,
    pub kind: CLStoreKind,
}

/// Pre-tick snapshot of one live ROB entry (keyed by `seqnum`).
#[derive(Clone, Debug)]
pub struct CLHeadSnapshot {
    pub tid: usize,
    pub seqnum: ProbeVal<u64>,
    pub rob_idx: usize,
    pub pc: u64,
    pub inst_size: u8,
    pub inst_word: u32,
    pub is_squashed: bool,
    pub is_store: bool,
    pub is_load: bool,
    pub is_lr: bool,
    pub is_sc: bool,
    pub is_atomic: bool,
    pub is_last_uop: bool,
    pub priv_level: u8,
    pub fault_valid: bool,
    pub fault_code: u64,
    pub fault_addr: u64,
    pub fault_addr2: u64,
    pub fault_inst: u64,
    pub reg_writes: Vec<CLRegWrite>,
    pub phys_dest_regs: Vec<(usize, u32, crate::cl::types::PhysRegId)>,
    pub misc_csr_writes: Vec<CLCsrWrite>,
    pub trap_csr_writes: Vec<CLCsrWrite>,
    pub has_fflags_dest: bool,
    pub dest_fflags_val: u8,
}

/// Post-tick architectural commit record assembled from a `CLHeadSnapshot`.
#[derive(Clone, Debug)]
pub struct CLCommitRecord {
    pub seqnum: ProbeVal<u64>,
    pub pc: u64,
    pub inst_word: u32,
    pub encoding: u32,
    pub insn_len: u8,
    pub priv_level: u8,
    pub trapped: bool,
    pub cause: u64,
    pub tval: u64,
    pub tval2: u64,
    pub tinst: u64,
    pub is_sc: bool,
    pub is_last_uop: bool,
    pub reg_writes: Vec<CLRegWrite>,
    pub csr_writes: Vec<CLCsrWrite>,
    pub fflags: Option<u8>,
}

/// Pre-tick snapshot of EVERY live ROB entry for `tid`, keyed by `seqnum`.
/// Pure `.borrow()` read — zero new caller/callee interfaces.
pub fn capture_retire_window<T: CosimTestbench>(tb: &T, tid: usize) -> BTreeMap<u64, CLHeadSnapshot> {
    let mut window = BTreeMap::new();
    let rob_ref = tb.control().rob.borrow();
    let prf_ref = tb.iew().prf.borrow();
    let csr_ref = tb.iew().csr_file.borrow();

    let count = rob_ref.state_count[tid];
    if count == 0 {
        return window;
    }
    let head_ptr = rob_ref.state_head_ptr[tid];
    let max_e = rob_ref.state_max_entries[tid].max(1);
    let rob_sz = rob_ref.state_rob_entries.len();
    let fault_slot = rob_ref.state_fault_info[tid];
    let priv_pre = (csr_ref.read(0, tid, MISCREG_PRV_KEY) & 0x3) as u8;

    for i in 0..count {
        let lp = (head_ptr + i) % max_e;
        let pi = rob::pure::phys_index(rob_ref.policy, rob_sz, rob_ref.partition_size, tid, lp);
        if pi >= rob_sz {
            continue;
        }
        let e = rob_ref.state_rob_entries[pi];
        if e.seqnum.probe_value() == 0 || window.contains_key(&e.seqnum.probe_value()) {
            continue;
        }

        let mut reg_writes = Vec::new();
        let mut phys_dest_regs = Vec::new();
        let mut has_fflags_dest = false;
        let mut fflags_val = e.dest_fflags_val;

        for d in 0..e.num_dests.min(e.flat_dest_reg.len()) {
            let fr = e.flat_dest_reg[d];
            let pr = e.phys_dest_reg[d];
            if fr.reg_class == REG_CLASS_FFLAGS {
                has_fflags_dest = true;
                fflags_val = csr_ref.fflags_read(0, pr.flat_index);
                continue;
            }
            if fr.reg_class == REG_CLASS_INT
                || fr.reg_class == REG_CLASS_FLOAT
                || fr.reg_class == REG_CLASS_VEC
            {
                let raw = prf_ref.read_reg(0, pr);
                reg_writes.push(CLRegWrite {
                    reg_class: fr.reg_class,
                    arch_num: fr.index as u32,
                    value: raw as u64,
                    vec_value: raw,
                });
                phys_dest_regs.push((fr.reg_class, fr.index as u32, pr));
            }
        }

        let mut misc_csr_writes = Vec::new();
        for m in 0..e.num_misc_dests.min(e.dest_misc_reg_idx.len()) {
            misc_csr_writes.push(CLCsrWrite {
                csr_num: e.dest_misc_reg_idx[m] as u32,
                value: e.dest_misc_reg_val[m],
                source: "misc_dest",
            });
        }

        let mut trap_csr_writes = Vec::new();
        if let Some(tu) = e.trap_updates {
            for k in 0..TRAP_WRITE_KEYS.len() {
                if tu.present[k] {
                    let val = if TRAP_WRITE_KEYS[k] == 0x00F {
                        tu.values[k] & 0x7
                    } else {
                        tu.values[k]
                    };
                    trap_csr_writes.push(CLCsrWrite {
                        csr_num: TRAP_WRITE_KEYS[k],
                        value: val,
                        source: "trap_update",
                    });
                }
            }
        }

        // Merge head-slot fault info if this is the head entry (mirrors `rob_read_head`).
        let mut fault = e.fault;
        if i == 0 && fault_slot.fault.fault_valid && fault_slot.rob_idx == e.rob_idx {
            fault = fault_slot.fault;
            if let Some(tu) = fault_slot.trap_updates {
                trap_csr_writes.clear();
                for k in 0..TRAP_WRITE_KEYS.len() {
                    if tu.present[k] {
                        trap_csr_writes.push(CLCsrWrite {
                            csr_num: TRAP_WRITE_KEYS[k],
                            value: tu.values[k],
                            source: "trap_update",
                        });
                    }
                }
            }
        }

        window.insert(
            e.seqnum.probe_value(),
            CLHeadSnapshot {
                tid,
                seqnum: e.seqnum,
                rob_idx: e.rob_idx,
                pc: e.pc,
                inst_size: e.inst_size,
                inst_word: e.inst_word,
                is_squashed: e.is_squashed,
                is_store: e.is_store,
                is_load: e.is_load,
                is_lr: e.is_lr,
                is_sc: e.is_sc,
                is_atomic: e.is_atomic,
                is_last_uop: e.is_last_uop,
                priv_level: priv_pre,
                fault_valid: fault.fault_valid,
                fault_code: fault.fault_code as u64,
                fault_addr: fault.fault_addr,
                fault_addr2: fault.fault_addr2,
                fault_inst: fault.fault_inst,
                reg_writes,
                phys_dest_regs,
                misc_csr_writes,
                trap_csr_writes,
                has_fflags_dest,
                dest_fflags_val: fflags_val,
            },
        );
    }
    window
}

/// Convert a retired `CLHeadSnapshot` into a `CLCommitRecord`.
pub fn build_cl_commit_record(snap: &CLHeadSnapshot, trapped: bool) -> CLCommitRecord {
    let fetch_fault = trapped && is_fetch_fault_code(snap.fault_code);
    let insn_len = if fetch_fault { 0 } else { snap.inst_size };
    let encoding = if fetch_fault {
        0
    } else {
        mask_encoding(snap.inst_word, snap.inst_size)
    };

    let mut csr_writes = Vec::new();
    if trapped {
        csr_writes.extend(snap.trap_csr_writes.iter().cloned());
    } else {
        csr_writes.extend(snap.misc_csr_writes.iter().cloned());
        csr_writes.extend(snap.trap_csr_writes.iter().cloned());
    }

    let reg_writes = if trapped {
        // Trapping instruction's allocated dests were not written; if a real
        // premature publish happened it would be caught by D8 assertions.
        Vec::new()
    } else {
        snap.reg_writes.clone()
    };

    let fflags = if !trapped && snap.has_fflags_dest {
        Some(snap.dest_fflags_val)
    } else {
        None
    };

    CLCommitRecord {
        seqnum: snap.seqnum,
        pc: snap.pc,
        inst_word: snap.inst_word,
        encoding,
        insn_len,
        priv_level: snap.priv_level,
        trapped,
        cause: if trapped {
            arch_trap_cause(snap.fault_code)
        } else {
            0
        },
        tval: if trapped { snap.fault_addr } else { 0 },
        tval2: if trapped { snap.fault_addr2 } else { 0 },
        tinst: if trapped { snap.fault_inst } else { 0 },
        is_sc: snap.is_sc,
        is_last_uop: snap.is_last_uop,
        reg_writes,
        csr_writes,
        fflags,
    }
}

/// Drain D-Cache store writebacks emitted on the tick that just finished.
/// Pure `.borrow()` read on `tb.agent` — zero new interfaces.
pub fn drain_cl_store_events<T: CosimTestbench>(
    tb: &T,
    next_store_seq: &mut usize,
) -> Vec<CLStoreEvent> {
    let st_reqs = tb.last_store_reqs();
    let exit_norm = norm_pa(tb.exit_addr());
    let mut out = Vec::with_capacity(st_reqs.len());
    for req in &st_reqs {
        let pa = norm_pa(req.phys_addr);
        if req.use_bank_map && req.cbo_type == 0 && pa != exit_norm {
            let line_pa = pa & !63u64;
            let mut lanes: Vec<(usize, u8)> = Vec::with_capacity(16);
            for n in 0..16usize {
                if req.bank_map[n].present {
                    let off = n + 16 * (req.bank_map[n].bankaddr as usize);
                    if off < 64 {
                        lanes.push((off, req.beat_data[n]));
                    }
                }
            }
            lanes.sort_by_key(|&(off, _)| off);
            for (off, byte) in lanes {
                let seq = *next_store_seq;
                *next_store_seq += 1;
                out.push(CLStoreEvent {
                    seq,
                    pa_norm: line_pa.wrapping_add(off as u64),
                    size: 1,
                    data: byte as u64,
                    kind: CLStoreKind::Store,
                });
            }
            continue;
        }
        let (kind, pa_out, size, data) = if pa == exit_norm {
            (CLStoreKind::Exit, pa, req.size as usize, req.data)
        } else if req.cbo_type == 4 {
            let sz = (req.size as usize).max(1);
            let blk = pa & !((sz as u64).wrapping_sub(1));
            (CLStoreKind::CboZero, blk, sz, 0)
        } else if req.cbo_type >= 1 && req.cbo_type <= 3 {
            (CLStoreKind::CboHint, pa, req.size as usize, req.data)
        } else {
            (CLStoreKind::Store, pa, req.size as usize, req.data)
        };
        let seq = *next_store_seq;
        *next_store_seq += 1;
        out.push(CLStoreEvent {
            seq,
            pa_norm: pa_out,
            size,
            data,
            kind,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Upstream RISC-V Sail Golden Model Interface & Trace Parser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SailRegWrite {
    pub kind: u8, // 0 = int, 1 = fp, 2 = vec
    pub reg: u32,
    pub val: u64,
    pub vec_val: u128,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SailCsrWrite {
    pub csr_num: u32,
    pub val: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SailMemWrite {
    pub pa: u64,
    pub size: usize,
    pub data: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SailCommitEvent {
    pub pc: u64,
    pub next_pc: Option<u64>,
    pub insn: u32,
    pub insn_len: u8,
    pub priv_level: u8,
    pub trapped: bool,
    pub cause: u64,
    pub tval: u64,
    pub tval2: u64,
    pub tinst: u64,
    pub reg_writes: Vec<SailRegWrite>,
    pub csr_writes: Vec<SailCsrWrite>,
    pub mem_writes: Vec<SailMemWrite>,
}

/// Pluggable golden reference interface for unmodified upstream RISC-V Sail.
pub trait SailGolden {
    fn step_one(&mut self) -> Option<SailCommitEvent>;
    fn read_csr(&self, _csr_num: u32) -> Option<u64> {
        None
    }
    fn read_xreg(&self, _reg: u32) -> Option<u64> {
        None
    }
    fn read_vreg(&self, _reg: u32) -> Option<u128> {
        None
    }
    fn is_halted(&self) -> bool {
        false
    }
}

/// Trace-backed golden session over pre-recorded or freshly executed upstream Sail output.
pub struct TraceSailGolden {
    events: Vec<SailCommitEvent>,
    cursor: usize,
    csr_shadow: BTreeMap<u32, u64>,
    xreg_shadow: [Option<u64>; 32],
    vreg_shadow: [Option<u128>; 32],
}

impl TraceSailGolden {
    pub fn new(events: Vec<SailCommitEvent>) -> Self {
        Self {
            events,
            cursor: 0,
            csr_shadow: BTreeMap::new(),
            xreg_shadow: [None; 32],
            vreg_shadow: [None; 32],
        }
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn seed_csr(&mut self, csr_num: u32, val: u64) {
        self.csr_shadow.insert(csr_num, val);
    }
}

impl SailGolden for TraceSailGolden {
    fn step_one(&mut self) -> Option<SailCommitEvent> {
        if self.cursor >= self.events.len() {
            return None;
        }
        let ev = self.events[self.cursor].clone();
        self.cursor += 1;
        for rw in &ev.reg_writes {
            if rw.kind == 0 && (rw.reg as usize) < 32 {
                self.xreg_shadow[rw.reg as usize] = Some(rw.val);
            } else if rw.kind as usize == REG_CLASS_VEC && (rw.reg as usize) < 32 {
                self.vreg_shadow[rw.reg as usize] = Some(rw.vec_val);
            }
        }
        for cw in &ev.csr_writes {
            self.csr_shadow.insert(cw.csr_num, cw.val);
            match cw.csr_num {
                CSR_MSTATUS => {
                    self.csr_shadow.insert(CSR_SSTATUS, sstatus_read_view(cw.val));
                }
                CSR_FCSR => {
                    self.csr_shadow.insert(CSR_FFLAGS, cw.val & 0x1F);
                    self.csr_shadow.insert(CSR_FRM, (cw.val >> 5) & 0x7);
                }
                CSR_FFLAGS => {
                    let cur = self.csr_shadow.get(&CSR_FCSR).copied().unwrap_or(0);
                    self.csr_shadow.insert(CSR_FCSR, (cur & !0x1F) | (cw.val & 0x1F));
                }
                CSR_FRM => {
                    let cur = self.csr_shadow.get(&CSR_FCSR).copied().unwrap_or(0);
                    self.csr_shadow.insert(CSR_FCSR, (cur & !0xE0) | ((cw.val & 0x7) << 5));
                }
                0x009 => {
                    let cur = self.csr_shadow.get(&0x00F).copied().unwrap_or(0);
                    self.csr_shadow.insert(0x00F, (cur & !0x1) | (cw.val & 0x1));
                }
                0x00A => {
                    let cur = self.csr_shadow.get(&0x00F).copied().unwrap_or(0);
                    self.csr_shadow.insert(0x00F, (cur & !0x6) | ((cw.val & 0x3) << 1));
                }
                0x00F => {
                    self.csr_shadow.insert(0x009, cw.val & 0x1);
                    self.csr_shadow.insert(0x00A, (cw.val >> 1) & 0x3);
                }
                _ => {}
            }
        }
        Some(ev)
    }

    fn read_csr(&self, csr_num: u32) -> Option<u64> {
        self.csr_shadow.get(&csr_num).copied()
    }

    fn read_xreg(&self, reg: u32) -> Option<u64> {
        if (reg as usize) < 32 {
            self.xreg_shadow[reg as usize]
        } else {
            None
        }
    }

    fn read_vreg(&self, reg: u32) -> Option<u128> {
        if (reg as usize) < 32 {
            self.vreg_shadow[reg as usize]
        } else {
            None
        }
    }

    fn is_halted(&self) -> bool {
        self.cursor >= self.events.len()
    }
}

/// Guard against accidentally invoking Nova's in-tree codegen Sail fork.
pub fn validate_upstream_sail_bin(path: &Path) -> Result<(), String> {
    let s = path.to_string_lossy();
    if s.contains("/nova/sail")
        || s.contains("/tools/sail-rust")
        || s.contains("pyisa")
    {
        return Err(format!(
            "refusing codegen-fork Sail path for cosim (must use original upstream riscv-sail): {}",
            path.display()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Config, Diff & Result Types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CosimVerdict {
    Green,
    Mismatch,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CosimMismatch {
    pub step_index: usize,
    pub cycle: u64,
    pub pc: u64,
    pub field: String,
    pub nova_val: String,
    pub sail_val: String,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SailCosimConfig {
    pub sail_bin: PathBuf,
    pub sail_config: Option<PathBuf>,
    pub trace_output: Option<PathBuf>,
    pub extra_args: Vec<String>,
    pub strict_insn: bool,
    pub strict_priv: bool,
    pub strict_csr: bool,
    pub strict_mem_writes: bool,
    pub skew_window: usize,
    pub term_bound: usize,
    pub max_absorb: usize,
    pub max_report: usize,
    /// When Sail itself aborts early on a trap loop (`possible trap loop
    /// detected`), stop lockstep comparison cleanly once all Sail events have
    /// been matched instead of flagging post-EOF instructions as `sail-eof`.
    pub stop_at_sail_eof: bool,
}

impl SailCosimConfig {
    pub fn from_env_or_default(sail_bin: impl Into<PathBuf>) -> Self {
        let sail_config = std::env::var_os("PYO3_SAIL_CONFIG")
            .map(PathBuf::from)
            .or_else(|| {
                let default_cfg = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("config/nova_rv64.sail.json");
                if default_cfg.is_file() {
                    Some(default_cfg)
                } else {
                    None
                }
            });
        Self {
            sail_bin: sail_bin.into(),
            sail_config,
            trace_output: None,
            extra_args: Vec::new(),
            strict_insn: false,
            strict_priv: true,
            strict_csr: true,
            strict_mem_writes: true,
            skew_window: 64,
            term_bound: 32,
            max_absorb: 4096,
            max_report: 16,
            stop_at_sail_eof: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SailCosimResult {
    pub verdict: CosimVerdict,
    pub events_loaded: usize,
    pub compared_steps: usize,
    pub sail_steps: usize,
    pub nop_absorbed: usize,
    pub traps_compared: usize,
    pub int_writes_compared: usize,
    pub fp_writes_compared: usize,
    pub vec_writes_compared: usize,
    pub csr_entries_compared: usize,
    pub lanes_matched: usize,
    pub sc_compared: usize,
    pub sc_agree: usize,
    pub sc_mismatch: usize,
    pub m11_excused: usize,
    pub m14_excused: usize,
    pub halted: bool,
    pub exit_code: Option<u64>,
    pub mismatches: Vec<CosimMismatch>,
    pub report: String,
}

// ---------------------------------------------------------------------------
// Trace Parsing (JSONL + Upstream Sail Text Log)
// ---------------------------------------------------------------------------

fn parse_u128_flex(s: &str) -> Option<u128> {
    let t = s.trim().trim_matches('"');
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u128::from_str_radix(hex.trim_end_matches(','), 16).ok()
    } else {
        t.trim_end_matches(',').parse::<u128>().ok()
    }
}

fn parse_u64_flex(s: &str) -> Option<u64> {
    let t = s.trim().trim_matches('"');
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

fn extract_json_u64(line: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\"");
    let idx = line.find(&pat)?;
    let rest = &line[idx + pat.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if let Some(after_q) = after.strip_prefix('"') {
        let end_q = after_q.find('"')?;
        parse_u64_flex(&after_q[..end_q])
    } else {
        let end = after.find([',', '}', ']']).unwrap_or(after.len());
        parse_u64_flex(&after[..end])
    }
}

fn extract_json_bool(line: &str, key: &str) -> bool {
    let pat = format!("\"{key}\"");
    if let Some(idx) = line.find(&pat) {
        let rest = &line[idx + pat.len()..];
        if let Some(colon) = rest.find(':') {
            return rest[colon + 1..].trim_start().starts_with("true");
        }
    }
    false
}

fn infer_insn_len(insn: u32) -> u8 {
    if insn == 0 {
        4
    } else if (insn & 0x3) != 0x3 {
        2
    } else {
        4
    }
}

/// Parse a single JSONL or upstream Sail text commit trace line.
pub fn parse_sail_trace_line(line: &str) -> Option<SailCommitEvent> {
    let s = line.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('{') {
        let pc = extract_json_u64(s, "pc")?;
        let next_pc = extract_json_u64(s, "next_pc");
        let insn = extract_json_u64(s, "insn")
            .or_else(|| extract_json_u64(s, "inst"))
            .unwrap_or(0) as u32;
        let trapped = extract_json_bool(s, "trapped");
        let insn_len = extract_json_u64(s, "insn_len")
            .map(|v| v as u8)
            .unwrap_or_else(|| if trapped && insn == 0 { 0 } else { infer_insn_len(insn) });
        let priv_level = extract_json_u64(s, "priv").unwrap_or(3) as u8;
        let cause = extract_json_u64(s, "cause").unwrap_or(0);
        let tval = extract_json_u64(s, "tval").unwrap_or(0);
        let tval2 = extract_json_u64(s, "tval2").unwrap_or(0);
        let tinst = extract_json_u64(s, "tinst").unwrap_or(0);

        let mut reg_writes = Vec::new();
        if let Some(idx) = s.find("\"reg_writes\"") {
            let arr_rest = &s[idx..];
            let arr_end = arr_rest.find(']').unwrap_or(arr_rest.len());
            let sub = &arr_rest[..arr_end];
            let mut pos = 0;
            while let Some(r_off) = sub[pos..].find('{') {
                let obj_start = pos + r_off;
                let obj_end = sub[obj_start..]
                    .find('}')
                    .map(|e| obj_start + e + 1)
                    .unwrap_or(sub.len());
                let r_slice = &sub[obj_start..obj_end];
                if let Some(reg) = extract_json_u64(r_slice, "reg") {
                    let kind = extract_json_u64(r_slice, "kind").unwrap_or(0) as u8;
                    let val = extract_json_u64(r_slice, "val").unwrap_or(0);
                    reg_writes.push(SailRegWrite {
                        kind,
                        reg: reg as u32,
                        val,
                        vec_val: val as u128,
                    });
                }
                pos = obj_end;
            }
        }

        let mut csr_writes = Vec::new();
        if let Some(idx) = s.find("\"csr_writes\"") {
            let arr_rest = &s[idx..];
            let arr_end = arr_rest.find(']').unwrap_or(arr_rest.len());
            let sub = &arr_rest[..arr_end];
            let mut pos = 0;
            while let Some(c_off) = sub[pos..].find('{') {
                let obj_start = pos + c_off;
                let obj_end = sub[obj_start..]
                    .find('}')
                    .map(|e| obj_start + e + 1)
                    .unwrap_or(sub.len());
                let c_slice = &sub[obj_start..obj_end];
                if let Some(csr) = extract_json_u64(c_slice, "csr") {
                    let val = extract_json_u64(c_slice, "val").unwrap_or(0);
                    csr_writes.push(SailCsrWrite {
                        csr_num: csr as u32,
                        val,
                    });
                }
                pos = obj_end;
            }
        }

        let mut mem_writes = Vec::new();
        if let Some(idx) = s.find("\"mem_writes\"") {
            let arr_rest = &s[idx..];
            let arr_end = arr_rest.find(']').unwrap_or(arr_rest.len());
            let sub = &arr_rest[..arr_end];
            let mut pos = 0;
            while let Some(m_off) = sub[pos..].find('{') {
                let obj_start = pos + m_off;
                let obj_end = sub[obj_start..]
                    .find('}')
                    .map(|e| obj_start + e + 1)
                    .unwrap_or(sub.len());
                let p_slice = &sub[obj_start..obj_end];
                if let Some(pa) = extract_json_u64(p_slice, "pa")
                    .or_else(|| extract_json_u64(p_slice, "addr"))
                {
                    let size = extract_json_u64(p_slice, "size").unwrap_or(8) as usize;
                    let data = extract_json_u64(p_slice, "data")
                        .or_else(|| extract_json_u64(p_slice, "val"))
                        .unwrap_or(0);
                    mem_writes.push(SailMemWrite { pa, size, data });
                }
                pos = obj_end;
            }
        }

        return Some(SailCommitEvent {
            pc,
            next_pc,
            insn,
            insn_len,
            priv_level,
            trapped,
            cause,
            tval,
            tval2,
            tinst,
            reg_writes,
            csr_writes,
            mem_writes,
        });
    }

    // Text format: e.g. "0x80000000: insn=0x00a00093 x1 <- 0xa f2 <- 0x3ff0000000000000 csr[0x300] <- 0x1800 mem[0x80002000](8B) <- 0x2a"
    // Must start with a hex PC so upstream Sail pre-step lines (`CSR mip (0x344) <- ...`,
    // `mem[X,0x...] -> ...`) are not misparsed as standalone commit events.
    if !s.starts_with("0x") && !s.starts_with("0X") {
        return None;
    }
    let pc = if let Some(pos) = s.find("0x").or_else(|| s.find("0X")) {
        let end = s[pos..]
            .find(|c: char| !c.is_ascii_hexdigit() && c != 'x' && c != 'X')
            .map(|i| pos + i)
            .unwrap_or(s.len());
        parse_u64_flex(&s[pos..end])?
    } else {
        return None;
    };

    let mut insn = 0u32;
    if let Some(pos) = s.find("insn=").or_else(|| s.find("inst=")) {
        let after = &s[pos + 5..];
        let end = after
            .find(|c: char| c.is_whitespace())
            .unwrap_or(after.len());
        insn = parse_u64_flex(&after[..end]).unwrap_or(0) as u32;
    }

    let mut reg_writes = Vec::new();
    for (prefix, kind) in [('x', 0u8), ('f', 1u8)] {
        let mut search_from = 0;
        while let Some(rel) = s[search_from..].find(prefix) {
            let abs = search_from + rel;
            let prev_ok = abs == 0
                || s.as_bytes()[abs - 1].is_ascii_whitespace()
                || s.as_bytes()[abs - 1] == b',';
            let digits_start = abs + 1;
            let digits_end = s[digits_start..]
                .find(|c: char| !c.is_ascii_digit())
                .map(|i| digits_start + i)
                .unwrap_or(s.len());
            if prev_ok && digits_end > digits_start {
                if let Ok(reg) = s[digits_start..digits_end].parse::<u32>() {
                    let rest = s[digits_end..].trim_start();
                    if let Some(after_arrow) = rest.strip_prefix("<-") {
                        let val_str = after_arrow
                            .trim_start()
                            .split_whitespace()
                            .next()
                            .unwrap_or("");
                        if let Some(val) = parse_u64_flex(val_str) {
                            reg_writes.push(SailRegWrite { kind, reg, val, vec_val: val as u128 });
                        }
                    }
                }
            }
            search_from = digits_end.max(abs + 1);
        }
    }

    let mut csr_writes = Vec::new();
    let mut c_from = 0;
    while let Some(rel) = s[c_from..].find("csr[") {
        let abs = c_from + rel + 4;
        if let Some(close) = s[abs..].find(']') {
            if let Some(csr_num) = parse_u64_flex(&s[abs..abs + close]) {
                let after = &s[abs + close + 1..];
                if let Some(arrow) = after.find("<-") {
                    let val_str = after[arrow + 2..]
                        .trim_start()
                        .split_whitespace()
                        .next()
                        .unwrap_or("");
                    if let Some(val) = parse_u64_flex(val_str) {
                        csr_writes.push(SailCsrWrite {
                            csr_num: csr_num as u32,
                            val,
                        });
                    }
                }
            }
            c_from = abs + close + 1;
        } else {
            break;
        }
    }

    let mut mem_writes = Vec::new();
    let mut m_from = 0;
    while let Some(rel) = s[m_from..].find("mem[") {
        let abs = m_from + rel + 4;
        if let Some(close) = s[abs..].find(']') {
            if let Some(pa) = parse_u64_flex(&s[abs..abs + close]) {
                let after_bracket = &s[abs + close + 1..];
                let mut size = 8usize;
                let mut arrow_search = after_bracket;
                if let Some(paren_open) = after_bracket.find('(') {
                    if let Some(paren_close) = after_bracket[paren_open..].find('B') {
                        if let Ok(sz) = after_bracket[paren_open + 1..paren_open + paren_close]
                            .trim()
                            .parse::<usize>()
                        {
                            size = sz;
                        }
                        arrow_search = &after_bracket[paren_open + paren_close + 1..];
                    }
                }
                if let Some(arrow) = arrow_search.find("<-") {
                    let val_str = arrow_search[arrow + 2..]
                        .trim_start()
                        .split_whitespace()
                        .next()
                        .unwrap_or("");
                    if let Some(data) = parse_u64_flex(val_str) {
                        mem_writes.push(SailMemWrite { pa, size, data });
                    }
                }
            }
            m_from = abs + close + 1;
        } else {
            break;
        }
    }

    Some(SailCommitEvent {
        pc,
        next_pc: None,
        insn,
        insn_len: infer_insn_len(insn),
        priv_level: 3,
        trapped: false,
        cause: 0,
        tval: 0,
        tval2: 0,
        tinst: 0,
        reg_writes,
        csr_writes,
        mem_writes,
    })
}

fn parse_priv_str(s: &str) -> u8 {
    match s.trim() {
        "M" => 3,
        "S" | "VS" => 1,
        "U" | "VU" => 0,
        other => other.parse::<u8>().unwrap_or(3),
    }
}

/// Parse an upstream `sail_riscv_sim` instruction header line:
/// `[0] [M]: 0x0000000080000000 (0x00000013) addi x0, x0, 0`
fn parse_sail_step_header(line: &str) -> Option<SailCommitEvent> {
    let s = line.trim();
    if !s.starts_with('[') {
        return None;
    }
    let close1 = s.find(']')?;
    // First bracket must be numeric step_no.
    if s[1..close1].trim().parse::<u64>().is_err() {
        return None;
    }
    let rest1 = s[close1 + 1..].trim_start();
    if !rest1.starts_with('[') {
        return None;
    }
    let close2 = rest1.find(']')?;
    let priv_level = parse_priv_str(&rest1[1..close2]);
    let rest2 = rest1[close2 + 1..].trim_start();
    let rest3 = rest2.strip_prefix(':')?.trim_start();
    let pc_end = rest3
        .find(|c: char| c.is_whitespace())
        .unwrap_or(rest3.len());
    let pc = parse_u64_flex(&rest3[..pc_end])?;
    let after_pc = rest3[pc_end..].trim_start();
    let (insn, insn_len) = if let Some(paren_start) = after_pc.find('(') {
        if let Some(paren_end) = after_pc[paren_start + 1..].find(')') {
            let inner = after_pc[paren_start + 1..paren_start + 1 + paren_end].trim();
            let raw = parse_u64_flex(inner).unwrap_or(0) as u32;
            let hex_len = inner
                .strip_prefix("0x")
                .or_else(|| inner.strip_prefix("0X"))
                .map(|h| h.len())
                .unwrap_or(8);
            let len = if hex_len <= 4 { 2 } else { 4 };
            (raw, len)
        } else {
            (0, 4)
        }
    } else {
        (0, 4)
    };

    Some(SailCommitEvent {
        pc,
        next_pc: None,
        insn,
        insn_len,
        priv_level,
        trapped: false,
        cause: 0,
        tval: 0,
        tval2: 0,
        tinst: 0,
        reg_writes: Vec::new(),
        csr_writes: Vec::new(),
        mem_writes: Vec::new(),
    })
}

/// Apply one continuation line from an upstream `sail_riscv_sim` step block.
fn apply_sail_step_continuation(ev: &mut SailCommitEvent, line: &str) {
    let s = line.trim();
    if s.is_empty() {
        return;
    }
    // Trap notice from `--trace-exception`
    if s.starts_with("trapping from ") {
        ev.trapped = true;
        return;
    }
    // CSR write: `CSR mstatus (0x300) <- 0x0000000A00000000` (ignore reads `->`)
    if let Some(rest) = s.strip_prefix("CSR ") {
        if let Some(arrow) = rest.find("<-") {
            let lhs = &rest[..arrow];
            let rhs = rest[arrow + 2..].trim().split_whitespace().next().unwrap_or("");
            if let (Some(lp), Some(rp), Some(val)) = (lhs.find('('), lhs.find(')'), parse_u64_flex(rhs)) {
                if rp > lp {
                    if let Some(csr_num) = parse_u64_flex(&lhs[lp + 1..rp]) {
                        let cnum = csr_num as u32;
                        ev.csr_writes.push(SailCsrWrite { csr_num: cnum, val });
                        if ev.trapped {
                            match cnum {
                                0x341 | 0x141 if ev.pc == 0 => ev.pc = val,
                                0x342 | 0x142 => ev.cause = val,
                                0x343 | 0x143 => ev.tval = val,
                                0x34B | 0x643 => ev.tval2 = val,
                                0x34A | 0x64A => ev.tinst = val,
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        return;
    }
    // Memory write: `mem[W,0x0000000080002000] <- 0x000000000000002A` (ignore reads `->`)
    if let Some(rest) = s.strip_prefix("mem[") {
        if let Some(close) = rest.find(']') {
            let after = rest[close + 1..].trim_start();
            if let Some(after_arrow) = after.strip_prefix("<-") {
                let inside = &rest[..close];
                let addr_part = inside.rsplit(',').next().unwrap_or(inside).trim();
                let val_tok = after_arrow.trim_start().split_whitespace().next().unwrap_or("");
                if let Some(pa) = parse_u64_flex(addr_part) {
                    let wide_hex = val_tok
                        .strip_prefix("0x")
                        .or_else(|| val_tok.strip_prefix("0X"))
                        .filter(|h| h.len() > 16 && h.bytes().all(|b| b.is_ascii_hexdigit()));
                    if let Some(hex) = wide_hex {
                        // Wide memory write (e.g., 64-byte cbo.zero): split into 8-byte chunks.
                        if true {
                            let mut off = 0u64;
                            let mut end = hex.len();
                            while end > 0 {
                                let start = end.saturating_sub(16);
                                let chunk = &hex[start..end];
                                if let Ok(data) = u64::from_str_radix(chunk, 16) {
                                    let size = ((chunk.len() + 1) / 2).clamp(1, 8);
                                    ev.mem_writes.push(SailMemWrite {
                                        pa: pa.wrapping_add(off),
                                        size,
                                        data,
                                    });
                                }
                                off = off.wrapping_add(8);
                                end = start;
                            }
                        }
                    } else if let Some(data) = parse_u64_flex(val_tok) {
                        let hex_digits = val_tok
                            .strip_prefix("0x")
                            .or_else(|| val_tok.strip_prefix("0X"))
                            .map(|h| h.len())
                            .unwrap_or(16);
                        let size = ((hex_digits + 1) / 2).clamp(1, 8);
                        ev.mem_writes.push(SailMemWrite { pa, size, data });
                    }
                }
            }
        }
        return;
    }
    // GPR / FPR / VREG write: `x1 <- 0x...`, `f2 <- 0x...`, `v3 <- 0x...` (128-bit)
    if let Some(arrow) = s.find("<-") {
        let lhs = s[..arrow].trim();
        let rhs = s[arrow + 2..].trim().split_whitespace().next().unwrap_or("");
        if let Some(rstr) = lhs.strip_prefix('v') {
            if let (Ok(reg), Some(vec_val)) = (rstr.parse::<u32>(), parse_u128_flex(rhs)) {
                ev.reg_writes.push(SailRegWrite {
                    kind: REG_CLASS_VEC as u8,
                    reg,
                    val: vec_val as u64,
                    vec_val,
                });
                return;
            }
        }
        if let Some(val) = parse_u64_flex(rhs) {
            if let Some(rstr) = lhs.strip_prefix('x') {
                if let Ok(reg) = rstr.parse::<u32>() {
                    ev.reg_writes.push(SailRegWrite { kind: 0, reg, val, vec_val: val as u128 });
                    return;
                }
            }
            if let Some(rstr) = lhs.strip_prefix('f') {
                if let Ok(reg) = rstr.parse::<u32>() {
                    ev.reg_writes.push(SailRegWrite { kind: 1, reg, val, vec_val: val as u128 });
                    return;
                }
            }
        }
    }
}

/// Sail prints some memory writes outside a step block, e.g. the page-table
/// A/D update of a hardware walk that precedes the next instruction. They are
/// separated from the previous step by a blank line, so they must be carried
/// over to the next event instead of being dropped with the flushed block.
fn is_sail_orphan_mem_write_line(s: &str) -> bool {
    s.starts_with("mem[") && s.contains("<-")
}

/// Parse a sequence of lines in either JSONL, single-line text, or multi-line
/// upstream `sail_riscv_sim` format.
pub fn parse_sail_trace_lines<'a, I>(lines: I) -> Vec<SailCommitEvent>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut events: Vec<SailCommitEvent> = Vec::new();
    let mut current: Option<SailCommitEvent> = None;
    let mut pending: Vec<String> = Vec::new();
    let mut seen_step = false;

    for raw in lines {
        let s = raw.trim();
        if s.is_empty() {
            if let Some(ev) = current.take() {
                events.push(ev);
            }
            continue;
        }
        if let Some(hdr) = parse_sail_step_header(s) {
            if let Some(ev) = current.take() {
                events.push(ev);
            }
            seen_step = true;
            let mut ev = hdr;
            for p in pending.drain(..) {
                apply_sail_step_continuation(&mut ev, &p);
            }
            current = Some(ev);
            continue;
        }
        if let Some(ref mut cur) = current {
            apply_sail_step_continuation(cur, s);
            continue;
        }
        if let Some(rest) = s.strip_prefix("trapping from ") {
            let from_priv = rest
                .split_whitespace()
                .next()
                .map(parse_priv_str)
                .unwrap_or(3);
            let mut ev = SailCommitEvent {
                pc: 0,
                next_pc: None,
                insn: 0,
                insn_len: 4,
                priv_level: from_priv,
                trapped: true,
                cause: 0,
                tval: 0,
                tval2: 0,
                tinst: 0,
                reg_writes: Vec::new(),
                csr_writes: Vec::new(),
                mem_writes: Vec::new(),
            };
            for p in pending.drain(..) {
                apply_sail_step_continuation(&mut ev, &p);
            }
            current = Some(ev);
            continue;
        }
        if s.starts_with("handling int#") {
            let mut ev = SailCommitEvent {
                pc: 0,
                next_pc: None,
                insn: 0,
                insn_len: 4,
                priv_level: 3,
                trapped: true,
                cause: 0,
                tval: 0,
                tval2: 0,
                tinst: 0,
                reg_writes: Vec::new(),
                csr_writes: Vec::new(),
                mem_writes: Vec::new(),
            };
            for p in pending.drain(..) {
                apply_sail_step_continuation(&mut ev, &p);
            }
            current = Some(ev);
            continue;
        }
        if seen_step && is_sail_orphan_mem_write_line(s) {
            pending.push(s.to_string());
            continue;
        }
        if let Some(ev) = parse_sail_trace_line(s) {
            events.push(ev);
        }
    }
    if let Some(ev) = current.take() {
        events.push(ev);
    }
    events
}

pub fn load_sail_trace(path: &Path) -> std::io::Result<Vec<SailCommitEvent>> {
    let f = File::open(path)?;
    let reader = BufReader::new(f);
    let mut owned = Vec::new();
    for line in reader.lines() {
        owned.push(line?);
    }
    Ok(parse_sail_trace_lines(owned.iter().map(|s| s.as_str())))
}

fn run_upstream_sail_trace_with_meta(
    cfg: &SailCosimConfig,
    elf_path: &Path,
    trace_path: &Path,
) -> Result<(Vec<SailCommitEvent>, bool), String> {
    validate_upstream_sail_bin(&cfg.sail_bin)?;
    if !cfg.sail_bin.is_file() {
        return Err(format!(
            "upstream Sail simulator binary not found: {}",
            cfg.sail_bin.display()
        ));
    }
    let mut cmd = Command::new(&cfg.sail_bin);
    if let Some(ref scfg) = cfg.sail_config {
        cmd.arg("--config").arg(scfg);
    }
    cmd.args([
        "--trace-instr",
        "--trace-gpr",
        "--trace-fpr",
        "--trace-vreg",
        "--trace-csr",
        "--trace-mem",
        "--trace-exception",
        "--trace-step",
    ]);
    cmd.arg("--trace-output").arg(trace_path);
    for arg in &cfg.extra_args {
        cmd.arg(arg);
    }
    cmd.arg(elf_path);

    let out = cmd
        .output()
        .map_err(|e| format!("failed to launch Sail simulator: {e}"))?;
    let stdout_s = String::from_utf8_lossy(&out.stdout);
    let stderr_s = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() && !trace_path.exists() {
        return Err(format!(
            "Sail simulator exited with {}: {}",
            out.status,
            stderr_s.trim()
        ));
    }
    let trap_loop_aborted = stdout_s.contains("possible trap loop detected")
        || stderr_s.contains("possible trap loop detected");
    let events = load_sail_trace(trace_path).map_err(|e| format!("failed to read Sail trace: {e}"))?;
    Ok((events, trap_loop_aborted))
}

pub fn run_upstream_sail_trace(
    cfg: &SailCosimConfig,
    elf_path: &Path,
    trace_path: &Path,
) -> Result<Vec<SailCommitEvent>, String> {
    run_upstream_sail_trace_with_meta(cfg, elf_path, trace_path).map(|(evs, _)| evs)
}

// ---------------------------------------------------------------------------
// Store Byte-Lane Stream (D3 / D16 / D17 / M7 / M8 / M10)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct StoreLane {
    pa: u64,
    byte: u8,
    commit_idx: usize,
}

fn tail_matches(a: &[StoreLane], ia: usize, b: &[StoreLane], ib: usize, n: usize) -> bool {
    let avail = (a.len().saturating_sub(ia)).min(b.len().saturating_sub(ib));
    if avail == 0 {
        return false;
    }
    let check = avail.min(n);
    for k in 0..check {
        if a[ia + k].pa != b[ib + k].pa || a[ia + k].byte != b[ib + k].byte {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Online Lockstep CosimDriver (PyMTL3 `CosimDriver` parity)
// ---------------------------------------------------------------------------

pub struct CosimDriver<'a, T: CosimTestbench, G: SailGolden> {
    tb: &'a mut T,
    golden: &'a mut G,
    cfg: &'a SailCosimConfig,
    tid: usize,
    events_loaded: usize,

    // Counters
    compared_steps: usize,
    sail_steps: usize,
    post_eof_commits: usize,
    nop_absorbed: usize,
    traps_compared: usize,
    int_writes_compared: usize,
    fp_writes_compared: usize,
    vec_writes_compared: usize,
    csr_entries_compared: usize,
    lanes_matched: usize,
    sc_compared: usize,
    sc_agree: usize,
    sc_mismatch: usize,
    m11_excused: usize,
    m14_excused: usize,

    // Store lane streams
    sail_lanes: Vec<StoreLane>,
    sail_lane_pos: usize,
    cl_lanes: Vec<StoreLane>,
    cl_lane_pos: usize,
    cl_ptw_writes: Vec<(u64, u64)>,
    next_store_seq: usize,

    // M14 counter-taint shadow (bitmask over x0..x31)
    tainted_gprs: u32,
    pending_vec_writes: BTreeMap<u32, u128>,

    mismatches: Vec<CosimMismatch>,
    cur_cycle: u64,
}

impl<'a, T: CosimTestbench, G: SailGolden> CosimDriver<'a, T, G> {
    pub fn new(
        tb: &'a mut T,
        golden: &'a mut G,
        cfg: &'a SailCosimConfig,
        events_loaded: usize,
    ) -> Self {
        Self {
            tb,
            golden,
            cfg,
            tid: 0,
            events_loaded,
            compared_steps: 0,
            sail_steps: 0,
            post_eof_commits: 0,
            nop_absorbed: 0,
            traps_compared: 0,
            int_writes_compared: 0,
            fp_writes_compared: 0,
            vec_writes_compared: 0,
            csr_entries_compared: 0,
            lanes_matched: 0,
            sc_compared: 0,
            sc_agree: 0,
            sc_mismatch: 0,
            m11_excused: 0,
            m14_excused: 0,
            sail_lanes: Vec::new(),
            sail_lane_pos: 0,
            cl_lanes: Vec::new(),
            cl_lane_pos: 0,
            cl_ptw_writes: Vec::new(),
            next_store_seq: 0,
            tainted_gprs: 0,
            pending_vec_writes: BTreeMap::new(),
            mismatches: Vec::new(),
            cur_cycle: 0,
        }
    }

    fn in_exit_cell(&self, pa_norm: u64) -> bool {
        let ex = norm_pa(self.tb.exit_addr());
        pa_norm >= ex && pa_norm < ex.wrapping_add(8)
    }

    fn push_mismatch(
        &mut self,
        pc: u64,
        field: impl Into<String>,
        nova_val: impl Into<String>,
        sail_val: impl Into<String>,
        note: impl Into<String>,
    ) {
        if self.mismatches.len() < self.cfg.max_report {
            self.mismatches.push(CosimMismatch {
                step_index: self.compared_steps,
                cycle: self.cur_cycle,
                pc,
                field: field.into(),
                nova_val: nova_val.into(),
                sail_val: sail_val.into(),
                note: note.into(),
            });
        }
    }

    fn is_nop_like(&self, ev: &SailCommitEvent) -> bool {
        if ev.trapped {
            return false;
        }
        // True NOPs (per adr0012_nop_eligible) never execute architectural stores;
        // any `mem_writes` on a NOP event are orphan hardware-PTW A/D updates
        // buffered onto the step, which are recorded when absorbing the NOP.
        if !ev.reg_writes.is_empty() || !ev.csr_writes.is_empty() {
            return false;
        }
        if let Some(npc) = ev.next_pc {
            if norm_pa(npc) != norm_pa(ev.pc.wrapping_add(ev.insn_len as u64)) {
                return false;
            }
        }
        adr0012_nop_eligible(ev.insn, ev.insn_len)
    }

    fn record_sail_mem_writes(&mut self, ev: &SailCommitEvent) {
        for mw in &ev.mem_writes {
            let base_pa = norm_pa(mw.pa);
            for i in 0..mw.size {
                let lpa = norm_pa(base_pa.wrapping_add(i as u64));
                if self.in_exit_cell(lpa) {
                    continue;
                }
                let byte = ((mw.data >> (8 * (i % 8))) & 0xFF) as u8;
                self.sail_lanes.push(StoreLane {
                    pa: lpa,
                    byte,
                    commit_idx: self.compared_steps,
                });
            }
        }
    }

    fn drain_cl_stores(&mut self) {
        for &(pte_pa, new_pte) in self.tb.last_ptw_writes() {
            self.cl_ptw_writes.push((norm_pa(pte_pa), new_pte));
        }
        let events = drain_cl_store_events(self.tb, &mut self.next_store_seq);
        for ev in events {
            match ev.kind {
                CLStoreKind::Exit | CLStoreKind::CboHint => continue,
                CLStoreKind::Store | CLStoreKind::CboZero => {
                    for i in 0..ev.size {
                        let lpa = norm_pa(ev.pa_norm.wrapping_add(i as u64));
                        if self.in_exit_cell(lpa) {
                            continue;
                        }
                        let byte = if ev.kind == CLStoreKind::CboZero {
                            0
                        } else {
                            ((ev.data >> (8 * (i % 8))) & 0xFF) as u8
                        };
                        self.cl_lanes.push(StoreLane {
                            pa: lpa,
                            byte,
                            commit_idx: self.compared_steps,
                        });
                    }
                }
            }
        }
    }

    fn try_match_ptw_write(&mut self, sk: usize) -> bool {
        if sk + 8 > self.sail_lanes.len() || self.cl_ptw_writes.is_empty() {
            return false;
        }
        let pa0 = self.sail_lanes[sk].pa;
        if (pa0 & 7) != 0 {
            return false;
        }
        let mut val = 0u64;
        for i in 0..8usize {
            let lane = &self.sail_lanes[sk + i];
            if lane.pa != pa0.wrapping_add(i as u64) {
                return false;
            }
            val |= (lane.byte as u64) << (i * 8);
        }
        if let Some(pos) = self.cl_ptw_writes.iter().position(|&(p, v)| p == pa0 && v == val) {
            self.cl_ptw_writes.remove(pos);
            self.sail_lane_pos += 8;
            self.lanes_matched += 8;
            return true;
        }
        false
    }

    fn match_stores(&mut self, check_skew: bool, at_halt: bool) {
        if !self.cfg.strict_mem_writes {
            return;
        }
        while self.sail_lane_pos < self.sail_lanes.len() {
            let sk = self.sail_lane_pos;
            if self.cl_lane_pos >= self.cl_lanes.len() {
                if self.try_match_ptw_write(sk) {
                    continue;
                }
                break;
            }
            let ck = self.cl_lane_pos;
            if self.sail_lanes[sk].pa == self.cl_lanes[ck].pa
                && self.sail_lanes[sk].byte == self.cl_lanes[ck].byte
            {
                self.sail_lane_pos += 1;
                self.cl_lane_pos += 1;
                self.lanes_matched += 1;
                continue;
            }
            // Svadu hardware PTW A/D updates occur asynchronously/speculatively in OOO MMUCL
            // relative to SQ store drains; match Sail's 8-byte PTE write against cl_ptw_writes.
            if self.try_match_ptw_write(sk) {
                continue;
            }
            let a = &self.sail_lanes[sk];
            let b = &self.cl_lanes[ck];
            // Coalesced vector store beats (e.g. indexed vsuxei/vsoxei on one cache line)
            // write all present lanes simultaneously in one D-Cache beat, so intra-instruction
            // byte order can differ from Sail's element-index emission order.
            let mut sn_end = sk + 1;
            while sn_end < self.sail_lanes.len() && self.sail_lanes[sn_end].commit_idx == a.commit_idx {
                sn_end += 1;
            }
            let n = sn_end - sk;
            if n > 1 {
                if ck + n > self.cl_lanes.len() {
                    if !at_halt
                        && self.compared_steps.saturating_sub(a.commit_idx) < self.cfg.skew_window
                    {
                        break;
                    }
                } else {
                    let mut s_set: Vec<(u64, u8)> = self.sail_lanes[sk..sk + n]
                        .iter()
                        .map(|l| (l.pa, l.byte))
                        .collect();
                    let mut c_set: Vec<(u64, u8)> = self.cl_lanes[ck..ck + n]
                        .iter()
                        .map(|l| (l.pa, l.byte))
                        .collect();
                    s_set.sort_unstable();
                    c_set.sort_unstable();
                    if s_set == c_set {
                        self.sail_lane_pos += n;
                        self.cl_lane_pos += n;
                        self.lanes_matched += n;
                        continue;
                    }
                }
            }
            if tail_matches(&self.sail_lanes, sk + 1, &self.cl_lanes, ck, 16) {
                let txt = format!("pa={:#x} byte={:#04x}", a.pa, a.byte);
                self.push_mismatch(
                    0,
                    "store-stream: LOST store",
                    "missing",
                    txt,
                    "CL never produced this Sail store byte",
                );
                self.sail_lane_pos += 1;
            } else if tail_matches(&self.cl_lanes, ck + 1, &self.sail_lanes, sk, 16) {
                let txt = format!("pa={:#x} byte={:#04x}", b.pa, b.byte);
                self.push_mismatch(
                    0,
                    "store-stream: PHANTOM store",
                    txt,
                    "missing",
                    "CL wrote a byte Sail did not",
                );
                self.cl_lane_pos += 1;
            } else {
                let ctxt = format!("pa={:#x} byte={:#04x}", b.pa, b.byte);
                let stxt = format!("pa={:#x} byte={:#04x}", a.pa, a.byte);
                self.push_mismatch(
                    0,
                    "store-stream: wrong data/PA",
                    ctxt,
                    stxt,
                    "first differing byte lane in ordered store streams (D3/M7)",
                );
                self.sail_lane_pos += 1;
                self.cl_lane_pos += 1;
            }
        }

        if check_skew && self.sail_lane_pos < self.sail_lanes.len() {
            let oldest = &self.sail_lanes[self.sail_lane_pos];
            if self.compared_steps.saturating_sub(oldest.commit_idx) >= self.cfg.skew_window {
                let lag = self.compared_steps - oldest.commit_idx;
                let stxt = format!("pa={:#x} byte={:#04x}", oldest.pa, oldest.byte);
                self.push_mismatch(
                    0,
                    "store-stream: LOST store (skew window)",
                    format!("CL is {lag} commits past it"),
                    stxt,
                    format!("bounded skew window W={} exceeded (D16)", self.cfg.skew_window),
                );
                self.sail_lane_pos += 1;
            }
        }
    }

    /// M14: compute set of GPRs excused for value-only diffs due to counter reads,
    /// and update the taint shadow.
    fn m14_excused_gprs(
        &mut self,
        rec: &CLCommitRecord,
        cl_regs: &BTreeMap<(usize, u32), u64>,
    ) -> BTreeSet<u32> {
        let mut excused = BTreeSet::new();
        if rec.trapped {
            return excused;
        }
        let mut newly_tainted = false;
        if let Some(rd) = counter_read_rd(rec.encoding, rec.insn_len) {
            if rd != 0 {
                excused.insert(rd);
                self.tainted_gprs |= 1u32 << rd;
                newly_tainted = true;
            }
        }
        if !newly_tainted {
            let srcs = int_value_sources(rec.encoding, rec.insn_len);
            let src_tainted = srcs
                .iter()
                .flatten()
                .any(|&r| r != 0 && (self.tainted_gprs & (1u32 << r)) != 0);
            for (&(cls, num), _) in cl_regs {
                if cls == REG_CLASS_INT && num > 0 && num < 32 {
                    if src_tainted {
                        excused.insert(num);
                        self.tainted_gprs |= 1u32 << num;
                    } else {
                        self.tainted_gprs &= !(1u32 << num);
                    }
                }
            }
        }
        excused
    }

    fn build_cl_csr_map(&self, rec: &CLCommitRecord) -> BTreeMap<u32, (u64, &'static str)> {
        let mut map = BTreeMap::new();
        let mideleg = self
            .tb
            .iew()
            .csr_file
            .borrow()
            .read(0, self.tid, CSR_MIDELEG);

        for cw in &rec.csr_writes {
            if cw.csr_num == MISCREG_PRV_KEY || is_counter_csr(cw.csr_num) {
                continue; // M1 / M2
            }
            map.insert(cw.csr_num, (cw.value, cw.source));
            // P19 R-A: fold-idiom alias views
            match cw.csr_num {
                CSR_MSTATUS => {
                    map.entry(CSR_SSTATUS)
                        .or_insert((sstatus_read_view(cw.value), "alias_view"));
                }
                CSR_MIE => {
                    map.entry(CSR_SIE)
                        .or_insert((cw.value & 0x222 & mideleg, "alias_view"));
                }
                CSR_MIP => {
                    map.entry(CSR_SIP)
                        .or_insert((cw.value & 0x222 & mideleg, "alias_view"));
                }
                _ => {}
            }
        }

        // M3: 3-view FP status expansion from renamed fflags composite.
        if let Some(comp) = rec.fflags {
            let c = comp as u64;
            map.entry(CSR_FFLAGS)
                .or_insert((c & 0x1F, "entry_fflags"));
            map.entry(CSR_FRM)
                .or_insert(((c >> 5) & 0x7, "entry_fflags"));
            map.entry(CSR_FCSR)
                .or_insert((c & 0xFF, "entry_fflags"));
        }
        map
    }

    fn compare_record(&mut self, rec: &CLCommitRecord, sev: &SailCommitEvent) {
        // (4) PC / encoding / priv
        if norm_pa(rec.pc) != norm_pa(sev.pc) {
            self.push_mismatch(
                rec.pc,
                "pc",
                format!("{:#x}", rec.pc),
                format!("{:#x}", sev.pc),
                "PC divergence after NOP absorption",
            );
        }

        let no_encoding = (rec.trapped && rec.insn_len == 0) || (sev.trapped && sev.insn_len == 0);
        if self.cfg.strict_insn && !no_encoding && sev.insn != 0 {
            if rec.insn_len != sev.insn_len {
                self.push_mismatch(
                    rec.pc,
                    "insn_len",
                    rec.insn_len.to_string(),
                    sev.insn_len.to_string(),
                    "instruction length mismatch",
                );
            } else if rec.encoding != mask_encoding(sev.insn, sev.insn_len) {
                self.push_mismatch(
                    rec.pc,
                    "encoding",
                    format!("{:#x}", rec.encoding),
                    format!("{:#x}", mask_encoding(sev.insn, sev.insn_len)),
                    "masked instruction encoding mismatch (D1)",
                );
            }
        }

        if self.cfg.strict_priv && rec.priv_level != sev.priv_level {
            self.push_mismatch(
                rec.pc,
                "priv",
                rec.priv_level.to_string(),
                sev.priv_level.to_string(),
                "pre-retire privilege mismatch (M2)",
            );
        }

        // (5) D8 trap composite
        if rec.trapped != sev.trapped {
            self.push_mismatch(
                rec.pc,
                "trapped",
                rec.trapped.to_string(),
                sev.trapped.to_string(),
                "one side trapped and the other did not (D8)",
            );
        } else if rec.trapped {
            self.traps_compared += 1;
            for (fname, cv, sv) in [
                ("trap.cause", rec.cause, sev.cause),
                ("trap.tval", rec.tval, sev.tval),
                ("trap.tval2", rec.tval2, sev.tval2),
                ("trap.tinst", rec.tinst, sev.tinst),
            ] {
                if cv != sv {
                    self.push_mismatch(
                        rec.pc,
                        fname,
                        format!("{cv:#x}"),
                        format!("{sv:#x}"),
                        "trap composite field mismatch (D8)",
                    );
                }
            }
            if !rec.reg_writes.is_empty() {
                self.push_mismatch(
                    rec.pc,
                    "trap.dest-writes",
                    format!("{:?}", rec.reg_writes),
                    "none expected (D8)",
                    "faulting instruction published register writes",
                );
            }
            if let Some(ff) = rec.fflags {
                self.push_mismatch(
                    rec.pc,
                    "trap.fflags-write",
                    format!("{ff:#x}"),
                    "none expected (D8)",
                    "faulting instruction published fflags",
                );
            }
        }

        // (6) Int + FP register writes (raw 64-bit, D1/D10)
        let mut cl_regs: BTreeMap<(usize, u32), u64> = BTreeMap::new();
        for w in &rec.reg_writes {
            if w.reg_class == REG_CLASS_INT && w.arch_num == 0 {
                if w.value != 0 {
                    self.push_mismatch(
                        rec.pc,
                        "x0-write",
                        format!("{:#x}", w.value),
                        "0x0",
                        "CL wrote nonzero value to x0 (M5)",
                    );
                }
                continue;
            }
            if w.reg_class == REG_CLASS_INT || w.reg_class == REG_CLASS_FLOAT {
                cl_regs.insert((w.reg_class, w.arch_num), w.value);
            }
        }

        let mut sail_regs: BTreeMap<(usize, u32), u64> = BTreeMap::new();
        for w in &sev.reg_writes {
            let cls = w.kind as usize;
            if cls == REG_CLASS_INT && w.reg == 0 {
                continue;
            }
            if cls == REG_CLASS_INT || cls == REG_CLASS_FLOAT {
                sail_regs.insert((cls, w.reg), w.val);
            }
        }

        let excused = self.m14_excused_gprs(rec, &cl_regs);
        let mut all_keys: BTreeSet<(usize, u32)> = BTreeSet::new();
        all_keys.extend(cl_regs.keys().copied());
        all_keys.extend(sail_regs.keys().copied());

        for (cls, num) in all_keys {
            let name = format!("{}{num}", if cls == REG_CLASS_INT { 'x' } else { 'f' });
            match (cl_regs.get(&(cls, num)), sail_regs.get(&(cls, num))) {
                (Some(&cv), None) => {
                    self.push_mismatch(
                        rec.pc,
                        name,
                        format!("{cv:#018x}"),
                        "NOT WRITTEN by Sail",
                        "CL wrote register Sail did not",
                    );
                }
                (None, Some(&sv)) => {
                    self.push_mismatch(
                        rec.pc,
                        name,
                        "NOT WRITTEN by Nova",
                        format!("{sv:#018x}"),
                        "Sail wrote register Nova did not",
                    );
                }
                (Some(&cv), Some(&sv)) if cv != sv => {
                    if cls == REG_CLASS_INT && excused.contains(&num) {
                        self.m14_excused += 1;
                    } else {
                        self.push_mismatch(
                            rec.pc,
                            name,
                            format!("{cv:#018x}"),
                            format!("{sv:#018x}"),
                            "raw 64-bit register write mismatch (D1/D10)",
                        );
                    }
                }
                _ => {}
            }
            if cls == REG_CLASS_INT {
                self.int_writes_compared += 1;
            } else {
                self.fp_writes_compared += 1;
            }
        }

        // (6v) 128-bit vector register write comparison (v0..v31)
        {
            let mut cl_vecs: BTreeMap<u32, u128> = BTreeMap::new();
            for w in &rec.reg_writes {
                if w.reg_class == REG_CLASS_VEC {
                    cl_vecs.insert(w.arch_num, w.vec_value);
                }
            }
            let mut sail_vecs: BTreeMap<u32, u128> = BTreeMap::new();
            for w in &sev.reg_writes {
                if w.kind as usize == REG_CLASS_VEC {
                    sail_vecs.insert(w.reg, w.vec_val);
                }
            }
            let mut all_v: BTreeSet<u32> = BTreeSet::new();
            all_v.extend(cl_vecs.keys().copied());
            all_v.extend(sail_vecs.keys().copied());
            for vnum in all_v {
                self.vec_writes_compared += 1;
                let name = format!("v{vnum}");
                match (cl_vecs.get(&vnum), sail_vecs.get(&vnum)) {
                    (Some(&cv), None) => {
                        if self.golden.read_vreg(vnum) == Some(cv) {
                            // Architecturally unchanged old_vd write (e.g. vl == 0 reduction).
                        } else {
                            self.push_mismatch(
                                rec.pc,
                                name,
                                format!("{cv:#034x}"),
                                "NOT WRITTEN by Sail",
                                "CL wrote vector register Sail did not",
                            );
                        }
                    }
                    (None, Some(&sv)) => {
                        self.push_mismatch(
                            rec.pc,
                            name,
                            "NOT WRITTEN by Nova",
                            format!("{sv:#034x}"),
                            "Sail wrote vector register Nova did not",
                        );
                    }
                    (Some(&cv), Some(&sv)) if cv != sv => {
                        self.push_mismatch(
                            rec.pc,
                            name,
                            format!("{cv:#034x}"),
                            format!("{sv:#034x}"),
                            "128-bit vector register write mismatch",
                        );
                    }
                    _ => {}
                }
            }
        }

        // (6a) D19 SC verdict tracking
        if rec.is_sc {
            if let Some(cl_rd) = rec.reg_writes.iter().find(|w| w.reg_class == REG_CLASS_INT) {
                if let Some(&sv) = sail_regs.get(&(REG_CLASS_INT, cl_rd.arch_num)) {
                    self.sc_compared += 1;
                    if (cl_rd.value == 0) == (sv == 0) {
                        self.sc_agree += 1;
                    } else {
                        self.sc_mismatch += 1;
                    }
                }
            }
        }

        // (7) D9 CSR writes + M1/M2/M3/P19/M11
        if self.cfg.strict_csr {
            let cl_csrs = self.build_cl_csr_map(rec);
            let mut sail_csrs: BTreeMap<u32, u64> = BTreeMap::new();
            for cw in &sev.csr_writes {
                if cw.csr_num == MISCREG_PRV_KEY || is_counter_csr(cw.csr_num) {
                    continue;
                }
                sail_csrs.insert(cw.csr_num, cw.val);
            }

            let mut all_csrs: BTreeSet<u32> = BTreeSet::new();
            all_csrs.extend(cl_csrs.keys().copied());
            all_csrs.extend(sail_csrs.keys().copied());

            for num in all_csrs {
                self.csr_entries_compared += 1;
                let cv = cl_csrs.get(&num).copied();
                let sv = sail_csrs.get(&num).copied();
                let derived_view = matches!(cv, Some((_, "entry_fflags" | "alias_view")));

                match (cv, sv) {
                    (Some((cval, src)), Some(sval)) => {
                        let s_norm = if derived_view {
                            view_value(num, sval)
                        } else {
                            sval
                        };
                        if cval != s_norm {
                            self.push_mismatch(
                                rec.pc,
                                format!("csr{num:03x}"),
                                format!("{cval:#x}"),
                                format!("{s_norm:#x}"),
                                format!("CL source={src} (D9)"),
                            );
                        }
                    }
                    (Some((cval, _)), None) if derived_view => {
                        if num == CSR_FCSR {
                            continue; // M3: 0x003 is if-logged
                        }
                        if let Some(cur_s) = self.golden.read_csr(num) {
                            let s_norm = view_value(num, cur_s);
                            if cval != s_norm {
                                self.push_mismatch(
                                    rec.pc,
                                    format!("csr{num:03x}(resulting-state)"),
                                    format!("{cval:#x}"),
                                    format!("{s_norm:#x}"),
                                    "M3/P19: derived view disagreed with Sail committed CSR",
                                );
                            }
                        }
                    }
                    (Some((cval, src)), None) => {
                        // M11 one-sided write settlement
                        let c_state = self.tb.iew().csr_file.borrow().read(0, self.tid, num);
                        if let Some(s_state) = self.golden.read_csr(num) {
                            if c_state == s_state {
                                self.m11_excused += 1;
                            } else {
                                self.push_mismatch(
                                    rec.pc,
                                    format!("csr{num:03x}"),
                                    format!("wrote {cval:#x} (src={src}), committed={c_state:#x}"),
                                    format!("no write, committed={s_state:#x}"),
                                    "M11: one-sided CSR write with diverging committed state",
                                );
                            }
                        }
                    }
                    (None, Some(sval)) => {
                        let c_state = self.tb.iew().csr_file.borrow().read(0, self.tid, num);
                        // Platform CLINT timer bit MTIP (bit 7 = 0x80) is driven in Sail
                        // but absent in Nova's bare-metal TB; mask it when settling mip.
                        let mip_match = num == CSR_MIP && (c_state & !0x80u64) == (sval & !0x80u64);
                        if c_state == sval || mip_match {
                            self.m11_excused += 1;
                        } else {
                            self.push_mismatch(
                                rec.pc,
                                format!("csr{num:03x}"),
                                format!("no write, committed={c_state:#x}"),
                                format!("wrote {sval:#x}"),
                                "M11: Sail wrote CSR with diverging Nova committed state",
                            );
                        }
                    }
                    (None, None) => {}
                }
            }
        }
    }

    fn on_commit(&mut self, rec: &CLCommitRecord) {
        for w in &rec.reg_writes {
            if w.reg_class == REG_CLASS_VEC {
                self.pending_vec_writes.insert(w.arch_num, w.vec_value);
            }
        }
        if !rec.is_last_uop {
            return;
        }
        let mut merged_rec = rec.clone();
        if !self.pending_vec_writes.is_empty() {
            merged_rec.reg_writes.retain(|w| w.reg_class != REG_CLASS_VEC);
            for (&arch_num, &vec_value) in &self.pending_vec_writes {
                merged_rec.reg_writes.push(CLRegWrite {
                    reg_class: REG_CLASS_VEC,
                    arch_num,
                    value: vec_value as u64,
                    vec_value,
                });
            }
            self.pending_vec_writes.clear();
        }
        let rec = &merged_rec;
        // (3) Step Sail with D11/D12 true-NOP absorption.
        let mut sev_opt = self.golden.step_one();
        let mut absorbed = 0usize;
        while let Some(ref sev) = sev_opt {
            self.sail_steps += 1;
            if norm_pa(sev.pc) == norm_pa(rec.pc) {
                break;
            }
            if absorbed < self.cfg.max_absorb && self.is_nop_like(sev) {
                self.record_sail_mem_writes(sev);
                self.nop_absorbed += 1;
                absorbed += 1;
                sev_opt = self.golden.step_one();
                continue;
            }
            break;
        }

        match sev_opt {
            Some(sev) => {
                self.record_sail_mem_writes(&sev);
                self.compare_record(rec, &sev);
                self.compared_steps += 1;
            }
            None => {
                // OOO Store Queue drains `tohost` after ROB commit, so several post-`tohost`
                // spin-loop instructions (`j write_tohost`) may retire while the store drains.
                // Allow up to `term_bound` post-EOF commits before flagging `sail-eof`.
                self.post_eof_commits += 1;
                if !self.tb.halted()
                    && !self.cfg.stop_at_sail_eof
                    && self.post_eof_commits > self.cfg.term_bound
                {
                    self.push_mismatch(
                        rec.pc,
                        "sail-eof",
                        format!("retired pc={:#x}", rec.pc),
                        "EOF",
                        "Sail trace ended before Nova retired this instruction",
                    );
                }
            }
        }
    }

    pub fn run(mut self) -> SailCosimResult {
        let mut prev_seq = self
            .tb
            .control()
            .commit
            .borrow()
            .state_last_committed_seqnum[self.tid].probe_value();
        let mut prev_cmt_status = self.tb.control().commit.borrow().state_commit_status[self.tid];
        let max_cycles = self.tb.max_cycles().max(1);

        while !self.tb.halted() && self.cur_cycle < max_cycles {
            // (1) Pre-tick full-window ROB snapshot (zero new interfaces).
            let pre_window = capture_retire_window(self.tb, self.tid);

            self.tb.sim_tick();
            self.cur_cycle += 1;

            // Drain any D-Cache store writebacks emitted on this tick.
            self.drain_cl_stores();

            let (now_seq, now_cmt_status) = {
                let cmt = self.tb.control().commit.borrow();
                (
                    cmt.state_last_committed_seqnum[self.tid].probe_value(),
                    cmt.state_commit_status[self.tid],
                )
            };

            let mut retired_any = false;

            // Normal multi-wide batch retirements in ascending seqnum order.
            if now_seq > prev_seq {
                let mut refreshed: Vec<CLCommitRecord> = Vec::new();
                {
                    let prf_ref = self.tb.iew().prf.borrow();
                    for (&sn, snap) in &pre_window {
                        if sn > prev_seq && sn <= now_seq && !snap.is_squashed {
                            let mut rec = build_cl_commit_record(snap, false);
                            rec.reg_writes.clear();
                            for &(reg_class, arch_num, pr) in &snap.phys_dest_regs {
                                let raw = prf_ref.read_reg(0, pr);
                                rec.reg_writes.push(CLRegWrite {
                                    reg_class,
                                    arch_num,
                                    value: raw as u64,
                                    vec_value: raw,
                                });
                            }
                            refreshed.push(rec);
                        }
                    }
                }
                for rec in &refreshed {
                    self.on_commit(rec);
                    retired_any = true;
                }
                prev_seq = now_seq;
            }

            // Precise head trap, return-from-trap, or asynchronous interrupt transition.
            if prev_cmt_status != COMMIT_STATUS_TRAP_PENDING
                && now_cmt_status == COMMIT_STATUS_TRAP_PENDING
            {
                if let Some((_, head_snap)) = pre_window.iter().next() {
                    let is_trap = if head_snap.fault_valid {
                        head_snap.fault_code != 0
                    } else {
                        true
                    };
                    let mut rec = build_cl_commit_record(head_snap, is_trap);
                    if !head_snap.fault_valid {
                        rec.reg_writes.clear();
                        rec.csr_writes.clear();
                    }
                    if rec.csr_writes.is_empty() {
                        let tu = self.tb.control().commit.borrow().state_trap_updates[self.tid];
                        for k in 0..TRAP_WRITE_KEYS.len() {
                            if tu.present[k] {
                                let cnum = TRAP_WRITE_KEYS[k];
                                if !head_snap.fault_valid && (cnum == 0x342 || cnum == 0x142) {
                                    rec.cause = tu.values[k];
                                }
                                rec.csr_writes.push(CLCsrWrite {
                                    csr_num: cnum,
                                    value: tu.values[k],
                                    source: "commit_trap_update",
                                });
                            }
                        }
                    }
                    self.on_commit(&rec);
                    retired_any = true;
                } else {
                    // Asynchronous interrupt taken while ROB is empty (e.g. immediately after a
                    // serialize_after CSR write that enabled interrupts).
                    let (epc, tu) = {
                        let cmt = self.tb.control().commit.borrow();
                        (cmt.state_pc[self.tid], cmt.state_trap_updates[self.tid])
                    };
                    let priv_level = (self.tb.iew().csr_file.borrow().read(0, self.tid, MISCREG_PRV_KEY) & 0x3) as u8;
                    let mut cause = 0u64;
                    let mut csr_writes = Vec::new();
                    for k in 0..TRAP_WRITE_KEYS.len() {
                        if tu.present[k] {
                            let cnum = TRAP_WRITE_KEYS[k];
                            if cnum == 0x342 || cnum == 0x142 {
                                cause = tu.values[k];
                            }
                            csr_writes.push(CLCsrWrite {
                                csr_num: cnum,
                                value: tu.values[k],
                                source: "commit_trap_update",
                            });
                        }
                    }
                    let rec = CLCommitRecord {
                        seqnum: prev_seq.into(),
                        pc: epc,
                        inst_word: 0,
                        encoding: 0,
                        insn_len: 4,
                        priv_level,
                        trapped: true,
                        cause,
                        tval: 0,
                        tval2: 0,
                        tinst: 0,
                        is_sc: false,
                        is_last_uop: true,
                        reg_writes: Vec::new(),
                        csr_writes,
                        fflags: None,
                    };
                    self.on_commit(&rec);
                    retired_any = true;
                }
            }
            prev_cmt_status = now_cmt_status;

            self.match_stores(retired_any, false);
            if self.cfg.stop_at_sail_eof && self.golden.is_halted() {
                break;
            }
            if self.mismatches.len() >= self.cfg.max_report {
                break;
            }
        }

        // Termination: drain remaining Sail steps within term_bound & match final stores.
        if self.tb.halted() && self.mismatches.len() < self.cfg.max_report {
            let mut extra = 0usize;
            while !self.golden.is_halted() && extra < self.cfg.term_bound {
                if let Some(ev) = self.golden.step_one() {
                    self.sail_steps += 1;
                    self.record_sail_mem_writes(&ev);
                    extra += 1;
                } else {
                    break;
                }
            }
            if !self.golden.is_halted() {
                self.push_mismatch(
                    0,
                    "termination",
                    format!("halted exit={:?}", self.tb.exit_code()),
                    format!("still running after {} extra steps", self.cfg.term_bound),
                    "Sail did not halt within term_bound after Nova halted",
                );
            }
            self.match_stores(true, true);
            if self.cfg.strict_mem_writes && self.sail_lane_pos < self.sail_lanes.len() {
                let rem = self.sail_lanes.len() - self.sail_lane_pos;
                let first = &self.sail_lanes[self.sail_lane_pos];
                self.push_mismatch(
                    0,
                    "store-stream: unconsumed Sail lanes at halt",
                    "0 remaining",
                    format!("{rem} remaining (first pa={:#x} byte={:#04x})", first.pa, first.byte),
                    "unmatched Sail store bytes after Nova halted",
                );
            }
            if self.cfg.strict_mem_writes && self.cl_lane_pos < self.cl_lanes.len() {
                let rem = self.cl_lanes.len() - self.cl_lane_pos;
                let first = &self.cl_lanes[self.cl_lane_pos];
                self.push_mismatch(
                    0,
                    "store-stream: unconsumed Nova lanes at halt",
                    format!("{rem} remaining (first pa={:#x} byte={:#04x})", first.pa, first.byte),
                    "0 remaining",
                    "extra Nova store bytes after halt",
                );
            }
        }

        let verdict = if !self.mismatches.is_empty() {
            CosimVerdict::Mismatch
        } else if self.tb.halted() || self.compared_steps == self.events_loaded {
            CosimVerdict::Green
        } else {
            CosimVerdict::Error
        };

        let mut report = String::new();
        let _ = writeln!(
            report,
            "nova sail-cosim: verdict={verdict:?} commits={} sail_steps={} nop_absorbed={} traps={} int={} fp={} vec={} csr={} lanes={} sc={}/{}/{} m11={} m14={} mismatches={}",
            self.compared_steps,
            self.sail_steps,
            self.nop_absorbed,
            self.traps_compared,
            self.int_writes_compared,
            self.fp_writes_compared,
            self.vec_writes_compared,
            self.csr_entries_compared,
            self.lanes_matched,
            self.sc_compared,
            self.sc_agree,
            self.sc_mismatch,
            self.m11_excused,
            self.m14_excused,
            self.mismatches.len(),
        );
        for (i, m) in self.mismatches.iter().enumerate() {
            let _ = writeln!(
                report,
                "  [{}] step={} cyc={} pc={:#x} field={} nova={} sail={} ({})",
                i + 1,
                m.step_index,
                m.cycle,
                m.pc,
                m.field,
                m.nova_val,
                m.sail_val,
                m.note
            );
        }

        SailCosimResult {
            verdict,
            events_loaded: self.events_loaded,
            compared_steps: self.compared_steps,
            sail_steps: self.sail_steps,
            nop_absorbed: self.nop_absorbed,
            traps_compared: self.traps_compared,
            int_writes_compared: self.int_writes_compared,
            fp_writes_compared: self.fp_writes_compared,
            vec_writes_compared: self.vec_writes_compared,
            csr_entries_compared: self.csr_entries_compared,
            lanes_matched: self.lanes_matched,
            sc_compared: self.sc_compared,
            sc_agree: self.sc_agree,
            sc_mismatch: self.sc_mismatch,
            m11_excused: self.m11_excused,
            m14_excused: self.m14_excused,
            halted: self.tb.halted(),
            exit_code: self.tb.exit_code(),
            mismatches: self.mismatches,
            report,
        }
    }
}

/// Run Nova's `O3CoreBareMetalTb` in lockstep against pre-recorded or
/// freshly captured upstream Sail commit events.
pub fn run_cosim_with_sail_events<T: CosimTestbench>(
    tb: &mut T,
    cfg: &SailCosimConfig,
    events: &[SailCommitEvent],
) -> SailCosimResult {
    let mut golden = TraceSailGolden::new(events.to_vec());
    CosimDriver::new(tb, &mut golden, cfg, events.len()).run()
}

pub fn run_elf_cosim_with_sail(
    elf_path: &Path,
    tb_cfg: BareMetalConfig,
    sail_cfg: &SailCosimConfig,
) -> Result<SailCosimResult, String> {
    run_elf_cosim_with_sail_mode(elf_path, tb_cfg, sail_cfg, BpuMode::OneCycleGshare)
}

pub fn run_elf_cosim_with_sail_mode(
    elf_path: &Path,
    mut tb_cfg: BareMetalConfig,
    sail_cfg: &SailCosimConfig,
    bpu_mode: BpuMode,
) -> Result<SailCosimResult, String> {
    tb_cfg.pma_check = true;
    let mut eff_cfg = sail_cfg.clone();
    if !eff_cfg.extra_args.iter().any(|arg| arg == "--inst-limit") && tb_cfg.max_cycles > 0 {
        let limit = tb_cfg.max_cycles.saturating_mul(4).max(100_000);
        eff_cfg.extra_args.push("--inst-limit".to_string());
        eff_cfg.extra_args.push(limit.to_string());
    }
    let (events, trap_loop_aborted) = if let Some(ref trace_path) = eff_cfg.trace_output {
        if trace_path.exists() {
            (
                load_sail_trace(trace_path).map_err(|e| format!("failed to load trace: {e}"))?,
                false,
            )
        } else {
            run_upstream_sail_trace_with_meta(&eff_cfg, elf_path, trace_path)?
        }
    } else {
        let tmp_trace = std::env::temp_dir().join(format!(
            "nova_sail-cosim_{}.jsonl",
            std::process::id()
        ));
        let res = run_upstream_sail_trace_with_meta(&eff_cfg, elf_path, &tmp_trace);
        let _ = std::fs::remove_file(&tmp_trace);
        res?
    };

    if trap_loop_aborted {
        eff_cfg.stop_at_sail_eof = true;
    }

    // Named modes pin every geometry parameter: the composed
    // default knob (MAX_FETCH_REQ_PER_CYCLE) must not change a
    // named mode's lanes, ICache geometry, pair, FTQ, or trace.
    match bpu_mode {
        BpuMode::OneCycleGshare => {
            let mut tb = O3CoreBareMetalTb::<false, 2, CPRED_GSHARE, CPRED_GSHARE, 1, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::OneCycleBimodal => {
            let mut tb = O3CoreBareMetalTb::<false, 2, CPRED_BIMODAL, CPRED_BIMODAL, 1, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2Gshare => {
            let mut tb = O3CoreBareMetalTb::<true, 2, CPRED_GSHARE, CPRED_GSHARE, 1, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2Bimodal => {
            let mut tb = O3CoreBareMetalTb::<true, 2, CPRED_BIMODAL, CPRED_BIMODAL, 1, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2Tage => {
            let mut tb = O3CoreBareMetalTb::<true, 4, CPRED_GSHARE, CPRED_TAGE, 1, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageSc => {
            let mut tb = O3CoreBareMetalTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 1, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageDual => {
            let mut tb = O3CoreBareMetalTb::<true, 4, CPRED_GSHARE, CPRED_TAGE, 2, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScDual => {
            let mut tb = O3CoreBareMetalTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TagePaired => {
            let mut tb = O3CoreBareMetalTb::<true, 4, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScPaired => {
            let mut tb = O3CoreBareMetalTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScPaired4 => {
            let mut tb = O3CoreBareMetalTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, false, 4>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScTrace => {
            let mut tb = O3CoreBareMetalTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, true, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScTrace4 => {
            let mut tb = O3CoreBareMetalTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, true, 16, true, 4>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
    }
}


/// Run Nova's `O3CoreCachehierTb` (41-component `O3Cpu`) in lockstep against
/// upstream RISC-V Sail.
pub fn run_elf_cachehier_cosim_with_sail(
    elf_path: &Path,
    tb_cfg: CacheHierConfig,
    sail_cfg: &SailCosimConfig,
) -> Result<SailCosimResult, String> {
    run_elf_cachehier_cosim_with_sail_mode(elf_path, tb_cfg, sail_cfg, BpuMode::OneCycleGshare)
}

pub fn run_elf_cachehier_cosim_with_sail_mode(
    elf_path: &Path,
    mut tb_cfg: CacheHierConfig,
    sail_cfg: &SailCosimConfig,
    bpu_mode: BpuMode,
) -> Result<SailCosimResult, String> {
    tb_cfg.pma_check = true;
    let mut eff_cfg = sail_cfg.clone();
    if !eff_cfg.extra_args.iter().any(|arg| arg == "--inst-limit") && tb_cfg.max_cycles > 0 {
        let limit = tb_cfg.max_cycles.saturating_mul(4).max(100_000);
        eff_cfg.extra_args.push("--inst-limit".to_string());
        eff_cfg.extra_args.push(limit.to_string());
    }
    let (events, trap_loop_aborted) = if let Some(ref trace_path) = eff_cfg.trace_output {
        if trace_path.exists() {
            (
                load_sail_trace(trace_path).map_err(|e| format!("failed to load trace: {e}"))?,
                false,
            )
        } else {
            run_upstream_sail_trace_with_meta(&eff_cfg, elf_path, trace_path)?
        }
    } else {
        let tmp_trace = std::env::temp_dir().join(format!(
            "nova_sail-cosim_cachehier_{}.jsonl",
            std::process::id()
        ));
        let res = run_upstream_sail_trace_with_meta(&eff_cfg, elf_path, &tmp_trace);
        let _ = std::fs::remove_file(&tmp_trace);
        res?
    };

    if trap_loop_aborted {
        eff_cfg.stop_at_sail_eof = true;
    }

    match bpu_mode {
        BpuMode::OneCycleGshare => {
            let mut tb = O3CoreCachehierTb::<false, 2, CPRED_GSHARE, CPRED_GSHARE, 1, 4, 36, 1, 8, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::OneCycleBimodal => {
            let mut tb = O3CoreCachehierTb::<false, 2, CPRED_BIMODAL, CPRED_BIMODAL, 1, 4, 36, 1, 8, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2Gshare => {
            let mut tb = O3CoreCachehierTb::<true, 2, CPRED_GSHARE, CPRED_GSHARE, 1, 4, 36, 1, 8, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2Bimodal => {
            let mut tb = O3CoreCachehierTb::<true, 2, CPRED_BIMODAL, CPRED_BIMODAL, 1, 4, 36, 1, 8, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2Tage => {
            let mut tb = O3CoreCachehierTb::<true, 4, CPRED_GSHARE, CPRED_TAGE, 1, 4, 36, 1, 8, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageSc => {
            let mut tb = O3CoreCachehierTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 1, 4, 36, 1, 8, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageDual => {
            let mut tb = O3CoreCachehierTb::<true, 4, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScDual => {
            let mut tb = O3CoreCachehierTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, false, 8, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TagePaired => {
            let mut tb = O3CoreCachehierTb::<true, 4, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScPaired => {
            let mut tb = O3CoreCachehierTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, false, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScPaired4 => {
            let mut tb = O3CoreCachehierTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, false, 4>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScTrace => {
            let mut tb = O3CoreCachehierTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, true, 8>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
        BpuMode::L2TageScTrace4 => {
            let mut tb = O3CoreCachehierTb::<true, 5, CPRED_GSHARE, CPRED_TAGE, 2, 8, 40, 4, 2, true, 16, true, 4>::new_configured(tb_cfg);
            tb.load_elf(elf_path)?;
            Ok(run_cosim_with_sail_events(&mut tb, &eff_cfg, &events))
        }
    }
}
