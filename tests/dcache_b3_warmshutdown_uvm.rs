//! UVM-style verification of the warm-shutdown sequencer
//! (PL2 spec 6.4, B3 closure slice): stop new offers,
//! drain accepted work, clean dirty state, withdraw
//! private copies, then link deactivation.
//!
//! Standalone PL2 in demand-wire mode with a fake adapter
//! checks the sequencer itself (offer gating, drain of
//! in-flight fill/NC work, retained `WriteCleanFull` clean
//! with error retry, L1 presence withdrawal, silent clean
//! removal, store-drain activity repeating the scan pass,
//! external snoop service during scan and after done,
//! exactly-once done, resume and a second shutdown). The
//! composed CPU scenario checks the integrated sequence:
//! a deactivate command requests PL2 quiescence while the
//! link stays `Active`, dirty data lands in home memory,
//! PL2/L1 copies withdraw, only then the wire deactivates
//! to `Down`; re-activation resumes offers and fetch
//! refills. Coverage bins are sampled from
//! monitor-observed transfers and state only.

use nova::cl::bac_v2::BACV2;
use nova::cl::o3_cpu::O3Cpu;
use nova::cl::pl2_cache::{
    bind_pl2_service_sink, AsyncFault, ExtSnoopReq, ExtSnoopResp, PL2AckSinkCL, PL2CacheCL,
    PL2ServiceSinkCL, PermUpgradeGrant, PermUpgradeReq, EXT_SNOOP_RESP_EMPTY, WS_DONE, WS_IDLE,
};
use nova::cl::pl2_chi::{ChiReqOp, CohState, SnoopOp};
use nova::cl::pl2_flit::*;
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, ICacheMemReq, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq,
    L1DPL2StoreResp, PL2MemReq, PL2RefillPush, Pl2LookupOffer, CACHE_LINE_ZERO, CBO_NONE,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE, MEM_TYPE_NC,
    PL2_REFILL_PUSH_EMPTY, REG_CLASS_INT,
};
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};
use std::collections::BTreeSet;

struct Cov(BTreeSet<&'static str>);
impl Cov {
    fn hit(&mut self, bin: &'static str) {
        self.0.insert(bin);
    }
    fn close(&self, bins: &[&'static str]) {
        for b in bins {
            assert!(self.0.contains(b), "coverage bin unhit: {b}");
        }
    }
}

type Dut = PL2CacheCL<8, 2, 16, 8, 4, 4, 8, 2, 4, 32, 2, 4, 1, 1, 1>;

macro_rules! sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 64])]
            pub items: [$ty; 64],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$ty, 64>,
        }
        #[allow(dead_code)]
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
            fn all(&self) -> Vec<$ty> {
                let mut out = self.items[..self.len].to_vec();
                out.extend_from_slice(self.q.as_slice());
                out
            }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, m: $ty) {
                self.q.push(m);
            }
            #[commit]
            pub fn commit(&mut self) {
                for m in self.q.drain() {
                    if self.len < 64 {
                        self.items[self.len] = m;
                        self.len += 1;
                    }
                }
            }
        }
    };
}

sink!(
    LoadRespSink,
    L1DPL2LoadResp,
    L1DPL2LoadResp { space: 0,tid: 0,
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        phys_addr: 0,
        size: 0,
        beat_data: DCACHE_BEAT_ZERO,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        exok: false
    }
);
sink!(
    StoreRespSink,
    L1DPL2StoreResp,
    L1DPL2StoreResp {tid: 0,
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false
    }
);
sink!(PushSink, PL2RefillPush, PL2_REFILL_PUSH_EMPTY);
sink!(CtrlAckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });
sink!(ExtSnoopRespSink, ExtSnoopResp, EXT_SNOOP_RESP_EMPTY);
sink!(
    PermReqSink,
    PermUpgradeReq,
    PermUpgradeReq {
        space: 0,
        line_addr: 0,
        resident_state: CohState::Invalid,
        upgrade_id: 0,
        make_unique: false
    }
);
sink!(TxnReqSink, WireTxnReq, WIRE_TXN_REQ_EMPTY);
sink!(
    AsyncSink,
    AsyncFault,
    AsyncFault {
        space: 0,
        kind: 0,
        line_addr: 0,
        hart: 0,
        priv_mode: 0
    }
);
sink!(
    LegacySink,
    PL2MemReq,
    PL2MemReq {
        space: 0,
        id: 0,
        paddr: 0,
        size: 0,
        is_write: false,
        data: CACHE_LINE_ZERO,
        memory_type: 0,
        access_class: 0,
        excl: false,
        chi_order: 0,
        chi_device: false,
        endpoint: 0
    }
);

