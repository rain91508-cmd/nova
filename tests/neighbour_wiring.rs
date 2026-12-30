//! Composed neighbour-wiring tests: ICache/MMU service routing to
//! PL2 and the shared async-fault recorder, in the full `O3Cpu`
//! with backing RAM behind `pl2.pl2_mem_req` only.
//!
//! - Fetch miss is PL2-served (service response + RAM read of the
//!   code line), instructions retire; a warm loop then runs with no
//!   further ICache service responses (hit path).
//! - An Sv39 walk driven into the MMU reads PTEs through PL2 and
//!   the Svadu A/D CAS lands through PL2 (response success, PTE in
//!   PL2/RAM updated, translation result correct).
//! - Simultaneous LSQ + PL2 async fault records in one cycle are
//!   both recorded by the platform recorder (spec 3.8), with the
//!   PL2 record carrying the all-ones hart sentinel.

use nova::cl::bac_v2::BACV2;
use nova::cl::lsq_v2::psq::PsqAsyncFaultOut;
use nova::cl::o3_cpu::{AsyncFaultRecorderCL, O3Cpu, O3CpuBridgeCL};
use nova::cl::params::{DCACHE_READ_PORTS, L2_HIT_LAT};
use nova::cl::pl2_cache::{AsyncFault, PL2CacheCL, PL2_ASYNC_STORE_WRITEBACK};
use nova::cl::types::{
    CacheLineBytes, EvictNotify, ICacheMemResp, ICacheToFetchResp, ITLBResp, L1DPL2LoadResp,
    L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, MMUADResp, MMUADWrite, MMUPL2Req, MMUPL2Resp,
    PL2MemReq, PL2MemResp, PL2RefillPush, SQStoreCompleteReq, StoreToDCacheReq, TranslateReq,
    TranslateResult, CACHE_LINE_ZERO, PL2_MEM_RESP_EMPTY, REG_CLASS_INT,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, TapReceiver};

const RAM_LINES: usize = 4096; // 256 KiB, 0x0..0x4_0000

#[cl_component]
struct RamCL {
    #[state(default = [CACHE_LINE_ZERO; RAM_LINES])]
    pub mem: [CacheLineBytes; RAM_LINES],
    #[state(default = [PL2_MEM_RESP_EMPTY; 8])]
    st_resp: [PL2MemResp; 8],
    #[state(default = 0)]
    st_len: usize,
    #[pending]
    q: PendingBatch<PL2MemReq, 8>,
    #[caller]
    pub pl2_mem_resp: Caller<PL2MemResp, ()>,
}

impl RamCL {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn write_word(&mut self, paddr: u64, word: u32) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        self.mem[line][off..off + 4].copy_from_slice(&word.to_le_bytes());
    }
    fn write_u64(&mut self, paddr: u64, v: u64) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        self.mem[line][off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn read_u64(&self, paddr: u64) -> u64 {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        u64::from_le_bytes(self.mem[line][off..off + 8].try_into().unwrap())
    }
}

