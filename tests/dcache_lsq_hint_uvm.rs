//! UVM-style verification for LSQ consumption of the PL2
//! return hint (PL2 spec 1.1/4.2/7.2): the full
//! `LsqV2Subsystem` composed with a testbench paired neighbour
//! (prologue/continuation/status/echo), a direct-DTLB hit
//! responder, and a hint driver on `Parent::pl2_return_hint`.
//!
//! Methodology: tap monitors on the prologue and `ext_wakeup`
//! feed a scoreboard of expected wake sequences per load plus
//! the exact fire edge (`expected_edge - PL2_HINT_LEAD` on the
//! common cycle counter); functional coverage over hint
//! outcomes must close. The reference expectations derive from
//! PL2 spec 4.2: suppress a late, duplicate, unknown-key, or
//! earlier-wakeup-live hint; fire one early pop at the lead
//! edge; NACK a slip after the pop; a hint never completes a
//! load (completion still waits for the data echo).

use std::collections::HashMap;

use nova::cl::lsq_v2::load_unit::{LoadPaReq, ScalarExecLoadReq, SCALAR_EXEC_LOAD_EMPTY};
use nova::cl::lsq_v2::merge_buffer::{MbCreateVecLoadOut, MbVrfWriteBatch};
use nova::cl::lsq_v2::parent::{
    LsqV2Minimal, LsqV2ParentCL, ParentInsertLoadReq, ParentInsertLoadResp, ParentScalarRespOut,
    ParentViolationSignal, ParentWakeupOut, PL2_HINT_LEAD, WAKE_EARLY, WAKE_NACK,
};
use nova::cl::lsq_v2::psq::{PsqAsyncFaultOut, PsqDrainPaReq};
use nova::cl::lsq_v2::types::{DtlbTranslateReq, DtlbTranslateResult, DTLB_TRANSLATE_RESULT_EMPTY};
use nova::cl::types::{
    DirectDtlbReq, DirectDtlbResp, PairedLoadContinuation, PairedLoadPrologue, PairedLoadResp,
    PairedLoadStatus, Pl2ReturnHint, DIRECT_DTLB_HIT, FAULT_NONE, MEM_TYPE_CACHEABLE,
};
use ratchet::ClTrace;
use ratchet::{
    bind, cl_component, cl_impl, Caller, CompHandle, Next, PendingBatch, ProbeVal, Sim, TapReceiver,
};
use ratchet_verify::prelude::{Coverpoint, Transitions};

type ParT = LsqV2ParentCL<24, 32, 16, 8, 1>;

// ---------------------------------------------------------------- sinks
macro_rules! sink {
    ($name:ident, $msg:ty) => {
        #[cl_component]
        struct $name {
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$msg, 64>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, msg: $msg) {
                self.q.push(msg);
            }
            #[commit]
            pub fn commit(&mut self) {
                for _m in self.q.drain() {
                    self.len += 1;
                }
            }
        }
    };
}
sink!(VecRespSink, MbCreateVecLoadOut);
sink!(VrfSink, MbVrfWriteBatch);
sink!(ViolSink, ParentViolationSignal);
sink!(LoadPaSink, LoadPaReq);
sink!(StorePaSink, PsqDrainPaReq);
sink!(AsyncFaultSink, PsqAsyncFaultOut);

#[cl_component]
struct ScalarSink {
    #[state(default = [ParentScalarRespOut { valid: false, tid: 0, rob_idx: 0, dest_phys_reg: 0, data: 0, fault: FAULT_NONE, cluster_id: 0, iq_local_id: 0, is_store: false, is_sc: false }; 32])]
    pub log: [ParentScalarRespOut; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    q: PendingBatch<ParentScalarRespOut, 8>,
}
impl ScalarSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ScalarSink {
    #[callee]
    pub fn recv(&mut self, msg: ParentScalarRespOut) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 32 {
                self.log[self.len] = m;
                self.len += 1;
            }
        }
    }
}

