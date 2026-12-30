//! End-to-end integration tests for CommitCL wired to real ROBCL,
//! RenameMapCL, FreeList, and CSRFile:
//! 1. Head-batch retirement (architectural RenameMap update, FreeList reclaim,
//!    FIP ring-buffer drain, LSQ load/store commit, CSR fp_dirty & minstret
//!    mapped-read channel).
//! 2. Precise trap handling (mstatus/mtvec read, TrapPending latency,
//!    csr_trap_write, ROB squash from head, trap_squash redirect).
//! 3. Serialize-after (fence.i Phase 1 -> Phase 2: ROB squash + mmu_fence +
//!    fetch_icache_flush + serialize_after_squash).
//! 4. ADR-0057 §4 IEW branch vs. LSQ squash arbitration (older wins, rob_find,
//!    lsq_violation_ack, CommitOutputBus) + reset + FST trace.

use nova::cl::commit::CommitCL;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::csr_file::CSRFile;
use nova::cl::free_list::FreeList;
use nova::cl::params::{ALLOC_WIDTH, ISSUE_WIDTH_BRANCH, MAX_DEST_REGS, MAX_WIDTH, NUM_RENAMEABLE_CLASSES};
use nova::cl::rename_map::RenameMapCL;
use nova::cl::rob::{ROBCL, ROB_POLICY_DYNAMIC};
use nova::cl::types::{
    BACCommitInfo, BranchType, CommitOutputBus, FaultInfo, IEWCommitBranchSquash, IEWCommitLsqSquash, IEWToCommitReq,
    LQCommitLoadsReq, MMUFence, MMUFenceScope, PhysRegId, ROBInsertInst, RegId, RenameCommitFIPWriteReq,
    RenameCommitFIPWriteResp, RenameROBInsertReq, RenameROBInsertResp, SQCommitStoresReq,
    WBToROBUpdate, COMMIT_STATUS_ROB_SQUASHING, COMMIT_STATUS_RUNNING,
    COMMIT_STATUS_SQUASH_AFTER_PENDING, COMMIT_STATUS_TRAP_PENDING, FAULT_ILLEGAL_INSTRUCTION,
    FAULT_NONE, MMU_FENCE_SFENCE_VMA, PHYS_REG_ZERO, REG_CLASS_FLOAT, REG_CLASS_INT, RENAME_CMT_FIP_WRITE_EMPTY,
    ROB_INSERT_INST_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, ProbeVal};

type CommitDUT = CommitCL<4, 1, 32>;
type RobDUT = ROBCL<16, 1, 4, 4, 4, 8>;
type RmapDUT = RenameMapCL<1, 8, 32, 16>;
type FlDUT = FreeList<64, ALLOC_WIDTH>;
type CsrDUT = CSRFile<1, 32, 2>;

#[cl_component]
struct CommitOutSink {
    #[state(default = [CommitOutputBus {
        train_presentation: [None; ISSUE_WIDTH_BRANCH],
        train_companion: [None; 1],
        bac_commit: [BACCommitInfo {
            squash: false,
            pc: 0,
            mispredict: false,
            misp_pc: 0,
            branch_taken: false,
            misp_branch_type: BranchType::NoBranch,
            misp_is_uncond: false,
            misp_inst_size_bytes: 4,
            bb_idx: None,
            commit_bb_idx: None,
            serialize_after_squash: false,
        }; 1],
        fetch_squash: [false; 1],
        fetch_interrupt_pending: [false; 1],
        fetch_trap_pending: [false; 1],
        fetch_icache_flush: [false; 1],
        fetch_icache_fence: [None; 1],
        decode_squash: [false; 1],
        rename_squash: [false; 1],
        trap_squash: [false; 1],
        squash_seqnum: [ProbeVal::new(0); 1],
        squash_alloc_no: [0; 1],
        squash_tail_pos: [-1; 1],
        squash_instr_rob_idx: [-1; 1],
        squash_boundary_prev: [false; 1],
        rob_alloc_ptr: [0; 1],
        rob_gen: [0; 1],
        rob_squashing: [false; 1],
        free_rob_entries: [0; 1],
        rob_empty: [true; 1],
        commit_pc: [0; 1],
        last_committed_seqnum: [ProbeVal::new(0); 1],
    }; 8])]
    pub items: [CommitOutputBus<1>; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<CommitOutputBus<1>, 8>,
}
impl CommitOutSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl CommitOutSink {
    #[callee]
    pub fn recv(&mut self, msg: CommitOutputBus<1>) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            let idx = self.len % 8;
            self.items[idx] = m;
            self.len += 1;
        }
    }
}

