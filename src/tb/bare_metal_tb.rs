//! `O3CoreBareMetalTb` — Bare-metal testbench for `O3Core` (ADR 0012),
//! ported from `o3_testbench/o3_core_bare_metal_tb_cl.py` and
//! `o3_testbench/bare_metal_services.py`.
//!
//! Wraps the 35-component `O3Core` with host-side bare-metal agent services:
//! - 4 KiB lazily-allocated sparse paged memory (`pages: HashMap<u64, Box<[u8; 4096]>>`)
//! - Zero-dependency ELF64 (`EM_RISCV`, `PT_LOAD`) loader with BSS zero-fill
//! - Identity TLB (`PA == VA`) with configurable `tlb_latency`
//! - I-Cache fetch responder with loaded-range fault checking, backpressure,
//!   and opt-in 90/9/1 randomized latency (`ic_rand_en`)
//! - D-Cache store-before-load responder with configurable `mem_latency`,
//!   CBO.ZERO / CBO.INVAL/CLEAN/FLUSH handling, and magic `exit_addr` halt
//! - Architectural register readout, cycle counter, and `.fst` trace support.

use std::collections::{HashMap, VecDeque};
use std::path::Path;

use crate::cl::bac_v2::BACV2;
use crate::cl::frontend::FrontendBridgeCL;
use crate::cl::icache_v2::FetchReqLanes;
use crate::cl::lsq_v2::core_adapter::{LsqV2CoreBridgeCL, CORE_LQ_SZ, CORE_SQ_SZ};
use crate::cl::lsq_v2::psq::PsqAsyncFaultOut;
use crate::cl::bpred_unit_v2::CPRED_GSHARE;
use crate::cl::o3_core::O3Core;
use crate::cl::params::{
    FTQ_ENTRIES, MAX_FETCH_REQ_PER_CYCLE, PAIR_ENABLE_DEFAULT, TRACE_ENABLE_DEFAULT,
};
use crate::cl::types::{
    FetchToICacheReq, ICacheCheckStatus, ICacheFlushReq, ICacheMaskSetReq, ICacheMaskSetResp,
    ICacheToFetchResp, LoadDCacheResp, LoadToDCacheReq,
    SQStoreCompleteReq, StoreToDCacheReq, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, TranslateReq, TranslateResult, WBFaultEvent,
    FaultInfo, FAULT_NONE, MMU_CMD_ATOM_W, MMU_CMD_CBO_M, MMU_CMD_ST, FETCH_TO_ICACHE_REQ_EMPTY, ICACHE_FAULT_INSTR_PAGE_FAULT, ICACHE_FAULT_NONE,
    ICACHE_TO_FETCH_RESP_EMPTY, MEM_TYPE_CACHEABLE, REG_CLASS_INT, TRANSLATE_REQ_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, CompHandle, PendingBatch, Sim};

pub const DEFAULT_EXIT_ADDR: u64 = 0x8000_1000;

/// Loud notice for trace mode on the bare-metal stub. The stub
/// has no ICache authority: check-only always misses and
/// mask-set fails, so no trace installs and a green run says
/// nothing about trace (ICache spec section 4.8b). Use the
/// cachehier testbench for trace validation.
pub const TRACE_STUB_WARNING: &str = "WARNING: trace mode on the bare-metal stub: \
    no ICache authority (check-only always misses, mask-set fails), \
    so no trace installs and this run does not validate trace; \
    use --tb cachehier for trace validation";
const PAGE_SIZE: usize = 4096;
const L1_IC_LATENCY: u64 = 1;
const L2_IC_LATENCY: u64 = 10;
const MEM_IC_LATENCY: u64 = 40;

const LOAD_TO_DCACHE_REQ_EMPTY: LoadToDCacheReq = LoadToDCacheReq { lane: 0, space: 0,tid: 0, order: 0,
    paddr: 0,
    size: 0,
    idx: 0,
    is_frag1: false,
    memory_type: 0,
    cflow_hint: 0,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    excl: false,
};

const STORE_TO_DCACHE_REQ_EMPTY: StoreToDCacheReq = StoreToDCacheReq { space: 0,tid: 0, order: 0,
    phys_addr: 0,
    size: 0,
    data: 0,
    cbo_type: 0,
    idx: 0,
    is_frag1: false,
    memory_type: 0,
    barrier: false,
    beat_data: DCACHE_BEAT_ZERO,
    bank_map: DCACHE_BANK_MAP_EMPTY,
    use_bank_map: false,
    excl: false,
};

/// Pure Ratchet CL boundary capture sink attached to `O3Core`'s 7 external
/// outbound ports. Latches each cycle's requests at `#[commit]` into `#[state]`
/// arrays so the host `O3CoreBareMetalTb` can service them without any §5 cycle.
#[cl_component]
pub struct BareMetalAgentCL {
    #[state(default = [FETCH_TO_ICACHE_REQ_EMPTY; 8])]
    pub st_ic_reqs: [FetchToICacheReq; 8],
    #[state(default = 0)]
    pub st_ic_len: usize,

    #[state(default = [TRANSLATE_REQ_EMPTY; 8])]
    pub st_tlb_reqs: [TranslateReq; 8],
    #[state(default = 0)]
    pub st_tlb_len: usize,

    #[state(default = [LOAD_TO_DCACHE_REQ_EMPTY; 8])]
    pub st_ld_reqs: [LoadToDCacheReq; 8],
    #[state(default = 0)]
    pub st_ld_len: usize,