#[allow(dead_code)]
struct Rig {
    sim: Sim,
    dut: CompHandle<Dut>,
    svc: CompHandle<PL2ServiceSinkCL>,
    load_resp: CompHandle<LoadRespSink>,
    store_resp: CompHandle<StoreRespSink>,
    push: CompHandle<PushSink>,
    ext_resp: CompHandle<ExtSnoopRespSink>,
    txn_req: CompHandle<TxnReqSink>,
    async_fault: CompHandle<AsyncSink>,
    legacy: CompHandle<LegacySink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    grant_in: Caller<PermUpgradeGrant, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    done_in: Caller<WireTxnDone, ()>,
    ws_req_in: Caller<(), ()>,
    ws_resume_in: Caller<(), ()>,
    snoop_in: Caller<ExtSnoopReq, ()>,
    ic_in: Caller<ICacheMemReq, ()>,
    lookup_in: Caller<Pl2LookupOffer, bool>,
    next_idx: usize,
    cov: Cov,
}

impl Rig {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named("pl2", Dut::construct_demand_wire());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        let ack_sink = sim.add_named("ack_sink", PL2AckSinkCL::construct());
        bind(
            &mut svc.borrow_mut().perm_upgrade_grant_out,
            &ack_sink,
            PL2AckSinkCL::perm_upgrade_grant_in_ref(),
        );
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let push = sim.add_named("push", PushSink::construct());
        let ctrl_ack = sim.add_named("ctrl_ack", CtrlAckSink::construct());
        let ext_resp = sim.add_named("ext_resp", ExtSnoopRespSink::construct());
        let perm_req = sim.add_named("perm_req", PermReqSink::construct());
        let txn_req = sim.add_named("txn_req", TxnReqSink::construct());
        let async_fault = sim.add_named("async_fault", AsyncSink::construct());
        let legacy = sim.add_named("legacy", LegacySink::construct());
        {
            let mut d = dut.borrow_mut();
            bind(
                &mut d.l1d_pl2_load_resp,
                &load_resp,
                LoadRespSink::recv_ref(),
            );
            bind(
                &mut d.l1d_pl2_store_resp,
                &store_resp,
                StoreRespSink::recv_ref(),
            );
            bind(&mut d.pl2_refill_push, &push, PushSink::recv_ref());
            bind(&mut d.pl2_mem_req, &legacy, LegacySink::recv_ref());
            bind(&mut d.chi_txn_req, &txn_req, TxnReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ctrl_ack, CtrlAckSink::recv_ref());
            bind(
                &mut d.ext_snoop_resp,
                &ext_resp,
                ExtSnoopRespSink::recv_ref(),
            );
            bind(&mut d.perm_upgrade_req, &perm_req, PermReqSink::recv_ref());
            bind(&mut d.async_fault, &async_fault, AsyncSink::recv_ref());
        }
        macro_rules! ext {
            ($ty:ty, $callee:expr) => {{
                let mut caller = Caller::<$ty, ()>::unbound();
                bind(&mut caller, &dut, $callee);
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(L1DPL2LoadReq, Dut::l1d_pl2_load_req_ref());
        let store_in = ext!(L1DPL2StoreReq, Dut::l1d_pl2_store_req_ref());
        let grant_in = ext!(PermUpgradeGrant, Dut::perm_upgrade_grant_ref());
        let ctrl_in = ext!(CacheCtrlCmd, Dut::cache_ctrl_cmd_ref());
        let done_in = ext!(WireTxnDone, Dut::chi_txn_done_ref());
        let ws_req_in = ext!((), Dut::warm_shutdown_req_ref());
        let ws_resume_in = ext!((), Dut::warm_shutdown_resume_ref());
        let snoop_in = ext!(ExtSnoopReq, Dut::ext_snoop_req_ref());
        let ic_in = ext!(ICacheMemReq, Dut::ic_mem_req_ref());
        let lookup_in = {
            let mut caller = Caller::<Pl2LookupOffer, bool>::unbound();
            bind(&mut caller, &dut, Dut::pl2_lookup_ref());
            sim.declare_external(&caller);
            caller
        };
        sim.elaborate().expect("elaborate warm-shutdown PL2");
        Rig {
            sim,
            dut,
            svc,
            load_resp,
            store_resp,
            push,
            ext_resp,
            txn_req,
            async_fault,
            legacy,
            load_in,
            store_in,
            grant_in,
            ctrl_in,
            done_in,
            ws_req_in,
            ws_resume_in,
            snoop_in,
            ic_in,
            lookup_in,
            next_idx: 1,
            cov: Cov(BTreeSet::new()),
        }
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn state(&self, line: u64) -> CohState {
        self.dut.borrow().peek_coh_state(line)
    }
    fn phase(&self) -> u8 {
        self.dut.borrow().state_ws_phase
    }
    fn reqs(&self) -> Vec<WireTxnReq> {
        self.txn_req.borrow().all()
    }
    fn valid_lines(&self) -> usize {
        let d = self.dut.borrow();
        let mut n = 0;
        for set in 0..8 {
            for way in 0..2 {
                if d.peek_way_valid(set, way) {
                    n += 1;
                }
            }
        }
        n
    }
    fn any_presence(&self) -> bool {
        let d = self.dut.borrow();
        (0..8).any(|set| (0..2).any(|way| d.peek_way_pres_d(set, way) || d.peek_way_pres_i(set, way)))
    }
    fn wait_req(&mut self, n: usize) -> WireTxnReq {
        for _ in 0..600 {
            let reqs = self.reqs();
            if reqs.len() > n {
                return reqs[n];
            }
            self.sim.tick();
        }
        panic!("demand request {n} timeout, have {:?}", self.reqs());
    }
    fn complete(&mut self, req: WireTxnReq, state: CohState, err: RespErr, data: [u8; 64]) {
        let c = self.done_in.clone();
        self.sim.tick_with(|| {
            c.call(WireTxnDone {
                space: 0,
                txn_id: 0,
                upgrade_id: 0,
                owner_id: req.owner_id,
                owner_valid: true,
                op: req.op,
                line_addr: req.line_addr,
                size: req.size,
                state,
                dirty_transfer: matches!(state, CohState::SharedDirty | CohState::UniqueDirty),
                resp_err: err,
                data_valid: matches!(
                    req.op,
                    ChiReqOp::ReadClean | ChiReqOp::ReadUnique | ChiReqOp::ReadNoSnp
                ),
                line_data: data,
                dbid_valid: false,
                dbid: 0,
                read_receipt: false,
            })
        });
        self.ticks(2);
    }
    fn load(&mut self, addr: u64, memory_type: u8, want_refill: bool) -> usize {
        let idx = self.next_idx;
        self.next_idx += 1;
        let c = self.load_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
                phys_addr: addr,
                size: 8,
                idx,
                is_frag1: false,
                memory_type,
                want_refill,
                cflow_hint: 0,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            })
        });
        idx
    }
    fn wait_load(&mut self, idx: usize) -> L1DPL2LoadResp {
        for _ in 0..600 {
            let found = self
                .load_resp
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.idx == idx);
            if let Some(r) = found {
                self.ticks(2);
                return r;
            }
            self.sim.tick();
        }
        panic!("load {idx} timeout");
    }
    fn drain_byte(&mut self, addr: u64, val: u8) {
        let c = self.store_in.clone();
        let mut line_data = CACHE_LINE_ZERO;
        line_data[(addr & 63) as usize] = val;
        self.sim.tick_with(|| {
            c.call(L1DPL2StoreReq { space: 0,tid: 0, order: 0, barrier: false,
                phys_addr: addr & !63,
                size: 64,
                data: 0,
                cbo_type: CBO_NONE,
                idx: 0,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                line_data,
                line_mask: 1u64 << (addr & 63),
                ..L1DPL2StoreReq::default()
            })
        });
        self.ticks(4);
    }
    fn fill(&mut self, line: u64, state: CohState, byte: u8, want_refill: bool) {
        let n = self.reqs().len();
        let idx = self.load(line, MEM_TYPE_CACHEABLE, want_refill);
        let req = self.wait_req(n);
        assert_eq!(
            (req.op, req.line_addr),
            (ChiReqOp::ReadClean, line),
            "fill issue"
        );
        self.complete(req, state, RespErr::Ok, [byte; 64]);
        let resp = self.wait_load(idx);
        assert_eq!(resp.fault, 0, "fill load fault");
        self.ticks(6);
    }
    fn ws_req(&mut self) {
        assert!(self.ws_req_in.rdy(), "shutdown request gate ready in idle");
        let c = self.ws_req_in.clone();
        self.sim.tick_with(|| c.call(()));
        self.ticks(2);
    }
    fn resume(&mut self) {
        let c = self.ws_resume_in.clone();
        self.sim.tick_with(|| c.call(()));
        self.ticks(2);
    }
    /// Bounded wait for the done emission count to reach
    /// `n`; returns cycles waited (the bound evidence).
    fn wait_done(&mut self, n: u64) -> usize {
        for cycle in 0..2000 {
            if self.svc.borrow().state_ws_done_count >= n {
                assert_eq!(self.phase(), WS_DONE);
                return cycle;
            }
            self.sim.tick();
        }
        panic!(
            "warm-shutdown done {n} timeout: phase {} reqs {:?}",
            self.phase(),
            self.reqs()
        );
    }
}