#[cl_component]
struct SideSink {
    #[state(default = 0)]
    pub load_commits: usize,
    #[state(default = 0)]
    pub store_commits: usize,
    #[state(default = 0)]
    pub viol_acks: usize,
    #[pending]
    pub q_ld: PendingBatch<LQCommitLoadsReq, 4>,
    #[pending]
    pub q_st: PendingBatch<SQCommitStoresReq, 4>,
    #[pending]
    pub q_va: PendingBatch<usize, 4>,
}
impl SideSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl SideSink {
    #[callee]
    pub fn commit_loads(&mut self, m: LQCommitLoadsReq) {
        self.q_ld.push(m);
    }
    #[callee]
    pub fn commit_stores(&mut self, m: SQCommitStoresReq) {
        self.q_st.push(m);
    }
    #[callee]
    pub fn non_spec(&mut self, _m: usize) {}
    #[callee]
    pub fn viol_ack(&mut self, m: usize) {
        self.q_va.push(m);
    }
    #[callee]
    pub fn fflags_none(&self, _tid: usize) -> Option<usize> {
        None
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q_ld.drain() {
            self.load_commits += 1;
        }
        for _ in self.q_st.drain() {
            self.store_commits += 1;
        }
        for _ in self.q_va.drain() {
            self.viol_acks += 1;
        }
    }
}

fn mk_rob_inst(seqnum: u64, pc: u64, dest_arch: usize, dest_phys: usize) -> ROBInsertInst {
    let mut inst = ROB_INSERT_INST_EMPTY;
    inst.seqnum = ProbeVal::new(seqnum);
    inst.tid = 0;
    inst.pc = pc;
    inst.inst_size = 4;
    inst.bb_idx = Some(1);
    inst.num_dests = 1;
    inst.flat_dest_reg[0] = RegId {
        reg_class: REG_CLASS_INT,
        index: dest_arch,
    };
    inst.phys_dest_reg[0] = PhysRegId {
        reg_class: REG_CLASS_INT,
        index: dest_phys,
        flat_index: dest_phys,
    };
    inst
}

fn mk_wb(rob_idx: usize, fault: FaultInfo) -> WBToROBUpdate<MAX_WIDTH, MAX_DEST_REGS> {
    let mut wb = WBToROBUpdate::<MAX_WIDTH, MAX_DEST_REGS>::default();
    wb.valid[0] = true;
    wb.tid[0] = 0;
    wb.rob_idx[0] = rob_idx;
    wb.fault[0] = fault;
    wb.set_completed[0] = true;
    wb.set_can_commit[0] = true;
    wb.size = 1;
    wb
}

struct Harness {
    sim: Sim,
    cmt: CompHandle<CommitDUT>,
    fl: CompHandle<FlDUT>,
    csr: CompHandle<CsrDUT>,
    out: CompHandle<CommitOutSink>,
    side: CompHandle<SideSink>,
    rob_ins: Caller<RenameROBInsertReq<4>, RenameROBInsertResp<4, 1>>,
    rob_wb: Caller<WBToROBUpdate<MAX_WIDTH, MAX_DEST_REGS>, ()>,
    iew_in: Caller<IEWToCommitReq<1>, ()>,
    fip_in: Caller<RenameCommitFIPWriteReq, RenameCommitFIPWriteResp>,
    csr_wr: Caller<(usize, u32, u64), ()>,
}