    #[state(default = [STORE_TO_DCACHE_REQ_EMPTY; 8])]
    pub st_st_reqs: [StoreToDCacheReq; 8],
    #[state(default = 0)]
    pub st_st_len: usize,

    #[state(default = 0)]
    pub st_ic_flushes: u64,
    #[state(default = 0)]
    pub st_mmu_fences: u64,
    #[state(default = 0)]
    pub st_wb_faults: u64,
    #[state(default = 0)]
    pub st_async_faults: u64,

    #[pending]
    q_ic: PendingBatch<FetchToICacheReq, 8>,
    #[pending]
    q_fl: PendingBatch<ICacheFlushReq, 8>,
    #[pending]
    q_tlb: PendingBatch<TranslateReq, 8>,
    #[pending]
    q_ld: PendingBatch<LoadToDCacheReq, 8>,
    #[pending]
    q_st: PendingBatch<StoreToDCacheReq, 8>,
    #[pending]
    q_flt: PendingBatch<WBFaultEvent, 8>,
    #[pending]
    q_afault: PendingBatch<PsqAsyncFaultOut, 8>,
}

impl BareMetalAgentCL {
    pub fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl BareMetalAgentCL {
    #[callee]
    pub fn icache_req(&mut self, r: FetchReqLanes) -> usize {
        let mut i = 0;
        while i < r.count {
            if r.reqs[i].valid {
                self.q_ic.push(r.reqs[i]);
            }
            i += 1;
        }
        r.count
    }

    #[callee]
    pub fn icache_flush(&mut self, r: ICacheFlushReq) {
        self.q_fl.push(r);
    }

    /// No ICache authority in the stub: mask-set fails, so the
    /// builder cancels installation instead of publishing
    /// without a mask update (ICache spec 4.8b).
    #[callee]
    pub fn icache_set_trace_mask(
        &mut self,
        _req: ICacheMaskSetReq,
    ) -> ICacheMaskSetResp {
        ICacheMaskSetResp { valid: true, accepted: false }
    }

    #[callee]
    pub fn translate_req(&mut self, r: TranslateReq) {
        self.q_tlb.push(r);
    }

    #[callee]
    pub fn dcache_load_req(&mut self, r: LoadToDCacheReq) {
        self.q_ld.push(r);
    }

    #[callee]
    pub fn dcache_store_req(&mut self, r: StoreToDCacheReq) {
        self.q_st.push(r);
    }

    #[callee]
    pub fn wb_fault(&mut self, r: WBFaultEvent) {
        self.q_flt.push(r);
    }

    /// Async fault record sink (LSQ spec 3.8): counted, always ready.
    #[callee]
    pub fn async_fault_record(&mut self, _r: PsqAsyncFaultOut) {
        self.q_afault.push(_r);
    }

    #[commit]
    pub fn commit(&mut self) {
        self.st_ic_len = 0;
        for r in self.q_ic.drain() {
            if self.st_ic_len < 8 {
                self.st_ic_reqs[self.st_ic_len] = r;
                self.st_ic_len = self.st_ic_len.wrapping_add(1);
            }
        }
        self.st_tlb_len = 0;
        for r in self.q_tlb.drain() {
            if self.st_tlb_len < 8 {
                self.st_tlb_reqs[self.st_tlb_len] = r;
                self.st_tlb_len = self.st_tlb_len.wrapping_add(1);
            }
        }
        self.st_ld_len = 0;
        for r in self.q_ld.drain() {
            if self.st_ld_len < 8 {
                self.st_ld_reqs[self.st_ld_len] = r;
                self.st_ld_len = self.st_ld_len.wrapping_add(1);
            }
        }
        self.st_st_len = 0;
        for r in self.q_st.drain() {
            if self.st_st_len < 8 {
                self.st_st_reqs[self.st_st_len] = r;
                self.st_st_len = self.st_st_len.wrapping_add(1);
            }
        }
        for flush in self.q_fl.drain() {
            self.st_ic_flushes = self.st_ic_flushes.wrapping_add(1);
            if flush.fence_form != 0 {
                self.st_mmu_fences = self.st_mmu_fences.wrapping_add(1);
            }
        }
        for _ in self.q_flt.drain() {
            self.st_wb_faults = self.st_wb_faults.wrapping_add(1);
        }
        for _ in self.q_afault.drain() {
            self.st_async_faults = self.st_async_faults.wrapping_add(1);
        }
    }
}

/// Configuration for `O3CoreBareMetalTb` (mirrors `O3CoreBareMetalTbCL` args).
#[derive(Clone, Debug)]
pub struct BareMetalConfig {
    pub exit_addr: u64,
    pub mem_latency: usize,
    pub tlb_latency: usize,
    pub cacheline_size: usize,
    pub max_cycles: u64,
    pub initial_pc: Option<u64>,
    pub ic_rand_en: bool,
    pub ic_rand_seed: u64,
    pub sched_seed: u64,
    pub trap_latency: usize,
    pub ipred_enabled: bool,
    /// Enforce upstream Sail PMA regions (ROM/MMIO/RAM), raising access
    /// faults (mcause 1/5/7) on out-of-range physical addresses.
    pub pma_check: bool,
}

impl Default for BareMetalConfig {
    fn default() -> Self {
        Self {
            exit_addr: DEFAULT_EXIT_ADDR,
            mem_latency: 0,
            tlb_latency: 0,
            cacheline_size: 64,
            max_cycles: 1_000_000,
            initial_pc: None,
            ic_rand_en: false,
            ic_rand_seed: 1,
            sched_seed: 42,
            trap_latency: 1,
            ipred_enabled: false,
            pma_check: false,
        }
    }
}

/// Deterministic xorshift64* PRNG for opt-in 90/9/1 I-cache latency & order.
struct SimpleRng(u64);
impl SimpleRng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed })
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn randrange(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
    fn ic_rand_latency(&mut self) -> u64 {
        let roll = self.randrange(100);
        if roll < 90 {
            L1_IC_LATENCY
        } else if roll < 99 {
            L2_IC_LATENCY
        } else {
            MEM_IC_LATENCY
        }
    }
}

