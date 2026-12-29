//! End-to-end elaboration, dependent RV64I instruction execution/retirement
//! (RAW wakeup + PRF writeback + architectural RenameMap commit), reset, and
//! FST waveform trace test for the composed 35-component O3Core
//! (FrontendV2 [10] + O3Control [6] + IEW [19]).

use nova::cl::bac_v2::BACV2;
use nova::cl::frontend::FrontendBridgeCL;
use nova::cl::lsq_v2::psq::PsqAsyncFaultOut;
use nova::cl::icache_v2::FetchReqLanes;
use nova::cl::o3_core::O3Core;
use nova::cl::types::{
    FetchToICacheReq, ICacheFlushReq, ICacheToFetchResp, LoadToDCacheReq,
    StoreToDCacheReq, TranslateReq, WBFaultEvent, FETCH_TO_ICACHE_REQ_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, REG_CLASS_INT,
};
use ratchet::{bind, cl_component, cl_impl, Bits, Caller, PendingBatch, Sim};

#[cl_component]
struct MemBoundarySink {
    #[state(default = [FETCH_TO_ICACHE_REQ_EMPTY; 8])]
    pub ic_items: [FetchToICacheReq; 8],
    #[state(default = 0)]
    pub ic_reqs: usize,
    #[pending]
    pub q_ic: PendingBatch<FetchToICacheReq, 16>,
    #[pending]
    pub q_fl: PendingBatch<ICacheFlushReq, 16>,
    #[pending]
    pub q_mmu: PendingBatch<TranslateReq, 16>,
    #[pending]
    pub q_ld: PendingBatch<LoadToDCacheReq, 16>,
    #[pending]
    pub q_st: PendingBatch<StoreToDCacheReq, 16>,
    #[pending]
    pub q_flt: PendingBatch<WBFaultEvent, 16>,
    #[pending]
    pub q_afault: PendingBatch<PsqAsyncFaultOut, 16>,
}
impl MemBoundarySink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MemBoundarySink {
    #[callee]
    pub fn ic_req(&mut self, r: FetchReqLanes) -> usize {
        let mut i = 0;
        while i < r.count {
            self.q_ic.push(r.reqs[i]);
            i += 1;
        }
        r.count
    }
    #[callee]
    pub fn ic_flush(&mut self, r: ICacheFlushReq) {
        self.q_fl.push(r);
    }
    #[callee]
    pub fn mmu_req(&mut self, r: TranslateReq) {
        self.q_mmu.push(r);
    }
    #[callee]
    pub fn dc_ld(&mut self, r: LoadToDCacheReq) {
        self.q_ld.push(r);
    }
    #[callee]
    pub fn dc_st(&mut self, r: StoreToDCacheReq) {
        self.q_st.push(r);
    }
    #[callee]
    pub fn fault(&mut self, r: WBFaultEvent) {
        self.q_flt.push(r);
    }
    #[callee]
    pub fn afault(&mut self, r: PsqAsyncFaultOut) {
        self.q_afault.push(r);
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.q_ic.drain() {
            if self.ic_reqs < 8 {
                self.ic_items[self.ic_reqs] = r;
            }
            self.ic_reqs += 1;
        }
        for _ in self.q_fl.drain() {}
        for _ in self.q_mmu.drain() {}
        for _ in self.q_ld.drain() {}
        for _ in self.q_st.drain() {}
        for _ in self.q_flt.drain() {}
        for _ in self.q_afault.drain() {}
    }
}

fn pack_words(words: &[(usize, u32)]) -> Bits<512> {
    let mut b = Bits::<512>::ZERO;
    for &(slot32, w) in words {
        let mut v = Bits::<512>::from_u64(w as u64);
        v = v << (slot32 * 32);
        b = b | v;
    }
    b
}

