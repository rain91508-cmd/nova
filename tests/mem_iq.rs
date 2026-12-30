//! Block-level tests for MemIQCL (STA/STD/LDA/AMO/SC splitting, ADR 0033,
//! ADR 0034), converted from `o3-block-tests/IQ/test_mem_iq_cl_adr0033.py`.

use nova::cl::mem_iq::{
    MemIQCL, MEM_LANES, MEM_LANE_SCALAR_STD, MEM_LANE_VECTOR_LOAD, MEM_LANE_VECTOR_STORE,
};
use ratchet_verify::prelude::*;
use nova::cl::types::{
    IQDispatchBatchReq, IQDispatchBatchResp, IQDispatchReq, IQIssueReq, IQWakeupMsg, InstCategory,
    MemUopType, SreShadowEntry, SreThreadShadow, INST_SNAPSHOT_EMPTY, IQ_DISPATCH_BATCH_REQ_EMPTY,
    IQ_DISPATCH_REQ_EMPTY, IQ_ISSUE_REQ_EMPTY, SRE_SQUASHING, SRE_THREAD_SHADOW_EMPTY,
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
struct WakeupSink {
    #[state(default = [IQWakeupMsg { producer_gid: 0, producer_seqnum: ProbeVal::new(0), producer_tag: 0, mask: 0 }; 32])]
    pub items: [IQWakeupMsg; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<IQWakeupMsg, 32>,
}
impl WakeupSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl WakeupSink {
    #[callee]
    pub fn recv(&mut self, msg: IQWakeupMsg) {
        self.in_q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

fn mk_mem_req(
    seqnum: u64,
    is_load: bool,
    is_store: bool,
    is_sc: bool,
    ready0: bool,
    ready1: bool,
) -> IQDispatchReq {
    let mut inst = INST_SNAPSHOT_EMPTY;
    inst.category = if is_store {
        InstCategory::LsuIntStore
    } else {
        InstCategory::LsuIntLoad
    };
    inst.seqnum = ProbeVal::new(seqnum);
    inst.tid = 0;
    inst.rob_idx = seqnum as usize;
    inst.alloc_no = seqnum as i64;
    let mut r = IQ_DISPATCH_REQ_EMPTY;
    r.inst = inst;
    r.num_src_regs = if is_store { 2 } else { 1 };
    r.ready_src_idx[0] = ready0;
    r.ready_src_idx[1] = ready1;
    r.is_load = is_load;
    r.is_store = is_store;
    r.is_sc = is_sc;
    r.lq_idx = if is_load { Some(seqnum as usize) } else { None };
    r.sq_idx = if is_store { Some(seqnum as usize) } else { None };
    r.sre_id = Some(0);
    r
}

struct Harness<const SZ: usize = 8, const BASE: usize = 24, const W: usize = 1> {
    sim: Sim,
    dut: CompHandle<MemIQCL<SZ, BASE, W, 1>>,
    issue_sink: CompHandle<IssueSink>,
    wake_sink: CompHandle<WakeupSink>,
    nack_sink: CompHandle<WakeupSink>,
    dispatch: Caller<IQDispatchBatchReq, IQDispatchBatchResp>,
    free_count: Caller<(), usize>,
    add_consumer: Caller<(usize, usize), ()>,
    inc_src: Caller<(usize, usize, u16), ()>,
    fu_real: Caller<usize, ()>,
    fu_early: Caller<usize, ()>,
    fu_nack: Caller<usize, ()>,
    wb_wake: Caller<IQWakeupMsg, ()>,
    wb_nack: Caller<IQWakeupMsg, ()>,
    set_sre: Caller<(usize, SreThreadShadow), ()>,
    lane_ready: Caller<[bool; MEM_LANES], ()>,
    non_spec: Caller<usize, ()>,
}

impl<const SZ: usize, const BASE: usize, const W: usize> Harness<SZ, BASE, W> {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        type MQ<const S: usize, const B: usize, const WW: usize> = MemIQCL<S, B, WW, 1>;
        let dut = sim.add_named("mem_iq", MQ::<SZ, BASE, W>::construct());
        let issue_sink = sim.add_named("issue_sink", IssueSink::construct());
        let wake_sink = sim.add_named("wake_sink", WakeupSink::construct());
        let nack_sink = sim.add_named("nack_sink", WakeupSink::construct());

        {
            let mut d = dut.borrow_mut();
            for lane in 0..MEM_LANES {
                bind(&mut d.iq_issue[lane], &issue_sink, IssueSink::recv_ref(lane));
            }
            bind(&mut d.broadcast_wakeup, &wake_sink, WakeupSink::recv_ref());
            bind(&mut d.broadcast_nack, &nack_sink, WakeupSink::recv_ref());
        }

        let mut dispatch = Caller::unbound();
        let mut free_count = Caller::unbound();
        let mut add_consumer = Caller::unbound();
        let mut inc_src = Caller::unbound();
        let mut fu_real = Caller::unbound();
        let mut fu_early = Caller::unbound();
        let mut fu_nack = Caller::unbound();
        let mut wb_wake = Caller::unbound();
        let mut wb_nack = Caller::unbound();
        let mut set_sre = Caller::unbound();
        let mut lane_ready = Caller::unbound();
        let mut non_spec = Caller::unbound();

        bind(&mut dispatch, &dut, MQ::<SZ, BASE, W>::iq_dispatch_ref());
        bind(&mut free_count, &dut, MQ::<SZ, BASE, W>::free_count_ref());
        bind(&mut add_consumer, &dut, MQ::<SZ, BASE, W>::add_consumer_ref());
        bind(
            &mut inc_src,
            &dut,
            MQ::<SZ, BASE, W>::increment_src_count_ref(),
        );
        bind(&mut fu_real, &dut, MQ::<SZ, BASE, W>::fu_real_complete_ref());
        bind(
            &mut fu_early,
            &dut,
            MQ::<SZ, BASE, W>::fu_early_complete_ref(),
        );
        bind(&mut fu_nack, &dut, MQ::<SZ, BASE, W>::fu_nack_ref());
        bind(&mut wb_wake, &dut, MQ::<SZ, BASE, W>::wb_wakeup_ref());
        bind(&mut wb_nack, &dut, MQ::<SZ, BASE, W>::wb_nack_ref());
        bind(&mut set_sre, &dut, MQ::<SZ, BASE, W>::set_sre_shadow_ref());
        bind(&mut lane_ready, &dut, MQ::<SZ, BASE, W>::set_lane_ready_ref());
        bind(&mut non_spec, &dut, MQ::<SZ, BASE, W>::schedule_non_spec_ref());

        sim.declare_external(&dispatch);
        sim.declare_external(&free_count);
        sim.declare_external(&add_consumer);
        sim.declare_external(&inc_src);
        sim.declare_external(&fu_real);
        sim.declare_external(&fu_early);
        sim.declare_external(&fu_nack);
        sim.declare_external(&wb_wake);
        sim.declare_external(&wb_nack);
        sim.declare_external(&set_sre);
        sim.declare_external(&lane_ready);
        sim.declare_external(&non_spec);
        sim.elaborate().expect("elaborate MemIQCL");

        Harness {
            sim,
            dut,
            issue_sink,
            wake_sink,
            nack_sink,
            dispatch,
            free_count,
            add_consumer,
            inc_src,
            fu_real,
            fu_early,
            fu_nack,
            wb_wake,
            wb_nack,
            set_sre,
            lane_ready,
            non_spec,
        }
    }

    fn issued(&self) -> Vec<IQIssueReq> {
        let b = self.issue_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }

    fn set_lane_ready(&mut self, ready: [bool; MEM_LANES]) {
        let c = self.lane_ready.clone();
        self.sim.tick_with(|| c.call(ready));
    }

    fn dispatch_reqs(&mut self, reqs: &[IQDispatchReq]) {
        let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
        b.count = reqs.len();
        for (i, r) in reqs.iter().enumerate() {
            b.reqs[i] = *r;
        }
        let d = self.dispatch.clone();
        let n = reqs.len();
        self.sim.tick_with(|| {
            assert_eq!(d.call(b).count, n);
        });
    }

    fn issued_seqs(&self) -> Vec<(u64, i32)> {
        self.issued()
            .iter()
            .map(|i| (i.inst.seqnum.probe_value(), i.fu_idx))
            .collect()
    }

    fn wakeups(&self) -> Vec<IQWakeupMsg> {
        let b = self.wake_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }

    fn nacks(&self) -> Vec<IQWakeupMsg> {
        let b = self.nack_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
    }
}

#[test]
fn test_store_split_source_filtering_and_dealloc_at_issue() {
    let mut h = Harness::<8, 24>::new(None);
    // Store with RS1 ready (true) and RS2 NOT ready (false):
    // STA tracks src0 -> ready immediately! STD tracks src1 -> NOT ready!
    let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
    b.count = 1;
    b.reqs[0] = mk_mem_req(42, false, true, false, true, false);
    let d = h.dispatch.clone();
    let mut resp = IQDispatchBatchResp::default();
    h.sim.tick_with(|| resp = d.call(b));
    assert_eq!(resp.count, 1);
    let sta_idx = resp.indices[0];

    // Tick 1: inserts STA + STD; STA is ready and issues immediately!
    h.sim.tick();
    assert_eq!(h.issued().len(), 1);
    assert_eq!(h.issued()[0].uop_type, MemUopType::Sta);
    assert_eq!(h.issued()[0].sq_idx, Some(42));
    let std_idx = h.dut.borrow().state_entries[sta_idx]
        .paired_idx
        .expect("STD paired");

    // Tick 2: STA deallocated at issue (valid=false); STD still waiting on RS2!
    h.sim.tick();
    assert!(!h.dut.borrow().state_entries[sta_idx].valid);
    assert!(h.dut.borrow().state_entries[std_idx].valid);
    assert_eq!(
        h.dut.borrow().state_entries[std_idx].uop_type,
        MemUopType::Std
    );
    assert_eq!(h.issued().len(), 1);

    // Calling fu_real_complete on already-deallocated STA is a safe no-op!
    let fr = h.fu_real.clone();
    h.sim.tick_with(|| fr.call(sta_idx));
    h.sim.tick();
    assert!(!h.dut.borrow().state_entries[sta_idx].valid);
}

#[test]
fn test_lda_amo_sc_lifecycle_and_adr0033_early_nack_real_complete() {
    let mut h = Harness::<8, 24>::new(None);
    // Dispatch LDA (seq 1, ready) and AMO (seq 2, is_load && is_store, unready).
    let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
    b.count = 2;
    b.reqs[0] = mk_mem_req(1, true, false, false, true, true);
    b.reqs[1] = mk_mem_req(2, true, true, false, false, false);
    let d = h.dispatch.clone();
    let mut resp = IQDispatchBatchResp::default();
    h.sim.tick_with(|| resp = d.call(b));
    let lda_idx = resp.indices[0];
    let amo_idx = resp.indices[1];

    // Tick 1: LDA issues; Tick 2: LDA marked issued=true (NOT deallocated!).
    h.sim.tick();
    assert_eq!(h.issued().len(), 1);
    assert_eq!(h.issued()[0].uop_type, MemUopType::Lda);
    h.sim.tick();
    assert!(h.dut.borrow().state_entries[lda_idx].valid);
    assert!(h.dut.borrow().state_entries[lda_idx].issued);
    assert_eq!(
        h.dut.borrow().state_entries[amo_idx].uop_type,
        MemUopType::Amo
    );

    // Register consumers 5 and 10 on LDA, fire early_complete, then add consumer 15:
    let ac = h.add_consumer.clone();
    h.sim.tick_with(|| {
        ac.call((lda_idx, 5));
        ac.call((lda_idx, 10));
    });
    h.sim.tick();

    let fe = h.fu_early.clone();
    h.sim.tick_with(|| fe.call(lda_idx));
    assert_eq!(h.wakeups().len(), 1);
    assert_eq!(h.wakeups()[0].mask, (1u64 << 5) | (1u64 << 10));
    assert_eq!(h.wakeups()[0].producer_gid, 24 + lda_idx);

    h.sim.tick_with(|| ac.call((lda_idx, 15)));
    h.sim.tick();

    // NACK broadcasts last_ack_mask ({5, 10}), NOT current consumer_mask ({5, 10, 15})!
    let fnk = h.fu_nack.clone();
    h.sim.tick_with(|| fnk.call(lda_idx));
    assert_eq!(h.nacks().len(), 1);
    assert_eq!(h.nacks()[0].mask, (1u64 << 5) | (1u64 << 10));
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_entries[lda_idx].acked_mask, 0);

    // Real complete after NACK broadcasts ALL consumers ({5, 10, 15}) and deallocs LDA!
    let fr = h.fu_real.clone();
    h.sim.tick_with(|| fr.call(lda_idx));
    assert_eq!(h.wakeups().len(), 2);
    assert_eq!(
        h.wakeups()[1].mask,
        (1u64 << 5) | (1u64 << 10) | (1u64 << 15)
    );
    h.sim.tick();
    assert!(!h.dut.borrow().state_entries[lda_idx].valid);
}

#[test]
fn test_capacity_sre_lazy_squash_seed_and_trace() {
    // Store requires >= 2 free slots; 4-entry IQ with 1 store + 1 load leaves 1 free -> rdy() false!
    let mut h = Harness::<4, 24>::new(None);
    let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
    b.count = 2;
    b.reqs[0] = mk_mem_req(10, false, true, false, false, false); // 2 slots
    b.reqs[1] = mk_mem_req(11, true, false, false, false, false); // 1 slot
    let d = h.dispatch.clone();
    h.sim.tick_with(|| {
        let resp = d.call(b);
        assert_eq!(resp.count, 2);
    });
    h.sim.tick();
    let fc = h.free_count.clone();
    let mut free = 0;
    h.sim.tick_with(|| free = fc.call(()));
    assert_eq!(free, 1);
    assert!(!h.dispatch.rdy()); // store needs 2 slots

    // SRE lazy squash: unready wrong-path entry stays valid and gets sticky was_squashed=true!
    let mut sh = SRE_THREAD_SHADOW_EMPTY;
    sh.valid = true;
    sh.entries[0] = SreShadowEntry {
        state: SRE_SQUASHING,
        boundary: 5,
        boundary_pos: 5,
        alloc_count: 15,
        tail_ptr: 15,
        max_entries: 32,
    };
    let ss = h.set_sre.clone();
    h.sim.tick_with(|| ss.call((0, sh)));
    h.sim.tick();
    assert!(h.dut.borrow().state_entries[0].valid);
    assert!(h.dut.borrow().state_entries[0].was_squashed);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_mem_iq_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    assert!(!h.dut.borrow().state_entries[0].valid);
    assert!(h.dispatch.rdy());
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}


#[test]
fn test_mem_iq_preserves_vec_mb_index_and_fs_idx_to_issue() {
    let mut h = Harness::<8, 24>::new(None);
    let mut req = mk_mem_req(1, true, false, false, true, false);
    req.inst.category = InstCategory::VecLsuUnitStrideLoad;
    req.lq_idx = Some(3);
    req.mb_index = Some(5);
    req.fs_idx = Some(2);
    let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
    b.count = 1;
    b.reqs[0] = req;
    let d = h.dispatch.clone();
    let mut resp_cnt = 0usize;
    h.sim.tick_with(|| {
        resp_cnt = d.call(b).count;
    });
    assert_eq!(resp_cnt, 1);
    h.sim.tick();
    let issued = h.issued();
    assert_eq!(issued.len(), 1);
    let iss = issued[0];
    assert_eq!(iss.lq_idx, Some(3));
    assert_eq!(iss.mb_index, Some(5));
    assert_eq!(iss.fs_idx, Some(2));
}

// DEV-S5a/S5b (H2/H4 pipeline matching): fu_idx carries the
// operand-read port lane (scalar load 0, scalar STA 3, vector
// load 5, vector store 6), not a constant 0.
#[test]
fn test_dev_s5a_fu_idx_is_pipeline_class_lane() {
    let mut h = Harness::<8, 24>::new(None);
    let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
    b.count = 4;
    b.reqs[0] = mk_mem_req(1, true, false, false, true, true);
    b.reqs[1] = mk_mem_req(2, false, true, false, true, false);
    b.reqs[2] = mk_mem_req(3, true, false, false, true, true);
    b.reqs[2].inst.category = InstCategory::VecLsuUnitStrideLoad;
    b.reqs[3] = mk_mem_req(4, false, true, false, true, true);
    b.reqs[3].inst.category = InstCategory::VecLsuUnitStrideStore;
    let d = h.dispatch.clone();
    h.sim.tick_with(|| {
        assert_eq!(d.call(b).count, 4);
    });
    for _ in 0..4 {
        h.sim.tick();
    }
    let issued = h.issued();
    assert_eq!(issued.len(), 4, "issued: {:?}", issued.iter().map(|i| (i.inst.seqnum.probe_value(), i.uop_type, i.fu_idx)).collect::<Vec<_>>());
    let lanes: Vec<i32> = issued.iter().map(|i| i.fu_idx).collect();
    assert_eq!(lanes, vec![0, 3, 5, 6]);
}

// ------------------------------------------------------------------
// DEV-S5a UVM-style directed environment (hw-dev uvm-verify).
// Seam: MemIQCL external ports (dispatch / set_lane_ready in,
// iq_issue monitor out); the LSQv2 UVM environment sits at the
// Parent seam and cannot reach MemIQ select, so the scenarios
// live here following the tests/lsqv2_uvm.rs precedent (directed
// scenarios, clause-traced coverage, illegal bins naming the
// defect signatures, caller-owned coverage merge for closure).
// Clauses: adjudication H2 (per-lane select, oldest ready per
// pipeline class, blocked class unissued and retries next cycle
// while other classes proceed) and H4 (registered lane ready,
// high FO4 tier, no combinational ready chain into select).
// Expected values derive from H2/H4, never from the DUT.

struct S5aCoverage {
    clause: Coverpoint<String>,
    lane: Coverpoint<String>,
}

fn s5a_cov(name: &str, labels: &[&str]) -> Coverpoint<String> {
    let mut c = Coverpoint::new(name);
    for l in labels {
        let s = l.to_string();
        c = c.bin(l, move |v: &String| *v == s);
    }
    c
}

impl S5aCoverage {
    fn new() -> Self {
        let clause = s5a_cov(
            "mem_iq_dev_s5a_clause",
            &[
                "h2_oldest_ready_per_pipeline_class",
                "h2_blocked_vector_scalar_proceeds_same_cycle",
                "h2_blocked_scalar_load_sta_proceeds_same_cycle",
                "h2_blocked_class_retry_next_cycle",
                "h4_registered_lane_ready_no_comb_chain",
                "h2_fu_idx_lane_assignment",
            ],
        )
        .illegal("fu_idx_always_zero", |v: &String| v == "fu_idx_always_zero")
        .illegal("blocked_class_issued", |v: &String| {
            v == "blocked_class_issued"
        })
        .illegal("head_of_line_block_other_class", |v: &String| {
            v == "head_of_line_block_other_class"
        })
        .illegal("combinational_ready_chain", |v: &String| {
            v == "combinational_ready_chain"
        });
        let lane = s5a_cov(
            "mem_iq_dev_s5a_lane",
            &[
                "scalar_load",
                "scalar_sta",
                "vector_load",
                "vector_store",
                "scalar_std",
            ],
        );
        S5aCoverage { clause, lane }
    }

    fn sample_clause(&mut self, label: &str) {
        self.clause
            .sample(&label.to_string())
            .unwrap_or_else(|l| panic!("illegal coverage bin {l}"));
    }

    fn sample_issued_lanes(&mut self, issued: &[(u64, i32)]) {
        for &(_, fu_idx) in issued {
            let label = match fu_idx as usize {
                0..=2 => "scalar_load",
                3..=4 => "scalar_sta",
                MEM_LANE_VECTOR_LOAD => "vector_load",
                MEM_LANE_VECTOR_STORE => "vector_store",
                MEM_LANE_SCALAR_STD => "scalar_std",
                other => panic!("fu_idx {other} is not a pipeline class lane"),
            };
            let _ = self.lane.sample(&label.to_string());
        }
        if issued.len() > 1 && issued.iter().all(|&(_, f)| f == 0) {
            self.sample_clause("fu_idx_always_zero");
        }
    }

    fn merge(&mut self, other: &S5aCoverage) {
        self.clause.merge(&other.clause).expect("clause merge");
        self.lane.merge(&other.lane).expect("lane merge");
    }

    fn unhit(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .clause
            .unhit_labels()
            .into_iter()
            .map(|b| format!("clause:{b}"))
            .collect();
        out.extend(
            self.lane
                .unhit_labels()
                .into_iter()
                .map(|b| format!("lane:{b}")),
        );
        out
    }
}

fn vec_load_req(seq: u64) -> IQDispatchReq {
    let mut r = mk_mem_req(seq, true, false, false, true, true);
    r.inst.category = InstCategory::VecLsuUnitStrideLoad;
    r
}

fn vec_store_req(seq: u64) -> IQDispatchReq {
    let mut r = mk_mem_req(seq, false, true, false, true, true);
    r.inst.category = InstCategory::VecLsuUnitStrideStore;
    r
}

/// Oldest ready per port lane issues in one cycle (issue width
/// 5, sink always ready): both scalar loads take load port lanes
/// 0/1 (DEV-S5b), STA/vector classes their lanes; the STD lane
/// is past the width cap and issues next cycle.
fn run_s5a_oldest_per_class() -> S5aCoverage {
    let mut cov = S5aCoverage::new();
    let mut h = Harness::<8, 24, 5>::new(None);
    h.dispatch_reqs(&[
        mk_mem_req(1, true, false, false, true, true),
        mk_mem_req(2, true, false, false, true, true),
        mk_mem_req(3, false, true, false, true, true),
        vec_load_req(4),
        vec_store_req(5),
    ]);
    h.sim.tick();
    let issued = h.issued_seqs();
    assert_eq!(
        issued,
        vec![(1, 0), (2, 1), (3, 3), (4, 5), (5, 6)],
        "oldest per port lane same cycle, two scalar loads included"
    );
    cov.sample_issued_lanes(&issued);
    cov.sample_clause("h2_oldest_ready_per_pipeline_class");
    cov.sample_clause("h2_fu_idx_lane_assignment");
    h.sim.tick();
    assert_eq!(h.issued_seqs()[5], (3, 7), "STD data lane next cycle (width cap)");
    cov
}

/// Blocked vector classes stay unissued; the younger scalar load
/// proceeds the same cycle; unblock is registered, so the vector
/// classes retry and issue the cycle after presentation.
fn run_s5a_blocked_vector() -> S5aCoverage {
    let mut cov = S5aCoverage::new();
    let mut h = Harness::<8, 24, 5>::new(None);
    let mut ready = [true; MEM_LANES];
    ready[MEM_LANE_VECTOR_LOAD] = false;
    ready[MEM_LANE_VECTOR_STORE] = false;
    h.set_lane_ready(ready);
    h.dispatch_reqs(&[
        vec_load_req(1),
        mk_mem_req(2, true, false, false, true, true),
        vec_store_req(3),
    ]);
    h.sim.tick();
    let issued = h.issued_seqs();
    if issued.is_empty() {
        cov.sample_clause("head_of_line_block_other_class");
    }
    assert_eq!(issued, vec![(2, 0)], "scalar proceeds past blocked vector");
    cov.sample_clause("h2_blocked_vector_scalar_proceeds_same_cycle");
    h.sim.tick();
    assert_eq!(h.issued_seqs().len(), 1, "blocked vector classes held");
    // Present unblock: registered ready means no issue this cycle.
    h.set_lane_ready([true; MEM_LANES]);
    if h.issued_seqs().len() != 1 {
        cov.sample_clause("combinational_ready_chain");
    }
    assert_eq!(
        h.issued_seqs().len(),
        1,
        "unblock presentation cycle still blocked (registered)"
    );
    cov.sample_clause("h4_registered_lane_ready_no_comb_chain");
    h.sim.tick();
    let issued = h.issued_seqs();
    assert_eq!(issued[1..], [(1, 5), (3, 6)], "vector retry next cycle");
    cov.sample_issued_lanes(&issued);
    cov.sample_clause("h2_blocked_class_retry_next_cycle");
    cov
}

/// Blocked scalar-load class (all three load port lanes held):
/// neither load issues, STA and STD proceed same cycle on their
/// own lanes; after unblock both loads issue oldest first on
/// load port lanes 0/1.
fn run_s5a_blocked_scalar_load() -> S5aCoverage {
    let mut cov = S5aCoverage::new();
    let mut h = Harness::<8, 24, 5>::new(None);
    let mut ready = [true; MEM_LANES];
    ready[0] = false;
    ready[1] = false;
    ready[2] = false;
    h.set_lane_ready(ready);
    h.dispatch_reqs(&[
        mk_mem_req(1, true, false, false, true, true),
        mk_mem_req(2, true, false, false, true, true),
        mk_mem_req(3, false, true, false, true, true),
    ]);
    h.sim.tick();
    let issued = h.issued_seqs();
    if issued.iter().any(|&(_, f)| (0..=2).contains(&f)) {
        cov.sample_clause("blocked_class_issued");
    }
    assert_eq!(
        issued,
        vec![(3, 3), (3, 7)],
        "STA and STD proceed past blocked scalar load lanes"
    );
    cov.sample_issued_lanes(&issued);
    cov.sample_clause("h2_blocked_scalar_load_sta_proceeds_same_cycle");
    h.set_lane_ready([true; MEM_LANES]);
    assert_eq!(h.issued_seqs().len(), 2, "registered unblock");
    h.sim.tick();
    assert_eq!(
        h.issued_seqs()[2..],
        [(1, 0), (2, 1)],
        "both loads retry oldest first on load port lanes"
    );
    cov.sample_clause("h2_blocked_class_retry_next_cycle");
    cov
}

/// A block presented this cycle does not stop this cycle's
/// select (registered ready, H4); it holds the class from the
/// next cycle while other classes proceed.
fn run_s5a_registered_block() -> S5aCoverage {
    let mut cov = S5aCoverage::new();
    let mut h = Harness::<8, 24, 5>::new(None);
    h.dispatch_reqs(&[vec_load_req(1)]);
    let mut ready = [true; MEM_LANES];
    ready[MEM_LANE_VECTOR_LOAD] = false;
    h.set_lane_ready(ready);
    assert_eq!(
        h.issued_seqs(),
        vec![(1, 5)],
        "presentation cycle select reads the ready flop, not the input"
    );
    cov.sample_clause("h4_registered_lane_ready_no_comb_chain");
    h.dispatch_reqs(&[
        vec_load_req(2),
        mk_mem_req(3, true, false, false, true, true),
    ]);
    h.sim.tick();
    assert_eq!(
        h.issued_seqs()[1..],
        [(3, 0)],
        "registered block holds vector, scalar proceeds"
    );
    cov
}

#[test]
fn test_dev_s5a_oldest_ready_per_pipeline_class() {
    let _ = run_s5a_oldest_per_class();
}

#[test]
fn test_dev_s5a_blocked_vector_scalar_proceeds_retry() {
    let _ = run_s5a_blocked_vector();
}

#[test]
fn test_dev_s5a_blocked_scalar_load_sta_proceeds() {
    let _ = run_s5a_blocked_scalar_load();
}

#[test]
fn test_dev_s5a_registered_lane_ready_no_comb_chain() {
    let _ = run_s5a_registered_block();
}

#[test]
fn test_dev_s5a_coverage_closure() {
    let mut merged = S5aCoverage::new();
    merged.merge(&run_s5a_oldest_per_class());
    merged.merge(&run_s5a_blocked_vector());
    merged.merge(&run_s5a_blocked_scalar_load());
    merged.merge(&run_s5a_registered_block());
    let unhit = merged.unhit();
    assert!(unhit.is_empty(), "DEV-S5a coverage not closed, unhit: {}", unhit.join(", "));
}

// DEV-S5b red: scalar classes expand to port lanes, so three
// scalar loads (LOAD_PORTS) plus STA/STD and both vector classes
// issue in one cycle when every lane is ready.
#[test]
fn test_dev_s5b_scalar_port_lanes_issue_same_cycle() {
    let mut h = Harness::<16, 24, 8>::new(None);
    h.dispatch_reqs(&[
        mk_mem_req(1, true, false, false, true, true),
        mk_mem_req(2, true, false, false, true, true),
        mk_mem_req(3, true, false, false, true, true),
        mk_mem_req(4, false, true, false, true, true),
        vec_load_req(5),
        vec_store_req(6),
    ]);
    h.sim.tick();
    assert_eq!(
        h.issued_seqs(),
        vec![(1, 0), (2, 1), (3, 2), (4, 3), (5, 5), (6, 6), (4, 7)],
        "3 scalar load port lanes + STA + vec load + vec store + STD same cycle"
    );
}

// DEV-S5b UVM-style port-lane scenarios at the MemIQ seam
// (clauses: H2 scalar lanes match load/STA ports; a blocked
// port lane reduces class width, other lanes proceed).
struct S5bMemCoverage {
    clause: Coverpoint<String>,
    lane: Coverpoint<String>,
}

impl S5bMemCoverage {
    fn new() -> Self {
        let clause = s5a_cov(
            "mem_iq_dev_s5b_clause",
            &[
                "h2_three_scalar_load_port_lanes",
                "h2_two_scalar_sta_port_lanes",
                "h2_blocked_port_lane_class_width_reduced",
                "h2_scalar_vector_std_same_cycle",
            ],
        )
        .illegal("one_issue_per_class", |v: &String| {
            v == "one_issue_per_class"
        })
        .illegal("blocked_lane_head_of_line", |v: &String| {
            v == "blocked_lane_head_of_line"
        });
        let lane = s5a_cov(
            "mem_iq_dev_s5b_lane",
            &[
                "load_0", "load_1", "load_2", "sta_0", "sta_1", "vector_load",
                "vector_store", "scalar_std",
            ],
        );
        S5bMemCoverage { clause, lane }
    }
    fn sample_clause(&mut self, label: &str) {
        self.clause
            .sample(&label.to_string())
            .unwrap_or_else(|l| panic!("illegal coverage bin {l}"));
    }
    fn sample_lanes(&mut self, issued: &[(u64, i32)]) {
        for &(_, fu) in issued {
            let label = match fu {
                0 => "load_0",
                1 => "load_1",
                2 => "load_2",
                3 => "sta_0",
                4 => "sta_1",
                5 => "vector_load",
                6 => "vector_store",
                7 => "scalar_std",
                other => panic!("fu_idx {other} outside DEV-S5b lane census"),
            };
            let _ = self.lane.sample(&label.to_string());
        }
    }
    fn merge(&mut self, other: &S5bMemCoverage) {
        self.clause.merge(&other.clause).expect("clause merge");
        self.lane.merge(&other.lane).expect("lane merge");
    }
    fn unhit(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .clause
            .unhit_labels()
            .into_iter()
            .map(|b| format!("clause:{b}"))
            .collect();
        out.extend(
            self.lane
                .unhit_labels()
                .into_iter()
                .map(|b| format!("lane:{b}")),
        );
        out
    }
}

fn run_s5b_port_lanes() -> S5bMemCoverage {
    let mut cov = S5bMemCoverage::new();
    let mut h = Harness::<16, 24, 8>::new(None);
    h.dispatch_reqs(&[
        mk_mem_req(1, true, false, false, true, true),
        mk_mem_req(2, true, false, false, true, true),
        mk_mem_req(3, true, false, false, true, true),
        mk_mem_req(4, false, true, false, true, true),
        vec_load_req(5),
        vec_store_req(6),
    ]);
    h.sim.tick();
    let issued = h.issued_seqs();
    if issued.len() < 7 {
        cov.sample_clause("one_issue_per_class");
    }
    assert_eq!(
        issued,
        vec![(1, 0), (2, 1), (3, 2), (4, 3), (5, 5), (6, 6), (4, 7)],
        "3 load port lanes + STA + vec load/store + STD same cycle"
    );
    cov.sample_lanes(&issued);
    cov.sample_clause("h2_three_scalar_load_port_lanes");
    cov.sample_clause("h2_scalar_vector_std_same_cycle");
    cov
}

fn run_s5b_two_sta() -> S5bMemCoverage {
    let mut cov = S5bMemCoverage::new();
    let mut h = Harness::<16, 24, 8>::new(None);
    h.dispatch_reqs(&[
        mk_mem_req(1, false, true, false, true, true),
        mk_mem_req(2, false, true, false, true, true),
    ]);
    h.sim.tick();
    let issued = h.issued_seqs();
    assert_eq!(
        issued,
        vec![(1, 3), (2, 4), (1, 7)],
        "two STA port lanes same cycle, single STD data lane"
    );
    cov.sample_lanes(&issued);
    cov.sample_clause("h2_two_scalar_sta_port_lanes");
    h.sim.tick();
    assert_eq!(h.issued_seqs()[3], (2, 7), "second STD next cycle");
    cov
}

fn run_s5b_blocked_port_lane() -> S5bMemCoverage {
    let mut cov = S5bMemCoverage::new();
    let mut h = Harness::<16, 24, 8>::new(None);
    let mut ready = [true; MEM_LANES];
    ready[0] = false;
    h.set_lane_ready(ready);
    h.dispatch_reqs(&[
        mk_mem_req(1, true, false, false, true, true),
        mk_mem_req(2, true, false, false, true, true),
        mk_mem_req(3, true, false, false, true, true),
    ]);
    h.sim.tick();
    let issued = h.issued_seqs();
    if issued.is_empty() {
        cov.sample_clause("blocked_lane_head_of_line");
    }
    assert_eq!(
        issued,
        vec![(1, 1), (2, 2)],
        "blocked load lane 0 reduces width, oldest loads take lanes 1/2"
    );
    cov.sample_lanes(&issued);
    cov.sample_clause("h2_blocked_port_lane_class_width_reduced");
    h.sim.tick();
    assert_eq!(h.issued_seqs()[2], (3, 1), "third load retries next cycle");
    cov
}

#[test]
fn test_dev_s5b_two_scalar_sta_port_lanes() {
    let _ = run_s5b_two_sta();
}

#[test]
fn test_dev_s5b_blocked_port_lane_reduces_class_width() {
    let _ = run_s5b_blocked_port_lane();
}

#[test]
fn test_dev_s5b_mem_iq_coverage_closure() {
    let mut merged = S5bMemCoverage::new();
    merged.merge(&run_s5b_port_lanes());
    merged.merge(&run_s5b_two_sta());
    merged.merge(&run_s5b_blocked_port_lane());
    let unhit = merged.unhit();
    assert!(
        unhit.is_empty(),
        "DEV-S5b MemIQ coverage not closed, unhit: {}",
        unhit.join(", ")
    );
}

/// DEV-S5d collision check (FENCE/barrier gate coverage,
/// MemIQ leg): an `is_non_spec` entry is ineligible while
/// held, a younger speculative entry still issues past it,
/// and `schedule_non_spec(rob_idx)` releases exactly the
/// held entry, which then issues. The release callee was a
/// no-op stub, so a held entry could never issue.
#[test]
fn test_dev_s5d_non_spec_hold_and_release() {
    let mut h = Harness::<8, 24>::new(None);
    let mut held = mk_mem_req(10, true, false, false, true, true);
    held.is_non_speculative = true;
    held.inst.is_non_speculative = true;
    let younger = mk_mem_req(11, true, false, false, true, true);
    h.dispatch_reqs(&[held, younger]);
    h.sim.tick();
    h.sim.tick();
    let seqs: Vec<u64> = h.issued_seqs().iter().map(|&(s, _)| s).collect();
    assert_eq!(
        seqs,
        vec![11],
        "non-spec held entry must not issue; younger speculative entry proceeds"
    );
    // Release by rob_idx (mk_mem_req sets rob_idx = seqnum).
    let ns = h.non_spec.clone();
    h.sim.tick_with(|| ns.call(10));
    h.sim.tick();
    h.sim.tick();
    let seqs: Vec<u64> = h.issued_seqs().iter().map(|&(s, _)| s).collect();
    assert_eq!(
        seqs,
        vec![11, 10],
        "schedule_non_spec must release the held entry to issue"
    );
}
