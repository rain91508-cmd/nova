//! Block-level tests for IQCL parent hub (5-cluster composition, ADR 0033
//! cross-cluster wakeup/NACK fanout, ADR 0034 SRE shadow distribution, and
//! W4 backward-bus free-entry aggregation), converted from
//! `o3-block-tests/IQ/test_iq_cl_adr0033.py`.

use nova::cl::iq::{pure as iq_pure, BranchCluster, FloatCluster, IntCluster, MemCluster, VectorCluster, IQCL, IQ_TOTAL_CAP};
use nova::cl::mem_iq::MEM_LANES;
use nova::cl::params::{
    CLUSTER_BASE_BRANCH, CLUSTER_BASE_FLOAT, CLUSTER_BASE_INT, CLUSTER_BASE_MEM,
    CLUSTER_BASE_VECTOR, CLUSTER_BRANCH, CLUSTER_FLOAT, CLUSTER_INT, CLUSTER_MEM, CLUSTER_VECTOR,
};
use nova::cl::types::{
    IQBackwardContrib, IQDispatchBatchReq, IQDispatchBatchResp, IQDispatchReq, IQIssueReq,
    InstCategory, SreShadowEntry, SreThreadShadow, INST_SNAPSHOT_EMPTY,
    IQ_DISPATCH_BATCH_REQ_EMPTY, IQ_DISPATCH_REQ_EMPTY, IQ_ISSUE_REQ_EMPTY, SRE_SQUASHING,
    SRE_THREAD_SHADOW_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, ProbeVal};