#[cl_impl]
impl RamCL {
    #[callee]
    pub fn pl2_mem_req(&mut self, req: PL2MemReq) {
        self.q.push(req);
    }
    #[once]
    pub fn up_respond(&mut self) {
        let mut j = 0;
        while j < self.st_len {
            if self.pl2_mem_resp.rdy() {
                self.pl2_mem_resp.call(self.st_resp[j]);
            }
            j += 1;
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        self.st_len = 0;
        for req in self.q.drain() {
            let line_idx = ((req.paddr >> 6) as usize) % RAM_LINES;
            if req.is_write {
                // Byte-merge partial writes (A/D CAS writeback etc.).
                let off = (req.paddr & 63) as usize;
                let sz = (req.size as usize).min(64 - off);
                let mut bi = 0;
                while bi < sz {
                    self.mem[line_idx][off + bi] = req.data[bi];
                    bi += 1;
                }
            }
            if self.st_len < 8 {
                self.st_resp[self.st_len] = PL2MemResp {
                    id: req.id,
                    data: if req.is_write {
                        CACHE_LINE_ZERO
                    } else {
                        self.mem[line_idx]
                    },
                    error: false,
                    exok: false,
                };
                self.st_len = self.st_len.wrapping_add(1);
            }
        }
    }
}

struct Harness {
    sim: Sim,
    cpu: O3Cpu<1, 32, 16, 16>,
    ram: CompHandle<RamCL>,
    set_pc: Caller<(usize, u64), ()>,
    ic_resp_tap: TapReceiver<ICacheMemResp, ()>,
    mem_req_tap: TapReceiver<PL2MemReq, ()>,
    mmu_req_tap: TapReceiver<MMUPL2Req, ()>,
    ad_write_tap: TapReceiver<MMUADWrite, ()>,
    ad_resp_tap: TapReceiver<MMUADResp, ()>,
    xlate_result_tap: TapReceiver<TranslateResult, ()>,
}

fn harness(ram_init: RamCL) -> Harness {
    type Pl2T = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32>;
    let mut sim = Sim::new();
    sim.set_sched_seed(42);
    let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
    let ram = sim.add_named("ram", ram_init);
    bind(
        &mut cpu.pl2.borrow_mut().pl2_mem_req,
        &ram,
        RamCL::pl2_mem_req_ref(),
    );
    bind(
        &mut ram.borrow_mut().pl2_mem_resp,
        &cpu.pl2,
        Pl2T::pl2_mem_resp_ref(),
    );
    let mut set_pc: Caller<(usize, u64), ()> = Caller::unbound();
    bind(
        &mut set_pc,
        &cpu.core.frontend.bac,
        BACV2::<1>::set_pc_ref(),
    );
    sim.declare_external(&set_pc);
    let ic_resp_tap = sim.tap(&cpu.pl2.borrow().ic_mem_resp.clone(), "ic_mem_resp");
    let mem_req_tap = sim.tap(&cpu.pl2.borrow().pl2_mem_req.clone(), "pl2_mem_req");
    let mmu_req_tap = sim.tap(&cpu.mmu.borrow().mmu_pl2_req.clone(), "mmu_pl2_req");
    let ad_write_tap = sim.tap(&cpu.mmu.borrow().mmu_pl2_ad_write.clone(), "mmu_ad_write");
    let ad_resp_tap = sim.tap(&cpu.pl2.borrow().mmu_pl2_ad_resp.clone(), "mmu_ad_resp");
    let xlate_result_tap = sim.tap(&cpu.mmu.borrow().translate_result.clone(), "xlate_result");
    sim.elaborate().expect("elaborate composed O3Cpu + RamCL");
    Harness {
        sim,
        cpu,
        ram,
        set_pc,
        ic_resp_tap,
        mem_req_tap,
        mmu_req_tap,
        ad_write_tap,
        ad_resp_tap,
        xlate_result_tap,
    }
}

fn committed(h: &Harness) -> u64 {
    h.cpu
        .core
        .control
        .commit
        .borrow()
        .state_committed_inst_count[0]
}

#[test]
fn fetch_miss_served_by_pl2_then_hit_no_service() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut ram = RamCL::construct();
            // addi x1,10; addi x2,x1,32; jal x0,0 (warm loop at 0x1008)
            ram.write_word(0x1000, 0x00a0_0093);
            ram.write_word(0x1004, 0x0200_8113);
            ram.write_word(0x1008, 0x0000_006f);
            for i in 3..32 {
                ram.write_word(0x1000 + i * 4, 0x0000_0013);
            }
            let mut h = harness(ram);
            let set_pc = h.set_pc.clone();
            h.sim.tick_with(|| set_pc.call((0, 0x1000)));
            for _ in 0..120 {
                h.sim.tick();
            }
            assert!(committed(&h) >= 10, "committed={}", committed(&h));
            let ic_resps: Vec<_> = h.ic_resp_tap.drain().into_iter().map(|e| e.args).collect();
            assert!(
                ic_resps.iter().any(|r| r.valid && !r.error),
                "fetch miss must be PL2-served: {ic_resps:?}"
            );
            let mem_reqs: Vec<_> = h.mem_req_tap.drain().into_iter().map(|e| e.args).collect();
            assert!(
                mem_reqs
                    .iter()
                    .any(|r| !r.is_write && (r.paddr & !63) == 0x1000),
                "PL2 must read code line from RAM: {mem_reqs:?}"
            );
            // Warm loop: hits only, no further ICache service.
            let c0 = committed(&h);
            for _ in 0..80 {
                h.sim.tick();
            }
            assert!(committed(&h) > c0, "loop must keep retiring");
            let late: Vec<_> = h.ic_resp_tap.drain().into_iter().map(|e| e.args).collect();
            assert!(late.is_empty(), "hit path issued service: {late:?}");
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}