#[test]
fn clean_withdraw_invalidate_exactly_once_and_resume() {
    let mut h = Rig::new();
    // A (set 0): dirty with an L1D copy (refill push).
    h.fill(0x1000, CohState::UniqueClean, 0xA1, true);
    assert_eq!(h.push.borrow().all().len(), 1, "refill push delivered");
    assert!(h.any_presence(), "D presence set before push");
    h.drain_byte(0x1000, 0x5A);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    // B (set 1): clean Shared, no L1 copy.
    h.fill(0x1040, CohState::SharedClean, 0xB1, false);
    // C (set 2): clean Unique with an ICache copy.
    h.fill(0x1080, CohState::UniqueClean, 0xC1, false);
    let c = h.ic_in.clone();
    h.sim.tick_with(|| {
        c.call(ICacheMemReq {
            space: 0,
            valid: true,
            paddr: 0x1080,
            size: 64,
            mshr_id: 3,
            tid: 0,
        })
    });
    h.ticks(10);
    assert_eq!(h.valid_lines(), 3);

    let n = h.reqs().len();
    h.ws_req();
    assert_ne!(h.phase(), WS_IDLE, "sequencer started");
    // New offers stop at their gates; a speculative offer
    // refuses capture with no obligation; a duplicate
    // shutdown request backpressures; resume cannot cancel.
    assert!(!h.load_in.rdy(), "load offer stopped");
    assert!(!h.ctrl_in.rdy(), "control offer stopped");
    assert!(!h.ic_in.rdy(), "service offer stopped");
    // Duplicate shutdown request: refused counted, never a
    // second sequence and never held to fire after resume.
    h.ws_req();
    let offer = Pl2LookupOffer {
        space: 0,
        lane: 0,
        generation: 1,
        tid: 0,
        order: 0,
        phys_addr: 0x1000,
        size: 8,
        idx: 0,
        is_frag1: false,
        cflow_hint: 0,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        memory_type: MEM_TYPE_CACHEABLE,
        want_refill: false,
    };
    let oc = h.lookup_in.clone();
    let mut taken = Some(true);
    h.sim.tick_with(|| taken = oc.try_call(offer));
    assert_eq!(taken, Some(false), "speculative capture refused");
    h.cov.hit("offers_stopped");
    h.resume();
    assert_eq!(
        h.dut.borrow().state_ws_refused_count,
        2,
        "duplicate + resume refused, no cancel"
    );
    assert_eq!(h.dut.borrow().state_ws_req_count, 1);
    assert_ne!(h.phase(), WS_IDLE);
    h.cov.hit("resume_refused_no_cancel");

    // Only the dirty line issues, as a retained clean with
    // the freshest bytes; clean lines remove silently.
    let req = h.wait_req(n);
    assert_eq!(
        (req.op, req.line_addr),
        (ChiReqOp::WriteCleanFull, 0x1000),
        "dirty clean retained"
    );
    assert_eq!(req.data[0], 0x5A, "drained byte cleaned");
    assert_eq!(req.data[1], 0xA1, "resident bytes cleaned");
    h.cov.hit("dirty_clean_retained");
    h.complete(req, CohState::UniqueClean, RespErr::Ok, CACHE_LINE_ZERO);

    let cycles = h.wait_done(1);
    assert!(cycles < 500, "bounded scan: {cycles} cycles");
    assert_eq!(h.valid_lines(), 0, "all private copies withdrawn");
    assert!(!h.any_presence(), "L1 presence withdrawn");
    for line in [0x1000, 0x1040, 0x1080] {
        assert_eq!(h.state(line), CohState::Invalid);
    }
    {
        let d = h.dut.borrow();
        assert_eq!(d.state_ws_req_count, 1);
        assert_eq!(d.state_ws_done_count, 1);
        assert_eq!(d.state_ws_clean_count, 1);
        assert_eq!(d.state_ws_invalidate_count, 3);
        assert!(d.state_ws_withdraw_count >= 2, "D and I withdrawals");
    }
    assert_eq!(h.reqs().len(), n + 1, "no copyback for clean lines");
    h.cov.hit("withdraw_and_silent_clean_removal");

    // Exactly once: done does not repeat, offers stay
    // stopped in DONE (store channel included).
    h.ticks(60);
    assert_eq!(h.svc.borrow().state_ws_done_count, 1);
    assert_eq!(h.reqs().len(), n + 1);
    assert!(!h.load_in.rdy(), "offers stopped until resume");
    assert!(!h.store_in.rdy(), "store drain stopped in done");
    h.cov.hit("done_exactly_once");

    // Resume reopens offers exactly once: a fresh fill of
    // the cleaned line returns the cleaned byte form.
    h.resume();
    assert_eq!(h.phase(), WS_IDLE);
    assert_eq!(h.dut.borrow().state_ws_resume_count, 1);
    assert!(h.load_in.rdy(), "offers resumed");
    h.fill(0x1000, CohState::UniqueClean, 0x5A, false);
    h.cov.hit("resume_reopens_offers");

    // A second shutdown over the one clean line completes
    // with no clean issue and a second done.
    let n = h.reqs().len();
    h.ws_req();
    h.wait_done(2);
    assert_eq!(h.valid_lines(), 0);
    assert_eq!(h.reqs().len(), n, "clean line: no second clean");
    assert_eq!(h.dut.borrow().state_ws_clean_count, 1);
    h.resume();
    assert_eq!(h.phase(), WS_IDLE);
    h.cov.hit("second_shutdown");
    assert_eq!(h.legacy.borrow().all().len(), 0, "legacy port silent");
    h.cov.close(&[
        "offers_stopped",
        "resume_refused_no_cancel",
        "dirty_clean_retained",
        "withdraw_and_silent_clean_removal",
        "done_exactly_once",
        "resume_reopens_offers",
        "second_shutdown",
    ]);
}

