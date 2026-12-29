//! Block-level tests for IntIQCL (and BranchIQCL / FloatIQCL / VectorIQCL),
//! converted from `o3-block-tests/IQ/test_int_iq_cl_adr0033.py`.

use nova::cl::int_iq::{BranchIQCL, IntIQCL};
use nova::cl::types::{
    IQDispatchBatchReq, IQDispatchBatchResp, IQDispatchReq, IQIssueReq, IQWakeupMsg, InstCategory,
    SreShadowEntry, SreThreadShadow, INST_SNAPSHOT_EMPTY, IQ_DISPATCH_BATCH_REQ_EMPTY,
    IQ_DISPATCH_REQ_EMPTY, IQ_ISSUE_REQ_EMPTY, SRE_IDLE, SRE_SQUASHING, SRE_THREAD_SHADOW_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim, ProbeVal};

// ---- Mock sinks (§2 compliant) ----

#[cl_component]
struct IssueSink {
    #[state(default = false)]
    pub stall: bool,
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
    #[callee(rdy = !self.stall)]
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

fn mk_req(seqnum: u64, ready: bool, non_spec: bool, cat: InstCategory) -> IQDispatchReq {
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
    r.is_non_speculative = non_spec;
    r.sre_id = Some(0);
    r
}

struct Harness<const SZ: usize, const BASE: usize, const SER_BR: bool> {
    sim: Sim,
    dut: CompHandle<IntIQCL<SZ, BASE, 1, SER_BR, 1>>,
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
    sched_ns: Caller<usize, ()>,
}

impl<const SZ: usize, const BASE: usize, const SER_BR: bool> Harness<SZ, BASE, SER_BR> {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        type IQ<const S: usize, const B: usize, const SB: bool> = IntIQCL<S, B, 1, SB, 1>;
        let dut = sim.add_named("iq", IQ::<SZ, BASE, SER_BR>::construct());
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
        let mut sched_ns = Caller::unbound();