#[test]
fn sv39_walk_and_ad_cas_through_pl2() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            // Sv39: root 0x1_0000 -> L1 0x1_1000 -> L0 0x1_2000.
            // VA 0x1000 code leaf -> PA 0x1000 (V|R|X|A);
            // VA 0x2000 data leaf -> PA 0x2_0000 (V|R|W, A/D clear,
            // so the load takes the Svadu CAS path; HADE is on).
            let mut ram = RamCL::construct();
            let pte = |pa: u64, flags: u64| ((pa >> 12) << 10) | flags;
            ram.write_u64(0x1_0000, pte(0x1_1000, 0x1));
            ram.write_u64(0x1_1000, pte(0x1_2000, 0x1));
            ram.write_u64(0x1_2000 + 8, pte(0x1000, 0x1 | 0x2 | 0x8 | 0x40));
            let leaf = pte(0x2_0000, 0x1 | 0x2 | 0x4);
            ram.write_u64(0x1_2000 + 16, leaf);
            ram.write_u64(0x2_0000, 42);
            // lui x3, 2 (x3 = 0x2000); ld x4, 0(x3); jal x0, 0
            ram.write_word(0x1000, 0x0000_21b7);
            ram.write_word(0x1004, 0x0001_8203);
            ram.write_word(0x1008, 0x0000_006f);
            for i in 3..32 {
                ram.write_word(0x1000 + i * 4, 0x0000_0013);
            }
            let mut h = harness(ram);
            // S-mode with Sv39 satp poked into committed CSR state.
            {
                let mut csr = h.cpu.core.iew.csr_file.borrow_mut();
                csr.csr[0].satp = (8u64 << 60) | (0x1_0000u64 >> 12);
                csr.csr[0].prv = 1;
            }
            let set_pc = h.set_pc.clone();
            h.sim.tick_with(|| set_pc.call((0, 0x1000)));
            for _ in 0..300 {
                h.sim.tick();
            }
            let mmu_reqs: Vec<_> = h.mmu_req_tap.drain().into_iter().map(|e| e.args).collect();
            assert!(
                mmu_reqs.len() >= 3,
                "walk must read PTE levels via PL2: {mmu_reqs:?}"
            );
            let ad_writes: Vec<_> = h.ad_write_tap.drain().into_iter().map(|e| e.args).collect();
            assert_eq!(ad_writes.len(), 1, "one A/D CAS: {ad_writes:?}");
            assert_eq!(ad_writes[0].paddr, 0x1_2010);
            assert_eq!(ad_writes[0].expected_pte, leaf);
            assert_eq!(ad_writes[0].new_pte, leaf | (1 << 6), "A bit set");
            let ad_resps: Vec<_> = h.ad_resp_tap.drain().into_iter().map(|e| e.args).collect();
            assert!(
                ad_resps.iter().any(|r| r.success && r.fault == 0),
                "CAS must succeed through PL2: {ad_resps:?}"
            );
            // Load result landed: x4 == 42.
            let rm = h.cpu.core.control.rename_map.borrow();
            let prf = h.cpu.core.iew.prf.borrow();
            let x4 = prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][4]);
            assert_eq!(x4, 42, "ld through Sv39 walk + PL2");
            drop(prf);
            drop(rm);
            // PTE updated in PL2 (peek) or written back to RAM.
            let in_pl2 = h
                .cpu
                .pl2
                .borrow()
                .peek_fresh(0x1_2000)
                .map(|(line, cover)| {
                    cover == u64::MAX
                        && u64::from_le_bytes(line[16..24].try_into().unwrap()) == leaf | (1 << 6)
                })
                .unwrap_or(false);
            let in_ram = h.ram.borrow().read_u64(0x1_2010) == leaf | (1 << 6);
            assert!(in_pl2 || in_ram, "A bit must land in PL2 or RAM");
            let _ = h.xlate_result_tap.drain();
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}

