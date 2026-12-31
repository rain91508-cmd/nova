//! `O3CoreCachehierTb` — Cache-hierarchy testbench for `O3Cpu`, ported from
//! PyMTL3 `o3_testbench/o3_core_cachehier_tb_cl.py`.
//!
//! Wraps the composed `O3Cpu` (`O3Core` [35] + `ICacheV2CL` + `MMUCL` +
//! `L1DCacheCL` + `PL2CacheCL` + `CacheCtrlCL` + `O3CpuBridgeCL` +
//! async-fault recorder) with a host-side backing-memory responder.
//! ICache fills and MMU walker PTE reads / Svadu A/D CAS writes are
//! PL2-served inside `O3Cpu`; the sole external memory interface
//! is the CHI wire on `cpu.snoop_port`, answered by the host
//! home responder below (demand fill, writeback and NC all cross
//! TXREQ; the legacy `pl2.pl2_mem_req` port is unbound):
//! - 4 KiB lazily-allocated sparse paged memory (`pages: HashMap<u64, Box<[u8; 4096]>>`)
//! - Zero-dependency ELF64 (`EM_RISCV`, `PT_LOAD`) loader with BSS zero-fill
//! - Out-of-band per-byte-lane freshness composition (`d_fresh_line` /
//!   `d_fresh_word`): `RAM -> PL2::peek_fresh -> L1D::peek_line`, now a
//!   host readout only (no longer serving fills or walker reads)
//! - FIFO latency-modeled CHI home responder (`PYO3_PL2_MEM_LAT`,
//!   default 10, min 1): CompData/DBID/Comp responses delayed by
//!   the modeled latency, write data applied on arrival, link
//!   credits returned on every channel. PMA intent comes from
//!   the opcode (ReadUnique/write forms are store-intent,
//!   ReadClean is read-intent); fetch execute permission is
//!   MMU-enforced, as fetch and data ReadClean are one wire form
//! - `PYO3_IC_MEM_LAT` / `ic_mem_latency` retained as a no-op config
//!   knob: fetch fill latency is PL2 service + `pl2_mem_latency`
//! - Zero-perturbation `Sim::tap` on `lsq.dcache_store_pa_req` for magic
//!   `exit_addr` halt detection and Sail lockstep co-simulation store stream
//! - `CacheCtrlCL` command injection surface (`cache_ctrl_send`) and release
//!   counter readout (`dcache_release_count`)
//! - Architectural register readout, cycle counter, and `.fst` trace support.

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use crate::cl::bac_v2::BACV2;
use crate::cl::bpred_unit_v2::CPRED_GSHARE;
use crate::cl::cache_ctrl::CacheCtrlCL;
use crate::cl::o3_cpu::{O3Cpu, SnoopPortCL};
use crate::cl::params::{
    CACHE_BLK_SIZE, FTQ_ENTRIES, ICACHE_BANK_SETS, ICACHE_NUM_BANKS, ICACHE_RESP_DEPTH,
    ICACHE_TWB_SIZE, MAX_FETCH_REQ_PER_CYCLE, PAIR_ENABLE_DEFAULT, TRACE_ENABLE_DEFAULT,
};
use crate::cl::pl2_chi::ChiReqOp;
use crate::cl::pl2_flit::{ChiDatOp, ChiRspOp, DatFlit, ReqFlit, RespErr, RspFlit};
use crate::cl::types::{
    CacheCtrlCmd, CacheLineBytes, MMUADResp, MMUADWrite, StoreToDCacheReq, CACHE_LINE_ZERO,
    REG_CLASS_INT,
};
use crate::tb::bare_metal_tb::{parse_elf64, DEFAULT_EXIT_ADDR};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};

const PAGE_SIZE: usize = 4096;
const DEFAULT_IC_MEM_LATENCY: usize = 10;
const DEFAULT_PL2_MEM_LATENCY: usize = 10;

/// Pure Ratchet CL boundary capture sink on the composed
/// CPU's sole external memory interface (the CHI wire port).
/// Latches each cycle's TX flits and RX credit pulses at
/// `#[commit]` into `#[state]` arrays so `O3CoreCachehierTb`
/// can answer as the CHI home node with configurable latency
/// and zero combinational cycles.
#[cl_component]
pub struct CacheHierMemAgentCL {
    #[state(default = [[0; 2]; 8])]
    pub st_tx_reqs: [[u64; 2]; 8],
    #[state(default = 0)]
    pub st_tx_req_len: usize,
    #[state(default = [0; 8])]
    pub st_tx_rsps: [u64; 8],
    #[state(default = 0)]
    pub st_tx_rsp_len: usize,
    #[state(default = [[0; 6]; 8])]
    pub st_tx_dats: [[u64; 6]; 8],
    #[state(default = 0)]
    pub st_tx_dat_len: usize,
    #[state(default = 0)]
    pub st_credit_snp: u8,
    #[state(default = 0)]
    pub st_credit_rsp: u8,
    #[state(default = 0)]
    pub st_credit_dat: u8,

    #[pending]
    q_tx_req: PendingBatch<[u64; 2], 8>,
    #[pending]
    q_tx_rsp: PendingBatch<u64, 8>,
    #[pending]
    q_tx_dat: PendingBatch<[u64; 6], 8>,
    #[pending]
    q_credit_snp: PendingBatch<u8, 8>,
    #[pending]
    q_credit_rsp: PendingBatch<u8, 8>,
    #[pending]
    q_credit_dat: PendingBatch<u8, 8>,
}

