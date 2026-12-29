//! `O3CoreCachehierTb` — Cache-hierarchy testbench for `O3Cpu`, ported from
//! PyMTL3 `o3_testbench/o3_core_cachehier_tb_cl.py`.
//!
//! Wraps the 41-component `O3Cpu` (`O3Core` [35] + `ICacheV2CL` + `MMUCL` +
//! `L1DCacheCL` + `PL2CacheCL` + `CacheCtrlCL` + `O3CpuBridgeCL`) with
//! host-side backing-memory responders:
//! - 4 KiB lazily-allocated sparse paged memory (`pages: HashMap<u64, Box<[u8; 4096]>>`)
//! - Zero-dependency ELF64 (`EM_RISCV`, `PT_LOAD`) loader with BSS zero-fill
//! - Out-of-band per-byte-lane freshness composition (`d_fresh_line` /
//!   `d_fresh_word`): `RAM -> PL2::peek_fresh -> L1D::peek_line`, used by both
//!   I-cache line fills (`icache.mem_req`) and MMU walker PTE reads / Svadu
//!   A/D CAS writes (`mmu.mmu_pl2_req`, `mmu.mmu_pl2_ad_write`)
//! - FIFO latency-modeled PL2 backing-memory responder (`pl2.pl2_mem_req`,
//!   `PYO3_PL2_MEM_LAT`, default 10, min 1) preserving writeback-before-refill
//!   ordering at memory while delaying only the response
//! - Configurable I-cache fill latency (`PYO3_IC_MEM_LAT`, default 10, min 1)
//! - Zero-perturbation `Sim::tap` on `lsq.dcache_store_pa_req` for magic
//!   `exit_addr` halt detection and Sail lockstep co-simulation store stream
//! - `CacheCtrlCL` command injection surface (`cache_ctrl_send`) and release
//!   counter readout (`dcache_release_count`)
//! - Architectural register readout, cycle counter, and `.fst` trace support.

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use crate::cl::bac_v2::BACV2;
use crate::cl::cache_ctrl::CacheCtrlCL;
use crate::cl::icache_v2::ICacheV2CL;
use crate::cl::mmu::MMUCL;
use crate::cl::bpred_unit_v2::CPRED_GSHARE;
use crate::cl::o3_cpu::O3Cpu;
use crate::cl::params::{CACHE_BLK_SIZE, DCACHE_READ_PORTS, L2_HIT_LAT};
use crate::cl::pl2_cache::PL2CacheCL;
use crate::cl::types::{
    CacheCtrlCmd, CacheLineBytes, ICacheMemReq, ICacheMemResp, MMUADResp, MMUADWrite, MMUPL2Req,
    MMUPL2Resp, PL2MemReq, PL2MemResp, StoreToDCacheReq, CACHE_LINE_ZERO, ICACHE_MEM_REQ_EMPTY,
    PL2_MEM_REQ_EMPTY, REG_CLASS_INT,
};
use crate::tb::bare_metal_tb::{parse_elf64, DEFAULT_EXIT_ADDR};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, CompHandle, PendingBatch, Sim, TapReceiver};

const PAGE_SIZE: usize = 4096;
const DEFAULT_IC_MEM_LATENCY: usize = 10;
const DEFAULT_PL2_MEM_LATENCY: usize = 10;

/// Pure Ratchet CL boundary capture sink attached to `O3Cpu`'s 4 external
/// backing-memory outbound ports. Latches each cycle's requests at `#[commit]`
/// into `#[state]` arrays so `O3CoreCachehierTb` can service them with
/// configurable latency and zero §5 combinational cycles.
#[cl_component]
pub struct CacheHierMemAgentCL {
    #[state(default = [ICACHE_MEM_REQ_EMPTY; 8])]
    pub st_ic_mem_reqs: [ICacheMemReq; 8],
    #[state(default = 0)]
    pub st_ic_mem_len: usize,

    #[state(default = [PL2_MEM_REQ_EMPTY; 8])]
    pub st_pl2_mem_reqs: [PL2MemReq; 8],
    #[state(default = 0)]
    pub st_pl2_mem_len: usize,

    #[state(default = [MMUPL2Req { paddr: 0, size: 8, id: 0 }; 8])]
    pub st_mmu_pl2_reqs: [MMUPL2Req; 8],
    #[state(default = 0)]
    pub st_mmu_pl2_len: usize,