#[test]
fn drain_accepted_work_and_store_activity_repeats_pass() {
    let mut h = Rig::new();
    h.fill(0x1000, CohState::UniqueClean, 0xA1, false);
    h.drain_byte(0x1000, 0x5A);
    // Accepted work in flight at the request: a demand
    // fill (B, set 1) and an NC load, neither completed.
    let n = h.reqs().len();
    let load_idx = h.load(0x1040, MEM_TYPE_CACHEABLE, false);
    let fill_req = h.wait_req(n);
    assert_eq!(fill_req.op, ChiReqOp::ReadClean);
    let nc_idx = h.load(0x3000, MEM_TYPE_NC, false);
    let nc_req = h.wait_req(n + 1);
    assert_eq!(nc_req.op, ChiReqOp::ReadNoSnp);

    h.ws_req();
    h.ticks(10);
    assert_eq!(h.svc.borrow().state_ws_done_count, 0, "drain first");
    assert_eq!(h.valid_lines(), 1, "no scan before drain");
    h.cov.hit("drain_before_scan");

    // Both accepted operations complete and respond once;
    // the installed B line then joins the scan.
    h.complete(fill_req, CohState::SharedClean, RespErr::Ok, [0xB1; 64]);
    let resp = h.wait_load(load_idx);
    assert_eq!(resp.fault, 0);
    let mut nc_data = CACHE_LINE_ZERO;
    nc_data[0..8].copy_from_slice(&0x1234u64.to_le_bytes());
    h.complete(nc_req, CohState::Invalid, RespErr::Ok, nc_data);
    let resp = h.wait_load(nc_idx);
    assert_eq!((resp.fault, resp.data), (0, 0x1234));
    h.cov.hit("accepted_fill_nc_drained");

    // A clean issues; while it is in flight a store drain
    // for an absent line (D, set 3) arrives on the drain
    // channel and allocates its merge fill.
    let clean_req = h.wait_req(n + 2);
    assert_eq!(
        (clean_req.op, clean_req.line_addr),
        (ChiReqOp::WriteCleanFull, 0x1000)
    );
    h.drain_byte(0x10c0, 0xD1);
    let merge_req = h.wait_req(n + 3);
    assert_eq!(
        (merge_req.op, merge_req.line_addr),
        (ChiReqOp::ReadUnique, 0x10c0),
        "prerequisite drain fill"
    );
    h.complete(
        clean_req,
        CohState::UniqueClean,
        RespErr::Ok,
        CACHE_LINE_ZERO,
    );
    h.complete(merge_req, CohState::UniqueClean, RespErr::Ok, [0xD0; 64]);
    h.ticks(10);
    assert_ne!(h.state(0x10c0), CohState::Invalid, "drain installed");

    // The scan repeats for the drain-installed dirty line:
    // a second retained clean, then done exactly once.
    let clean2 = h.wait_req(n + 4);
    assert_eq!(
        (clean2.op, clean2.line_addr),
        (ChiReqOp::WriteCleanFull, 0x10c0)
    );
    assert_eq!(clean2.data[0], 0xD1, "drained byte cleaned");
    h.complete(clean2, CohState::UniqueClean, RespErr::Ok, CACHE_LINE_ZERO);
    h.wait_done(1);
    assert_eq!(h.valid_lines(), 0);
    assert_eq!(h.dut.borrow().state_ws_clean_count, 2);
    assert!(h.dut.borrow().state_ws_pass_count >= 2, "pass repeated");
    h.ticks(40);
    assert_eq!(h.svc.borrow().state_ws_done_count, 1);
    h.cov.hit("store_activity_second_pass");
    h.resume();
    h.cov.close(&[
        "drain_before_scan",
        "accepted_fill_nc_drained",
        "store_activity_second_pass",
    ]);
}

