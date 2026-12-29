//! End-to-end integration tests for the composed 19-component IEW execution
//! subsystem (DispatchCL + IQCL + 5 cluster IQs + 5 ReadOperand clusters +
//! FUPoolCL + WriteBack + LSQParentCL + LQCoreCL + SQStoreCL + StoreSet +
//! PhysRegFile + Scoreboard + CSRFile + IEWBridgeCL + IEWAdapterCL):
//! 1. Dispatch ADDI x3, x1, 42 -> IntCluster -> ReadOperandIntCL -> FUPoolCL
//!    -> WriteBack -> PhysRegFile write + Scoreboard ready + WBToROBUpdate.
//! 2. Dispatch mispredicted BEQ -> BranchCluster -> ReadOperandBranchCL ->
//!    FUPoolCL -> WriteBack -> IEWBridgeCL -> IEWToCommitReq branch squash.
//! 3. IEWSquashReq fanout, reset, and FST trace.

use nova::cl::dispatch::DispatchCL;
use ratchet::ProbeVal;
use nova::cl::iew::{IEWBridgeCL, IEW};
use nova::cl::lsq_v2::psq::PsqAsyncFaultOut;
use nova::cl::params::{ISSUE_WIDTH_BRANCH, MAX_DEST_REGS, MAX_WIDTH};
use nova::cl::types::{
    IEWBackwardContrib, IEWSquashReq, IEWToCommitReq, InstCategory, LoadToDCacheReq, PhysRegId,
    RenameInstRecord, RenameToIEWReq, SreThreadShadow, StoreToDCacheReq, TranslateReq,
    WBFaultEvent, WBToROBUpdate, IEW_CMT_BRANCH_SQ_EMPTY, IEW_CMT_LSQ_SQ_EMPTY, REG_CLASS_INT,
    RENAME_INST_RECORD_EMPTY, SRE_THREAD_SHADOW_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

#[cl_component]
struct RobWbSink {
    #[state(default = 0)]
    pub count: usize,
    #[state(default = 0)]
    pub last_rob_idx: usize,
    #[pending]
    pub q: PendingBatch<WBToROBUpdate<MAX_WIDTH, MAX_DEST_REGS>, 8>,
}
impl RobWbSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl RobWbSink {
    #[callee]
    pub fn recv(&mut self, msg: WBToROBUpdate<MAX_WIDTH, MAX_DEST_REGS>) {
        self.q.push(msg);
    }
    #[callee]
    pub fn fault(&mut self, _msg: WBFaultEvent) {}
    #[callee]
    pub fn sre_query(&self) -> [SreThreadShadow; 1] {
        [SRE_THREAD_SHADOW_EMPTY; 1]
    }
    #[callee]
    pub fn fflags_none(&self, _tid: usize) -> Option<usize> {
        None
    }
    #[callee]
    pub fn instret_zero(&self, _tid: usize) -> Option<u64> {
        Some(0)
    }
    #[callee]
    pub fn mmu_sink(&mut self, _req: TranslateReq) {}
    #[callee]
    pub fn afault_sink(&mut self, _req: PsqAsyncFaultOut) {}
    #[callee]
    pub fn dc_ld_sink(&mut self, _req: LoadToDCacheReq) {}
    #[callee]
    pub fn dc_st_sink(&mut self, _req: StoreToDCacheReq) {}
    #[callee]
    pub fn bc_sink(&mut self, _bc: IEWBackwardContrib<1>) {}
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            let mut i = 0;
            while i < MAX_WIDTH {
                if m.valid[i] {
                    self.count += 1;
                    self.last_rob_idx = m.rob_idx[i];
                }
                i += 1;
            }
        }
    }
}