    #[state(default = [MMUADWrite { paddr: 0, expected_pte: 0, new_pte: 0, id: 0 }; 8])]
    pub st_mmu_ad_writes: [MMUADWrite; 8],
    #[state(default = 0)]
    pub st_mmu_ad_len: usize,

    #[pending]
    q_ic_mem: PendingBatch<ICacheMemReq, 8>,
    #[pending]
    q_pl2_mem: PendingBatch<PL2MemReq, 8>,
    #[pending]
    q_mmu_pl2: PendingBatch<MMUPL2Req, 8>,
    #[pending]
    q_mmu_ad: PendingBatch<MMUADWrite, 8>,
}

impl CacheHierMemAgentCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl CacheHierMemAgentCL {
    #[callee]
    pub fn ic_mem_req(&mut self, r: ICacheMemReq) {
        if r.valid {
            self.q_ic_mem.push(r);
        }
    }

    #[callee]
    pub fn pl2_mem_req(&mut self, r: PL2MemReq) {
        self.q_pl2_mem.push(r);
    }

    #[callee]
    pub fn mmu_pl2_req(&mut self, r: MMUPL2Req) {
        self.q_mmu_pl2.push(r);
    }

    #[callee]
    pub fn mmu_pl2_ad_write(&mut self, r: MMUADWrite) {
        self.q_mmu_ad.push(r);
    }

    #[commit]
    pub fn commit(&mut self) {
        self.st_ic_mem_len = 0;
        for r in self.q_ic_mem.drain() {
            if self.st_ic_mem_len < 8 {
                self.st_ic_mem_reqs[self.st_ic_mem_len] = r;
                self.st_ic_mem_len = self.st_ic_mem_len.wrapping_add(1);
            }
        }
        self.st_pl2_mem_len = 0;
        for r in self.q_pl2_mem.drain() {
            if self.st_pl2_mem_len < 8 {
                self.st_pl2_mem_reqs[self.st_pl2_mem_len] = r;
                self.st_pl2_mem_len = self.st_pl2_mem_len.wrapping_add(1);
            }
        }
        self.st_mmu_pl2_len = 0;
        for r in self.q_mmu_pl2.drain() {
            if self.st_mmu_pl2_len < 8 {
                self.st_mmu_pl2_reqs[self.st_mmu_pl2_len] = r;
                self.st_mmu_pl2_len = self.st_mmu_pl2_len.wrapping_add(1);
            }
        }
        self.st_mmu_ad_len = 0;
        for r in self.q_mmu_ad.drain() {
            if self.st_mmu_ad_len < 8 {
                self.st_mmu_ad_writes[self.st_mmu_ad_len] = r;
                self.st_mmu_ad_len = self.st_mmu_ad_len.wrapping_add(1);
            }
        }
    }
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
            sched_seed: 42,
        }
    }
}