#[test]
fn test_o3_core_35_component_elaborate_execute_retire_reset_and_fst() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut sim = Sim::new();
            sim.set_sched_seed(42);

            let core: O3Core<1, 32, 16, 16> = O3Core::build(&mut sim, "core", 1, false);
            let sink = sim.add_named("mem_sink", MemBoundarySink::construct());

            {
                let mut f = core.frontend.fetch.borrow_mut();
                bind(&mut f.icache_req, &sink, MemBoundarySink::ic_req_ref());
                bind(&mut f.icache_flush, &sink, MemBoundarySink::ic_flush_ref());
            }
            bind(
                &mut core.iew.lsq.borrow_mut().translate_req,
                &sink,
                MemBoundarySink::mmu_req_ref(),
            );
            bind(
                &mut core.iew.lsq.borrow_mut().dcache_load_req,
                &sink,
                MemBoundarySink::dc_ld_ref(),
            );
            bind(
                &mut core.iew.lsq.borrow_mut().dcache_store_pa_req,
                &sink,
                MemBoundarySink::dc_st_ref(),
            );
            bind(
                &mut core.iew.write_back.borrow_mut().wb_fault,
                &sink,
                MemBoundarySink::fault_ref(),
            );

            bind(
                &mut core.iew.lsq.borrow_mut().async_fault_record,
                &sink,
                MemBoundarySink::afault_ref(),
            );
            let mut set_pc_in: Caller<(usize, u64), ()> = Caller::unbound();
            let mut ic_resp_in: Caller<ICacheToFetchResp, ()> = Caller::unbound();
            bind(&mut set_pc_in, &core.frontend.bac, BACV2::<1>::set_pc_ref());
            bind(
                &mut ic_resp_in,
                &core.frontend.bridge,
                FrontendBridgeCL::<1>::icache_resp_ref(),
            );
            sim.declare_external(&set_pc_in);
            sim.declare_external(&ic_resp_in);

            sim.elaborate()
                .expect("elaborate composed 35-component O3Core");

            // 1. Seed PC = 0x1000 and wait for Fetch to issue I-cache request.
            sim.tick_with(|| set_pc_in.call((0, 0x1000)));
            for _ in 0..8 {
                sim.tick();
                if sink.borrow().ic_reqs >= 1 {
                    break;
                }
            }
            assert!(sink.borrow().ic_reqs >= 1);
            let req0 = sink.borrow().ic_items[0];
            assert_eq!(req0.vaddr, 0x1000);

            // 2. Return 2 dependent RV64I instructions at 0x1000:
            //    0x1000: addi x1, x0, 7    (0x0070_0093) -> x1 = 7
            //    0x1004: addi x2, x1, 35   (0x0230_8113) -> x2 = 42 (RAW on x1!)
            let mut resp0 = ICACHE_TO_FETCH_RESP_EMPTY;
            resp0.valid = true;
            resp0.txn_id = req0.txn_id;
            resp0.data = pack_words(&[(0, 0x0070_0093), (1, 0x0230_8113)]);
            sim.tick_with(|| ic_resp_in.call(resp0));

            // 3. Advance pipeline through Fetch -> Decode -> Rename -> Dispatch ->
            //    IQ (RAW wakeup) -> ReadOperand -> FUPool -> WriteBack -> ROB -> Commit.
            for _ in 0..24 {
                sim.tick();
            }
            assert!(
                core.control.commit.borrow().state_committed_inst_count[0] >= 2,
                "expected >= 2 retired instructions, got {}",
                core.control.commit.borrow().state_committed_inst_count[0]
            );
            let x1_phys = core.control.rename_map.borrow().state_arch_map[0][REG_CLASS_INT][1];
            let x2_phys = core.control.rename_map.borrow().state_arch_map[0][REG_CLASS_INT][2];
            assert_eq!(core.iew.prf.borrow().read_reg(0, x1_phys), 7);
            assert_eq!(core.iew.prf.borrow().read_reg(0, x2_phys), 42);

            // 4. Reset + FST trace smoke.
            let path = std::env::temp_dir().join("nova_o3_core_trace.fst");
            sim.trace_fst(&path).expect("trace starts");
            sim.tick_reset();
            sim.trace_finish().expect("trace finish");
            let bytes = std::fs::read(&path).expect("fst readable");
            assert!(bytes.len() > 100);
            let _ = std::fs::remove_file(&path);
        })
        .expect("spawn o3_core test thread");
    handle.join().expect("o3_core test thread panicked");
}