// Sink for the bridge callers not under test in the async unit test.
#[cl_component]
struct BridgeSinkCL {}

impl BridgeSinkCL {
    fn construct() -> Self {
        Self::cl_new()
    }
}

#[cl_impl]
impl BridgeSinkCL {
    #[callee]
    pub fn ic_resp(&mut self, _m: ICacheToFetchResp) {}
    #[callee]
    pub fn itlb_resp(&mut self, _m: ITLBResp) {}
    #[callee]
    pub fn xlate_req(&mut self, _m: TranslateReq) {}
    #[callee]
    pub fn st_req(&mut self, _m: StoreToDCacheReq) {}
    #[callee]
    pub fn ld_req(&mut self, _m: LoadToDCacheReq) {}
    #[callee]
    pub fn xlate_res(&mut self, _m: TranslateResult) {}
    #[callee]
    pub fn ld_resp(&mut self, _m: LoadDCacheResp) {}
    #[callee]
    pub fn st_comp(&mut self, _m: SQStoreCompleteReq) {}
    #[callee]
    pub fn snoop(&mut self, _m: EvictNotify) {}
    #[callee]
    pub fn pl2_ld(&mut self, _m: L1DPL2LoadResp) {}
    #[callee]
    pub fn pl2_st(&mut self, _m: L1DPL2StoreResp) {}
    #[callee]
    pub fn refill(&mut self, _m: PL2RefillPush) {}
    #[callee]
    pub fn ic_mem(&mut self, _m: ICacheMemResp) {}
    #[callee]
    pub fn mmu_resp(&mut self, _m: MMUPL2Resp) {}
    #[callee]
    pub fn ad_resp(&mut self, _m: MMUADResp) {}
    #[callee]
    pub fn irq_in(&mut self, _m: (usize, bool)) {}
    #[callee]
    pub fn ic_pf_in(&mut self, _m: nova::cl::pl2_cache::IcPrefetchPush) {}
    #[callee]
    pub fn snoop_req_in(&mut self, _m: nova::cl::types::SnoopInvReq) {}
    #[callee]
    pub fn ic_inv_in(&mut self, _m: nova::cl::types::IcInvReq) {}
    #[callee]
    pub fn snoop_ack_in(&mut self, _m: nova::cl::types::SnoopInvAck) {}
    #[callee]
    pub fn ic_ack_in(&mut self, _m: nova::cl::types::IcInvAck) {}
    #[callee]
    pub fn release_ack_in(&mut self, _m: nova::cl::types::ReleaseAck) {}
}