impl Harness {
    fn new(trap_latency: usize, seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let cmt = sim.add_named("commit", CommitDUT::construct(trap_latency));
        let rob = sim.add_named("rob", RobDUT::construct(ROB_POLICY_DYNAMIC, 16));
        let num_phys: [usize; NUM_RENAMEABLE_CLASSES] = [64, 64, 32, 32, 32, 32, 32, 32];
        let num_arch: [usize; NUM_RENAMEABLE_CLASSES] = [32, 32, 32, 1, 1, 1, 1, 1];
        let rmap = sim.add_named("rmap", RmapDUT::construct(num_phys, num_arch));
        let fl = sim.add_named("fl", FlDUT::construct(num_phys, num_arch));
        let csr = sim.add_named("csr", CsrDUT::construct_default());
        let out = sim.add_named("out", CommitOutSink::construct());
        let side = sim.add_named("side", SideSink::construct());
        let tlbi_sink = sim.add_named("tlbi_sink", TidSinkCL::construct());

        {
            let mut c = cmt.borrow_mut();
            bind(&mut c.rob_read_head, &rob, RobDUT::rob_read_head_ref());
            bind(&mut c.rob_retire, &rob, RobDUT::rob_retire_ref());
            bind(&mut c.rob_squash, &rob, RobDUT::rob_squash_ref());
            bind(&mut c.rob_find, &rob, RobDUT::rob_find_ref());
            bind(&mut c.cmt_rmap_req, &rmap, RmapDUT::commit_set_req_ref());
            bind(&mut c.cmt_fl_req, &fl, FlDUT::free_req_ref());
            bind(&mut c.csr_read, &csr, CsrDUT::read_ref(0));
            bind(&mut c.csr_trap_write, &csr, CsrDUT::trap_write_ref());
            bind(&mut c.csr_fp_dirty, &csr, CsrDUT::fp_dirty_ref());

            bind(&mut c.lsq_commit_loads, &side, SideSink::commit_loads_ref());
            bind(&mut c.lsq_commit_stores, &side, SideSink::commit_stores_ref());
            bind(&mut c.lsq_non_spec_release, &side, SideSink::non_spec_ref());
            bind(&mut c.lsq_violation_ack, &side, SideSink::viol_ack_ref());
            bind(&mut c.commit_out, &out, CommitOutSink::recv_ref());
            bind(&mut c.tlbi_squash_done, &tlbi_sink, TidSinkCL::recv_ref());
        }
        {
            let mut cs = csr.borrow_mut();
            bind(&mut cs.fflags_arch_read, &side, SideSink::fflags_none_ref());
            bind(&mut cs.instret_count_read, &cmt, CommitDUT::instret_count_read_ref());
        }

        let mut rob_ins = Caller::unbound();
        let mut rob_wb = Caller::unbound();
        let mut iew_in = Caller::unbound();
        let mut fip_in = Caller::unbound();
        let mut csr_wr = Caller::unbound();
        bind(&mut rob_ins, &rob, RobDUT::rob_insert_ref());
        bind(&mut rob_wb, &rob, RobDUT::rob_wb_update_ref());
        bind(&mut iew_in, &cmt, CommitDUT::iew_from_ref());
        bind(&mut fip_in, &cmt, CommitDUT::fip_write_ref());
        bind(&mut csr_wr, &csr, CsrDUT::write_ref());

        sim.declare_external(&rob_ins);
        sim.declare_external(&rob_wb);
        sim.declare_external(&iew_in);
        sim.declare_external(&fip_in);
        sim.declare_external(&csr_wr);
        sim.elaborate()
            .expect("elaborate CommitCL + ROBCL + RenameMapCL + FreeList + CSRFile");

        Harness {
            sim,
            cmt,
            fl,
            csr,
            out,
            side,
            rob_ins,
            rob_wb,
            iew_in,
            fip_in,
            csr_wr,
        }
    }
}