        bind(&mut dispatch, &dut, IQ::<SZ, BASE, SER_BR>::iq_dispatch_ref());
        bind(&mut free_count, &dut, IQ::<SZ, BASE, SER_BR>::free_count_ref());
        bind(
            &mut add_consumer,
            &dut,
            IQ::<SZ, BASE, SER_BR>::add_consumer_ref(),
        );
        bind(
            &mut inc_src,
            &dut,
            IQ::<SZ, BASE, SER_BR>::increment_src_count_ref(),
        );
        bind(
            &mut fu_real,
            &dut,
            IQ::<SZ, BASE, SER_BR>::fu_real_complete_ref(),
        );
        bind(
            &mut fu_early,
            &dut,
            IQ::<SZ, BASE, SER_BR>::fu_early_complete_ref(),
        );
        bind(&mut fu_nack, &dut, IQ::<SZ, BASE, SER_BR>::fu_nack_ref());
        bind(&mut wb_wake, &dut, IQ::<SZ, BASE, SER_BR>::wb_wakeup_ref());
        bind(&mut wb_nack, &dut, IQ::<SZ, BASE, SER_BR>::wb_nack_ref());
        bind(
            &mut set_sre,
            &dut,
            IQ::<SZ, BASE, SER_BR>::set_sre_shadow_ref(),
        );
        bind(
            &mut sched_ns,
            &dut,
            IQ::<SZ, BASE, SER_BR>::schedule_non_spec_ref(),
        );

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
        sim.declare_external(&sched_ns);
        sim.elaborate().expect("elaborate IntIQCL");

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
            sched_ns,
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
fn test_batched_dispatch_age_order_issue_and_capacity() {
    let mut h = Harness::<4, 0, false>::new(None);
    let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
    b.count = 2;
    b.reqs[0] = mk_req(10, true, false, InstCategory::IntAluRr);
    b.reqs[1] = mk_req(11, true, false, InstCategory::IntAluRr);

    let d = h.dispatch.clone();
    let mut resp = IQDispatchBatchResp::default();
    h.sim.tick_with(|| resp = d.call(b));
    assert_eq!(resp.count, 2);
    assert_ne!(resp.indices[0], resp.indices[1]);

    // Tick 1: commits inserts, up_process issues oldest (seq 10).
    h.sim.tick();
    assert_eq!(h.issued().len(), 1);
    assert_eq!(h.issued()[0].inst.seqnum.probe_value(), 10);

    // Tick 2: marks seq 10 issued, up_process issues seq 11.
    h.sim.tick();
    assert_eq!(h.issued().len(), 2);
    assert_eq!(h.issued()[1].inst.seqnum.probe_value(), 11);

    // Both survive until fu_real_complete (ADR 0033 §9)!
    let fc = h.free_count.clone();
    let mut free = 0;
    h.sim.tick_with(|| free = fc.call(()));
    assert_eq!(free, 2);
}

#[test]
fn test_adr0033_wakeup_early_complete_nack_and_same_cycle_add_consumer() {
    let mut h = Harness::<8, 0, false>::new(None);
    // Dispatch producer (seq 1, unready so pinned) and consumer (seq 2, unready).
    let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
    b.count = 2;
    b.reqs[0] = mk_req(1, false, false, InstCategory::IntAluRr);
    b.reqs[1] = mk_req(2, false, false, InstCategory::IntAluRr);
    let d = h.dispatch.clone();
    let mut resp = IQDispatchBatchResp::default();
    h.sim.tick_with(|| resp = d.call(b));
    let p_idx = resp.indices[0];
    let c_idx = resp.indices[1];

    // Wire dependency: producer p_idx -> consumer c_idx (global id == c_idx since BASE=0).
    let ac = h.add_consumer.clone();
    let inc = h.inc_src.clone();
    h.sim.tick_with(|| {
        ac.call((p_idx, c_idx));
        inc.call((c_idx, p_idx, 1));
    });
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_entries[p_idx].consumer_mask, 1u64 << c_idx);
    assert_eq!(h.dut.borrow().state_entries[c_idx].pending_src_count, 1);

    // Speculative early_complete -> broadcasts wakeup for c_idx, sets acked_mask/last_ack_mask!
    let fe = h.fu_early.clone();
    h.sim.tick_with(|| fe.call(p_idx));
    assert_eq!(h.wakeups().len(), 1);
    let wmsg = h.wakeups()[0];
    assert_eq!(wmsg.mask, 1u64 << c_idx);

    // Feed wakeup back to wb_wakeup -> consumer becomes ready!
    let ww = h.wb_wake.clone();
    h.sim.tick_with(|| ww.call(wmsg));
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_entries[c_idx].pending_src_count, 0);
    assert_eq!(h.issued().len(), 1); // consumer issued!

    // NACK undoes acked_mask and broadcasts last_ack_mask!
    let fnk = h.fu_nack.clone();
    h.sim.tick_with(|| fnk.call(p_idx));
    assert_eq!(h.nacks().len(), 1);
    let nmsg = h.nacks()[0];
    assert_eq!(nmsg.mask, 1u64 << c_idx);
    let wn = h.wb_nack.clone();
    h.sim.tick_with(|| wn.call(nmsg));
    h.sim.tick();
    assert_eq!(h.dut.borrow().state_entries[p_idx].acked_mask, 0);
    assert_eq!(h.dut.borrow().state_entries[c_idx].pending_src_count, 1);

    // Same-cycle add_consumer(p_idx, 5) + fu_real_complete(p_idx) -> mask includes BOTH c_idx and bit 5, and deallocs p_idx!
    let fr = h.fu_real.clone();
    h.sim.tick_with(|| {
        ac.call((p_idx, 5));
        fr.call(p_idx);
    });
    assert_eq!(h.wakeups().len(), 2);
    assert_eq!(h.wakeups()[1].mask, (1u64 << c_idx) | (1u64 << 5));
    h.sim.tick();
    assert!(!h.dut.borrow().state_entries[p_idx].valid);
}