#[test]
fn clean_error_restores_dirty_and_retries() {
    let mut h = Rig::new();
    h.fill(0x1000, CohState::UniqueClean, 0xA1, false);
    h.drain_byte(0x1000, 0x5A);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);

    let n = h.reqs().len();
    h.ws_req();
    let req = h.wait_req(n);
    assert_eq!(req.op, ChiReqOp::WriteCleanFull);
    // Faulted clean: dirty obligation restored, platform
    // fault emitted, sequencer does not claim completion.
    h.complete(
        req,
        CohState::Invalid,
        RespErr::NonDataError,
        CACHE_LINE_ZERO,
    );
    h.ticks(10);
    assert_ne!(h.state(0x1000), CohState::Invalid, "copy retained");
    assert_eq!(h.async_fault.borrow().all().len(), 1, "platform fault");
    assert_eq!(h.svc.borrow().state_ws_done_count, 0, "no false done");
    assert_ne!(h.phase(), WS_DONE);
    h.cov.hit("clean_error_no_false_done");

    // The clean retries with the same bytes and completes.
    let retry = h.wait_req(n + 1);
    assert_eq!(
        (retry.op, retry.line_addr, retry.data[0]),
        (ChiReqOp::WriteCleanFull, 0x1000, 0x5A)
    );
    h.complete(retry, CohState::UniqueClean, RespErr::Ok, CACHE_LINE_ZERO);
    h.wait_done(1);
    assert_eq!(h.valid_lines(), 0);
    assert_eq!(h.dut.borrow().state_ws_clean_count, 2, "two attempts");
    assert_eq!(h.dut.borrow().state_ws_done_count, 1);
    h.cov.hit("clean_retry_completes");
    h.resume();
    h.cov
        .close(&["clean_error_no_false_done", "clean_retry_completes"]);
}