#[test]
fn test_commit_batch_retire_fip_drain_and_serialize_after() {
    let mut h = Harness::new(1, Some(42));
    let rins = h.rob_ins.clone();
    let rwb = h.rob_wb.clone();
    let fip = h.fip_in.clone();

    let fl_before = h.fl.borrow().get_count(REG_CLASS_INT);

    // Insert 3 instructions: 0=load(x1->p32), 1=FP store(f1->p33), 2=fence.i (serialize_after)
    let mut req = RenameROBInsertReq::<4>::default();
    req.tid = 0;
    req.valid[0] = true;
    req.valid[1] = true;
    req.valid[2] = true;
    req.inst[0] = mk_rob_inst(1, 0x1000, 1, 32);
    req.inst[0].is_load = true;
    req.allocated_new[0][0] = true;
    req.inst[1] = mk_rob_inst(2, 0x1004, 1, 33);
    req.inst[1].flat_dest_reg[0].reg_class = REG_CLASS_FLOAT;
    req.inst[1].phys_dest_reg[0].reg_class = REG_CLASS_FLOAT;
    req.inst[1].is_store = true;
    req.allocated_new[1][0] = true;
    req.inst[2] = mk_rob_inst(3, 0x1008, 0, 0);
    req.inst[2].num_dests = 0;
    req.inst[2].serialize_after = true;

    h.sim.tick_with(|| {
        let _ = rins.call(req);
    });
    // Mark all 3 complete in ROB + push 1 reg into FIP ring buffer.
    h.sim.tick_with(|| {
        let mut wb = mk_wb(0, FAULT_NONE);
        wb.valid[1] = true;
        wb.rob_idx[1] = 1;
        wb.set_completed[1] = true;
        wb.set_can_commit[1] = true;
        wb.valid[2] = true;
        // Scoped sfence.vma producer value carried through
        // writeback to commit (B60): true form and scope.
        wb.mmu_fence[2] = Some(MMUFence {
            form: MMU_FENCE_SFENCE_VMA,
            scope: MMUFenceScope {
                addr: Some(0x4000),
                asid: Some(7),
                vmid: None,
            },
        });
        wb.rob_idx[2] = 2;
        wb.set_completed[2] = true;
        wb.set_can_commit[2] = true;
        wb.size = 3;
        rwb.call(wb);

        let mut fw = RENAME_CMT_FIP_WRITE_EMPTY;
        fw.valid[0] = true;
        fw.phys_reg[0] = PhysRegId {
            reg_class: REG_CLASS_INT,
            index: 5,
            flat_index: 5,
        };
        let _ = fip.call(fw);
    });
    h.sim.tick();
    h.sim.tick();

    // All 3 retired in one batch; serialize_after moved FSM to SquashAfterPending.
    assert_eq!(h.cmt.borrow().state_committed_inst_count[0], 3);
    assert_eq!(h.cmt.borrow().state_pc[0], 0x100C);
    assert_eq!(h.cmt.borrow().state_perf_loads.get(), 1);
    assert_eq!(h.cmt.borrow().state_perf_stores.get(), 1);
    assert_eq!(h.cmt.borrow().state_commit_status[0], COMMIT_STATUS_SQUASH_AFTER_PENDING);
    assert_eq!(h.side.borrow().load_commits, 1);
    assert_eq!(h.side.borrow().store_commits, 1);
    // FreeList reclaimed old x1 (1 reg) + FIP (1 reg) = +2 int regs!
    assert_eq!(h.fl.borrow().get_count(REG_CLASS_INT), fl_before + 2);

    // Next tick: Phase 2 of SquashAfterPending fires mmu_fence + fetch_icache_flush + serialize_after_squash!
    h.sim.tick();
    let last_idx = (h.out.borrow().len - 1) % 8;
    let last_out = h.out.borrow().items[last_idx];
    assert!(last_out.fetch_icache_flush[0]);
    assert_eq!(last_out.fetch_icache_fence[0], Some(MMUFence {
        form: MMU_FENCE_SFENCE_VMA,
        scope: MMUFenceScope { addr: Some(0x4000), asid: Some(7), vmid: None },
    }));
    assert!(last_out.bac_commit[0].serialize_after_squash);
    assert_eq!(h.cmt.borrow().state_commit_status[0], COMMIT_STATUS_ROB_SQUASHING);

    // Next tick: ROB squash completes -> back to Running.
    h.sim.tick();
    assert_eq!(h.cmt.borrow().state_commit_status[0], COMMIT_STATUS_RUNNING);
}