fn line_to_bits512(line: &CacheLineBytes) -> Bits<512> {
    let mut out = Bits::<512>::ZERO;
    for w in 0..8usize {
        let base = w * 8;
        let v = u64::from_le_bytes(line[base..base + 8].try_into().unwrap());
        out = out | (Bits::<512>::from_u64(v) << (w * 64));
    }
    out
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

/// Full cache-hierarchy testbench wrapping the 41-component `O3Cpu`
/// (`O3Core` + `ICacheV2CL` + `MMUCL` + `L1DCacheCL` + `PL2CacheCL` +
/// `CacheCtrlCL` + `O3CpuBridgeCL`) + `CacheHierMemAgentCL`.
pub struct O3CoreCachehierTb<
    const L2_ENABLE: bool = false,
    const LATENCY: usize = 2,
    const L1_CPRED: u8 = CPRED_GSHARE,
    const L2_CPRED: u8 = CPRED_GSHARE,
> {
    pub sim: Sim,
    pub cpu: O3Cpu<1, 32, 16, 16, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED>,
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
    call_ic_mem_resp: Caller<ICacheMemResp, ()>,
    call_pl2_mem_resp: Caller<PL2MemResp, ()>,
    call_mmu_pl2_resp: Caller<MMUPL2Resp, ()>,
    call_mmu_ad_resp: Caller<MMUADResp, ()>,
    call_cache_ctrl_cmd: Caller<CacheCtrlCmd, ()>,

    // Zero-perturbation tap on LSQ -> L1D store stream.
    store_tap: TapReceiver<StoreToDCacheReq, ()>,

    // Latency-modeled backing memory response queues: (resp, ready_cycle).
    ic_mem_resp_q: VecDeque<(ICacheMemResp, u64)>,
    pl2_mem_resp_q: VecDeque<(PL2MemResp, u64)>,
    // System reservation monitor (PL2 spec 6.3): the legacy memory
    // port carries no hart/monitor identity, so one reservation
    // (addr, size) stands for the single outstanding NC LR the LSQ
    // allows per hart. An exclusive read registers it and is
    // granted; an exclusive write succeeds (and is performed) only
    // on an exact reservation match; any other write overlapping
    // the reservation revokes it.
    excl_reservation: Option<(u64, u8)>,
    mmu_pl2_resp_q: VecDeque<MMUPL2Resp>,
    mmu_ad_resp_q: VecDeque<MMUADResp>,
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
    > O3CoreCachehierTb<L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED>
{
    pub fn new_configured(mut cfg: CacheHierConfig) -> Self {
        type IcT = ICacheV2CL<4, 2, CACHE_BLK_SIZE, 4, 8, 4, 36>;
        type MmuT = MMUCL<16, 16, 16, 16, 4, 2, 8, 16>;
        type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32>;
        type CcT = CacheCtrlCL<8, CACHE_BLK_SIZE>;

        cfg.ic_mem_latency = cfg.ic_mem_latency.max(1);
        cfg.pl2_mem_latency = cfg.pl2_mem_latency.max(1);

        let mut sim = Sim::new();
        sim.set_sched_seed(cfg.sched_seed);

        let cpu: O3Cpu<1, 32, 16, 16, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED> =
            O3Cpu::build(&mut sim, "tb_cpu", cfg.trap_latency, cfg.ipred_enabled);
        cpu.mmu.borrow_mut().pma_check_en = cfg.pma_check;
        let mem_agent = sim.add_named("tb_mem_agent", CacheHierMemAgentCL::construct());

        // Bind O3Cpu external memory request ports to CacheHierMemAgentCL.
        bind(
            &mut cpu.icache.borrow_mut().mem_req,
            &mem_agent,
            CacheHierMemAgentCL::ic_mem_req_ref(),
        );
        bind(
            &mut cpu.pl2.borrow_mut().pl2_mem_req,
            &mem_agent,
            CacheHierMemAgentCL::pl2_mem_req_ref(),
        );
        {
            let mut m = cpu.mmu.borrow_mut();
            bind(
                &mut m.mmu_pl2_req,
                &mem_agent,
                CacheHierMemAgentCL::mmu_pl2_req_ref(),
            );
            bind(
                &mut m.mmu_pl2_ad_write,
                &mem_agent,
                CacheHierMemAgentCL::mmu_pl2_ad_write_ref(),
            );
        }

        // Bind external callers into O3Cpu.
        let mut call_set_pc: Caller<(usize, u64), ()> = Caller::unbound();
        let mut call_ic_mem_resp: Caller<ICacheMemResp, ()> = Caller::unbound();
        let mut call_pl2_mem_resp: Caller<PL2MemResp, ()> = Caller::unbound();
        let mut call_mmu_pl2_resp: Caller<MMUPL2Resp, ()> = Caller::unbound();
        let mut call_mmu_ad_resp: Caller<MMUADResp, ()> = Caller::unbound();
        let mut call_cache_ctrl_cmd: Caller<CacheCtrlCmd, ()> = Caller::unbound();

        bind(
            &mut call_set_pc,
            &cpu.core.frontend.bac,
            BACV2::<1>::set_pc_ref(),
        );
        bind(&mut call_ic_mem_resp, &cpu.icache, IcT::mem_resp_ref());
        bind(&mut call_pl2_mem_resp, &cpu.pl2, Pl2T::pl2_mem_resp_ref());
        bind(&mut call_mmu_pl2_resp, &cpu.mmu, MmuT::mmu_pl2_resp_ref());
        bind(
            &mut call_mmu_ad_resp,
            &cpu.mmu,
            MmuT::mmu_pl2_ad_resp_ref(),
        );
        bind(
            &mut call_cache_ctrl_cmd,
            &cpu.cache_ctrl,
            CcT::cache_ctrl_cmd_ref(),
        );

        sim.declare_external(&call_set_pc);
        sim.declare_external(&call_ic_mem_resp);
        sim.declare_external(&call_pl2_mem_resp);
        sim.declare_external(&call_mmu_pl2_resp);
        sim.declare_external(&call_mmu_ad_resp);
        sim.declare_external(&call_cache_ctrl_cmd);

        // Tap LSQ -> L1D store stream for exit_addr detection & Sail cosim.
        let store_tap = {
            let lsq = cpu.core.iew.lsq.borrow();
            sim.tap(&lsq.dcache_store_pa_req, "lsq_dcache_store_pa_req")
        };

        sim.elaborate()
            .expect("elaborate O3CoreCachehierTb (41-component O3Cpu + CacheHierMemAgentCL)");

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
            call_ic_mem_resp,
            call_pl2_mem_resp,
            call_mmu_pl2_resp,
            call_mmu_ad_resp,
            call_cache_ctrl_cmd,
            store_tap,
            ic_mem_resp_q: VecDeque::new(),
            pl2_mem_resp_q: VecDeque::new(),
            excl_reservation: None,
            mmu_pl2_resp_q: VecDeque::new(),
            mmu_ad_resp_q: VecDeque::new(),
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
            let byte = if i < 8 { ((data >> (i * 8)) & 0xFF) as u8 } else { 0 };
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
            self.loaded_ranges.push((base, base.wrapping_add(total as u64)));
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
        if self.loaded_ranges.iter().any(|&(lo, hi)| na >= lo && na < hi) {
            return true;
        }
        let la = na & !(CACHE_BLK_SIZE as u64 - 1);
        self.cpu.l1d.borrow().peek_line(la).is_some()
            || self.cpu.pl2.borrow().peek_fresh(la).is_some()
    }

    // ------------------------------------------------------------------
    // Out-of-band per-byte-lane freshness composition (PyMTL3 parity):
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

    /// Propagate a successful Svadu leaf A/D CAS write into backing memory AND
    /// any resident L1D/PL2 cache lines, Sbuffer entries, writeback buffers, or
    /// STORE-class MSHR waiters (models in-PL2 STORE-class merge + L1D coherence
    /// until PL2 natively owns `mmu_pl2_ad_write`).
    fn commit_ptw_ad_write(&mut self, paddr: u64, new_pte: u64) {
        let pa = Self::norm_addr(paddr) & !0x7u64;
        self.mem_write(pa, 8, new_pte);
        let la = pa & !(CACHE_BLK_SIZE as u64 - 1);
        let off = (pa - la) as usize;
        let bytes = new_pte.to_le_bytes();
        let word_mask: u64 = 0xFFu64 << off;

        // 1. Update L1DCacheCL arrays and Sbuffer entries if present.
        {
            let mut l1d = self.cpu.l1d.borrow_mut();
            let idx = ((la >> 6) as usize) & (16 - 1);
            let tg = la >> (6 + l1d.index_bits);
            for w in 0..4 {
                if l1d.state_tag_valid[idx][w] && l1d.state_tag_tag[idx][w] == tg {
                    l1d.state_data[idx][w][off..off + 8].copy_from_slice(&bytes);
                }
            }
            for sb in &mut l1d.state_sbuf {
                if sb.valid && sb.line_addr == la && (sb.line_mask & word_mask) != 0 {
                    sb.line_data[off..off + 8].copy_from_slice(&bytes);
                    sb.line_mask |= word_mask;
                }
            }
        }

        // 2. Update PL2CacheCL arrays, writeback buffer, and STORE MSHR waiters.
        {
            let mut pl2 = self.cpu.pl2.borrow_mut();
            let idx = ((la >> 6) as usize) & (32 - 1);
            let tg = la >> (6 + pl2.index_bits);
            for w in 0..4 {
                if pl2.state_valid[idx][w] && pl2.state_tag[idx][w] == tg {
                    pl2.state_data[idx][w][off..off + 8].copy_from_slice(&bytes);
                }
            }
            for wb in &mut pl2.state_wb_buf {
                if wb.valid && wb.line_addr == la {
                    wb.line_data[off..off + 8].copy_from_slice(&bytes);
                }
            }
            for m in &mut pl2.state_mshr {
                if m.valid && m.line_addr == la {
                    m.fill_data[off..off + 8].copy_from_slice(&bytes);
                    let nw = m.num_waiters.min(m.waiters.len());
                    for wi in 0..nw {
                        let w = &mut m.waiters[wi];
                        if !w.is_load && (w.drain_mask & word_mask) != 0 {
                            w.line_data[off..off + 8].copy_from_slice(&bytes);
                            w.drain_mask |= word_mask;
                        }
                    }
                }
            }
        }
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
        self.ic_mem_resp_q.clear();
        self.pl2_mem_resp_q.clear();
        self.excl_reservation = None;
        self.mmu_pl2_resp_q.clear();
        self.mmu_ad_resp_q.clear();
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

        let due_ic: Option<ICacheMemResp> = match self.ic_mem_resp_q.front() {
            Some(&(_, ready_cyc)) if ready_cyc <= now && self.call_ic_mem_resp.rdy() => {
                self.ic_mem_resp_q.pop_front().map(|(r, _)| r)
            }
            _ => None,
        };

        let due_pl2: Option<PL2MemResp> = match self.pl2_mem_resp_q.front() {
            Some(&(_, ready_cyc)) if ready_cyc <= now && self.call_pl2_mem_resp.rdy() => {
                self.pl2_mem_resp_q.pop_front().map(|(r, _)| r)
            }
            _ => None,
        };

        let mut due_mmu_pl2 = Vec::new();
        while let Some(r) = self.mmu_pl2_resp_q.pop_front() {
            due_mmu_pl2.push(r);
        }

        let mut due_mmu_ad = Vec::new();
        while let Some(r) = self.mmu_ad_resp_q.pop_front() {
            due_mmu_ad.push(r);
        }

        let due_cctrl = if self.call_cache_ctrl_cmd.rdy() {
            self.pending_cctrl_cmds.pop_front()
        } else {
            None
        };

        // 2. Step the 42-component Sim and fire external callers.
        let set_pc_c = self.call_set_pc.clone();
        let ic_c = self.call_ic_mem_resp.clone();
        let pl2_c = self.call_pl2_mem_resp.clone();
        let mmu_pl2_c = self.call_mmu_pl2_resp.clone();
        let mmu_ad_c = self.call_mmu_ad_resp.clone();
        let cctrl_c = self.call_cache_ctrl_cmd.clone();

        let mut deferred_mmu_pl2 = Vec::new();
        let mut deferred_mmu_ad = Vec::new();

        self.sim.tick_with(|| {
            if let Some(pc) = seed_pc {
                set_pc_c.call((0, pc));
            }
            if let Some(resp) = due_ic {
                ic_c.call(resp);
            }
            if let Some(resp) = due_pl2 {
                pl2_c.call(resp);
            }
            for resp in &due_mmu_pl2 {
                if mmu_pl2_c.rdy() {
                    mmu_pl2_c.call(*resp);
                } else {
                    deferred_mmu_pl2.push(*resp);
                }
            }
            for resp in &due_mmu_ad {
                if mmu_ad_c.rdy() {
                    mmu_ad_c.call(*resp);
                } else {
                    deferred_mmu_ad.push(*resp);
                }
            }
            if let Some(cmd) = due_cctrl {
                if cctrl_c.rdy() {
                    cctrl_c.call(cmd);
                }
            }
        });

        for r in deferred_mmu_pl2.into_iter().rev() {
            self.mmu_pl2_resp_q.push_front(r);
        }
        for r in deferred_mmu_ad.into_iter().rev() {
            self.mmu_ad_resp_q.push_front(r);
        }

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

        // 4. Drain backing-memory requests latched by CacheHierMemAgentCL.
        let (ic_reqs, ic_len, pl2_reqs, pl2_len, mmu_reqs, mmu_len, ad_reqs, ad_len) = {
            let ag = self.mem_agent.borrow();
            (
                ag.st_ic_mem_reqs,
                ag.st_ic_mem_len,
                ag.st_pl2_mem_reqs,
                ag.st_pl2_mem_len,
                ag.st_mmu_pl2_reqs,
                ag.st_mmu_pl2_len,
                ag.st_mmu_ad_writes,
                ag.st_mmu_ad_len,
            )
        };

        let next_cyc = now + 1;

        // 4a. PL2 backing-memory requests FIRST (FIFO: writebacks land at RAM
        // immediately before subsequent refills or freshness reads).
        let pl2_ready = next_cyc + (self.cfg.pl2_mem_latency.saturating_sub(1)) as u64;
        for req in &pl2_reqs[..pl2_len] {
            let pa = Self::norm_addr(req.paddr);
            let sz = (req.size as usize).min(CACHE_BLK_SIZE);
            if req.is_write {
                // Monitor verdict for an SC: performed only while
                // the reservation is intact. A plain write that
                // overlaps the reservation revokes it.
                let exok = if req.excl {
                    let ok = self.excl_reservation == Some((pa, req.size));
                    self.excl_reservation = None;
                    ok
                } else {
                    if let Some((ra, rs)) = self.excl_reservation {
                        if pa < ra + rs as u64 && ra < pa + sz as u64 {
                            self.excl_reservation = None;
                        }
                    }
                    false
                };
                if !req.excl || exok {
                    self.mem_write_bytes(pa, &req.data[..sz]);
                }
                self.pl2_mem_resp_q.push_back((
                    PL2MemResp {
                        id: req.id,
                        data: CACHE_LINE_ZERO,
                        error: false,
                        exok,
                    },
                    pl2_ready,
                ));
            } else {
                let error = if self.cfg.pma_check {
                    !pma_allows(pa, req.size as u64, false, false)
                } else {
                    false
                };
                let data = if error {
                    CACHE_LINE_ZERO
                } else {
                    self.mem_read_bytes(pa, sz)
                };
                // Monitor verdict for an LR: registration granted
                // (replacing any prior reservation) unless faulted.
                let exok = req.excl && !error;
                if exok {
                    self.excl_reservation = Some((pa, req.size));
                }
                self.pl2_mem_resp_q.push_back((
                    PL2MemResp {
                        id: req.id,
                        data,
                        error,
                        exok,
                    },
                    pl2_ready,
                ));
            }
        }

        // 4b. ICache line-fill requests (per-byte-lane freshness chain).
        let ic_ready = next_cyc + (self.cfg.ic_mem_latency.saturating_sub(1)) as u64;
        for req in &ic_reqs[..ic_len] {
            let pa = Self::norm_addr(req.paddr);
            let error = if self.cfg.pma_check {
                !pma_allows(pa, 1, true, false)
            } else {
                !self.is_addr_loaded(pa)
            };
            let data = if error {
                Bits::<512>::ZERO
            } else {
                let line = self.d_fresh_line(pa);
                line_to_bits512(&line)
            };
            self.ic_mem_resp_q.push_back((
                ICacheMemResp {
                    valid: true,
                    data,
                    mshr_id: req.mshr_id,
                    error,
                },
                ic_ready,
            ));
        }

        // 4c. MMU walker PTE reads (per-byte-lane freshness chain).
        for req in &mmu_reqs[..mmu_len] {
            let pa = Self::norm_addr(req.paddr);
            let fault = if self.cfg.pma_check && !pma_allows(pa, req.size as u64, false, false) {
                5 // Load access fault
            } else {
                0
            };
            let data = if fault == 0 { self.d_fresh_word(pa) } else { 0 };
            self.mmu_pl2_resp_q.push_back(MMUPL2Resp {
                id: req.id,
                data,
                fault,
            });
        }

        // 4d. MMU Svadu leaf A/D CAS writes.
        for req in &ad_reqs[..ad_len] {
            let pa = Self::norm_addr(req.paddr);
            if self.cfg.pma_check && !pma_allows(pa, 8, false, true) {
                self.mmu_ad_resp_q.push_back(MMUADResp {
                    id: req.id,
                    success: false,
                    fault: 7,
                });
            } else {
                let cur = self.d_fresh_word(pa);
                let ok = cur == req.expected_pte;
                if ok {
                    self.commit_ptw_ad_write(pa, req.new_pte);
                    self.last_ptw_writes.push((pa, req.new_pte));
                }
                self.mmu_ad_resp_q.push_back(MMUADResp {
                    id: req.id,
                    success: ok,
                    fault: 0,
                });
            }
        }

        self.cycles = next_cyc;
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
        let phys = self.cpu.core.control.rename_map.borrow().state_arch_map[0][REG_CLASS_INT]
            [arch_reg];
        self.cpu.core.iew.prf.borrow().read_reg(0, phys) as u64
    }

    pub fn committed_inst_count(&self) -> u64 {
        self.cpu.core.control.commit.borrow().state_committed_inst_count[0]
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