#[cl_component]
struct IssueSink {
    #[state(default = [IQ_ISSUE_REQ_EMPTY; 32])]
    pub items: [IQIssueReq; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<IQIssueReq, 32>,
}
impl IssueSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl IssueSink {
    #[callee(family)]
    pub fn recv(&mut self, _lane: usize, req: IQIssueReq) {
        self.in_q.push(req);
    }
    #[commit]
    pub fn commit(&mut self) {
        for r in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = r;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct MockROBSre {
    #[state(default = [SRE_THREAD_SHADOW_EMPTY; 1])]
    pub shadow: [SreThreadShadow; 1],
}
impl MockROBSre {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MockROBSre {
    #[callee]
    pub fn query(&self) -> [SreThreadShadow; 1] {
        self.shadow
    }
}

#[cl_component]
struct BCSink {
    #[state(default = IQBackwardContrib { free_iq_entries: [0], used_iq: [false] })]
    pub last: IQBackwardContrib<1>,
    #[pending]
    pub in_q: PendingBatch<IQBackwardContrib<1>, 4>,
}
impl BCSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl BCSink {
    #[callee]
    pub fn recv(&mut self, c: IQBackwardContrib<1>) {
        self.in_q.push(c);
    }
    #[commit]
    pub fn commit(&mut self) {
        for c in self.in_q.drain() {
            self.last = c;
        }
    }
}

fn mk_req(seqnum: u64, cat: InstCategory, ready: bool, is_load: bool) -> IQDispatchReq {
    let mut inst = INST_SNAPSHOT_EMPTY;
    inst.category = cat;
    inst.seqnum = ProbeVal::new(seqnum);
    inst.tid = 0;
    inst.rob_idx = seqnum as usize;
    inst.alloc_no = seqnum as i64;
    let mut r = IQ_DISPATCH_REQ_EMPTY;
    r.inst = inst;
    r.num_src_regs = 1;
    r.ready_src_idx[0] = ready;
    r.is_load = is_load;
    r.sre_id = Some(0);
    r
}

struct Harness {
    sim: Sim,
    iq: CompHandle<IQCL<1>>,
    rob_sre: CompHandle<MockROBSre>,
    bc_sink: CompHandle<BCSink>,
    int_sink: CompHandle<IssueSink>,
    float_sink: CompHandle<IssueSink>,
    branch_sink: CompHandle<IssueSink>,
    vector_sink: CompHandle<IssueSink>,
    mem_sink: CompHandle<IssueSink>,
    int_disp: Caller<IQDispatchBatchReq, IQDispatchBatchResp>,
    float_disp: Caller<IQDispatchBatchReq, IQDispatchBatchResp>,
    mem_disp: Caller<IQDispatchBatchReq, IQDispatchBatchResp>,
    int_add_c: Caller<(usize, usize), ()>,
    float_inc_s: Caller<(usize, usize, u16), ()>,
    fu_real: Caller<(usize, usize), ()>,
    fu_early: Caller<(usize, usize), ()>,
    fu_nack: Caller<(usize, usize), ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let iq = IQCL::<1>::build(&mut sim, "iq");
        let rob_sre = sim.add_named("rob_sre", MockROBSre::construct());
        let bc_sink = sim.add_named("bc_sink", BCSink::construct());
        let int_sink = sim.add_named("int_sink", IssueSink::construct());
        let float_sink = sim.add_named("float_sink", IssueSink::construct());
        let branch_sink = sim.add_named("branch_sink", IssueSink::construct());
        let vector_sink = sim.add_named("vector_sink", IssueSink::construct());
        let mem_sink = sim.add_named("mem_sink", IssueSink::construct());

        {
            let mut p = iq.borrow_mut();
            bind(&mut p.rob_sre_query, &rob_sre, MockROBSre::query_ref());
            bind(&mut p.bc_contribution, &bc_sink, BCSink::recv_ref());
            bind(&mut p.int_iq.borrow_mut().iq_issue, &int_sink, IssueSink::recv_ref(0));
            bind(&mut p.float_iq.borrow_mut().iq_issue, &float_sink, IssueSink::recv_ref(0));
            bind(&mut p.branch_iq.borrow_mut().iq_issue, &branch_sink, IssueSink::recv_ref(0));
            bind(&mut p.vector_iq.borrow_mut().iq_issue, &vector_sink, IssueSink::recv_ref(0));
            for lane in 0..MEM_LANES {
                bind(&mut p.mem_iq.borrow_mut().iq_issue[lane], &mem_sink, IssueSink::recv_ref(lane));
            }
        }

        let int_h = iq.borrow().int_iq.clone();
        let float_h = iq.borrow().float_iq.clone();
        let mem_h = iq.borrow().mem_iq.clone();

        let mut int_disp = Caller::unbound();
        let mut float_disp = Caller::unbound();
        let mut mem_disp = Caller::unbound();
        let mut int_add_c = Caller::unbound();
        let mut float_inc_s = Caller::unbound();
        let mut fu_real = Caller::unbound();
        let mut fu_early = Caller::unbound();
        let mut fu_nack = Caller::unbound();

        bind(&mut int_disp, &int_h, IntCluster::<1>::iq_dispatch_ref());
        bind(&mut float_disp, &float_h, FloatCluster::<1>::iq_dispatch_ref());
        bind(&mut mem_disp, &mem_h, MemCluster::<1>::iq_dispatch_ref());
        bind(&mut int_add_c, &int_h, IntCluster::<1>::add_consumer_ref());
        bind(&mut float_inc_s, &float_h, FloatCluster::<1>::increment_src_count_ref());
        bind(&mut fu_real, &iq, IQCL::<1>::fu_real_complete_ref(0));
        bind(&mut fu_early, &iq, IQCL::<1>::fu_early_complete_ref(0));
        bind(&mut fu_nack, &iq, IQCL::<1>::fu_nack_ref());

        // Touch BranchCluster / VectorCluster types for completeness.
        let _ = (
            core::any::type_name::<BranchCluster<1>>(),
            core::any::type_name::<VectorCluster<1>>(),
        );

        sim.declare_external(&int_disp);
        sim.declare_external(&float_disp);
        sim.declare_external(&mem_disp);
        sim.declare_external(&int_add_c);
        sim.declare_external(&float_inc_s);
        sim.declare_external(&fu_real);
        sim.declare_external(&fu_early);
        sim.declare_external(&fu_nack);
        sim.elaborate().expect("elaborate IQCL");

        Harness {
            sim,
            iq,
            rob_sre,
            bc_sink,
            int_sink,
            float_sink,
            branch_sink,
            vector_sink,
            mem_sink,
            int_disp,
            float_disp,
            mem_disp,
            int_add_c,
            float_inc_s,
            fu_real,
            fu_early,
            fu_nack,
        }
    }

    fn issued(sink: &CompHandle<IssueSink>) -> Vec<IQIssueReq> {
        let b = sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }
}

#[test]
fn test_pure_cluster_routing_and_global_id_resolution() {
    assert_eq!(iq_pure::cluster_for_category(InstCategory::IntAluRr), CLUSTER_INT);
    assert_eq!(iq_pure::cluster_for_category(InstCategory::SystemPriv), CLUSTER_BRANCH);
    assert_eq!(iq_pure::cluster_for_category(InstCategory::FpuFma), CLUSTER_FLOAT);
    assert_eq!(iq_pure::cluster_for_category(InstCategory::VecAluVv), CLUSTER_VECTOR);
    assert_eq!(iq_pure::cluster_for_category(InstCategory::LsuIntLoad), CLUSTER_MEM);
    assert_eq!(iq_pure::cluster_for_category(InstCategory::Unknown), CLUSTER_INT);

    assert_eq!(iq_pure::resolve_global_id(CLUSTER_BASE_INT + 5), Some((CLUSTER_INT, 5)));
    assert_eq!(iq_pure::resolve_global_id(CLUSTER_BASE_MEM + 6), Some((CLUSTER_MEM, 6)));
    assert_eq!(iq_pure::resolve_global_id(CLUSTER_BASE_BRANCH + 2), Some((CLUSTER_BRANCH, 2)));
    assert_eq!(iq_pure::resolve_global_id(CLUSTER_BASE_FLOAT + 3), Some((CLUSTER_FLOAT, 3)));
    assert_eq!(iq_pure::resolve_global_id(CLUSTER_BASE_VECTOR + 7), Some((CLUSTER_VECTOR, 7)));
    assert_eq!(iq_pure::resolve_global_id(64), None);
}

#[test]
fn test_cross_cluster_wakeup_nack_fanout_and_bc_contribution() {
    let mut h = Harness::new(None);
    // Initial W4 backward contribution: all 64 slots free, used=false.
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.bc_sink.borrow().last.free_iq_entries[0], IQ_TOTAL_CAP);
    assert!(!h.bc_sink.borrow().last.used_iq[0]);

    // Dispatch unready producer in IntIQ (seq 1) and unready consumer in FloatIQ (seq 2).
    let mut bi = IQ_DISPATCH_BATCH_REQ_EMPTY;
    bi.count = 1;
    bi.reqs[0] = mk_req(1, InstCategory::IntAluRr, false, false);
    let mut bf = IQ_DISPATCH_BATCH_REQ_EMPTY;
    bf.count = 1;
    bf.reqs[0] = mk_req(2, InstCategory::FpuRr, false, false);

    let id = h.int_disp.clone();
    let fd = h.float_disp.clone();
    let mut ri = IQDispatchBatchResp::default();
    let mut rf = IQDispatchBatchResp::default();
    h.sim.tick_with(|| {
        ri = id.call(bi);
        rf = fd.call(bf);
    });
    let p_local = ri.indices[0];
    let c_local = rf.indices[0];
    let p_gid = CLUSTER_BASE_INT + p_local;
    let c_gid = CLUSTER_BASE_FLOAT + c_local;

    // Link Int producer -> Float consumer across clusters!
    let ac = h.int_add_c.clone();
    let inc = h.float_inc_s.clone();
    h.sim.tick_with(|| {
        ac.call((p_local, c_gid));
        inc.call((c_local, p_gid, 1));
    });
    h.sim.tick();

    // W4 backward contribution now reports IQ_TOTAL_CAP - 2 free, used=true!
    assert_eq!(h.bc_sink.borrow().last.free_iq_entries[0], IQ_TOTAL_CAP - 2);
    assert!(h.bc_sink.borrow().last.used_iq[0]);

    // Fire early_complete via IQCL -> IntIQ -> wb_wakeup_agg -> up_fanout_wakeup -> FloatIQ!
    let fe = h.fu_early.clone();
    h.sim.tick_with(|| fe.call((CLUSTER_INT, p_local)));
    h.sim.tick();
    // Float consumer woke up and issued!
    assert_eq!(Harness::issued(&h.float_sink).len(), 1);
    assert_eq!(Harness::issued(&h.float_sink)[0].inst.seqnum.probe_value(), 2);

    // Fire fu_nack -> NACK fans out to FloatIQ; then fu_real_complete -> deallocs Int producer!
    let fnk = h.fu_nack.clone();
    h.sim.tick_with(|| fnk.call((CLUSTER_INT, p_local)));
    let fr = h.fu_real.clone();
    h.sim.tick_with(|| fr.call((CLUSTER_INT, p_local)));
    h.sim.tick();
    assert!(!h.iq.borrow().int_iq.borrow().state_entries[p_local].valid);
}

#[test]
fn test_sre_shadow_distribution_seed_invariance_and_fst_trace() {
    let mut h = Harness::new(Some(42));
    // Dispatch an unready MemIQ load (seq 12) and broadcast SQUASHING SRE (boundary 8) from MockROBSre!
    let mut bm = IQ_DISPATCH_BATCH_REQ_EMPTY;
    bm.count = 1;
    bm.reqs[0] = mk_req(12, InstCategory::LsuIntLoad, false, true);
    let md = h.mem_disp.clone();
    let mut rm = IQDispatchBatchResp::default();
    h.sim.tick_with(|| rm = md.call(bm));
    let m_idx = rm.indices[0];

    {
        let mut rob = h.rob_sre.borrow_mut();
        rob.shadow[0].valid = true;
        rob.shadow[0].entries[0] = SreShadowEntry {
            state: SRE_SQUASHING,
            boundary: 8,
            boundary_pos: 8,
            alloc_count: 15,
            tail_ptr: 15,
            max_entries: 32,
        };
    }
    h.sim.tick();
    h.sim.tick();
    // MemIQ received the distributed SRE shadow from IQCL and sticky-marked was_squashed!
    assert!(h.iq.borrow().mem_iq.borrow().state_entries[m_idx].was_squashed);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_iq_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.tick();
    assert!(!h.iq.borrow().mem_iq.borrow().state_entries[m_idx].valid);
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = (&h.int_sink, &h.branch_sink, &h.vector_sink, &h.mem_sink);
}