#[test]
fn test_commit_precise_trap_and_iew_squash_arbitration_and_fst() {
    let mut h = Harness::new(1, Some(99));
    let rins = h.rob_ins.clone();
    let iew = h.iew_in.clone();
    let cwr = h.csr_wr.clone();

    // Configure mtvec = 0x8000_0100.
    h.sim.tick_with(|| cwr.call((0, 0x305, 0x8000_0100)));

    // 1. Insert 2 instructions (seq 1 @ 0x2000, seq 2 @ 0x2004).
    //    Send BOTH LSQ squash (seq 1, older) and branch squash (seq 2, younger): LSQ wins!
    let mut req = RenameROBInsertReq::<4>::default();
    req.tid = 0;
    req.valid[0] = true;
    req.valid[1] = true;
    req.inst[0] = mk_rob_inst(1, 0x2000, 1, 32);
    req.allocated_new[0][0] = true;
    req.inst[1] = mk_rob_inst(2, 0x2004, 2, 33);
    req.allocated_new[1][0] = true;
    h.sim.tick_with(|| {
        let _ = rins.call(req);
    });

    let mut ireq = IEWToCommitReq::<1>::default();
    ireq.ic_squash_lsq[0] = IEWCommitLsqSquash {
        valid: true,
        seqnum: ProbeVal::new(1),
        tid: 0,
        next_pc: 0x2000,
        rob_idx: 0,
        rob_gen: 0,
        sre_id: 0,
        boundary_prev: true,
    };
    ireq.ic_squash_branch[0] = IEWCommitBranchSquash {
        valid: true,
        seqnum: ProbeVal::new(2),
        tid: 0,
        next_pc: 0x3000,
        branch_taken: true,
        rob_idx: 1,
        rob_gen: 0,
        sre_id: 0,
    };
    h.sim.tick_with(|| iew.call(ireq));
    h.sim.tick();
    assert_eq!(h.side.borrow().viol_acks, 1); // Older LSQ violation won!
    assert_eq!(h.cmt.borrow().state_pc[0], 0x2000);

    // Drain ROBSquashing -> Running.
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.cmt.borrow().state_commit_status[0], COMMIT_STATUS_RUNNING);

    // 2. Fresh harness: insert a faulting instruction @ 0x4000 (illegal instruction) -> TrapPending -> CSR trap_write + redirect to mtvec!
    let mut h = Harness::new(1, Some(101));
    let rins = h.rob_ins.clone();
    let rwb = h.rob_wb.clone();
    let cwr = h.csr_wr.clone();
    h.sim.tick_with(|| cwr.call((0, 0x305, 0x8000_0100)));
    let mut treq = RenameROBInsertReq::<4>::default();
    treq.tid = 0;
    treq.valid[0] = true;
    treq.inst[0] = mk_rob_inst(10, 0x4000, 0, 0);
    treq.inst[0].num_dests = 0;
    let mut ridx = 0usize;
    h.sim.tick_with(|| {
        let resp = rins.call(treq);
        ridx = resp.rob_idx[0];
    });
    h.sim.tick_with(|| {
        rwb.call(mk_wb(
            ridx,
            FaultInfo {
                fault_valid: true,
                fault_code: FAULT_ILLEGAL_INSTRUCTION,
                fault_addr: 0xDEAD_BEEF,
                ..FAULT_NONE
            },
        ));
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.cmt.borrow().state_commit_status[0], COMMIT_STATUS_TRAP_PENDING);

    // Wait trap_latency (1 cycle) + trap enactment cycle.
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.cmt.borrow().state_pc[0], 0x8000_0100);
    assert_eq!(h.csr.borrow().csr[0].mepc, 0x4000);
    assert_eq!(h.csr.borrow().csr[0].mcause, FAULT_ILLEGAL_INSTRUCTION as u64);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join(format!("nova_commit_trace_{}.fst", std::process::id()));
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = PHYS_REG_ZERO;
}


#[test]
fn test_commit_interrupt_taken_when_rob_empty() {
    let mut h = Harness::new(1, None);
    let cwr = h.csr_wr.clone();

    // Configure vectored mtvec = 0x8000_0401, mip = SSIP (0x2), mie = SSIE (0x2), mstatus.MIE = 1 (0x8).
    h.sim.tick_with(|| {
        cwr.call((0, 0x305, 0x8000_0401));
    });
    h.sim.tick_with(|| {
        cwr.call((0, 0x344, 0x2));
    });
    h.sim.tick_with(|| {
        cwr.call((0, 0x304, 0x2));
    });
    h.sim.tick_with(|| {
        cwr.call((0, 0x300, 0x8));
    });

    // ROB is completely empty: CommitCL must still latch the eligible interrupt and take it
    // instead of deadlocking with FetchCL's fetch_interrupt_pending pause.
    // Tick until TRAP_PENDING (1-2 cycles depending on CSR write/read scheduling), then wait
    // trap_latency + enactment.
    let mut saw_trap_pending = false;
    for _ in 0..4 {
        if h.cmt.borrow().state_commit_status[0] == COMMIT_STATUS_TRAP_PENDING {
            saw_trap_pending = true;
            break;
        }
        h.sim.tick();
    }
    assert!(saw_trap_pending, "CommitCL must enter TRAP_PENDING on empty-ROB interrupt");

    // Wait trap_latency (1 cycle) + trap enactment cycle.
    h.sim.tick();
    h.sim.tick();
    // Vectored SSIP (cause=1) redirects to base + 4*1 = 0x8000_0404.
    assert_eq!(h.cmt.borrow().state_pc[0], 0x8000_0404);
    assert_eq!(h.csr.borrow().csr[0].mcause, (1u64 << 63) | 1);
}