/// Bare-metal testbench wrapping the 35-component `O3Core`.
pub struct O3CoreBareMetalTb<
    const L2_ENABLE: bool = false,
    const LATENCY: usize = 2,
    const L1_CPRED: u8 = CPRED_GSHARE,
    const L2_CPRED: u8 = CPRED_GSHARE,
    const LANES: usize = MAX_FETCH_REQ_PER_CYCLE,
    const PAIR_ENABLE: bool = PAIR_ENABLE_DEFAULT,
    const FTQ_N: usize = FTQ_ENTRIES,
    const TRACE_ENABLE: bool = TRACE_ENABLE_DEFAULT,
    const ORD_DECODE_W: usize = { crate::cl::params::MAX_WIDTH },
> {
    pub sim: Sim,
    pub core: O3Core<1, 32, 16, 16, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>,
    pub agent: CompHandle<BareMetalAgentCL>,
    pub cfg: BareMetalConfig,

    // Sparse 4 KiB paged memory (ADR 0012).
    pub pages: HashMap<u64, Box<[u8; PAGE_SIZE]>>,
    pub loaded_ranges: Vec<(u64, u64)>,

    // Run state.
    pub halted: bool,
    pub exit_code: Option<u64>,
    pub elf_entry: u64,
    pub cycles: u64,
    pub last_ptw_writes: Vec<(u64, u64)>,
    pc_seeded: bool,

    // External callers into O3Core.
    call_set_pc: Caller<(usize, u64), ()>,
    call_icache_resp: Caller<ICacheToFetchResp, ()>,
    call_icache_resp2: Caller<ICacheToFetchResp, ()>,
    call_translate_result: Caller<TranslateResult, ()>,
    call_dcache_load_resp: Caller<LoadDCacheResp, ()>,
    call_sq_store_complete: Caller<SQStoreCompleteReq, ()>,

    // Response countdown queues: (payload, ready_cycle).
    tlb_resp_q: VecDeque<(TranslateResult, u64)>,
    ic_resp_q: VecDeque<(ICacheToFetchResp, u64)>,
    ic_rand_q: Vec<(ICacheToFetchResp, u64)>,
    ld_resp_q: VecDeque<(LoadDCacheResp, u64)>,
    st_resp_q: VecDeque<(SQStoreCompleteReq, u64)>,
    ic_rng: SimpleRng,
}