#[cl_component]
struct CommitReqSink {
    #[state(default = [IEWToCommitReq { branch_resolves: [None; ISSUE_WIDTH_BRANCH], ic_squash_branch: [IEW_CMT_BRANCH_SQ_EMPTY; 1], ic_squash_lsq: [IEW_CMT_LSQ_SQ_EMPTY; 1] }; 8])]
    pub items: [IEWToCommitReq<1>; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<IEWToCommitReq<1>, 8>,
}
impl CommitReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl CommitReqSink {
    #[callee]
    pub fn recv(&mut self, msg: IEWToCommitReq<1>) {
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

fn mk_addi(seq: u64, rob_idx: usize, src_phys: usize, dst_phys: usize, imm: i32) -> RenameInstRecord {
    // addi rd, rs1, imm -> ((imm & 0xFFF) << 20) | (rs1 << 15) | (0 << 12) | (rd << 7) | 0x13
    let mach = (((imm as u32) & 0xFFF) << 20) | (1 << 15) | (3 << 7) | 0x13;
    let mut r = RENAME_INST_RECORD_EMPTY;
    r.seqnum = ProbeVal::new(seq);
    r.tid = 0;
    r.pc = 0x1000 + seq * 4;
    r.num_srcs = 1;
    r.num_dests = 1;
    r.static_opcode = mach;
    r.category = InstCategory::IntAluRi;
    r.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: src_phys,
        flat_index: src_phys,
    };
    r.src_ready[0] = true;
    r.phys_dest_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: dst_phys,
        flat_index: dst_phys,
    };
    r.inst_size = 4;
    r.rob_idx = rob_idx;
    r.alloc_no = seq as i64;
    r
}

fn mk_beq_taken_misp(seq: u64, rob_idx: usize, p1: usize, p2: usize) -> RenameInstRecord {
    // beq x1, x2, +16: imm=16 -> bit[4:1]=8 -> (8 << 8) | (2 << 20) | (1 << 15) | 0x63
    let mach = (2 << 20) | (1 << 15) | (8 << 8) | 0x63;
    let mut r = RENAME_INST_RECORD_EMPTY;
    r.seqnum = ProbeVal::new(seq);
    r.tid = 0;
    r.pc = 0x2000;
    r.pred_pc = 0x2004; // predicted NOT-taken, but regs are equal -> mispredict to 0x2010!
    r.num_srcs = 2;
    r.num_dests = 0;
    r.static_opcode = mach;
    r.category = InstCategory::Branch;
    r.is_control = true;
    r.phys_src_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: p1,
        flat_index: p1,
    };
    r.phys_src_reg[1] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: p2,
        flat_index: p2,
    };
    r.src_ready[0] = true;
    r.src_ready[1] = true;
    r.inst_size = 4;
    r.rob_idx = rob_idx;
    r.alloc_no = seq as i64;
    r
}

#[test]
fn test_iew_end_to_end_alu_writeback_branch_mispredict_squash_and_fst() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(run_iew_end_to_end)
        .expect("spawn test thread")
        .join()
        .expect("iew test thread panicked");
}

