//! End-to-end integration tests for LSQParentCL wired to real LQCoreCL,
//! SQStoreCL, StoreSet, and MMUCL: dispatch-time LQ/SQ allocation + sq_snap,
//! MMU bare translation + ADR-0022 tag routing, store-to-load forwarding
//! across the full LSQ subsystem, squash epoch bump, seed invariance, reset,
//! and FST trace.

use nova::cl::lq_core::LQCoreCL;
use nova::cl::lsq_parent::LSQParentCL;
use nova::cl::mmu::MMUCL;
use nova::cl::params::MAX_DEST_REGS;
use nova::cl::sq_store::SQStoreCL;
use nova::cl::store_set::StoreSet;
use nova::cl::types::{
    FUEarlyCompleteMsg, IEWCommitLsqSquash, ITLBResp, LSQExecLoadReq, LSQExecStoreReq, LSQExecuteRespBundle,
    LSQInsertLoadReq, LSQInsertStoreReq, LSQSquashReq, LoadToDCacheReq, MMUADWrite, MMUPL2Req,
    SQSetStoreDataReq, StoreToDCacheReq, VMContext, FAULT_NONE, ITLB_RESP_EMPTY,
    VM_CONTEXT_M_BARE, WB_INFO_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

type ParentDUT = LSQParentCL<8, 8, 1>;
type LqDUT = LQCoreCL<8, 1, 2, 2, 4>;
type SqDUT = SQStoreCL<8, 1, 1, 2>;
type MmuDUT = MMUCL<8, 4, 8, 8, 4, 2, 4, 8>;
type SsDUT = StoreSet<64, 64, 8, 8>;

#[cl_component]
struct ExecRespSink {
    #[state(default = [LSQExecuteRespBundle { valid: false, seqnum: 0, tid: 0, rob_idx: 0, alloc_no: 0, result: 0, vec_result: 0, vec_result_valid: false, fault_info: FAULT_NONE, is_sc: false, is_async: false, squashed: false, dest_count: 0, dest_valid: true, wbinfo: WB_INFO_EMPTY, cluster_id: 0, iq_local_id: 0 }; 8])]
    pub items: [LSQExecuteRespBundle<MAX_DEST_REGS>; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<LSQExecuteRespBundle<MAX_DEST_REGS>, 8>,
}
impl ExecRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ExecRespSink {
    #[callee]
    pub fn recv(&mut self, msg: LSQExecuteRespBundle<MAX_DEST_REGS>) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 8 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct NullSink {}
impl NullSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl NullSink {
    #[callee]
    pub fn load_req(&mut self, _m: LoadToDCacheReq) {}
    #[callee]
    pub fn store_req(&mut self, _m: StoreToDCacheReq) {}
    #[callee]
    pub fn pair(&mut self, _m: (usize, usize)) {}
    #[callee]
    pub fn pair2(&mut self, _m: (usize, usize)) {}
    #[callee]
    pub fn early(&mut self, _m: FUEarlyCompleteMsg) {}
    #[callee]
    pub fn reg(&mut self, _m: usize) {}
    #[callee]
    pub fn u64_in(&mut self, _m: u64) {}
    #[callee]
    pub fn itlb_r(&mut self, _m: ITLBResp) {}
    #[callee]
    pub fn pl2_r(&mut self, _m: MMUPL2Req) {}
    #[callee]
    pub fn ad_w(&mut self, _m: MMUADWrite) {}
    #[callee]
    pub fn vm_read(&self, _tid: usize) -> VMContext {
        VM_CONTEXT_M_BARE
    }
    #[callee]
    pub fn clear_lfst_noop(&mut self, _m: (usize, usize)) {}
    #[callee]
    pub fn exec_resp_noop(&mut self, _m: LSQExecuteRespBundle<MAX_DEST_REGS>) {}
    #[callee]
    pub fn viol_squash_noop(&mut self, _m: IEWCommitLsqSquash) {}
}

struct Harness {
    sim: Sim,
    parent: CompHandle<ParentDUT>,
    lq: CompHandle<LqDUT>,
    sq: CompHandle<SqDUT>,
    exec_resp: CompHandle<ExecRespSink>,
    ins_ld: Caller<LSQInsertLoadReq, usize>,
    ins_st: Caller<LSQInsertStoreReq, usize>,
    ex_ld: Caller<LSQExecLoadReq, ()>,
    ex_st: Caller<LSQExecStoreReq, ()>,
    ex_sd: Caller<SQSetStoreDataReq, ()>,
    sq_in: Caller<LSQSquashReq, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let parent = sim.add_named("lsq_parent", ParentDUT::construct());
        let lq = sim.add_named("lq", LqDUT::construct());
        let sq = sim.add_named("sq", SqDUT::construct());
        let ss = sim.add_named("ss", SsDUT::construct_default(1000));
        let mmu = sim.add_named("mmu", MmuDUT::construct());
        let exec_resp = sim.add_named("exec_resp", ExecRespSink::construct());
        let sink = sim.add_named("sink", NullSink::construct());
        let sink_sq = sim.add_named("sink_sq", NullSink::construct());

        // Wire LSQParent <-> LQ, SQ, StoreSet, MMU.
        {
            let mut p = parent.borrow_mut();
            bind(&mut p.lq_insert, &lq, LqDUT::insert_ref());
            bind(&mut p.sq_insert, &sq, SqDUT::insert_ref());
            bind(&mut p.lq_set_exec_fields, &lq, LqDUT::set_execute_fields_ref());
            bind(&mut p.sq_set_exec_fields, &sq, SqDUT::set_execute_fields_ref());
            bind(&mut p.sq_set_store_data, &sq, SqDUT::set_store_data_ref());
            bind(&mut p.lq_set_phys_addr, &lq, LqDUT::set_phys_addr_ref());
            bind(&mut p.sq_set_phys_addr, &sq, SqDUT::set_phys_addr_ref());
            bind(&mut p.lq_commit_loads, &lq, LqDUT::commit_loads_ref());
            bind(&mut p.sq_commit_stores, &sq, SqDUT::commit_stores_ref());
            bind(&mut p.sq_non_spec_release, &sq, SqDUT::non_spec_release_ref());
            bind(&mut p.lq_squash_entry, &lq, LqDUT::squash_entry_ref());
            bind(&mut p.sq_squash_entry, &sq, SqDUT::squash_entry_ref());
            bind(&mut p.translate_req, &mmu, MmuDUT::translate_req_ref());
            bind(&mut p.ss_check_inst, &ss, SsDUT::check_inst_ref());
            bind(&mut p.ss_populate_lfst, &ss, SsDUT::populate_lfst_ref());
            bind(&mut p.ss_squash, &ss, SsDUT::squash_ref());
            bind(&mut p.csr_vm_read, &sink, NullSink::vm_read_ref());
        }
        // Wire MMU -> LSQParent.
        {
            let mut m = mmu.borrow_mut();
            bind(&mut m.translate_result, &parent, ParentDUT::translate_result_ref());
            bind(&mut m.itlb_resp, &sink, NullSink::itlb_r_ref());
            bind(&mut m.mmu_pl2_req, &sink, NullSink::pl2_r_ref());
            bind(&mut m.mmu_pl2_ad_write, &sink, NullSink::ad_w_ref());
        }
        // Wire LQ <-> SQ.
        {
            let mut l = lq.borrow_mut();
            bind(&mut l.forward_query, &sq, SqDUT::forward_query_ref());
            bind(&mut l.dcache_load_req, &sink, NullSink::load_req_ref());
            bind(&mut l.lsq_execute_resp, &exec_resp, ExecRespSink::recv_ref());
            bind(&mut l.fu_real_complete, &sink, NullSink::pair_ref());
            bind(&mut l.fu_early_complete, &sink, NullSink::early_ref());
            bind(&mut l.fu_nack, &sink, NullSink::pair2_ref());
            bind(&mut l.sb_set_reg, &sink, NullSink::reg_ref());
            bind(&mut l.set_reservation, &sq, SqDUT::set_reservation_ref());
            bind(&mut l.set_amo_data, &sq, SqDUT::set_amo_data_ref());
            bind(&mut l.lsq_violation_squash, &sink, NullSink::viol_squash_noop_ref());
        }
        {
            let mut s = sq.borrow_mut();
            bind(&mut s.dcache_store_pa_req, &sink, NullSink::store_req_ref());
            bind(&mut s.violation_check, &lq, LqDUT::violation_check_ref());
            bind(&mut s.store_complete_notify, &sink, NullSink::u64_in_ref());
            bind(&mut s.clear_lfst, &sink, NullSink::clear_lfst_noop_ref());
            bind(&mut s.oldest_unscanned_update, &lq, LqDUT::oldest_unscanned_update_ref());
            bind(&mut s.lsq_execute_resp, &sink, NullSink::exec_resp_noop_ref());
            bind(&mut s.fu_real_complete, &sink_sq, NullSink::pair_ref());
            bind(&mut s.sb_set_reg, &sink_sq, NullSink::reg_ref());
        }

        let mut ins_ld = Caller::unbound();
        let mut ins_st = Caller::unbound();
        let mut ex_ld = Caller::unbound();
        let mut ex_st = Caller::unbound();
        let mut ex_sd = Caller::unbound();
        let mut sq_in = Caller::unbound();

        bind(&mut ins_ld, &parent, ParentDUT::insert_load_ref());
        bind(&mut ins_st, &parent, ParentDUT::insert_store_ref());
        bind(&mut ex_ld, &parent, ParentDUT::execute_load_ref());
        bind(&mut ex_st, &parent, ParentDUT::execute_store_ref());
        bind(&mut ex_sd, &parent, ParentDUT::execute_store_data_ref());
        bind(&mut sq_in, &parent, ParentDUT::squash_ref());

        sim.declare_external(&ins_ld);
        sim.declare_external(&ins_st);
        sim.declare_external(&ex_ld);
        sim.declare_external(&ex_st);
        sim.declare_external(&ex_sd);
        sim.declare_external(&sq_in);
        sim.elaborate().expect("elaborate LSQParentCL + LQ + SQ + StoreSet + MMU");

        let _ = ITLB_RESP_EMPTY;
        Harness {
            sim,
            parent,
            lq,
            sq,
            exec_resp,
            ins_ld,
            ins_st,
            ex_ld,
            ex_st,
            ex_sd,
            sq_in,
        }
    }
}

#[test]
fn test_lsq_parent_full_store_to_load_forwarding_and_squash_epoch() {
    let mut h = Harness::new(Some(42));
    let ist = h.ins_st.clone();
    let ild = h.ins_ld.clone();
    let est = h.ex_st.clone();
    let esd = h.ex_sd.clone();
    let eld = h.ex_ld.clone();
    let sqc = h.sq_in.clone();

    // 1. Dispatch store (alloc_no=1, 8B) then load (alloc_no=2, 8B).
    let mut s_idx = 0;
    let mut l_idx = 0;
    h.sim.tick_with(|| {
        let mut sreq = LSQInsertStoreReq::default();
        sreq.seqnum = 1;
        sreq.alloc_no = 1;
        sreq.mem_size = 8;
        s_idx = ist.call(sreq);

        let mut lreq = LSQInsertLoadReq::default();
        lreq.seqnum = 2;
        lreq.alloc_no = 2;
        lreq.mem_size = 8;
        lreq.dest_phys_reg = 10;
        lreq.dest_valid = true;
        l_idx = ild.call(lreq);
    });
    assert_eq!(s_idx, 0);
    assert_eq!(l_idx, 0);
    h.sim.tick();

    // 2. Execute store addr + data (0xCAFE_BABE_1234_5678 @ 0x8000_2000).
    h.sim.tick_with(|| {
        est.call(LSQExecStoreReq {
            sq_idx: s_idx,
            eff_addr: 0x8000_2000,
            tid: 0,
            squashed: false,
            cluster_id: 4,
            iq_local_id: 0,
        });
        esd.call(SQSetStoreDataReq {
            idx: s_idx,
            data: 0xCAFE_BABE_1234_5678,
        });
    });
    // Wait for MMU bare translation -> LSQParent -> SQStore.
    for _ in 0..3 {
        h.sim.tick();
    }
    assert!(h.sq.borrow().state_sq[0].eff_addr_valid);

    // 3. Execute load @ 0x8000_2000 -> MMU -> LSQParent -> LQCore -> SQStore forward_query -> ExecResp!
    h.sim.tick_with(|| {
        eld.call(LSQExecLoadReq {
            lq_idx: l_idx,
            eff_addr: 0x8000_2000,
            tid: 0,
            squashed: false,
            is_vec: false,
            cluster_id: 4,
            iq_local_id: 1,
        });
    });
    for _ in 0..4 {
        h.sim.tick();
    }
    assert_eq!(h.exec_resp.borrow().len, 1);
    assert_eq!(h.exec_resp.borrow().items[0].result, 0xCAFE_BABE_1234_5678);

    // 4. Squash after alloc_no=0 -> bumps epoch & invalidates both LQ and SQ entries!
    let ep0 = h.parent.borrow().state_epoch[0];
    h.sim.tick_with(|| {
        sqc.call(LSQSquashReq {
            tid: 0,
            boundary_alloc_no: 0,
        })
    });
    h.sim.tick();
    assert_eq!(h.parent.borrow().state_epoch[0], ep0 + 1);
    assert_eq!(h.lq.borrow().state_lq_count[0], 0);
    assert_eq!(h.sq.borrow().state_store_count[0], 0);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_lsq_parent_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