impl CacheHierMemAgentCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl CacheHierMemAgentCL {
    #[callee]
    pub fn tx_req_in(&mut self, words: [u64; 2]) {
        self.q_tx_req.push(words);
    }
    #[callee]
    pub fn tx_rsp_in(&mut self, word: u64) {
        self.q_tx_rsp.push(word);
    }
    #[callee]
    pub fn tx_dat_in(&mut self, words: [u64; 6]) {
        self.q_tx_dat.push(words);
    }
    #[callee]
    pub fn credit_snp_in(&mut self, pulses: u8) {
        self.q_credit_snp.push(pulses);
    }
    #[callee]
    pub fn credit_rsp_in(&mut self, pulses: u8) {
        self.q_credit_rsp.push(pulses);
    }
    #[callee]
    pub fn credit_dat_in(&mut self, pulses: u8) {
        self.q_credit_dat.push(pulses);
    }

    #[commit]
    pub fn commit(&mut self) {
        self.st_tx_req_len = 0;
        for words in self.q_tx_req.drain() {
            if self.st_tx_req_len < 8 {
                self.st_tx_reqs[self.st_tx_req_len] = words;
                self.st_tx_req_len = self.st_tx_req_len.wrapping_add(1);
            }
        }
        self.st_tx_rsp_len = 0;
        for word in self.q_tx_rsp.drain() {
            if self.st_tx_rsp_len < 8 {
                self.st_tx_rsps[self.st_tx_rsp_len] = word;
                self.st_tx_rsp_len = self.st_tx_rsp_len.wrapping_add(1);
            }
        }
        self.st_tx_dat_len = 0;
        for words in self.q_tx_dat.drain() {
            if self.st_tx_dat_len < 8 {
                self.st_tx_dats[self.st_tx_dat_len] = words;
                self.st_tx_dat_len = self.st_tx_dat_len.wrapping_add(1);
            }
        }
        self.st_credit_snp = 0;
        for pulses in self.q_credit_snp.drain() {
            self.st_credit_snp = self.st_credit_snp.saturating_add(pulses);
        }
        self.st_credit_rsp = 0;
        for pulses in self.q_credit_rsp.drain() {
            self.st_credit_rsp = self.st_credit_rsp.saturating_add(pulses);
        }
        self.st_credit_dat = 0;
        for pulses in self.q_credit_dat.drain() {
            self.st_credit_dat = self.st_credit_dat.saturating_add(pulses);
        }
    }
}

/// One host-side write transaction awaiting its TXDAT phase.
struct HostPendWrite {
    txn_id: u16,
    addr: u64,
    op: ChiReqOp,
    excl: bool,
    beat_mask: u8,
    beats_seen: u8,
    error: bool,
    exok: bool,
}

/// Configuration for `O3CoreCachehierTb`.
#[derive(Clone, Debug)]
pub struct CacheHierConfig {
    pub exit_addr: u64,
    pub ic_mem_latency: usize,
    pub pl2_mem_latency: usize,
    pub max_cycles: u64,
    pub initial_pc: Option<u64>,
    pub trap_latency: usize,
    pub ipred_enabled: bool,
    pub pma_check: bool,
    /// Responder-side PMA only (MMU check stays off): models a
    /// platform memory fault behind a permitting translation,
    /// the async-fault path (PL2 spec 3.9).
    pub mem_pma_check: bool,
    pub sched_seed: u64,
}

impl CacheHierConfig {
    fn env_latency(var: &str, default: usize) -> usize {
        std::env::var(var)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(default)
            .max(1)
    }

    pub fn from_env() -> Self {
        Self {
            ic_mem_latency: Self::env_latency("PYO3_IC_MEM_LAT", DEFAULT_IC_MEM_LATENCY),
            pl2_mem_latency: Self::env_latency("PYO3_PL2_MEM_LAT", DEFAULT_PL2_MEM_LATENCY),
            ..Default::default()
        }
    }
}

impl Default for CacheHierConfig {
    fn default() -> Self {
        Self {
            exit_addr: DEFAULT_EXIT_ADDR,
            ic_mem_latency: DEFAULT_IC_MEM_LATENCY,
            pl2_mem_latency: DEFAULT_PL2_MEM_LATENCY,
            max_cycles: 1_000_000,
            initial_pc: None,
            trap_latency: 1,
            ipred_enabled: false,
            pma_check: false,
            mem_pma_check: false,
            sched_seed: 42,
        }
    }
}

/// Upstream Sail default PMA region check (`config/config.json.in`):
/// - ROM:  [0x0000_1000, 0x0000_2000) R
/// - MMIO: [0x0200_0000, 0x1200_0000) RW
/// - RAM:  [0x8000_0000, 0x1_0000_0000) RWX
fn pma_allows(pa: u64, size: u64, is_fetch: bool, is_store: bool) -> bool {
    let len = size.max(1);
    let end = match pa.checked_add(len) {
        Some(e) => e,
        None => return false,
    };
    if pa >= 0x8000_0000 && end <= 0x1_0000_0000 {
        return true;
    }
    if !is_fetch && pa >= 0x0200_0000 && end <= 0x1200_0000 {
        return true;
    }
    if !is_fetch && !is_store && pa >= 0x1000 && end <= 0x2000 {
        return true;
    }
    false
}

/// Full cache-hierarchy testbench wrapping the composed `O3Cpu`
/// (`O3Core` + `ICacheV2CL` + `MMUCL` + `L1DCacheCL` + `PL2CacheCL` +
/// `CacheCtrlCL` + `O3CpuBridgeCL` + recorder) + `CacheHierMemAgentCL`.
pub struct O3CoreCachehierTb<
    const L2_ENABLE: bool = false,
    const LATENCY: usize = 2,
    const L1_CPRED: u8 = CPRED_GSHARE,
    const L2_CPRED: u8 = CPRED_GSHARE,
    const LANES: usize = MAX_FETCH_REQ_PER_CYCLE,
    const IC_TWB: usize = ICACHE_TWB_SIZE,
    const IC_RESP: usize = ICACHE_RESP_DEPTH,
    const IC_BANKS: usize = ICACHE_NUM_BANKS,
    const IC_BANK_SETS: usize = ICACHE_BANK_SETS,
    const PAIR_ENABLE: bool = PAIR_ENABLE_DEFAULT,
    const FTQ_N: usize = FTQ_ENTRIES,
    const TRACE_ENABLE: bool = TRACE_ENABLE_DEFAULT,
    const ORD_DECODE_W: usize = { crate::cl::params::MAX_WIDTH },