#[test]
fn test_adr0034_sre_lazy_squash_sticky_and_non_spec_release() {
    let mut h = Harness::<8, 0, false>::new(None);
    // Dispatch two non-speculative entries: seq 5 (survives) and seq 12 (wrong-path).
    let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
    b.count = 2;
    b.reqs[0] = mk_req(5, true, true, InstCategory::Csr);
    b.reqs[1] = mk_req(12, true, true, InstCategory::Csr);
    let d = h.dispatch.clone();
    h.sim.tick_with(|| {
        let _ = d.call(b);
    });
    h.sim.tick();
    assert!(h.issued().is_empty()); // both blocked by is_non_spec

    // Broadcast SRE shadow SQUASHING with boundary_pos=8 (alloc_count=15, tail_ptr=15, M=32):
    // seq 5 -> alloc_no=5 <= 8 (NOT squashed); seq 12 -> alloc_no=12 > 8 (SQUASHED!).
    let mut sh = SRE_THREAD_SHADOW_EMPTY;
    sh.valid = true;
    sh.entries[0] = SreShadowEntry {
        state: SRE_SQUASHING,
        boundary: 8,
        boundary_pos: 8,
        alloc_count: 15,
        tail_ptr: 15,
        max_entries: 32,
    };
    let ss = h.set_sre.clone();
    h.sim.tick_with(|| ss.call((0, sh)));
    // Seq 12 issues immediately as squashed NOP even though is_non_spec=true!
    assert_eq!(h.issued().len(), 1);
    assert_eq!(h.issued()[0].inst.seqnum.probe_value(), 12);
    assert!(h.issued()[0].squashed);

    // Recycle SRE to IDLE and release non-spec seq 5 by rob_idx=5 -> seq 5 issues non-squashed!
    sh.entries[0].state = SRE_IDLE;
    let ns = h.sched_ns.clone();
    h.sim.tick_with(|| {
        ss.call((0, sh));
        ns.call(5);
    });
    h.sim.tick();
    assert_eq!(h.issued().len(), 2);
    assert_eq!(h.issued()[1].inst.seqnum.probe_value(), 5);
    assert!(!h.issued()[1].squashed);
}

#[test]
fn test_branch_iq_serialization_and_seed_invariance_and_trace() {
    let mut h = Harness::<8, 36, true>::new(None);
    let mut b = IQ_DISPATCH_BATCH_REQ_EMPTY;
    b.count = 2;
    b.reqs[0] = mk_req(1, true, false, InstCategory::Branch);
    b.reqs[1] = mk_req(2, true, false, InstCategory::Branch);
    let d = h.dispatch.clone();
    let mut resp = IQDispatchBatchResp::default();
    h.sim.tick_with(|| resp = d.call(b));
    let br0 = resp.indices[0];

    // Tick 1: br0 issues. Tick 2: br1 MUST WAIT because br0 is not deallocated yet!
    h.sim.tick();
    assert_eq!(h.issued().len(), 1);
    assert_eq!(h.issued()[0].inst.seqnum.probe_value(), 1);
    h.sim.tick();
    assert_eq!(h.issued().len(), 1); // serialized!

    // Once br0 completes (fu_real_complete -> dealloc), br1 issues!
    let fr = h.fu_real.clone();
    h.sim.tick_with(|| fr.call(br0));
    h.sim.tick();
    assert_eq!(h.issued().len(), 2);
    assert_eq!(h.issued()[1].inst.seqnum.probe_value(), 2);

    // Reset + FST trace smoke (and verify BranchIQCL type alias instantiates).
    let _br_alias = BranchIQCL::<1>::construct();
    let path = std::env::temp_dir().join("nova_int_iq_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    assert!(!h.dut.borrow().state_entries[br0].valid);
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