#[test]
fn snoop_service_during_scan_and_after_done() {
    let mut h = Rig::new();
    // A (set 0) and D (set 3), both dirty.
    h.fill(0x1000, CohState::UniqueClean, 0xA1, false);
    h.drain_byte(0x1000, 0x5A);
    h.fill(0x10c0, CohState::UniqueClean, 0xD0, false);
    h.drain_byte(0x10c0, 0xD1);

    let n = h.reqs().len();
    h.ws_req();
    let clean_a = h.wait_req(n);
    assert_eq!(
        (clean_a.op, clean_a.line_addr),
        (ChiReqOp::WriteCleanFull, 0x1000)
    );
    // While the scan waits on A's clean, an external
    // CleanInvalid for D is serviced: dirty data transfers,
    // the copy invalidates, exactly one response.
    let c = h.snoop_in.clone();
    h.sim.tick_with(|| {
        c.call(ExtSnoopReq {
            space: 0,
            line_addr: 0x10c0,
            snoop_id: 0x77,
            op: SnoopOp::CleanInvalid,
            ret_to_src: true,
            prefer_unique_grant: false,
            do_not_go_to_sd: false,
        })
    });
    for _ in 0..200 {
        if !h.ext_resp.borrow().all().is_empty() {
            break;
        }
        h.sim.tick();
    }
    let resp = h.ext_resp.borrow().all()[0];
    assert_eq!(resp.snoop_id, 0x77);
    assert!(resp.final_invalid && resp.dirty_transfer && resp.data_valid);
    assert_eq!(resp.line_data[0], 0xD1, "freshest dirty byte");
    assert_eq!(h.state(0x10c0), CohState::Invalid);
    h.cov.hit("snoop_during_scan");

    h.complete(clean_a, CohState::UniqueClean, RespErr::Ok, CACHE_LINE_ZERO);
    h.wait_done(1);
    assert_eq!(h.valid_lines(), 0);
    // D needed no copyback: the snoop discharged it.
    assert_eq!(h.reqs().len(), n + 1, "only A's clean issued");
    assert_eq!(h.dut.borrow().state_ws_clean_count, 1);
    h.cov.hit("snoop_discharged_dirty");

    // Snoop service continues in DONE until the link
    // deactivates: a Query answers Invalid exactly once.
    let c = h.snoop_in.clone();
    h.sim.tick_with(|| {
        c.call(ExtSnoopReq {
            space: 0,
            line_addr: 0x1000,
            snoop_id: 0x78,
            op: SnoopOp::Query,
            ret_to_src: false,
            prefer_unique_grant: false,
            do_not_go_to_sd: false,
        })
    });
    for _ in 0..200 {
        if h.ext_resp.borrow().all().len() >= 2 {
            break;
        }
        h.sim.tick();
    }
    let resp = h.ext_resp.borrow().all()[1];
    assert_eq!(resp.snoop_id, 0x78);
    assert_eq!(resp.final_state, CohState::Invalid);
    h.ticks(30);
    assert_eq!(h.ext_resp.borrow().all().len(), 2, "exactly once");
    assert_eq!(h.svc.borrow().state_ws_done_count, 1);
    h.cov.hit("snoop_after_done");
    h.resume();
    h.cov.close(&[
        "snoop_during_scan",
        "snoop_discharged_dirty",
        "snoop_after_done",
    ]);
}