> {
    pub sim: Sim,
    pub cpu: O3Cpu<1, 32, 16, 16, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, true, LANES, IC_TWB, IC_RESP, IC_BANKS, IC_BANK_SETS, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>,
    pub mem_agent: CompHandle<CacheHierMemAgentCL>,
    pub cfg: CacheHierConfig,

    pages: HashMap<u64, Box<[u8; PAGE_SIZE]>>,
    loaded_ranges: Vec<(u64, u64)>,

    pub halted: bool,
    pub exit_code: Option<u64>,
    pub elf_entry: u64,
    pub cycles: u64,
    pub last_store_reqs: Vec<StoreToDCacheReq>,
    pub last_ptw_writes: Vec<(u64, u64)>,
    pc_seeded: bool,

    // External callers into O3Cpu.
    call_set_pc: Caller<(usize, u64), ()>,
    call_cache_ctrl_cmd: Caller<CacheCtrlCmd, ()>,
    // CHI home drive into the wire port.
    call_chi_config: Caller<(u16, u16, u8), ()>,
    call_chi_link: Caller<bool, ()>,
    call_rx_rsp: Caller<u64, ()>,
    call_rx_dat: Caller<[u64; 6], ()>,
    call_tx_req_credit: Caller<u8, ()>,

    // Zero-perturbation tap on LSQ -> L1D store stream.
    store_tap: TapReceiver<StoreToDCacheReq, ()>,
    // Taps on the MMU -> PL2 A/D CAS request/response pair, used to
    // preserve `last_ptw_writes` (successful CAS only) for cosim.
    ad_write_tap: TapReceiver<MMUADWrite, ()>,
    ad_resp_tap: TapReceiver<MMUADResp, ()>,
    pending_ad_writes: Vec<(usize, u64, u64)>,

    // CHI home state: link stage (0 config, 1 activate, 2 up),
    // latency-modeled RX queues (flit, ready_cycle), granted RX
    // credits, TXREQ credit returns owed, write data phases.
    chi_stage: u8,
    rx_rsp_q: VecDeque<(u64, u64)>,
    rx_dat_q: VecDeque<([u64; 6], u64)>,
    rsp_credit: u8,
    dat_credit: u8,
    tx_req_credit_owed: u8,
    host_pend_writes: HashMap<u16, HostPendWrite>,
    next_dbid: u16,
    // System reservation monitor (PL2 spec 6.3): one reservation
    // (addr, size) stands for the single outstanding NC LR the
    // LSQ allows per hart. An exclusive read registers it and is
    // granted; an exclusive write succeeds (and is performed)
    // only on an exact reservation match; any other write
    // overlapping the reservation revokes it.
    excl_reservation: Option<(u64, u8)>,
    pending_cctrl_cmds: VecDeque<CacheCtrlCmd>,
}