/// DEV-S3 paired LSQ squash boundary (Block I14, RAR §3.4, Parent
/// §3.5): the surviving squash-boundary bit is `boundary_prev`,
/// set by kind at the Parent. Exclusive form (`boundary_prev =
/// false`, RAR `flushAfter`): the anchor uop survives and can
/// retire, only strictly younger uops squash, and `next_pc` is
/// the anchor's successor PC. Inclusive form (`boundary_prev =
/// true`, RAW nuke / breaker): the anchor itself squashes and
/// `next_pc` re-executes the anchor. No Commit interface
/// semantics change: the derivation is the standing one under
/// the renamed bit.
#[test]
fn test_commit_lsq_squash_boundary_prev_exclusive_vs_inclusive() {
    // (boundary_prev, next_pc, expected squash_seqnum, anchor retires)
    for (boundary_prev, next_pc, expect_sq_seq, anchor_retires) in [
        (false, 0x2008u64, 2u64, true),
        (true, 0x2004u64, 1u64, false),
    ] {
        let mut h = Harness::new(1, Some(7));
        let rins = h.rob_ins.clone();
        let rwb = h.rob_wb.clone();
        let iew = h.iew_in.clone();

        // Three uops: seq 1 @0x2000, anchor seq 2 @0x2004, seq 3 @0x2008.
        let mut req = RenameROBInsertReq::<4>::default();
        req.tid = 0;
        for i in 0..3 {
            req.valid[i] = true;
            req.inst[i] = mk_rob_inst(
                (i + 1) as u64,
                0x2000 + 4 * i as u64,
                i + 1,
                32 + i,
            );
            req.allocated_new[i][0] = true;
        }
        h.sim.tick_with(|| {
            let _ = rins.call(req);
        });

        let mut ireq = IEWToCommitReq::<1>::default();
        ireq.ic_squash_lsq[0] = IEWCommitLsqSquash {
            valid: true,
            seqnum: ProbeVal::new(2),
            tid: 0,
            next_pc,
            rob_idx: 1,
            rob_gen: 0,
            sre_id: 0,
            boundary_prev,
        };
        h.sim.tick_with(|| iew.call(ireq));
        h.sim.tick();
        assert_eq!(h.side.borrow().viol_acks, 1);
        assert_eq!(
            h.cmt.borrow().state_pc[0], next_pc,
            "boundary_prev={boundary_prev}: redirect pc must be the carried next_pc"
        );
        // The enacted squash output carries the boundary form:
        // exclusive keeps the anchor (squash_seqnum = anchor seq),
        // inclusive moves the boundary to the predecessor.
        let out = h.out.borrow();
        let enacted = (0..out.len)
            .map(|i| out.items[i % 8])
            .find(|o| o.fetch_squash[0])
            .expect("enacted LSQ squash output");
        assert_eq!(enacted.squash_boundary_prev[0], boundary_prev);
        assert_eq!(enacted.squash_seqnum[0].probe_value(), expect_sq_seq);
        assert_eq!(enacted.squash_instr_rob_idx[0], 1);
        drop(out);

        // Drain ROBSquashing -> Running.
        h.sim.tick();
        h.sim.tick();
        assert_eq!(h.cmt.borrow().state_commit_status[0], COMMIT_STATUS_RUNNING);

        // Complete the survivors in order and retire them: seq 1
        // always survives; the anchor (rob 1) retires only in the
        // exclusive form. In the inclusive form it was squashed,
        // so only seq 1 can commit.
        h.sim.tick_with(|| {
            rwb.call(mk_wb(0, FAULT_NONE));
        });
        if anchor_retires {
            h.sim.tick_with(|| {
                rwb.call(mk_wb(1, FAULT_NONE));
            });
        }
        for _ in 0..4 {
            h.sim.tick();
        }
        let expect_committed = if anchor_retires { 2 } else { 1 };
        assert_eq!(
            h.cmt.borrow().state_committed_inst_count[0], expect_committed,
            "boundary_prev={boundary_prev}: anchor survives iff exclusive"
        );
    }
}