#[test]
fn simultaneous_lsq_and_pl2_async_faults_both_recorded() {
    // Bridge + recorder unit: both producers fire in the same cycle
    // into the shared ring. (Composed producer binds are elaborated
    // by the fetch/walk tests above; a second testbench caller on
    // either intake would violate the unique-call-site rule.)
    let mut sim = Sim::new();
    sim.set_sched_seed(42);
    let bridge = sim.add_named("bridge", O3CpuBridgeCL::construct());
    let recorder = sim.add_named("recorder", AsyncFaultRecorderCL::construct());
    let sink = sim.add_named("sink", BridgeSinkCL::construct());
    {
        let mut br = bridge.borrow_mut();
        bind(&mut br.fe_icache_resp, &sink, BridgeSinkCL::ic_resp_ref());
        bind(&mut br.fe_icache_resp2, &sink, BridgeSinkCL::ic_resp_ref());
        bind(&mut br.ic_itlb_resp, &sink, BridgeSinkCL::itlb_resp_ref());
        bind(&mut br.ic_itlb_resp2, &sink, BridgeSinkCL::itlb_resp_ref());
        bind(
            &mut br.mmu_translate_req,
            &sink,
            BridgeSinkCL::xlate_req_ref(),
        );
        bind(&mut br.l1d_store_pa_req, &sink, BridgeSinkCL::st_req_ref());
        bind(&mut br.l1d_load_pa_req, &sink, BridgeSinkCL::ld_req_ref());
        bind(
            &mut br.lsq_translate_result,
            &sink,
            BridgeSinkCL::xlate_res_ref(),
        );
        bind(&mut br.lq_dcache_resp, &sink, BridgeSinkCL::ld_resp_ref());
        bind(
            &mut br.sq_store_complete,
            &sink,
            BridgeSinkCL::st_comp_ref(),
        );
        bind(&mut br.lsq_snoop_inv, &sink, BridgeSinkCL::snoop_ref());
        bind(&mut br.l1d_pl2_load_resp, &sink, BridgeSinkCL::pl2_ld_ref());
        bind(
            &mut br.l1d_pl2_store_resp,
            &sink,
            BridgeSinkCL::pl2_st_ref(),
        );
        bind(&mut br.l1d_refill_push, &sink, BridgeSinkCL::refill_ref());
        bind(&mut br.ic_mem_resp_out, &sink, BridgeSinkCL::ic_mem_ref());
        bind(&mut br.ic_pf_push_out, &sink, BridgeSinkCL::ic_pf_in_ref());
        bind(
            &mut br.mmu_pl2_resp_out,
            &sink,
            BridgeSinkCL::mmu_resp_ref(),
        );
        bind(&mut br.mmu_ad_resp_out, &sink, BridgeSinkCL::ad_resp_ref());
        bind(
            &mut br.async_fault_record_out,
            &recorder,
            AsyncFaultRecorderCL::record_ref(),
        );
        bind(
            &mut br.l1d_snoop_inv_req_out,
            &sink,
            BridgeSinkCL::snoop_req_in_ref(),
        );
        bind(&mut br.ic_inv_req_out, &sink, BridgeSinkCL::ic_inv_in_ref());
        bind(
            &mut br.pl2_snoop_ack_out,
            &sink,
            BridgeSinkCL::snoop_ack_in_ref(),
        );
        bind(&mut br.pl2_ic_ack_out, &sink, BridgeSinkCL::ic_ack_in_ref());
        bind(
            &mut br.release_ack_out,
            &sink,
            BridgeSinkCL::release_ack_in_ref(),
        );
    }
    {
        let mut rec = recorder.borrow_mut();
        bind(&mut rec.irq_out, &sink, BridgeSinkCL::irq_in_ref());
    }
    let mut lsq_in: Caller<PsqAsyncFaultOut, ()> = Caller::unbound();
    bind(
        &mut lsq_in,
        &bridge,
        O3CpuBridgeCL::lsq_async_fault_in_ref(),
    );
    sim.declare_external(&lsq_in);
    let mut pl2_in: Caller<AsyncFault, ()> = Caller::unbound();
    bind(
        &mut pl2_in,
        &bridge,
        O3CpuBridgeCL::pl2_async_fault_in_ref(),
    );
    sim.declare_external(&pl2_in);
    sim.elaborate().expect("elaborate bridge + recorder");

    sim.tick_with(|| {
        lsq_in.call(PsqAsyncFaultOut {
            valid: true,
            tid: 0,
            fault_type: 2, // nc_store_comp
            addr: 0x4000,
            priv_mode: 1,
        });
        pl2_in.call(AsyncFault {
            kind: PL2_ASYNC_STORE_WRITEBACK,
            line_addr: 0x8000,
            hart: usize::MAX,
            priv_mode: 3,
        });
    });
    for _ in 0..8 {
        sim.tick();
    }
    let rec = recorder.borrow();
    assert_eq!(rec.state_count.get(), 2, "both records counted");
    assert_eq!(rec.state_overflow.get(), 0);
    assert_eq!(rec.state_log_len, 2);
    let log = &rec.state_log[..2];
    assert!(
        log.iter()
            .any(|r| r.tid == 0 && r.fault_type == 2 && r.addr == 0x4000 && r.priv_mode == 1),
        "LSQ record: {log:?}"
    );
    assert!(
        log.iter().any(|r| r.tid == usize::MAX
            && r.fault_type == PL2_ASYNC_STORE_WRITEBACK
            && r.addr == 0x8000
            && r.priv_mode == 3),
        "PL2 record with hart sentinel: {log:?}"
    );
}