impl O3CoreCachehierTb {
    pub fn new(cfg: CacheHierConfig) -> Self {
        Self::new_configured(cfg)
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
    > O3CoreCachehierTb<L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, IC_TWB, IC_RESP, IC_BANKS, IC_BANK_SETS, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>
{
    pub fn new_configured(mut cfg: CacheHierConfig) -> Self {
        type CcT = CacheCtrlCL<8, CACHE_BLK_SIZE>;

        cfg.ic_mem_latency = cfg.ic_mem_latency.max(1);
        cfg.pl2_mem_latency = cfg.pl2_mem_latency.max(1);

        let mut sim = Sim::new();
        sim.set_sched_seed(cfg.sched_seed);

        let cpu: O3Cpu<1, 32, 16, 16, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, true, LANES, IC_TWB, IC_RESP, IC_BANKS, IC_BANK_SETS, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W> =
            O3Cpu::build(&mut sim, "tb_cpu", cfg.trap_latency, cfg.ipred_enabled);
        cpu.mmu.borrow_mut().pma_check_en = cfg.pma_check;
        let mem_agent = sim.add_named("tb_mem_agent", CacheHierMemAgentCL::construct());

        // Bind the wire port's TX channels and credit pulses to
        // the capture agent (rebinds the default wire sink); the
        // legacy PL2 memory port stays unbound.
        {
            let mut sp = cpu.snoop_port.borrow_mut();
            bind(
                &mut sp.tx_req_out,
                &mem_agent,
                CacheHierMemAgentCL::tx_req_in_ref(),
            );
            bind(
                &mut sp.tx_rsp_out,
                &mem_agent,
                CacheHierMemAgentCL::tx_rsp_in_ref(),
            );
            bind(
                &mut sp.tx_dat_out,
                &mem_agent,
                CacheHierMemAgentCL::tx_dat_in_ref(),
            );
            bind(
                &mut sp.rx_snp_credit_out,
                &mem_agent,
                CacheHierMemAgentCL::credit_snp_in_ref(),
            );
            bind(
                &mut sp.rx_rsp_credit_out,
                &mem_agent,
                CacheHierMemAgentCL::credit_rsp_in_ref(),
            );
            bind(
                &mut sp.rx_dat_credit_out,
                &mem_agent,
                CacheHierMemAgentCL::credit_dat_in_ref(),
            );
        }

        // Bind external callers into O3Cpu.
        let mut call_set_pc: Caller<(usize, u64), ()> = Caller::unbound();
        let mut call_cache_ctrl_cmd: Caller<CacheCtrlCmd, ()> = Caller::unbound();
        let mut call_chi_config: Caller<(u16, u16, u8), ()> = Caller::unbound();
        let mut call_chi_link: Caller<bool, ()> = Caller::unbound();
        let mut call_rx_rsp: Caller<u64, ()> = Caller::unbound();
        let mut call_rx_dat: Caller<[u64; 6], ()> = Caller::unbound();
        let mut call_tx_req_credit: Caller<u8, ()> = Caller::unbound();

        bind(
            &mut call_set_pc,
            &cpu.core.frontend.bac,
            BACV2::<1, PAIR_ENABLE, TRACE_ENABLE>::set_pc_ref(),
        );
        bind(
            &mut call_cache_ctrl_cmd,
            &cpu.cache_ctrl,
            CcT::cache_ctrl_cmd_ref(),
        );
        bind(
            &mut call_chi_config,
            &cpu.snoop_port,
            SnoopPortCL::chi_config_in_ref(),
        );
        bind(
            &mut call_chi_link,
            &cpu.snoop_port,
            SnoopPortCL::chi_link_cmd_in_ref(),
        );
        bind(
            &mut call_rx_rsp,
            &cpu.snoop_port,
            SnoopPortCL::rx_rsp_in_ref(),
        );
        bind(
            &mut call_rx_dat,
            &cpu.snoop_port,
            SnoopPortCL::rx_dat_in_ref(),
        );
        bind(
            &mut call_tx_req_credit,
            &cpu.snoop_port,
            SnoopPortCL::tx_req_credit_in_ref(),
        );

        sim.declare_external(&call_set_pc);
        sim.declare_external(&call_cache_ctrl_cmd);
        sim.declare_external(&call_chi_config);
        sim.declare_external(&call_chi_link);
        sim.declare_external(&call_rx_rsp);
        sim.declare_external(&call_rx_dat);
        sim.declare_external(&call_tx_req_credit);

        // Tap LSQ -> L1D store stream for exit_addr detection & Sail cosim.
        let store_tap = {
            let lsq = cpu.core.iew.lsq.borrow();
            sim.tap(&lsq.dcache_store_pa_req, "lsq_dcache_store_pa_req")
        };
        let ad_write_tap = {
            let mmu = cpu.mmu.borrow();
            sim.tap(&mmu.mmu_pl2_ad_write, "mmu_pl2_ad_write")
        };
        let ad_resp_tap = {
            let pl2 = cpu.pl2.borrow();
            sim.tap(&pl2.mmu_pl2_ad_resp, "mmu_pl2_ad_resp")
        };

        sim.elaborate()
            .expect("elaborate O3CoreCachehierTb (composed O3Cpu + CacheHierMemAgentCL)");

        Self {
            sim,
            cpu,
            mem_agent,
            cfg,
            pages: HashMap::new(),
            loaded_ranges: Vec::new(),
            halted: false,
            exit_code: None,
            elf_entry: 0,
            cycles: 0,
            last_store_reqs: Vec::new(),
            last_ptw_writes: Vec::new(),
            pc_seeded: false,
            call_set_pc,
            call_cache_ctrl_cmd,
            call_chi_config,
            call_chi_link,
            call_rx_rsp,
            call_rx_dat,
            call_tx_req_credit,
            store_tap,
            ad_write_tap,
            ad_resp_tap,
            pending_ad_writes: Vec::new(),
            chi_stage: 0,
            rx_rsp_q: VecDeque::new(),
            rx_dat_q: VecDeque::new(),
            rsp_credit: 0,
            dat_credit: 0,
            tx_req_credit_owed: 0,
            host_pend_writes: HashMap::new(),
            next_dbid: 0x40,
            excl_reservation: None,
            pending_cctrl_cmds: VecDeque::new(),
        }
    }

    // ------------------------------------------------------------------
    // Paged sparse memory (4 KiB pages, lazy allocation)
    // ------------------------------------------------------------------

    fn get_page_mut(&mut self, page_num: u64) -> &mut [u8; PAGE_SIZE] {
        self.pages
            .entry(page_num)
            .or_insert_with(|| Box::new([0u8; PAGE_SIZE]))
    }

    #[inline]
    pub fn norm_addr(addr: u64) -> u64 {
        addr & 0xFFFF_FFFF
    }

    pub fn mem_read_byte(&self, addr: u64) -> u8 {
        let a = Self::norm_addr(addr);
        self.pages
            .get(&(a >> 12))
            .map(|pg| pg[(a & 0xFFF) as usize])
            .unwrap_or(0)
    }

    pub fn mem_read(&mut self, addr: u64, size: usize) -> u64 {
        let mut out = 0u64;
        let len = size.min(8);
        for i in 0..len {
            let a = Self::norm_addr(addr.wrapping_add(i as u64));
            let byte = self.mem_read_byte(a);
            out |= (byte as u64) << (i * 8);
        }
        out
    }

    pub fn mem_read_bytes(&self, addr: u64, len: usize) -> CacheLineBytes {
        let mut out = CACHE_LINE_ZERO;
        let n = len.min(CACHE_BLK_SIZE);
        for i in 0..n {
            out[i] = self.mem_read_byte(addr.wrapping_add(i as u64));
        }
        out
    }

    pub fn mem_write(&mut self, addr: u64, size: usize, data: u64) {
        let base = Self::norm_addr(addr);
        for i in 0..size {
            let a = base.wrapping_add(i as u64);
            let byte = if i < 8 {
                ((data >> (i * 8)) & 0xFF) as u8
            } else {
                0
            };
            let page = self.get_page_mut(a >> 12);
            page[(a & 0xFFF) as usize] = byte;
        }
    }

    pub fn mem_write_bytes(&mut self, addr: u64, bytes: &[u8]) {
        let base = Self::norm_addr(addr);
        for (i, &b) in bytes.iter().enumerate() {
            let a = base.wrapping_add(i as u64);
            let page = self.get_page_mut(a >> 12);
            page[(a & 0xFFF) as usize] = b;
        }
    }

    pub fn load_segment(&mut self, vaddr: u64, data: &[u8], memsz: Option<usize>) {
        let total = memsz.unwrap_or(data.len()).max(data.len());
        let base = Self::norm_addr(vaddr);
        for (i, &b) in data.iter().enumerate() {
            let a = base.wrapping_add(i as u64);
            let page = self.get_page_mut(a >> 12);
            page[(a & 0xFFF) as usize] = b;
        }
        for i in data.len()..total {
            let a = base.wrapping_add(i as u64);
            let page = self.get_page_mut(a >> 12);
            page[(a & 0xFFF) as usize] = 0;
        }
        if total > 0 {
            self.loaded_ranges
                .push((base, base.wrapping_add(total as u64)));
        }
    }

    pub fn is_addr_loaded(&self, addr: u64) -> bool {
        if self.loaded_ranges.is_empty() && self.pages.is_empty() {
            return true;
        }
        let na = Self::norm_addr(addr);
        if self.pages.contains_key(&(na >> 12)) {
            return true;
        }
        if self
            .loaded_ranges
            .iter()
            .any(|&(lo, hi)| na >= lo && na < hi)
        {
            return true;
        }
        let la = na & !(CACHE_BLK_SIZE as u64 - 1);
        self.cpu.l1d.borrow().peek_line(la).is_some()
            || self.cpu.pl2.borrow().peek_fresh(la).is_some()
    }

    // ------------------------------------------------------------------
    // Out-of-band per-byte-lane freshness composition (host readout
    // only; fills/walker reads are PL2-served inside O3Cpu):
    //   RAM -> PL2::peek_fresh -> L1D::peek_line
    // ------------------------------------------------------------------

    pub fn d_fresh_line(&self, line_addr: u64) -> CacheLineBytes {
        let la = line_addr & !(CACHE_BLK_SIZE as u64 - 1);
        let mut line = self.mem_read_bytes(Self::norm_addr(la), CACHE_BLK_SIZE);

        // PL2 overlay (oldest cache layer: wb_buf -> arrays -> STORE MSHR waiters -> held_store).
        if let Some((pl2_data, pl2_cover)) = self.cpu.pl2.borrow().peek_fresh(la) {
            for i in 0..CACHE_BLK_SIZE {
                if ((pl2_cover >> i) & 1) != 0 {
                    line[i] = pl2_data[i];
                }
            }
        }

        // L1D overlay (arrays -> sbuf -> held_store).
        if let Some((l1d_data, l1d_cover)) = self.cpu.l1d.borrow().peek_line(la) {
            for i in 0..CACHE_BLK_SIZE {
                if ((l1d_cover >> i) & 1) != 0 {
                    line[i] = l1d_data[i];
                }
            }
        }

        // Bridge tap-queue store overlay (FIFO-youngest: core-accepted, not yet at L1D).
        {
            let br = self.cpu.bridge.borrow();
            let qlen = br.st_st_req.len();
            for k in 0..br.st_st_req_count {
                let st = br.st_st_req[(br.st_st_req_head + k) % qlen];
                if st.cbo_type >= 1 && st.cbo_type <= 3 {
                    continue;
                }
                let st_pa = Self::norm_addr(st.phys_addr);
                if (st_pa & !(CACHE_BLK_SIZE as u64 - 1)) != la {
                    continue;
                }
                if st.cbo_type == 4 {
                    line = CACHE_LINE_ZERO;
                } else if st.use_bank_map {
                    for n in 0..16usize {
                        if st.bank_map[n].present {
                            let off = n + 16 * (st.bank_map[n].bankaddr as usize);
                            if off < CACHE_BLK_SIZE {
                                line[off] = st.beat_data[n];
                            }
                        }
                    }
                } else {
                    let off = (st_pa & (CACHE_BLK_SIZE as u64 - 1)) as usize;
                    let sz = (st.size as usize).min(8);
                    for i in 0..sz {
                        if off + i < CACHE_BLK_SIZE {
                            line[off + i] = ((st.data >> (i * 8)) & 0xFF) as u8;
                        }
                    }
                }
            }
        }

        line
    }

    pub fn d_fresh_word(&self, paddr: u64) -> u64 {
        let pa = Self::norm_addr(paddr) & !0x7u64;
        let la = pa & !(CACHE_BLK_SIZE as u64 - 1);
        let off = (pa - la) as usize;
        let line = self.d_fresh_line(la);
        u64::from_le_bytes(line[off..off + 8].try_into().unwrap())
    }

    // ------------------------------------------------------------------
    // ELF64 loader
    // ------------------------------------------------------------------

    pub fn load_elf_bytes(&mut self, bytes: &[u8]) -> Result<u64, String> {
        let (entry, segs) = parse_elf64(bytes)?;
        for (vaddr, data, memsz) in segs {
            self.load_segment(vaddr, data, Some(memsz));
        }
        self.elf_entry = entry;
        if self.cfg.initial_pc.is_none() {
            self.cfg.initial_pc = Some(entry);
        }
        Ok(entry)
    }

    pub fn load_elf<P: AsRef<Path>>(&mut self, elf_path: P) -> Result<u64, String> {
        let bytes = std::fs::read(elf_path.as_ref())
            .map_err(|e| format!("failed to read ELF {:?}: {e}", elf_path.as_ref()))?;
        self.load_elf_bytes(&bytes)
    }

    // ------------------------------------------------------------------
    // Reset & per-cycle simulation driver
    // ------------------------------------------------------------------

    pub fn sim_reset(&mut self) {
        self.sim.tick_reset();
        self.halted = false;
        self.exit_code = None;
        self.cycles = 0;
        self.pc_seeded = false;
        self.last_store_reqs.clear();
        self.last_ptw_writes.clear();
        let _ = self.store_tap.drain();
        let _ = self.ad_write_tap.drain();
        let _ = self.ad_resp_tap.drain();
        self.pending_ad_writes.clear();
        self.chi_stage = 0;
        self.rx_rsp_q.clear();
        self.rx_dat_q.clear();
        self.rsp_credit = 0;
        self.dat_credit = 0;
        self.tx_req_credit_owed = 0;
        self.host_pend_writes.clear();
        self.next_dbid = 0x40;
        self.excl_reservation = None;
        self.pending_cctrl_cmds.clear();
    }

    /// Enqueue one `CacheCtrlCmd` to be driven into `CacheCtrlCL::cache_ctrl_cmd`
    /// on the next cycle where the intake is ready.
    pub fn cache_ctrl_send(&mut self, cmd: CacheCtrlCmd) -> bool {
        self.pending_cctrl_cmds.push_back(cmd);
        true
    }

    pub fn dcache_release_count(&self) -> u64 {
        self.cpu.bridge.borrow().state_release_count.get()
    }

    pub fn sim_tick(&mut self) {
        let now = self.cycles;
        self.last_ptw_writes.clear();

        // 1. Gather responses due on this cycle.
        let seed_pc = if !self.pc_seeded {
            self.pc_seeded = true;
            Some(self.cfg.initial_pc.unwrap_or(self.elf_entry))
        } else {
            None
        };

        // CHI home drive: configure, activate, then one RX
        // flit per channel per cycle within granted credits,
        // plus TXREQ credit returns.
        let chi_config = if self.chi_stage == 0 && self.call_chi_config.rdy() {
            self.chi_stage = 1;
            self.rsp_credit = 8;
            self.dat_credit = 8;
            Some((1u16, 0u16, 8u8))
        } else {
            None
        };
        let chi_link = if self.chi_stage == 1 && self.call_chi_link.rdy() {
            self.chi_stage = 2;
            Some(true)
        } else {
            None
        };
        let due_rsp: Option<u64> = match self.rx_rsp_q.front() {
            Some(&(_, ready_cyc))
                if ready_cyc <= now && self.rsp_credit > 0 && self.call_rx_rsp.rdy() =>
            {
                self.rsp_credit -= 1;
                self.rx_rsp_q.pop_front().map(|(w, _)| w)
            }
            _ => None,
        };
        let due_dat: Option<[u64; 6]> = match self.rx_dat_q.front() {
            Some(&(_, ready_cyc))
                if ready_cyc <= now && self.dat_credit > 0 && self.call_rx_dat.rdy() =>
            {
                self.dat_credit -= 1;
                self.rx_dat_q.pop_front().map(|(w, _)| w)
            }
            _ => None,
        };
        let due_req_credit = if self.tx_req_credit_owed > 0 && self.call_tx_req_credit.rdy() {
            let n = self.tx_req_credit_owed;
            self.tx_req_credit_owed = 0;
            Some(n)
        } else {
            None
        };

        let due_cctrl = if self.call_cache_ctrl_cmd.rdy() {
            self.pending_cctrl_cmds.pop_front()
        } else {
            None
        };

        // 2. Step the Sim and fire external callers.
        let set_pc_c = self.call_set_pc.clone();
        let cctrl_c = self.call_cache_ctrl_cmd.clone();
        let config_c = self.call_chi_config.clone();
        let link_c = self.call_chi_link.clone();
        let rsp_c = self.call_rx_rsp.clone();
        let dat_c = self.call_rx_dat.clone();
        let credit_c = self.call_tx_req_credit.clone();

        self.sim.tick_with(|| {
            if let Some(pc) = seed_pc {
                set_pc_c.call((0, pc));
            }
            if let Some(cfg) = chi_config {
                config_c.call(cfg);
            }
            if let Some(up) = chi_link {
                link_c.call(up);
            }
            if let Some(w) = due_rsp {
                rsp_c.call(w);
            }
            if let Some(w) = due_dat {
                dat_c.call(w);
            }
            if let Some(n) = due_req_credit {
                credit_c.call(n);
            }
            if let Some(cmd) = due_cctrl {
                if cctrl_c.rdy() {
                    cctrl_c.call(cmd);
                }
            }
        });

        // 3. Drain tapped LSQ -> L1D store stream for magic exit_addr & Sail cosim.
        self.last_store_reqs.clear();
        let exit_norm = Self::norm_addr(self.cfg.exit_addr);
        for ev in self.store_tap.drain() {
            let req = ev.args;
            let pa = Self::norm_addr(req.phys_addr);
            if pa == exit_norm {
                self.exit_code = Some(req.data);
                self.halted = true;
            }
            self.last_store_reqs.push(req);
        }

        // 3b. Pair tapped A/D CAS requests with PL2 responses by id;
        // only a successful CAS is recorded for cosim.
        for ev in self.ad_write_tap.drain() {
            let req = ev.args;
            self.pending_ad_writes
                .push((req.id, Self::norm_addr(req.paddr), req.new_pte));
        }
        for ev in self.ad_resp_tap.drain() {
            let resp = ev.args;
            if let Some(pos) = self
                .pending_ad_writes
                .iter()
                .position(|&(id, _, _)| id == resp.id)
            {
                let (_, pa, new_pte) = self.pending_ad_writes.remove(pos);
                if resp.success {
                    self.last_ptw_writes.push((pa, new_pte));
                }
            }
        }

        // 4. Drain TX flits and credit pulses latched by the agent.
        let (tx_reqs, tx_req_len, tx_rsp_len, tx_dats, tx_dat_len, credit_rsp, credit_dat) = {
            let ag = self.mem_agent.borrow();
            (
                ag.st_tx_reqs,
                ag.st_tx_req_len,
                ag.st_tx_rsp_len,
                ag.st_tx_dats,
                ag.st_tx_dat_len,
                ag.st_credit_rsp,
                ag.st_credit_dat,
            )
        };
        self.rsp_credit = self.rsp_credit.saturating_add(credit_rsp).min(8);
        self.dat_credit = self.dat_credit.saturating_add(credit_dat).min(8);

        let next_cyc = now + 1;
        let ready = next_cyc + (self.cfg.pl2_mem_latency.saturating_sub(1)) as u64;

        // TXRSP/TXDAT arrivals return one TX credit each via
        // LCrdReturn on the matching RX channel.
        for _ in 0..tx_rsp_len {
            let w = RspFlit::lcrd_return(0, 1).encode().unwrap_or(0);
            self.rx_rsp_q.push_back((w, next_cyc));
        }
        for _ in 0..tx_dat_len {
            let w = DatFlit::lcrd_return(0, 1).encode().unwrap_or([0; 6]);
            self.rx_dat_q.push_back((w, next_cyc));
        }

        // TXREQ transactions, in arrival order (writebacks land
        // at memory before subsequent refills read it).
        for words in &tx_reqs[..tx_req_len] {
            self.tx_req_credit_owed = self.tx_req_credit_owed.saturating_add(1);
            self.host_on_req(*words, ready);
        }
        // Write data phases apply on arrival; Comp follows at
        // the modeled latency.
        for words in &tx_dats[..tx_dat_len] {
            self.host_on_write_data(*words, ready);
        }

        self.cycles = next_cyc;
    }

    fn host_rsp(
        &mut self,
        op: ChiRspOp,
        txn_id: u16,
        resp: u8,
        err: RespErr,
        dbid: u16,
        ready: u64,
    ) {
        let w = RspFlit {
            qos: 0,
            tgt_node: 1,
            src_node: 0,
            txn_id,
            op,
            resp,
            resp_err: err,
            dbid,
            pcrd_type: 0,
        }
        .encode()
        .unwrap_or(0);
        self.rx_rsp_q.push_back((w, ready));
    }

    fn host_dat_beat(
        &mut self,
        txn_id: u16,
        resp: u8,
        err: RespErr,
        beat: usize,
        line: &CacheLineBytes,
        ready: u64,
    ) {
        let mut data = [0u64; 4];
        for wi in 0..4 {
            let off = beat * 32 + wi * 8;
            data[wi] = u64::from_le_bytes(line[off..off + 8].try_into().unwrap());
        }
        let w = DatFlit {
            qos: 0,
            tgt_node: 1,
            src_node: 0,
            txn_id,
            op: ChiDatOp::CompData,
            resp,
            resp_err: err,
            dbid: 0x20,
            data_id: if beat == 0 { 0b00 } else { 0b10 },
            be: u32::MAX,
            data,
        }
        .encode()
        .unwrap_or([0; 6]);
        self.rx_dat_q.push_back((w, ready));
    }

    /// Answer one TXREQ as the CHI home node. PMA intent is
    /// the opcode: ReadUnique and the write/permission forms
    /// need write permission (a store merge-fill to ROM faults
    /// as store_merge_fill, PL2 spec 3.9), ReadClean and
    /// ReadNoSnp need read. Fetch execute permission is
    /// MMU-enforced (`pma_check_en`); fetch and data ReadClean
    /// are the same wire form, so the responder cannot fault
    /// fetch alone.
    fn host_on_req(&mut self, words: [u64; 2], ready: u64) {
        let Ok(flit) = ReqFlit::decode(words) else {
            return;
        };
        let Some(op) = flit.op() else {
            return;
        };
        let pa = Self::norm_addr(flit.addr);
        let size = (1usize << flit.size).min(CACHE_BLK_SIZE);
        let is_store = matches!(
            op,
            ChiReqOp::ReadUnique
                | ChiReqOp::CleanUnique
                | ChiReqOp::MakeUnique
                | ChiReqOp::WriteBackFull
                | ChiReqOp::WriteCleanFull
                | ChiReqOp::WriteNoSnpFull
                | ChiReqOp::WriteNoSnpPtl
        );
        let pma_error = (self.cfg.pma_check || self.cfg.mem_pma_check)
            && !pma_allows(pa, size as u64, false, is_store);
        match op {
            ChiReqOp::ReadClean | ChiReqOp::ReadUnique => {
                let line = self.mem_read_bytes(pa & !63, CACHE_BLK_SIZE);
                let (resp, err) = if pma_error {
                    (0, RespErr::DataError)
                } else {
                    (0b010, RespErr::Ok)
                };
                for beat in 0..2 {
                    self.host_dat_beat(flit.txn_id, resp, err, beat, &line, ready);
                }
            }
            ChiReqOp::ReadNoSnp => {
                let line = self.mem_read_bytes(pa & !63, CACHE_BLK_SIZE);
                let exok = flit.excl && !pma_error;
                if exok {
                    self.excl_reservation = Some((pa, size as u8));
                }
                let err = if pma_error {
                    RespErr::DataError
                } else if exok {
                    RespErr::ExOk
                } else {
                    RespErr::Ok
                };
                let off = (pa & 63) as usize;
                for beat in 0..2 {
                    if off < (beat + 1) * 32 && off + size > beat * 32 {
                        self.host_dat_beat(flit.txn_id, 0, err, beat, &line, ready);
                    }
                }
            }
            ChiReqOp::WriteBackFull
            | ChiReqOp::WriteCleanFull
            | ChiReqOp::WriteNoSnpFull
            | ChiReqOp::WriteNoSnpPtl => {
                let dbid = self.next_dbid;
                self.next_dbid = self.next_dbid.wrapping_add(1);
                let exok = if flit.excl {
                    let ok = self.excl_reservation == Some((pa, size as u8));
                    self.excl_reservation = None;
                    ok
                } else {
                    if let Some((ra, rs)) = self.excl_reservation {
                        if pa < ra + rs as u64 && ra < pa + size as u64 {
                            self.excl_reservation = None;
                        }
                    }
                    false
                };
                let off = (pa & 63) as usize;
                let mut beat_mask = 0u8;
                if off < 32 {
                    beat_mask |= 0b01;
                }
                if off + size > 32 {
                    beat_mask |= 0b10;
                }
                if op == ChiReqOp::WriteBackFull || op == ChiReqOp::WriteCleanFull {
                    beat_mask = 0b11;
                }
                self.host_pend_writes.insert(
                    dbid,
                    HostPendWrite {
                        txn_id: flit.txn_id,
                        addr: pa,
                        op,
                        excl: flit.excl,
                        beat_mask,
                        beats_seen: 0,
                        error: pma_error,
                        exok,
                    },
                );
                let rsp_op = if flit.order == 0b11 {
                    ChiRspOp::DBIDRespOrd
                } else {
                    ChiRspOp::DBIDResp
                };
                self.host_rsp(rsp_op, flit.txn_id, 0, RespErr::Ok, dbid, ready);
            }
            ChiReqOp::CleanUnique | ChiReqOp::MakeUnique => {
                let (resp, err) = if pma_error {
                    (0, RespErr::NonDataError)
                } else {
                    (0b010, RespErr::Ok)
                };
                self.host_rsp(ChiRspOp::Comp, flit.txn_id, resp, err, 0, ready);
            }
            ChiReqOp::CleanShared
            | ChiReqOp::CleanInvalid
            | ChiReqOp::MakeInvalid
            | ChiReqOp::Evict => {
                let resp = if op == ChiReqOp::CleanShared {
                    0b001
                } else {
                    0
                };
                self.host_rsp(ChiRspOp::Comp, flit.txn_id, resp, RespErr::Ok, 0, ready);
            }
            ChiReqOp::PCrdReturn => {}
        }
    }

    fn host_on_write_data(&mut self, words: [u64; 6], ready: u64) {
        let Ok(flit) = DatFlit::decode(words) else {
            return;
        };
        if flit.op != ChiDatOp::CopyBackWrData && flit.op != ChiDatOp::NonCopyBackWrData {
            return;
        }
        let beat = match flit.data_id {
            0b00 => 0usize,
            0b10 => 1usize,
            _ => return,
        };
        let Some(pend) = self.host_pend_writes.get_mut(&flit.txn_id) else {
            return;
        };
        let (addr, error, excl, exok) = (pend.addr, pend.error, pend.excl, pend.exok);
        if !error && (!excl || exok) {
            for lane in 0..32 {
                if flit.be & (1u32 << lane) != 0 {
                    let byte = (flit.data[lane / 8] >> ((lane % 8) * 8)) as u8;
                    let a = (addr & !63) + (beat * 32 + lane) as u64;
                    self.mem_write_bytes(a, &[byte]);
                }
            }
        }
        let pend = self.host_pend_writes.get_mut(&flit.txn_id).unwrap();
        pend.beats_seen |= 1u8 << beat;
        if pend.beats_seen == pend.beat_mask {
            let pend = self.host_pend_writes.remove(&flit.txn_id).unwrap();
            let resp = if pend.op == ChiReqOp::WriteCleanFull {
                0b010
            } else {
                0
            };
            let err = if pend.error {
                RespErr::NonDataError
            } else if pend.excl && pend.exok {
                RespErr::ExOk
            } else {
                RespErr::Ok
            };
            self.host_rsp(ChiRspOp::Comp, pend.txn_id, resp, err, flit.txn_id, ready);
        }
        let _ = CACHE_LINE_ZERO;
    }

    pub fn run_until_halt(&mut self) -> Result<u64, String> {
        for _ in 0..self.cfg.max_cycles {
            if self.halted {
                return Ok(self.exit_code.unwrap_or(0));
            }
            self.sim_tick();
        }
        Err(format!(
            "O3CoreCachehierTb did not halt within {} cycles (committed={}, pc={:#x})",
            self.cfg.max_cycles,
            self.committed_inst_count(),
            self.commit_pc(),
        ))
    }

    // ------------------------------------------------------------------
    // Architectural readout & tracing helpers
    // ------------------------------------------------------------------

    pub fn read_xreg(&self, arch_reg: usize) -> u64 {
        let phys =
            self.cpu.core.control.rename_map.borrow().state_arch_map[0][REG_CLASS_INT][arch_reg];
        self.cpu.core.iew.prf.borrow().read_reg(0, phys) as u64
    }

    pub fn committed_inst_count(&self) -> u64 {
        self.cpu
            .core
            .control
            .commit
            .borrow()
            .state_committed_inst_count[0]
    }

    pub fn commit_pc(&self) -> u64 {
        self.cpu.core.control.commit.borrow().state_pc[0]
    }

    pub fn trace_range(&mut self, start_cycle: u64, stop_cycle: u64) {
        self.sim.trace_range(start_cycle, stop_cycle);
    }

    pub fn trace_ranges_from_spec(&mut self, spec: &str) -> Result<(), String> {
        self.sim.trace_ranges_from_spec(spec)
    }

    pub fn trace_range_from_env(&mut self) -> Result<bool, String> {
        self.sim.trace_range_from_env()
    }

    pub fn trace_range_clear(&mut self) {
        self.sim.trace_range_clear();
    }

    pub fn trace_fst<P: AsRef<Path>>(&mut self, path: P) -> Result<(), String> {
        self.sim
            .trace_fst(path.as_ref())
            .map_err(|e| format!("trace_fst failed: {e:?}"))
    }

    pub fn trace_finish(&mut self) -> Result<(), String> {
        self.sim
            .trace_finish()
            .map_err(|e| format!("trace_finish failed: {e:?}"))
    }
}

/// Top-level `run_elf` convenience helper matching `o3_core_cachehier_tb_cl.py::run_elf`.
pub fn run_elf<P: AsRef<Path>>(elf_path: P, cfg: CacheHierConfig) -> Result<u64, String> {
    let mut tb = O3CoreCachehierTb::new(cfg);
    tb.load_elf(elf_path)?;
    tb.run_until_halt()
}
