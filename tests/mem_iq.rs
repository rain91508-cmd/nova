//! Block-level tests for MemIQCL (STA/STD/LDA/AMO/SC splitting, ADR 0033,
//! ADR 0034), converted from `o3-block-tests/IQ/test_mem_iq_cl_adr0033.py`.

use nova::cl::mem_iq::MemIQCL;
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
    #[callee]
    pub fn recv(&mut self, req: IQIssueReq) {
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

struct Harness<const SZ: usize = 8, const BASE: usize = 24> {
    sim: Sim,
    dut: CompHandle<MemIQCL<SZ, BASE, 1, 1>>,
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
}

impl<const SZ: usize, const BASE: usize> Harness<SZ, BASE> {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        type MQ<const S: usize, const B: usize> = MemIQCL<S, B, 1, 1>;
        let dut = sim.add_named("mem_iq", MQ::<SZ, BASE>::construct());
        let issue_sink = sim.add_named("issue_sink", IssueSink::construct());
        let wake_sink = sim.add_named("wake_sink", WakeupSink::construct());
        let nack_sink = sim.add_named("nack_sink", WakeupSink::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.iq_issue, &issue_sink, IssueSink::recv_ref());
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

        bind(&mut dispatch, &dut, MQ::<SZ, BASE>::iq_dispatch_ref());
        bind(&mut free_count, &dut, MQ::<SZ, BASE>::free_count_ref());
        bind(&mut add_consumer, &dut, MQ::<SZ, BASE>::add_consumer_ref());
        bind(
            &mut inc_src,
            &dut,
            MQ::<SZ, BASE>::increment_src_count_ref(),
        );
        bind(&mut fu_real, &dut, MQ::<SZ, BASE>::fu_real_complete_ref());
        bind(
            &mut fu_early,
            &dut,
            MQ::<SZ, BASE>::fu_early_complete_ref(),
        );
        bind(&mut fu_nack, &dut, MQ::<SZ, BASE>::fu_nack_ref());
        bind(&mut wb_wake, &dut, MQ::<SZ, BASE>::wb_wakeup_ref());
        bind(&mut wb_nack, &dut, MQ::<SZ, BASE>::wb_nack_ref());
        bind(&mut set_sre, &dut, MQ::<SZ, BASE>::set_sre_shadow_ref());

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
        }
    }

    fn issued(&self) -> Vec<IQIssueReq> {
        let b = self.issue_sink.borrow();
        let mut out = b.items[..b.len].to_vec();
        out.extend_from_slice(b.in_q.as_slice());
        out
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