// ---------------------------------------------------------------- direct DTLB responder
/// Identity cacheable hit the cycle after the request (C1).
#[cl_component]
struct DirectResponder {
    #[state(default = [DirectDtlbResp { lane: 0, tid: 0, idx: 0, is_frag1: false, cflow_hint: 0, outcome: DIRECT_DTLB_HIT, paddr: 0, memory_type: MEM_TYPE_CACHEABLE, fault: FAULT_NONE }; 8])]
    staged: [DirectDtlbResp; 8],
    #[state(default = 0)]
    staged_len: usize,
    #[pending]
    pending_req: PendingBatch<DirectDtlbReq, 8>,
    #[caller]
    pub out_resp: Caller<DirectDtlbResp, ()>,
}
impl DirectResponder {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DirectResponder {
    #[callee]
    pub fn recv_req(&mut self, req: DirectDtlbReq) {
        self.pending_req.push(req);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut i = 0usize;
        while i < self.staged_len {
            let _ = self.out_resp.try_call(self.staged[i]);
            i += 1;
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        self.staged_len = 0;
        for req in self.pending_req.drain() {
            if self.staged_len < 8 {
                self.staged[self.staged_len] = DirectDtlbResp {
                    lane: req.lane,
                    tid: req.tid,
                    idx: req.idx,
                    is_frag1: req.is_frag1,
                    cflow_hint: req.cflow_hint,
                    outcome: DIRECT_DTLB_HIT,
                    paddr: req.vaddr,
                    memory_type: MEM_TYPE_CACHEABLE,
                    fault: FAULT_NONE,
                };
                self.staged_len += 1;
            }
        }
    }
}

/// Identity responder on the MMU direct lane (fallback only).
#[cl_component]
struct MmuResponder {
    #[state(default = [DTLB_TRANSLATE_RESULT_EMPTY; 8])]
    staged: [DtlbTranslateResult; 8],
    #[state(default = 0)]
    staged_len: usize,
    #[pending]
    pending_req: PendingBatch<DtlbTranslateReq, 8>,
    #[caller]
    pub out_resp: Caller<DtlbTranslateResult, ()>,
}
impl MmuResponder {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MmuResponder {
    #[callee]
    pub fn recv_req(&mut self, req: DtlbTranslateReq) {
        self.pending_req.push(req);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut i = 0usize;
        while i < self.staged_len {
            let _ = self.out_resp.try_call(self.staged[i]);
            i += 1;
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        self.staged_len = 0;
        for req in self.pending_req.drain() {
            if self.staged_len < 8 {
                self.staged[self.staged_len] = DtlbTranslateResult {
                    nack: false,
                    tag: req.tag,
                    paddr: req.vaddr,
                    fault: FAULT_NONE,
                    l1_hit: false,
                    l1_data: 0,
                    memory_type: MEM_TYPE_CACHEABLE,
                    tlb_hint: req.tlb_hint,
                    is_sq: req.is_sq,
                };
                self.staged_len += 1;
            }
        }
    }
}

// ---------------------------------------------------------------- paired neighbour (L1D + PL2 data leg)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ClTrace)]
struct Demand {
    valid: bool,
    lane: usize,
    tid: usize,
    idx: usize,
    is_frag1: bool,
    cflow_hint: usize,
    data: u64,
    status_delay: usize,
    status_hit: bool,
    status_on_time: bool,
    status_sent: bool,
    echo_released: bool,
    echo_sent: bool,
}
const DEMAND_EMPTY: Demand = Demand {
    valid: false,
    lane: 0,
    tid: 0,
    idx: 0,
    is_frag1: false,
    cflow_hint: 0,
    data: 0,
    status_delay: 0,
    status_hit: false,
    status_on_time: false,
    status_sent: false,
    echo_released: false,
    echo_sent: false,
};

/// TB paired neighbour: status at C3 from the programmed
/// hit/on-time verdict; the data echo is held until the test
/// releases it, so hint lead and slip timing are exact.
#[cl_component]
struct Neighbour {
    #[state(default = false)]
    pub prog_hit: bool,
    #[state(default = false)]
    pub prog_on_time: bool,
    #[state(default = 0)]
    pub prog_data: u64,
    #[state(default = [DEMAND_EMPTY; 8])]
    demands: [Demand; 8],
    #[next]
    demands_next: Next<[Demand; 8]>,
    #[pending]
    pending_pro: PendingBatch<PairedLoadPrologue, 8>,
    #[pending]
    pending_cont: PendingBatch<PairedLoadContinuation, 8>,
    #[pending]
    pending_release: PendingBatch<bool, 8>,
    #[caller]
    pub out_status: Caller<PairedLoadStatus, ()>,
    #[caller]
    pub out_resp: Caller<PairedLoadResp, ()>,
}
impl Neighbour {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl Neighbour {
    #[callee]
    pub fn recv_prologue(&mut self, msg: PairedLoadPrologue) {
        self.pending_pro.push(msg);
    }
    #[callee]
    pub fn recv_continuation(&mut self, msg: PairedLoadContinuation) {
        self.pending_cont.push(msg);
    }
    #[callee]
    pub fn release_echo(&mut self, _msg: bool) {
        self.pending_release.push(true);
    }
    #[once]
    pub fn up_emit(&mut self) {
        let mut next = self.demands;
        let mut i = 0usize;
        while i < 8 {
            let d = next[i];
            if d.valid && !d.status_sent {
                if d.status_delay == 0 {
                    let _ = self.out_status.try_call(PairedLoadStatus {
                        valid: true,
                        lane: d.lane,
                        tid: d.tid,
                        idx: d.idx,
                        is_frag1: d.is_frag1,
                        cflow_hint: d.cflow_hint,
                        hit: d.status_hit,
                        data_on_time: d.status_on_time,
                    });
                    next[i].status_sent = true;
                } else {
                    next[i].status_delay = d.status_delay - 1;
                }
            }
            if d.valid && d.echo_released && !d.echo_sent {
                let mut beat = [0u8; 16];
                let mut bi = 0usize;
                while bi < 8 {
                    beat[bi] = (d.data >> (bi * 8)) as u8;
                    bi += 1;
                }
                let _ = self.out_resp.try_call(PairedLoadResp {
                    lane: d.lane,
                    tid: d.tid,
                    idx: d.idx,
                    is_frag1: d.is_frag1,
                    cflow_hint: d.cflow_hint,
                    data: d.data,
                    beat_data: beat,
                    fault: 0,
                    exok: false,
                    retry: false,
                });
                next[i].echo_sent = true;
            }
            if next[i].status_sent && next[i].echo_sent {
                next[i] = DEMAND_EMPTY;
            }
            i += 1;
        }
        self.demands_next.set(next);
    }
    #[commit]
    pub fn commit(&mut self) {
        for pro in self.pending_pro.drain() {
            let mut slot = 0usize;
            while slot < 8 && self.demands[slot].valid {
                slot += 1;
            }
            assert!(slot < 8, "neighbour demand overflow");
            self.demands[slot] = Demand {
                valid: true,
                lane: pro.lane,
                tid: pro.tid,
                idx: pro.idx,
                is_frag1: pro.is_frag1,
                cflow_hint: pro.cflow_hint,
                data: self.prog_data,
                status_delay: 1,
                status_hit: self.prog_hit,
                status_on_time: self.prog_on_time,
                ..DEMAND_EMPTY
            };
        }
        // Continuation confirms the demand; status timing is
        // anchored at the prologue, so nothing to do here.
        for _cont in self.pending_cont.drain() {}
        for _rel in self.pending_release.drain() {
            let mut i = 0usize;
            while i < 8 {
                if self.demands[i].valid && !self.demands[i].echo_released {
                    self.demands[i].echo_released = true;
                    break;
                }
                i += 1;
            }
        }
    }
}

// ---------------------------------------------------------------- coverage
const OUTCOMES: &[&str] = &[
    "unknown_suppressed",
    "armed_fire",
    "duplicate_suppressed",
    "late_suppressed",
    "past_suppressed",
    "slip_nack",
    "earlier_live_suppressed",
];
struct Coverage {
    outcome: Coverpoint<String>,
    trans: Transitions,
}
impl Coverage {
    fn new() -> Self {
        let mut outcome = Coverpoint::new("pl2_hint_outcome");
        for label in OUTCOMES {
            let l = label.to_string();
            outcome = outcome.bin(label, move |v: &String| *v == l);
        }
        outcome = outcome.illegal("hint_completed_load", |v: &String| {
            v == "hint_completed_load"
        });
        let mut trans = Transitions::new("pl2_hint_transitions", OUTCOMES);
        for pair in OUTCOMES.windows(2) {
            trans = trans.transition(pair[0], pair[1]);
        }
        Coverage { outcome, trans }
    }
    fn sample(&mut self, label: &str) {
        self.outcome
            .sample(&label.to_string())
            .expect("coverage sample");
        self.trans.sample_label(label).expect("transition sample");
    }
    fn check_closed(&self) {
        assert!(
            self.outcome.unhit_labels().is_empty(),
            "{}",
            self.outcome.report_line()
        );
        assert!(
            self.trans.unhit_labels().is_empty(),
            "transitions unhit {:?}",
            self.trans.unhit_labels()
        );
    }
}

// ---------------------------------------------------------------- harness
struct Harness {
    sim: Sim,
    sub: LsqV2Minimal,
    neighbour: CompHandle<Neighbour>,
    scalar: CompHandle<ScalarSink>,
    load_pa: CompHandle<LoadPaSink>,
    ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp>,
    ex_ld: Caller<ScalarExecLoadReq, ()>,
    hint: Caller<Pl2ReturnHint, ()>,
    release: Caller<bool, ()>,
    id_il: ratchet::ExternalId,
    id_el: ratchet::ExternalId,
    id_hint: ratchet::ExternalId,
    id_rel: ratchet::ExternalId,
    tap_pro: TapReceiver<PairedLoadPrologue, ()>,
    tap_wake: TapReceiver<ParentWakeupOut, ()>,
    /// (common cycle of the emitting tick, wake)
    wake_log: Vec<(u64, ParentWakeupOut)>,
    pro_log: Vec<PairedLoadPrologue>,
    expected_wakes: HashMap<u32, Vec<u8>>,
    next_rob: u32,
    next_addr: u64,
}

impl Harness {
    fn build() -> Self {
        let mut sim = Sim::new();
        // Responders first: their once emits before Parent.
        let direct = sim.add_named("direct_dtlb", DirectResponder::construct());
        let mmu = sim.add_named("mmu_resp", MmuResponder::construct());
        let neighbour = sim.add_named("neighbour", Neighbour::construct());
        let scalar = sim.add_named("scalar_sink", ScalarSink::construct());
        let vec_sink = sim.add_named("vec_sink", VecRespSink::construct());
        let vrf_sink = sim.add_named("vrf_sink", VrfSink::construct());
        let viol_sink = sim.add_named("viol_sink", ViolSink::construct());
        let load_pa = sim.add_named("load_pa_sink", LoadPaSink::construct());
        let store_pa_sink = sim.add_named("store_pa_sink", StorePaSink::construct());
        let afault_sink = sim.add_named("afault_sink", AsyncFaultSink::construct());

        let sub = LsqV2Minimal::build(&mut sim, "lsq", 7);
        {
            let mut p = sub.parent.borrow_mut();
            bind(&mut p.ext_scalar_resp, &scalar, ScalarSink::recv_ref());
            bind(&mut p.ext_vec_resp, &vec_sink, VecRespSink::recv_ref());
            bind(&mut p.ext_vrf_write, &vrf_sink, VrfSink::recv_ref());
            bind(&mut p.ext_violation, &viol_sink, ViolSink::recv_ref());
            bind(&mut p.ext_dcache_load_pa, &load_pa, LoadPaSink::recv_ref());
            bind(
                &mut p.ext_dcache_store_pa,
                &store_pa_sink,
                StorePaSink::recv_ref(),
            );
            bind(
                &mut p.ext_async_fault,
                &afault_sink,
                AsyncFaultSink::recv_ref(),
            );
            bind(
                &mut p.ext_paired_prologue,
                &neighbour,
                Neighbour::recv_prologue_ref(),
            );
            bind(
                &mut p.ext_paired_continuation,
                &neighbour,
                Neighbour::recv_continuation_ref(),
            );
            bind(
                &mut p.ext_direct_dtlb_req,
                &direct,
                DirectResponder::recv_req_ref(),
            );
            bind(&mut p.ext_dtlb_req, &mmu, MmuResponder::recv_req_ref());
        }
        bind(
            &mut neighbour.borrow_mut().out_status,
            &sub.parent,
            ParT::paired_status_ref(),
        );
        bind(
            &mut neighbour.borrow_mut().out_resp,
            &sub.parent,
            ParT::paired_resp_ref(),
        );
        bind(
            &mut direct.borrow_mut().out_resp,
            &sub.parent,
            ParT::direct_dtlb_resp_ref(),
        );
        bind(
            &mut mmu.borrow_mut().out_resp,
            &sub.parent,
            ParT::dtlb_result_ref(),
        );

        let tap_pro = sim.tap(&sub.parent.borrow().ext_paired_prologue.clone(), "prologue");
        let tap_wake = sim.tap(&sub.parent.borrow().ext_wakeup.clone(), "wakeup");

        let mut ins_ld: Caller<ParentInsertLoadReq, ParentInsertLoadResp> = Caller::unbound();
        let mut ex_ld: Caller<ScalarExecLoadReq, ()> = Caller::unbound();
        let mut hint: Caller<Pl2ReturnHint, ()> = Caller::unbound();
        let mut release: Caller<bool, ()> = Caller::unbound();
        bind(&mut ins_ld, &sub.parent, ParT::insert_load_ref());
        bind(&mut ex_ld, &sub.parent, ParT::execute_load_ref());
        bind(&mut hint, &sub.parent, ParT::pl2_return_hint_ref());
        bind(&mut release, &neighbour, Neighbour::release_echo_ref());
        let id_il = sim.declare_external(&ins_ld);
        let id_el = sim.declare_external(&ex_ld);
        let id_hint = sim.declare_external(&hint);
        let id_rel = sim.declare_external(&release);
        sim.elaborate().expect("elaborate hint env");
        Harness {
            sim,
            sub,
            neighbour,
            scalar,
            load_pa,
            ins_ld,
            ex_ld,
            hint,
            release,
            id_il,
            id_el,
            id_hint,
            id_rel,
            tap_pro,
            tap_wake,
            wake_log: Vec::new(),
            pro_log: Vec::new(),
            expected_wakes: HashMap::new(),
            next_rob: 1,
            next_addr: 0x4000,
        }
    }