fn run_iew_end_to_end() {
    let mut sim = Sim::new();
    sim.set_sched_seed(42);

    let iew: IEW<1, 16, 16> = IEW::build(&mut sim, "iew");
    let rob_sink = sim.add_named("rob_sink", RobWbSink::construct());
    let cmt_sink = sim.add_named("cmt_sink", CommitReqSink::construct());

    // Wire IEW external boundary ports to test sinks.
    {
        let mut wb = iew.write_back.borrow_mut();
        bind(&mut wb.wb_rob_update, &rob_sink, RobWbSink::recv_ref());
        bind(&mut wb.wb_fault, &rob_sink, RobWbSink::fault_ref());
    }
    bind(&mut iew.iq.borrow_mut().rob_sre_query, &rob_sink, RobWbSink::sre_query_ref());
    {
        let mut cs = iew.csr_file.borrow_mut();
        bind(&mut cs.fflags_arch_read, &rob_sink, RobWbSink::fflags_none_ref());
        bind(&mut cs.instret_count_read, &rob_sink, RobWbSink::instret_zero_ref());
    }
    bind(&mut iew.lsq.borrow_mut().translate_req, &rob_sink, RobWbSink::mmu_sink_ref());
    bind(&mut iew.lsq.borrow_mut().dcache_load_req, &rob_sink, RobWbSink::dc_ld_sink_ref());
    bind(&mut iew.lsq.borrow_mut().dcache_store_pa_req, &rob_sink, RobWbSink::dc_st_sink_ref());
    bind(&mut iew.lsq.borrow_mut().async_fault_record, &rob_sink, RobWbSink::afault_sink_ref());
    {
        let mut br = iew.bridge.borrow_mut();
        bind(&mut br.iew_to_commit, &cmt_sink, CommitReqSink::recv_ref());
        bind(&mut br.bc_out, &rob_sink, RobWbSink::bc_sink_ref());
    }

    let mut ren_in: Caller<RenameToIEWReq, ()> = Caller::unbound();
    let mut sq_in: Caller<IEWSquashReq, ()> = Caller::unbound();
    bind(&mut ren_in, &iew.dispatch, DispatchCL::<1, MAX_WIDTH, { 2 * MAX_WIDTH }>::rename_to_iew_ref());
    bind(&mut sq_in, &iew.bridge, IEWBridgeCL::<1>::ic_squash_ref());

    sim.declare_external(&ren_in);
    sim.declare_external(&sq_in);
    sim.elaborate().expect("elaborate composed 19-block IEW subsystem");

    // 1. Seed PRF p1 = 100 and p2 = 100 via real ADDI p1 = p0 + 100 and ADDI p2 = p0 + 100.
    let mut seed = RenameToIEWReq::default();
    seed.size = 2;
    seed.valid[0] = true;
    seed.valid[1] = true;
    seed.insts[0] = mk_addi(1, 0, 0, 1, 100);
    seed.insts[1] = mk_addi(2, 1, 0, 2, 100);
    sim.tick_with(|| ren_in.call(seed));
    for _ in 0..8 {
        sim.tick();
    }

    // 2. Dispatch ADDI p3 = p1 + 42 (seq=3, rob_idx=2) and mispredicted BEQ p1 == p2 -> 0x2010 (seq=4, rob_idx=3).
    let mut req = RenameToIEWReq::default();
    req.size = 2;
    req.valid[0] = true;
    req.valid[1] = true;
    req.insts[0] = mk_addi(3, 2, 1, 3, 42);
    req.insts[1] = mk_beq_taken_misp(4, 3, 1, 2);
    sim.tick_with(|| ren_in.call(req));

    // Advance pipeline: Dispatch -> IQ -> ReadOperand -> FUPool -> WriteBack -> PRF/ROB/Bridge.
    for _ in 0..10 {
        sim.tick();
    }

    // Verify ADDI wrote 142 into PRF p3 and both completed into ROB sink!
    let p3_val = iew.prf.borrow().read_reg(
        0,
        PhysRegId {
            reg_class: REG_CLASS_INT,
            index: 3,
            flat_index: 3,
        },
    );
    assert_eq!(p3_val, 142);
    assert!(rob_sink.borrow().count >= 2);

    // Verify mispredicted BEQ reached CommitReqSink with next_pc = 0x2010!
    assert!(cmt_sink.borrow().len >= 1);
    let sq_br = cmt_sink.borrow().items[0].ic_squash_branch[0];
    assert!(sq_br.valid);
    assert_eq!(sq_br.rob_idx, 3);
    assert_eq!(sq_br.next_pc, 0x2010);
    assert!(sq_br.branch_taken);
    let resolve = cmt_sink.borrow().items[0].branch_resolves[0].expect("branch resolve");
    assert_eq!(resolve.seqnum.probe_value(), sq_br.seqnum.probe_value());
    assert_eq!(resolve.rob_idx, 3);
    assert!(resolve.taken);
    assert_eq!(resolve.target, 0x2010);

    // 3. Issue IEWSquashReq fanout + reset + FST trace smoke.
    sim.tick_with(|| {
        sq_in.call(IEWSquashReq {
            tid: 0,
            squash: true,
            seqnum: ProbeVal::new(2),
            boundary_pos: 2,
            tail_pos: 4,
            rob_squashing: false,
        })
    });

    let path = std::env::temp_dir().join(format!("nova_iew_trace_{}.fst", std::process::id()));
    sim.trace_fst(&path).expect("trace starts");
    sim.tick_reset();
    sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