impl O3CoreBareMetalTb {
    pub fn new(cfg: BareMetalConfig) -> Self {
        Self::new_configured(cfg)
    }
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
    > O3CoreBareMetalTb<L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W>
{
    pub fn new_configured(cfg: BareMetalConfig) -> Self {
        if TRACE_ENABLE {
            eprintln!("{TRACE_STUB_WARNING}");
        }
        let mut sim = Sim::new();
        sim.set_sched_seed(cfg.sched_seed);

        let core: O3Core<1, 32, 16, 16, L2_ENABLE, LATENCY, L1_CPRED, L2_CPRED, LANES, PAIR_ENABLE, FTQ_N, TRACE_ENABLE, ORD_DECODE_W> =
            O3Core::build(&mut sim, "tb_core", cfg.trap_latency, cfg.ipred_enabled);
        let agent = sim.add_named("tb_agent", BareMetalAgentCL::construct());

        // Bind core outbound ports -> BareMetalAgentCL.
        {
            let mut f = core.frontend.fetch.borrow_mut();
            bind(&mut f.icache_req, &agent, BareMetalAgentCL::icache_req_ref());
            bind(
                &mut f.icache_flush,
                &agent,
                BareMetalAgentCL::icache_flush_ref(),
            );
        }
        if TRACE_ENABLE {
            if let Some(ref tb) = core.control.trace_builder {
                let mut tbm = tb.borrow_mut();
                    bind(
                    &mut tbm.icache_mask_set[0],
                    &agent,
                    BareMetalAgentCL::icache_set_trace_mask_ref(),
                );
            }
        }
        bind(
            &mut core.iew.lsq.borrow_mut().translate_req,
            &agent,
            BareMetalAgentCL::translate_req_ref(),
        );
        bind(
            &mut core.iew.lsq.borrow_mut().dcache_load_req,
            &agent,
            BareMetalAgentCL::dcache_load_req_ref(),
        );
        bind(
            &mut core.iew.lsq.borrow_mut().dcache_store_pa_req,
            &agent,
            BareMetalAgentCL::dcache_store_req_ref(),
        );
        bind(
            &mut core.iew.write_back.borrow_mut().wb_fault,
            &agent,
            BareMetalAgentCL::wb_fault_ref(),
        );
        bind(
            &mut core.iew.lsq.borrow_mut().async_fault_record,
            &agent,
            BareMetalAgentCL::async_fault_record_ref(),
        );

        // Bind external callers into O3Core.
        let mut call_set_pc: Caller<(usize, u64), ()> = Caller::unbound();
        let mut call_icache_resp: Caller<ICacheToFetchResp, ()> = Caller::unbound();
        let mut call_icache_resp2: Caller<ICacheToFetchResp, ()> = Caller::unbound();
        let mut call_translate_result: Caller<TranslateResult, ()> = Caller::unbound();
        let mut call_dcache_load_resp: Caller<LoadDCacheResp, ()> = Caller::unbound();
        let mut call_sq_store_complete: Caller<SQStoreCompleteReq, ()> = Caller::unbound();

        bind(&mut call_set_pc, &core.frontend.bac, BACV2::<1, PAIR_ENABLE, TRACE_ENABLE>::set_pc_ref());
        bind(
            &mut call_icache_resp,
            &core.frontend.bridge,
            FrontendBridgeCL::<1, LANES>::icache_resp_ref(),
        );
        bind(
            &mut call_icache_resp2,
            &core.frontend.bridge,
            FrontendBridgeCL::<1, LANES>::icache_resp2_ref(),
        );
        bind(
            &mut call_translate_result,
            &core.iew.lsq,
            LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, 1>::translate_result_ref(),
        );
        bind(
            &mut call_dcache_load_resp,
            &core.iew.lsq,
            LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, 1>::dcache_load_resp_ref(),
        );
        bind(
            &mut call_sq_store_complete,
            &core.iew.lsq,
            LsqV2CoreBridgeCL::<CORE_LQ_SZ, CORE_SQ_SZ, 1>::dcache_store_complete_ref(),
        );

        sim.declare_external(&call_set_pc);
        sim.declare_external(&call_icache_resp);
        sim.declare_external(&call_icache_resp2);
        sim.declare_external(&call_translate_result);
        sim.declare_external(&call_dcache_load_resp);
        sim.declare_external(&call_sq_store_complete);

        sim.elaborate()
            .expect("elaborate O3CoreBareMetalTb (35-component O3Core + BareMetalAgentCL)");

        let ic_rng = SimpleRng::new(cfg.ic_rand_seed);
        Self {
            sim,
            core,
            agent,
            cfg,
            pages: HashMap::new(),
            loaded_ranges: Vec::new(),
            halted: false,
            exit_code: None,
            elf_entry: 0,
            cycles: 0,
            last_ptw_writes: Vec::new(),
            pc_seeded: false,
            call_set_pc,
            call_icache_resp,
            call_icache_resp2,
            call_translate_result,
            call_dcache_load_resp,
            call_sq_store_complete,
            tlb_resp_q: VecDeque::new(),
            ic_resp_q: VecDeque::new(),
            ic_rand_q: Vec::new(),
            ld_resp_q: VecDeque::new(),
            st_resp_q: VecDeque::new(),
            ic_rng,
        }
    }

    // ------------------------------------------------------------------
    // Paged sparse memory (ADR 0012: 4 KiB pages, lazy allocation)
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

    pub fn mem_read(&mut self, addr: u64, size: usize) -> u64 {
        let mut out = 0u64;
        let len = size.min(8);
        for i in 0..len {
            let a = addr.wrapping_add(i as u64);
            let page = self.get_page_mut(a >> 12);
            let byte = page[(a & 0xFFF) as usize];
            out |= (byte as u64) << (i * 8);
        }
        out
    }

    pub fn mem_read_bits512(&mut self, addr: u64, size: usize) -> Bits<512> {
        let len = size.min(64);
        let mut out = Bits::<512>::ZERO;
        let mut w = 0usize;
        while w * 8 < len {
            let mut v = 0u64;
            let mut k = 0usize;
            while k < 8 && w * 8 + k < len {
                let a = addr.wrapping_add((w * 8 + k) as u64);
                let page = self.get_page_mut(a >> 12);
                let byte = page[(a & 0xFFF) as usize];
                v |= (byte as u64) << (k * 8);
                k += 1;
            }
            out = out | (Bits::<512>::from_u64(v) << (w * 64));
            w += 1;
        }
        out
    }

    pub fn mem_write(&mut self, addr: u64, size: usize, data: u64) {
        for i in 0..size {
            let a = addr.wrapping_add(i as u64);
            let byte = if i < 8 { ((data >> (i * 8)) & 0xFF) as u8 } else { 0 };
            let page = self.get_page_mut(a >> 12);
            page[(a & 0xFFF) as usize] = byte;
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
        if self.loaded_ranges.is_empty() {
            return true;
        }
        let na = Self::norm_addr(addr);
        self.loaded_ranges.iter().any(|&(lo, hi)| na >= lo && na < hi)
    }

    fn mem_read_u64(&self, paddr: u64) -> u64 {
        let a = Self::norm_addr(paddr);
        let mut v = 0u64;
        for i in 0..8usize {
            let bi = a.wrapping_add(i as u64);
            let byte = self
                .pages
                .get(&(bi >> 12))
                .map(|pg| pg[(bi & 0xFFF) as usize])
                .unwrap_or(0);
            v |= (byte as u64) << (i * 8);
        }
        v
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

    /// Architectural Sv39 software page-table walk for bare-metal TB (I-side & D-side).
    /// Returns `Ok((paddr, translated))` or `Err(fault_code)`.
    fn sv39_translate(
        &mut self,
        vaddr: u64,
        cur_priv: u8,
        mprv: bool,
        mpp: u8,
        sum: bool,
        mxr: bool,
        satp: u64,
        hade_m: bool,
        menvcfg_pbmt: bool,
        is_fetch: bool,
        is_store: bool,
        is_cbo_m: bool,
    ) -> Result<(u64, bool), u16> {
        let eff_priv = if !is_fetch && cur_priv == 3 && mprv {
            mpp
        } else {
            cur_priv
        };
        let satp_mode = (satp >> 60) & 0xF;
        if eff_priv == 3 || satp_mode == 0 {
            return Ok((vaddr, false));
        }
        let fault_code: u16 = if is_fetch {
            12
        } else if is_store || is_cbo_m {
            15
        } else {
            13
        };
        if satp_mode != 8 {
            return Err(fault_code);
        }
        // Sv39 canonical VA check: bits [63:39] must equal bit 38.
        let sign_ext = (((vaddr as i64) << 25) >> 25) as u64;
        if sign_ext != vaddr {
            return Err(fault_code);
        }

        const PTE_V: u64 = 1 << 0;
        const PTE_R: u64 = 1 << 1;
        const PTE_W: u64 = 1 << 2;
        const PTE_X: u64 = 1 << 3;
        const PTE_U: u64 = 1 << 4;
        const PTE_A: u64 = 1 << 6;
        const PTE_D: u64 = 1 << 7;
        // N [63] and reserved [60:54]; PBMT [62:61] is
        // Svpbmt: leaf 1/2 stand while menvcfg.PBMTE
        // stands and fault while it is clear, 3 faults,
        // pointer nonzero faults (MMU spec section 4.8).
        const PTE_UPPER_RSVD: u64 = 0x9FC0_0000_0000_0000;
        const PTE_PBMT: u64 = 0x6000_0000_0000_0000;

        let mut a = (satp & 0x0FFF_FFFF_FFFF) << 12;
        for level in (0..=2u32).rev() {
            let vpn_i = (vaddr >> (12 + 9 * level)) & 0x1FF;
            let pte_addr = a.wrapping_add(vpn_i * 8);
            let pte = self.mem_read_u64(pte_addr);
            if (pte & PTE_V) == 0 || ((pte & PTE_W) != 0 && (pte & PTE_R) == 0) {
                return Err(fault_code);
            }
            if (pte & PTE_UPPER_RSVD) != 0
                || (pte & PTE_PBMT) == PTE_PBMT
                || ((pte & PTE_PBMT) != 0 && !menvcfg_pbmt)
            {
                return Err(fault_code);
            }
            let rwx = pte & (PTE_R | PTE_W | PTE_X);
            if rwx == 0 {
                // Non-leaf pointer.
                if (pte & (PTE_D | PTE_A | PTE_U | PTE_PBMT)) != 0 || level == 0 {
                    return Err(fault_code);
                }
                a = ((pte >> 10) & 0x0FFF_FFFF_FFFF) << 12;
                continue;
            }
            // Leaf PTE.
            let ppn = (pte >> 10) & 0x0FFF_FFFF_FFFF;
            let ptshift = level * 9;
            if ptshift > 0 && (ppn & ((1u64 << ptshift) - 1)) != 0 {
                return Err(fault_code);
            }
            let user = (pte & PTE_U) != 0;
            if user {
                if eff_priv == 1 && (is_fetch || !sum) {
                    return Err(fault_code);
                }
            } else if eff_priv == 0 {
                return Err(fault_code);
            }
            if is_fetch {
                if (pte & PTE_X) == 0 {
                    return Err(fault_code);
                }
            } else if is_cbo_m {
                if (pte & (PTE_R | PTE_W)) == 0 && !(mxr && (pte & PTE_X) != 0) {
                    return Err(fault_code);
                }
            } else if is_store {
                if (pte & PTE_W) == 0 {
                    return Err(fault_code);
                }
            } else if (pte & PTE_R) == 0 && !(mxr && (pte & PTE_X) != 0) {
                return Err(fault_code);
            }
            if (pte & PTE_A) == 0 || (is_store && (pte & PTE_D) == 0) {
                if hade_m {
                    let mut new_pte = pte | PTE_A;
                    if is_store {
                        new_pte |= PTE_D;
                    }
                    self.mem_write(Self::norm_addr(pte_addr), 8, new_pte);
                    self.last_ptw_writes.push((Self::norm_addr(pte_addr), new_pte));
                } else {
                    return Err(fault_code);
                }
            }
            let low_mask = if ptshift > 0 { (1u64 << ptshift) - 1 } else { 0 };
            let base_ppn = (ppn & !low_mask) | ((vaddr >> 12) & low_mask);
            let pa = (base_ppn << 12) | (vaddr & 0xFFF);
            return Ok((pa, true));
        }
        Err(fault_code)
    }

    // ------------------------------------------------------------------
    // ELF64 loader (zero external dependencies)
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
    // Cycle execution & agent responders
    // ------------------------------------------------------------------

    pub fn sim_reset(&mut self) {
        self.sim.tick_reset();
        self.halted = false;
        self.exit_code = None;
        self.cycles = 0;
        self.pc_seeded = false;
        self.tlb_resp_q.clear();
        self.ic_resp_q.clear();
        self.ic_rand_q.clear();
        self.ld_resp_q.clear();
        self.st_resp_q.clear();
        self.last_ptw_writes.clear();
    }

    pub fn sim_tick(&mut self) {
        self.last_ptw_writes.clear();
        let now = self.cycles;

        // 1. Collect responses ready to deliver on this tick.
        let seed_pc = if !self.pc_seeded {
            self.pc_seeded = true;
            self.cfg.initial_pc.or(if self.elf_entry != 0 {
                Some(self.elf_entry)
            } else {
                None
            })
        } else {
            None
        };

        let mut due_tlb = Vec::new();
        while let Some(&(_, ready_cyc)) = self.tlb_resp_q.front() {
            if ready_cyc <= now {
                if let Some((resp, _)) = self.tlb_resp_q.pop_front() {
                    due_tlb.push(resp);
                }
            } else {
                break;
            }
        }

        let mut due_st = Vec::new();
        while let Some(&(_, ready_cyc)) = self.st_resp_q.front() {
            if ready_cyc <= now {
                if let Some((resp, _)) = self.st_resp_q.pop_front() {
                    due_st.push(resp);
                }
            } else {
                break;
            }
        }

        let mut due_ld = Vec::new();
        while let Some(&(_, ready_cyc)) = self.ld_resp_q.front() {
            if ready_cyc <= now {
                if let Some((resp, _)) = self.ld_resp_q.pop_front() {
                    due_ld.push(resp);
                }
            } else {
                break;
            }
        }

        // Per-lane I-cache response delivery (1 or 2 lanes, deterministic or 90/9/1 random).
        let due_ic: Option<ICacheToFetchResp> = if self.cfg.ic_rand_en {
            let eligible: Vec<usize> = self
                .ic_rand_q
                .iter()
                .enumerate()
                .filter_map(|(i, &(_, rc))| if rc <= now { Some(i) } else { None })
                .collect();
            if !eligible.is_empty() && self.call_icache_resp.rdy() {
                let pick = eligible[self.ic_rng.randrange(eligible.len())];
                Some(self.ic_rand_q.remove(pick).0)
            } else {
                None
            }
        } else if let Some(&(_, ready_cyc)) = self.ic_resp_q.front() {
            if ready_cyc <= now && self.call_icache_resp.rdy() {
                self.ic_resp_q.pop_front().map(|(r, _)| r)
            } else {
                None
            }
        } else {
            None
        };
        let due_ic2: Option<ICacheToFetchResp> = if LANES == 2 && due_ic.is_some() && self.call_icache_resp2.rdy() {
            if self.cfg.ic_rand_en {
                let eligible: Vec<usize> = self
                    .ic_rand_q
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &(_, rc))| if rc <= now { Some(i) } else { None })
                    .collect();
                if !eligible.is_empty() {
                    let pick = eligible[self.ic_rng.randrange(eligible.len())];
                    Some(self.ic_rand_q.remove(pick).0)
                } else {
                    None
                }
            } else if let Some(&(_, ready_cyc)) = self.ic_resp_q.front() {
                if ready_cyc <= now {
                    self.ic_resp_q.pop_front().map(|(r, _)| r)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        // 2. Step the 36-component Sim and fire external callers.
        let set_pc_c = self.call_set_pc.clone();
        let ic_c = self.call_icache_resp.clone();
        let ic_c2 = self.call_icache_resp2.clone();
        let tlb_c = self.call_translate_result.clone();
        let ld_c = self.call_dcache_load_resp.clone();
        let st_c = self.call_sq_store_complete.clone();

        let mut deferred_ld = Vec::new();
        self.sim.tick_with(|| {
            if let Some(pc) = seed_pc {
                set_pc_c.call((0, pc));
            }
            if let Some(resp) = due_ic {
                ic_c.call(resp);
            }
            if let Some(resp2) = due_ic2 {
                ic_c2.call(resp2);
            }
            for resp in &due_tlb {
                if tlb_c.rdy() {
                    tlb_c.call(*resp);
                }
            }
            for resp in &due_st {
                if st_c.rdy() {
                    st_c.call(*resp);
                }
            }
            for resp in &due_ld {
                if ld_c.rdy() {
                    ld_c.call(*resp);
                } else {
                    deferred_ld.push(*resp);
                }
            }
        });
        for resp in deferred_ld.into_iter().rev() {
            self.ld_resp_q.push_front((resp, now + 1));
        }

        // 3. Drain requests latched by BareMetalAgentCL on this cycle.
        let (ic_reqs, ic_len, tlb_reqs, tlb_len, st_reqs, st_len, ld_reqs, ld_len) = {
            let ag = self.agent.borrow();
            (
                ag.st_ic_reqs,
                ag.st_ic_len,
                ag.st_tlb_reqs,
                ag.st_tlb_len,
                ag.st_st_reqs,
                ag.st_st_len,
                ag.st_ld_reqs,
                ag.st_ld_len,
            )
        };

        let next_cyc = now + 1;

        // 3a. D-side TLB responder (Sv39 walk when active, identity when bare/M-mode).
        let tlb_ready = next_cyc + self.cfg.tlb_latency as u64;
        for req in &tlb_reqs[..tlb_len] {
            let is_store = req.cmd == MMU_CMD_ST || req.cmd == MMU_CMD_ATOM_W;
            let is_cbo_m = req.cmd == MMU_CMD_CBO_M;
            let (paddr, fault) = match self.sv39_translate(
                req.vaddr,
                req.cur_priv,
                req.mprv,
                req.mpp,
                req.sum,
                req.mxr,
                req.satp,
                req.hade_m,
                req.menvcfg_pbmt,
                false,
                is_store,
                is_cbo_m,
            ) {
                Ok((pa, _)) => {
                    if self.cfg.pma_check && !Self::pma_allows(pa, req.size as u64, false, is_store)
                    {
                        let code: u64 = if is_store || is_cbo_m { 7 } else { 5 };
                        (
                            0,
                            FaultInfo {
                                fault_valid: true,
                                fault_code: code,
                                fault_addr: req.vaddr,
                                fault_addr2: 0,
                                fault_inst: 0,
                            },
                        )
                    } else {
                        (pa, FAULT_NONE)
                    }
                }
                Err(code) => (
                    0,
                    FaultInfo {
                        fault_valid: true,
                        fault_code: code as u64,
                        fault_addr: req.vaddr,
                        fault_addr2: 0,
                        fault_inst: 0,
                    },
                ),
            };
            self.tlb_resp_q.push_back((
                TranslateResult {
                    tag: req.tag,
                    paddr,
                    fault,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                    epoch: req.epoch,
                    tlb_hint: req.tlb_hint,
                },
                tlb_ready,
            ));
        }

        // 3b. I-Cache fetch responder (Sv39 walk when active).
        for req in &ic_reqs[..ic_len] {
            let req_size = if req.size == 0 {
                self.cfg.cacheline_size
            } else {
                req.size
            };
            let mut resp = ICACHE_TO_FETCH_RESP_EMPTY;
            resp.valid = true;
            resp.txn_id = req.txn_id;
            match self.sv39_translate(
                req.vaddr,
                req.cur_priv,
                false,
                0,
                req.sum,
                req.mxr,
                req.satp,
                req.hade_m,
                req.menvcfg_pbmt,
                true,
                false,
                false,
            ) {
                Ok((pa, translated)) => {
                    if self.cfg.pma_check && !Self::pma_allows(pa, 1, true, false) {
                        resp.fault = 1; // Instruction access fault
                        resp.fault_addr = req.vaddr;
                    } else if translated || self.is_addr_loaded(pa) {
                        if req.check_only {
                            // No ICache authority in the stub:
                            // check-only misses, as mask-set
                            // fails. Never an always-hit.
                            resp.check_status = ICacheCheckStatus::CheckMiss;
                            resp.data = Bits::<512>::ZERO;
                        } else {
                            resp.check_status = ICacheCheckStatus::Data;
                            resp.data = self.mem_read_bits512(Self::norm_addr(pa), req_size);
                        }
                        resp.fault = ICACHE_FAULT_NONE;
                    } else {
                        resp.fault = ICACHE_FAULT_INSTR_PAGE_FAULT;
                        resp.fault_addr = req.vaddr;
                    }
                }
                Err(code) => {
                    resp.fault = code;
                    resp.fault_addr = req.vaddr;
                }
            }
            if self.cfg.ic_rand_en {
                let lat = self.ic_rng.ic_rand_latency();
                self.ic_rand_q.push((resp, now + lat));
            } else {
                self.ic_resp_q.push_back((resp, next_cyc));
            }
        }

        // 3c. D-Cache stores FIRST (models store buffer visibility for same-cycle loads).
        let mem_ready = next_cyc + self.cfg.mem_latency as u64;
        let exit_norm = Self::norm_addr(self.cfg.exit_addr);
        for req in &st_reqs[..st_len] {
            let pa = Self::norm_addr(req.phys_addr);
            if pa == exit_norm {
                self.exit_code = Some(req.data);
                self.halted = true;
            } else if req.cbo_type == 4 {
                // CBO.ZERO: zero full cache block.
                let sz = (req.size as usize).max(1);
                let block_addr = pa & !((sz as u64).wrapping_sub(1));
                self.mem_write(block_addr, sz, 0);
            } else if req.cbo_type >= 1 && req.cbo_type <= 3 {
                // CBO.INVAL/CLEAN/FLUSH: cache-hint no-op.
            } else if req.use_bank_map {
                let line_pa = pa & !63u64;
                for n in 0..16usize {
                    if req.bank_map[n].present {
                        let off = n + 16 * (req.bank_map[n].bankaddr as usize);
                        if off < 64 {
                            self.mem_write(line_pa.wrapping_add(off as u64), 1, req.beat_data[n] as u64);
                        }
                    }
                }
            } else {
                self.mem_write(pa, req.size as usize, req.data);
            }
            if !req.is_frag1 {
                self.st_resp_q.push_back((
                    SQStoreCompleteReq {
                        tid: 0,
                        idx: req.idx,
                        fault: 0,
                    },
                    mem_ready,
                ));
            }
        }

        // 3d. D-Cache loads AFTER stores.
        for req in &ld_reqs[..ld_len] {
            let pa = Self::norm_addr(req.paddr);
            let (data, beat_data) = if req.use_bank_map {
                let line_pa = pa & !63u64;
                let mut beat = DCACHE_BEAT_ZERO;
                for n in 0..16usize {
                    if req.bank_map[n].present {
                        let off = n + 16 * (req.bank_map[n].bankaddr as usize);
                        if off < 64 {
                            beat[n] = self.mem_read(line_pa.wrapping_add(off as u64), 1) as u8;
                        }
                    }
                }
                (0u64, beat)
            } else {
                (self.mem_read(pa, req.size as usize), DCACHE_BEAT_ZERO)
            };
            self.ld_resp_q.push_back((
                LoadDCacheResp {tid: 0,
                    idx: req.idx,
                    is_frag1: req.is_frag1,
                    data,
                    fault: 0,
                    cflow_hint: req.cflow_hint,
                    beat_data,
                    exok: req.excl,
                    retry: false,
                },
                mem_ready,
            ));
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
            "O3CoreBareMetalTb did not halt within {} cycles (committed={}, pc={:#x})",
            self.cfg.max_cycles,
            self.committed_inst_count(),
            self.commit_pc(),
        ))
    }

    // ------------------------------------------------------------------
    // Architectural readout & tracing helpers
    // ------------------------------------------------------------------

    pub fn read_xreg(&self, arch_reg: usize) -> u64 {
        let phys = self.core.control.rename_map.borrow().state_arch_map[0][REG_CLASS_INT][arch_reg];
        self.core.iew.prf.borrow().read_reg(0, phys) as u64
    }

    pub fn committed_inst_count(&self) -> u64 {
        self.core.control.commit.borrow().state_committed_inst_count[0]
    }

    pub fn commit_pc(&self) -> u64 {
        self.core.control.commit.borrow().state_pc[0]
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

/// Read the ELF64 `e_entry` field without loading segments.
pub fn read_elf_entry<P: AsRef<Path>>(elf_path: P) -> Result<u64, String> {
    let bytes = std::fs::read(elf_path.as_ref())
        .map_err(|e| format!("failed to read ELF {:?}: {e}", elf_path.as_ref()))?;
    parse_elf64_entry(&bytes)
}

/// Parse an ELF64 little-endian RISC-V image into `(e_entry, Vec<(vaddr, file_slice, memsz)>)`.
pub fn parse_elf64_entry(bytes: &[u8]) -> Result<u64, String> {
    if bytes.len() < 64 {
        return Err("ELF too short (< 64 bytes)".into());
    }
    if &bytes[0..4] != b"\x7fELF" {
        return Err("invalid ELF magic".into());
    }
    if bytes[4] != 2 || bytes[5] != 1 {
        return Err("expected ELFCLASS64 little-endian".into());
    }
    Ok(u64::from_le_bytes(bytes[24..32].try_into().unwrap()))
}

pub fn parse_elf64(bytes: &[u8]) -> Result<(u64, Vec<(u64, &[u8], usize)>), String> {
    let entry = parse_elf64_entry(bytes)?;
    let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let phentsize = u16::from_le_bytes(bytes[54..56].try_into().unwrap()) as usize;
    let phnum = u16::from_le_bytes(bytes[56..58].try_into().unwrap()) as usize;

    let mut segs = Vec::new();
    for i in 0..phnum {
        let off = phoff + i * phentsize;
        if off + 56 > bytes.len() {
            return Err("ELF program header out of bounds".into());
        }
        let p_type = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        if p_type != 1 {
            // PT_LOAD = 1
            continue;
        }
        let p_offset = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap()) as usize;
        let p_vaddr = u64::from_le_bytes(bytes[off + 16..off + 24].try_into().unwrap());
        let p_filesz = u64::from_le_bytes(bytes[off + 32..off + 40].try_into().unwrap()) as usize;
        let p_memsz = u64::from_le_bytes(bytes[off + 40..off + 48].try_into().unwrap()) as usize;
        if p_offset + p_filesz > bytes.len() {
            return Err("ELF PT_LOAD segment out of bounds".into());
        }
        segs.push((p_vaddr, &bytes[p_offset..p_offset + p_filesz], p_memsz));
    }
    Ok((entry, segs))
}

/// Build a minimal 64-bit little-endian RISC-V ELF with `PT_LOAD` segments
/// (matches `test_integration_run_elf.py::_make_minimal_elf`).
pub fn build_minimal_elf(entry: u64, segments: &[(u64, &[u8], usize)]) -> Vec<u8> {
    let ehdr_size: usize = 64;
    let phdr_size: usize = 56;
    let num_segs = segments.len();
    let mut data_start = ehdr_size + num_segs * phdr_size;
    if data_start % 4 != 0 {
        data_start += 4 - (data_start % 4);
    }

    let mut out = Vec::new();
    // e_ident
    out.extend_from_slice(b"\x7fELF");
    out.extend_from_slice(&[2, 1, 1, 0, 0]);
    out.extend_from_slice(&[0u8; 7]);
    // e_type (ET_EXEC=2), e_machine (EM_RISCV=243), e_version (1)
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&243u16.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    // e_entry, e_phoff, e_shoff
    out.extend_from_slice(&entry.to_le_bytes());
    out.extend_from_slice(&(ehdr_size as u64).to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    // e_flags, e_ehsize, e_phentsize, e_phnum, e_shentsize, e_shnum, e_shstrndx
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(ehdr_size as u16).to_le_bytes());
    out.extend_from_slice(&(phdr_size as u16).to_le_bytes());
    out.extend_from_slice(&(num_segs as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    let mut cur_off = data_start;
    for &(vaddr, data, memsz) in segments {
        out.extend_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        out.extend_from_slice(&7u32.to_le_bytes()); // RWX
        out.extend_from_slice(&(cur_off as u64).to_le_bytes());
        out.extend_from_slice(&vaddr.to_le_bytes());
        out.extend_from_slice(&vaddr.to_le_bytes());
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        out.extend_from_slice(&(memsz.max(data.len()) as u64).to_le_bytes());
        out.extend_from_slice(&0x1000u64.to_le_bytes());
        cur_off += data.len();
    }
    while out.len() < data_start {
        out.push(0);
    }
    for &(_, data, _) in segments {
        out.extend_from_slice(data);
    }
    out
}

/// Top-level `run_elf` convenience helper matching `o3_core_bare_metal_tb_cl.py::run_elf`.
pub fn run_elf<P: AsRef<Path>>(elf_path: P, mut cfg: BareMetalConfig) -> Result<u64, String> {
    let entry = read_elf_entry(elf_path.as_ref())?;
    cfg.initial_pc = Some(entry);
    let mut tb = O3CoreBareMetalTb::new(cfg);
    tb.load_elf(elf_path)?;
    tb.run_until_halt()
}