    fn drain_taps(&mut self, cycle: u64) {
        for ev in self.tap_pro.drain() {
            self.pro_log.push(ev.args);
        }
        let _ = cycle;
        for ev in self.tap_wake.drain() {
            self.wake_log.push((ev.cycle, ev.args));
        }
    }
    fn tick(&mut self) {
        let cycle = self.sub.parent.borrow().state_cycle;
        self.sim.tick();
        self.drain_taps(cycle);
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    /// Common-cycle value during the next tick once phase:
    /// commit (which increments the counter) runs before once.
    fn cycle(&self) -> u64 {
        self.sub.parent.borrow().state_cycle + 1
    }
    fn acct(&self) -> nova::cl::lsq_v2::parent::PairedAccounting {
        self.sub.parent.borrow().paired_acct
    }
    fn wakes_for(&self, rob: u32) -> Vec<u8> {
        self.wake_log
            .iter()
            .filter(|(_, w)| w.rob_idx == rob)
            .map(|(_, w)| w.kind)
            .collect()
    }
    fn expect_wakes(&mut self, rob: u32, kinds: &[u8]) {
        self.expected_wakes.insert(rob, kinds.to_vec());
    }
    fn check_scoreboard(&self) {
        for (rob, kinds) in &self.expected_wakes {
            assert_eq!(&self.wakes_for(*rob), kinds, "wake sequence rob {rob}");
        }
    }

    /// Insert + execute one paired scalar load with the
    /// programmed neighbour verdict; returns (rob, data).
    fn issue_load(&mut self, hit: bool, on_time: bool) -> (u32, u64) {
        let rob = self.next_rob;
        self.next_rob += 1;
        let vaddr = self.next_addr;
        self.next_addr += 0x40;
        let data = 0x1000 + rob as u64;
        {
            let mut n = self.neighbour.borrow_mut();
            n.prog_hit = hit;
            n.prog_on_time = on_time;
            n.prog_data = data;
        }
        let mut lq_idx = 0u32;
        let mut lq_pos = 0u64;
        {
            let cycle = self.cycle();
            let (id, ins) = (self.id_il, &mut self.ins_ld);
            self.sim.tick_parts(&mut [(id, &mut || {
                let r = ins.call(ParentInsertLoadReq {
                    tid: 0,
                    seqnum: ProbeVal::new(rob as u64),
                    pc: 0x8000_0000 + (rob as u64) * 4,
                    rob_idx: rob,
                    sre_id: rob,
                    mem_size: 4,
                    dest_phys_reg: 10 + rob as usize,
                    ..ParentInsertLoadReq::default()
                });
                assert!(r.accepted, "insert load rob {rob}");
                lq_idx = r.lq_idx;
                lq_pos = r.lq_pos;
            })]);
            self.drain_taps(cycle);
        }
        {
            let cycle = self.cycle();
            let (id, ex) = (self.id_el, &mut self.ex_ld);
            self.sim.tick_parts(&mut [(id, &mut || {
                ex.call(ScalarExecLoadReq {
                    valid: true,
                    tid: 0,
                    rob_idx: rob,
                    sre_id: rob,
                    pc: 0x8000_0000 + (rob as u64) * 4,
                    lq_idx,
                    lq_pos,
                    vaddr,
                    size: 4,
                    dest_phys_reg: 10 + rob as usize,
                    ..SCALAR_EXEC_LOAD_EMPTY
                })
            })]);
            self.drain_taps(cycle);
        }
        (rob, data)
    }

    fn wait_wakes(&mut self, rob: u32, n: usize) {
        for _ in 0..200 {
            if self.wakes_for(rob).len() >= n {
                return;
            }
            self.tick();
        }
        panic!("timeout wakes rob {rob}: {:?}", self.wakes_for(rob));
    }
    fn wait_hint_seen(&mut self, n: usize) {
        for _ in 0..200 {
            if self.acct().hint_seen >= n {
                return;
            }
            self.tick();
        }
        panic!("timeout hint_seen {n}: {:?}", self.acct());
    }
    fn scalar_of(&self, rob: u32) -> Option<ParentScalarRespOut> {
        let s = self.scalar.borrow();
        (0..s.len).map(|i| s.log[i]).find(|r| r.rob_idx == rob)
    }
    fn wait_scalar(&mut self, rob: u32, data: u64) {
        for _ in 0..300 {
            if let Some(r) = self.scalar_of(rob) {
                assert_eq!(r.data, data, "scalar data rob {rob}");
                assert!(!r.fault.fault_valid, "scalar fault rob {rob}");
                return;
            }
            self.tick();
        }
        panic!("timeout scalar rob {rob}; acct {:?}", self.acct());
    }
    fn wait_acct_closed(&mut self) {
        for _ in 0..300 {
            if self.acct().txns.iter().all(|t| !t.valid) {
                return;
            }
            self.tick();
        }
        panic!("paired txns never closed: {:?}", self.acct());
    }

    /// Inject a hint for the most recent prologue with the
    /// given lead at Parent processing time (the registered
    /// hint is consumed the tick after injection). Returns
    /// the expected result edge.
    fn inject_hint(&mut self, lead: i64) -> u64 {
        let pro = *self.pro_log.last().expect("prologue before hint");
        self.inject_hint_key(
            pro.lane,
            pro.tid,
            pro.idx,
            pro.is_frag1,
            pro.cflow_hint,
            lead,
        )
    }
    fn inject_hint_key(
        &mut self,
        lane: usize,
        tid: usize,
        idx: usize,
        is_frag1: bool,
        cflow_hint: usize,
        lead: i64,
    ) -> u64 {
        let expected = (self.cycle() as i64 + 1 + lead) as u64;
        let cycle = self.cycle();
        let (id, hint) = (self.id_hint, &mut self.hint);
        self.sim.tick_parts(&mut [(id, &mut || {
            hint.call(Pl2ReturnHint {
                lane,
                tid,
                idx,
                is_frag1,
                cflow_hint,
                expected_edge: expected,
            })
        })]);
        self.drain_taps(cycle);
        expected
    }
    fn release_echo(&mut self) {
        let cycle = self.cycle();
        let (id, rel) = (self.id_rel, &mut self.release);
        self.sim.tick_parts(&mut [(id, &mut || rel.call(true))]);
        self.drain_taps(cycle);
    }
}

#[test]
fn pl2_return_hint_wakeup_directed() {
    let mut h = Harness::build();
    let mut cov = Coverage::new();
    h.ticks(2);

    // Unknown key: suppressed, no wake, no completion.
    h.inject_hint_key(0, 0, 999, false, 999, 6);
    h.wait_hint_seen(1);
    assert_eq!(h.acct().hint_suppressed, 1);
    assert!(h.wake_log.is_empty());
    cov.sample("unknown_suppressed");

    // On-time hint after blind pop + status NACK: second
    // early pop exactly at expected_edge - PL2_HINT_LEAD;
    // duplicates while armed and while live are suppressed;
    // the hint alone does not complete the load.
    let (rob, data) = h.issue_load(false, false);
    h.expect_wakes(rob, &[WAKE_EARLY, WAKE_NACK, WAKE_EARLY]);
    h.wait_wakes(rob, 2);
    let expected = h.inject_hint(6);
    h.inject_hint(6); // duplicate while armed
    h.wait_hint_seen(3);
    assert_eq!(h.acct().hint_suppressed, 2, "armed duplicate suppressed");
    cov.sample("armed_fire");
    cov.sample("duplicate_suppressed");
    h.wait_wakes(rob, 3);
    let (fire_cycle, fire) = *h.wake_log.last().unwrap();
    assert_eq!(fire.kind, WAKE_EARLY);
    assert_eq!(
        fire_cycle + 1,
        expected - PL2_HINT_LEAD,
        "hint pop at expected_edge - lead (tap cycle is counter - 1)"
    );
    assert!(
        h.scalar_of(rob).is_none(),
        "hint must not complete the load"
    );
    h.inject_hint(6); // duplicate while earlier wakeup live
    h.wait_hint_seen(4);
    assert_eq!(h.acct().hint_suppressed, 3, "live duplicate suppressed");
    h.release_echo();
    h.wait_scalar(rob, data);
    h.wait_acct_closed();

    // Late hint (lead already spent) and past-edge hint:
    // both suppressed, no second pop.
    let (rob, data) = h.issue_load(false, false);
    h.expect_wakes(rob, &[WAKE_EARLY, WAKE_NACK]);
    h.wait_wakes(rob, 2);
    h.inject_hint(1);
    h.wait_hint_seen(5);
    cov.sample("late_suppressed");
    h.inject_hint(-3);
    h.wait_hint_seen(6);
    cov.sample("past_suppressed");
    h.ticks(4);
    assert_eq!(h.wakes_for(rob), vec![WAKE_EARLY, WAKE_NACK]);
    h.release_echo();
    h.wait_scalar(rob, data);
    h.wait_acct_closed();

    // Slip: hint pop fires, echo withheld past the expected
    // edge, NACK retracts exactly once, late echo completes.
    let (rob, data) = h.issue_load(false, false);
    h.expect_wakes(rob, &[WAKE_EARLY, WAKE_NACK, WAKE_EARLY, WAKE_NACK]);
    h.wait_wakes(rob, 2);
    let expected = h.inject_hint(4);
    h.wait_wakes(rob, 3);
    let (fire_cycle, _) = *h.wake_log.last().unwrap();
    assert_eq!(fire_cycle + 1, expected - PL2_HINT_LEAD);
    h.wait_wakes(rob, 4);
    let (nack_cycle, nack) = *h.wake_log.last().unwrap();
    assert_eq!(nack.kind, WAKE_NACK);
    assert_eq!(nack_cycle + 1, expected + 4, "slip NACK after grace edge");
    cov.sample("slip_nack");
    h.release_echo();
    h.wait_scalar(rob, data);
    h.wait_acct_closed();
    h.ticks(4);
    assert_eq!(h.wakes_for(rob).len(), 4, "no second slip NACK");

    // Earlier wakeup still live (L1 on-time hit): hint is
    // suppressed even with sufficient lead.
    let (rob, data) = h.issue_load(true, true);
    h.expect_wakes(rob, &[WAKE_EARLY]);
    h.wait_wakes(rob, 1);
    h.ticks(3); // status lands, on-time, blind pop stands
    h.inject_hint(6);
    h.wait_hint_seen(8);
    cov.sample("earlier_live_suppressed");
    h.release_echo();
    h.wait_scalar(rob, data);
    h.wait_acct_closed();

    let acct = h.acct();
    assert_eq!(acct.hint_seen, 8, "{acct:?}");
    assert_eq!(acct.hint_fired, 2, "{acct:?}");
    assert_eq!(acct.hint_suppressed, 6, "{acct:?}");
    assert_eq!(acct.hint_slip, 1, "{acct:?}");
    assert_eq!(h.load_pa.borrow().len, 0, "no legacy PA reissue");
    h.check_scoreboard();
    cov.check_closed();
}

/// Lead sweep: reference model fires iff lead >= PL2_HINT_LEAD
/// at processing, always at expected_edge - PL2_HINT_LEAD.
#[test]
fn pl2_return_hint_lead_sweep() {
    let mut h = Harness::build();
    h.ticks(2);
    let mut seen = 0usize;
    let mut fired = 0usize;
    for lead in [0i64, 1, 2, 3, 5, 8] {
        let (rob, data) = h.issue_load(false, false);
        h.wait_wakes(rob, 2);
        let expected = h.inject_hint(lead);
        seen += 1;
        h.wait_hint_seen(seen);
        if lead >= PL2_HINT_LEAD as i64 {
            fired += 1;
            h.expect_wakes(rob, &[WAKE_EARLY, WAKE_NACK, WAKE_EARLY]);
            h.wait_wakes(rob, 3);
            let (fire_cycle, _) = *h.wake_log.last().unwrap();
            assert_eq!(fire_cycle + 1, expected - PL2_HINT_LEAD, "lead {lead}");
        } else {
            h.expect_wakes(rob, &[WAKE_EARLY, WAKE_NACK]);
            h.ticks(4);
            assert_eq!(h.wakes_for(rob).len(), 2, "lead {lead} suppressed");
        }
        h.release_echo();
        h.wait_scalar(rob, data);
        h.wait_acct_closed();
    }
    let acct = h.acct();
    assert_eq!(acct.hint_seen, seen);
    assert_eq!(acct.hint_fired, fired);
    assert_eq!(acct.hint_suppressed, seen - fired);
    assert_eq!(acct.hint_slip, 0);
    h.check_scoreboard();
}