#[test]
fn composed_cpu_warm_shutdown_then_link_deactivation() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut cov = Cov(BTreeSet::new());
            let mut sim = Sim::new();
            sim.set_sched_seed(42);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            let mut home_init = ChiHomeMemCL::construct();
            // lui x3,2; ld x4,0(x3); addi x5,x0,77; sd x5,0(x3);
            // ld x6,0(x3); jal x0,0
            home_init.write_word(0x1000, 0x0000_21b7);
            home_init.write_word(0x1004, 0x0001_8203);
            home_init.write_word(0x1008, 0x04d0_0293);
            home_init.write_word(0x100c, 0x0051_b023);
            home_init.write_word(0x1010, 0x0001_b303);
            home_init.write_word(0x1014, 0x0000_006f);
            for i in 6..32 {
                home_init.write_word(0x1000 + i * 4, 0x0000_0013);
            }
            home_init.write_u64(0x2000, 42);
            let home = sim.add_named("home", home_init);
            bind_chi_home(&cpu.snoop_port, &home);
            let link_in = {
                let mut caller = Caller::<bool, ()>::unbound();
                bind(&mut caller, &home, ChiHomeMemCL::manual_link_in_ref());
                sim.declare_external(&caller);
                caller
            };
            let mut set_pc: Caller<(usize, u64), ()> = Caller::unbound();
            bind(
                &mut set_pc,
                &cpu.core.frontend.bac,
                BACV2::<1>::set_pc_ref(),
            );
            sim.declare_external(&set_pc);
            sim.elaborate().expect("elaborate composed cpu + home");

            let sp = set_pc.clone();
            sim.tick_with(|| sp.call((0, 0x1000)));
            for _ in 0..400 {
                sim.tick();
            }
            let x6 = {
                let rm = cpu.core.control.rename_map.borrow();
                let prf = cpu.core.iew.prf.borrow();
                prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][6])
            };
            assert_eq!(x6, 77, "store executed");
            assert_eq!(
                cpu.pl2.borrow().peek_coh_state(0x2000),
                CohState::UniqueDirty,
                "dirty line resident before shutdown"
            );
            assert!(cpu.l1d.borrow().peek_line(0x2000).is_some(), "L1D copy");
            assert_eq!(home.borrow().read_u64(0x2000), 42, "home still stale");
            assert_eq!(cpu.snoop_port.borrow().state_link_state, LinkState::Active);
            cov.hit("composed_dirty_resident");

            // Deactivate: PL2 quiescence first, link Active
            // while it runs; duplicate/activate refuse.
            let l = link_in.clone();
            sim.tick_with(|| l.call(false));
            let mut saw_pending_active = false;
            let mut refused_sent = false;
            let mut down_cycle = None;
            // Spec geometry scan: 2048 sets at one set per cycle,
            // found-lines pass plus clean rescan, then drain.
            for cycle in 0..12000 {
                sim.tick();
                let (pending, link) = {
                    let p = cpu.snoop_port.borrow();
                    (p.state_ws_pending, p.state_link_state)
                };
                if pending && link == LinkState::Active {
                    saw_pending_active = true;
                    if !refused_sent {
                        refused_sent = true;
                        let l = link_in.clone();
                        sim.tick_with(|| l.call(false));
                        for _ in 0..3 {
                            sim.tick();
                        }
                        let l = link_in.clone();
                        sim.tick_with(|| l.call(true));
                    }
                }
                if link == LinkState::Down {
                    down_cycle = Some(cycle);
                    break;
                }
            }
            let down_cycle = down_cycle.expect("link deactivated after shutdown");
            assert!(down_cycle < 12000, "bounded: {down_cycle} cycles");
            assert!(saw_pending_active, "link stayed up for PL2 quiescence");
            assert_eq!(cpu.snoop_port.borrow().state_ws_done_count, 1);
            assert_eq!(cpu.snoop_port.borrow().state_ws_refused_count, 2);
            assert_eq!(
                cpu.snoop_port.borrow().state_link_deactivations_completed,
                1
            );
            cov.hit("composed_sequence_order");

            // Dirty data cleaned to home, every PL2/L1 copy
            // withdrawn, exactly one retained clean issued.
            assert_eq!(home.borrow().read_u64(0x2000), 77, "dirty cleaned");
            {
                let pl2 = cpu.pl2.borrow();
                let mut valid = 0;
                let mut presence = 0;
                for set in 0..32 {
                    for way in 0..4 {
                        if pl2.peek_way_valid(set, way) {
                            valid += 1;
                        }
                        if pl2.peek_way_pres_d(set, way) || pl2.peek_way_pres_i(set, way) {
                            presence += 1;
                        }
                    }
                }
                assert_eq!((valid, presence), (0, 0), "copies withdrawn");
                assert_eq!(pl2.state_ws_done_count, 1);
                assert_eq!(pl2.state_ws_phase, WS_DONE);
            }
            assert!(
                cpu.l1d.borrow().peek_line(0x2000).is_none(),
                "L1D withdrawn"
            );
            let reqs = home.borrow().req_flits();
            assert_eq!(
                reqs.iter()
                    .filter(|r| { r.op() == Some(ChiReqOp::WriteCleanFull) && r.addr == 0x2000 })
                    .count(),
                1,
                "one retained clean: {reqs:?}"
            );
            assert_eq!(
                cpu.pl2_legacy_mem_sink.borrow().state_req_count,
                0,
                "legacy port silent"
            );
            cov.hit("composed_clean_withdraw");

            // No offers escape while Down.
            let req_len = home.borrow().req_len;
            for _ in 0..60 {
                sim.tick();
            }
            assert_eq!(home.borrow().req_len, req_len, "link down: no TXREQ");
            assert_eq!(cpu.snoop_port.borrow().state_ws_done_count, 1);
            cov.hit("composed_down_quiet");

            // Re-activation resumes PL2 offers; fetch refills
            // the withdrawn instruction line from home.
            let fetch_fills = home
                .borrow()
                .req_flits()
                .iter()
                .filter(|r| r.op() == Some(ChiReqOp::ReadClean) && r.addr == 0x1000)
                .count();
            let l = link_in.clone();
            sim.tick_with(|| l.call(true));
            for _ in 0..600 {
                sim.tick();
                if cpu.snoop_port.borrow().state_link_state == LinkState::Active
                    && cpu.pl2.borrow().state_ws_phase == WS_IDLE
                {
                    break;
                }
            }
            assert_eq!(cpu.snoop_port.borrow().state_link_state, LinkState::Active);
            assert_eq!(cpu.pl2.borrow().state_ws_phase, WS_IDLE);
            assert_eq!(cpu.pl2.borrow().state_ws_resume_count, 1);
            for _ in 0..600 {
                sim.tick();
                let fills = home
                    .borrow()
                    .req_flits()
                    .iter()
                    .filter(|r| r.op() == Some(ChiReqOp::ReadClean) && r.addr == 0x1000)
                    .count();
                if fills > fetch_fills {
                    break;
                }
            }
            let fills = home
                .borrow()
                .req_flits()
                .iter()
                .filter(|r| r.op() == Some(ChiReqOp::ReadClean) && r.addr == 0x1000)
                .count();
            assert!(fills > fetch_fills, "fetch refilled after resume");
            cov.hit("composed_reactivate_resume");
            cov.close(&[
                "composed_dirty_resident",
                "composed_sequence_order",
                "composed_clean_withdraw",
                "composed_down_quiet",
                "composed_reactivate_resume",
            ]);
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}
