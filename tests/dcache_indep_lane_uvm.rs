//! UVM-style verification of the independent PA read lane
//! identity (L1DCache spec 0.3/1.4/3.3): the independent
//! form names one of the R shared lanes, ready is low
//! while that lane holds a live paired reservation
//! (prologue acceptance through the C3 status slot), a
//! refusal creates no state or response, an unreserved
//! lane accepts concurrently with a paired demand, and
//! the reserved lane accepts again after the reservation
//! ends. Expected values derive from the spec, never
//! from the DUT. Coverage bins are sampled from
//! monitor-observed transfers and ready observations only.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheLineBytes, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq,
    LoadDCacheResp, LoadToDCacheReq, PL2RefillPush, PairedLoadContinuation, PairedLoadPrologue,
    PairedLoadResp, PairedLoadStatus, StoreDCacheResp, CACHE_LINE_ZERO, DCACHE_BANK_MAP_EMPTY,
    DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE, MEM_TYPE_NC,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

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
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
            #[allow(dead_code)]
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
    LoadDCacheResp,
    LoadDCacheResp {
        tid: 0,
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        beat_data: DCACHE_BEAT_ZERO,
        exok: false,
        retry: false
    }
);
sink!(
    StoreRespSink,
    StoreDCacheResp,
    StoreDCacheResp { tid: 0, idx: 0, is_frag1: false, fault: 0, exok: false }
);
sink!(
    Pl2LoadSink,
    L1DPL2LoadReq,
    L1DPL2LoadReq {
        space: 0,
        tid: 0,
        order: 0,
        phys_addr: 0,
        size: 0,
        idx: 0,
        is_frag1: false,
        memory_type: 0,
        want_refill: false,
        cflow_hint: 0,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        excl: false
    }
);
sink!(
    Pl2StoreSink,
    L1DPL2StoreReq,
    L1DPL2StoreReq {
        space: 0,
        tid: 0,
        order: 0,
        barrier: false,
        phys_addr: 0,
        size: 0,
        data: 0,
        cbo_type: 0,
        idx: 0,
        is_frag1: false,
        memory_type: 0,
        line_data: CACHE_LINE_ZERO,
        line_mask: 0,
        beat_data: DCACHE_BEAT_ZERO,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        excl: false
    }
);
sink!(CtrlAckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });
sink!(
    EvictSink,
    EvictNotify,
    EvictNotify { space: 0, line_addr: 0, snoop_id: 0 }
);
sink!(
    StatusSink,
    PairedLoadStatus,
    PairedLoadStatus {
        valid: false,
        lane: 0,
        tid: 0,
        idx: 0,
        is_frag1: false,
        cflow_hint: 0,
        hit: false,
        data_on_time: false
    }
);
sink!(
    PairedRespSink,
    PairedLoadResp,
    PairedLoadResp {
        lane: 0,
        tid: 0,
        idx: 0,
        is_frag1: false,
        cflow_hint: 0,
        data: 0,
        beat_data: DCACHE_BEAT_ZERO,
        fault: 0,
        exok: false,
        retry: false
    }
);

// 16 sets x 2 ways, R = 3 read lanes, 12-deep response pool.
type Dut = L1DCacheCL<16, 2, 3, 12, 4, 8>;

struct Rig {
    sim: Sim,
    cyc: u64,
    load_resp: CompHandle<LoadRespSink>,
    pl2_load: CompHandle<Pl2LoadSink>,
    status: CompHandle<StatusSink>,
    pro_in: Caller<PairedLoadPrologue, ()>,
    cont_in: Caller<PairedLoadContinuation, ()>,
    refill_in: Caller<PL2RefillPush, ()>,
    indep_in: [Caller<LoadToDCacheReq, ()>; 3],
    cov: Cov,
}

fn line_seed(line: u64) -> CacheLineBytes {
    let mut b = CACHE_LINE_ZERO;
    for i in 0..64 {
        b[i] = ((line >> 6) as u8).wrapping_mul(37).wrapping_add(i as u8);
    }
    b
}

fn extract8(line: u64) -> u64 {
    let b = line_seed(line);
    let mut out = 0u64;
    for i in 0..8 {
        out |= (b[i] as u64) << (i * 8);
    }
    out
}

fn prologue(lane: usize, idx: usize, vaddr: u64) -> PairedLoadPrologue {
    PairedLoadPrologue {
        lane,
        order: 1,
        tid: 1,
        idx,
        is_frag1: false,
        cflow_hint: idx,
        vaddr,
        size: 8,
        use_bank_map: false,
        bank_map: DCACHE_BANK_MAP_EMPTY,
    }
}

fn continuation(p: &PairedLoadPrologue, paddr: u64) -> PairedLoadContinuation {
    PairedLoadContinuation {
        space: 0,
        lane: p.lane,
        tid: p.tid,
        cflow_hint: p.cflow_hint,
        pa_valid: true,
        paddr,
        memory_type: MEM_TYPE_CACHEABLE,
    }
}

fn indep(lane: usize, idx: usize, paddr: u64, memory_type: u8) -> LoadToDCacheReq {
    LoadToDCacheReq {
        lane,
        tid: 1,
        paddr,
        size: 8,
        idx,
        memory_type,
        cflow_hint: idx,
        ..LoadToDCacheReq::default()
    }
}

impl Rig {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named("l1d", Dut::construct());
        let snoop_ack = sim.add_named("snoop_ack", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&dut, &snoop_ack);
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let pl2_load = sim.add_named("pl2_load", Pl2LoadSink::construct());
        let pl2_store = sim.add_named("pl2_store", Pl2StoreSink::construct());
        let ack = sim.add_named("ack", CtrlAckSink::construct());
        let evict = sim.add_named("evict", EvictSink::construct());
        let status = sim.add_named("status", StatusSink::construct());
        let paired_resp = sim.add_named("paired_resp", PairedRespSink::construct());
        let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.lsq_dcache_load_resp, &load_resp, LoadRespSink::recv_ref());
            bind(&mut d.lsq_dcache_store_resp, &store_resp, StoreRespSink::recv_ref());
            bind(&mut d.l1d_pl2_load_req, &pl2_load, Pl2LoadSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &pl2_store, Pl2StoreSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack, CtrlAckSink::recv_ref());
            bind(&mut d.evict_notify, &evict, EvictSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_status, &status, StatusSink::recv_ref());
            bind(
                &mut d.lsq_dcache_paired_load_resp,
                &paired_resp,
                PairedRespSink::recv_ref(),
            );
            bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
            bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
        }
        macro_rules! ext {
            ($req:ty, $callee:ident) => {{
                let mut caller = Caller::<$req, ()>::unbound();
                bind(&mut caller, &dut, Dut::$callee());
                sim.declare_external(&caller);
                caller
            }};
        }
        let pro_in = ext!(PairedLoadPrologue, lsq_dcache_paired_prologue_ref);
        let cont_in = ext!(PairedLoadContinuation, lsq_dcache_paired_continuation_ref);
        let refill_in = ext!(PL2RefillPush, pl2_refill_push_ref);
        let mut indep_in: [Caller<LoadToDCacheReq, ()>; 3] =
            [Caller::unbound(), Caller::unbound(), Caller::unbound()];
        for lane in 0..3 {
            bind(&mut indep_in[lane], &dut, Dut::lsq_dcache_load_pa_req_ref(lane));
            sim.declare_external(&indep_in[lane]);
        }
        let _pl2_resp_in = ext!(L1DPL2LoadResp, l1d_pl2_load_resp_ref);
        sim.elaborate().expect("elaborate L1D indep-lane rig");
        Rig {
            sim,
            cyc: 0,
            load_resp,
            pl2_load,
            status,
            pro_in,
            cont_in,
            refill_in,
            indep_in,
            cov: Cov(BTreeSet::new()),
        }
    }

    fn tick(&mut self) -> u64 {
        self.sim.tick();
        self.cyc += 1;
        self.cyc
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }

    fn refill(&mut self, line: u64) {
        let c = self.refill_in.clone();
        self.sim.tick_with(|| {
            c.call(PL2RefillPush { space: 0, line_addr: line, line_data: line_seed(line) })
        });
        self.cyc += 1;
        self.ticks(2);
    }

    fn resp_count(&self, idx: usize) -> usize {
        self.load_resp.borrow().all().iter().filter(|r| r.idx == idx).count()
    }
}

#[test]
fn reserved_lane_refusal_then_acceptance() {
    let mut r = Rig::new();
    r.refill(0x2000);
    r.refill(0x2040);

    // C0: paired prologue on lane 1 (cacheable miss).
    // Reservation runs from the acceptance edge; same-cycle
    // presentation of both forms is the LSQ joint
    // acceptance obligation (spec 3.3), so refusal is
    // checked from C1.
    let p = prologue(1, 10, 0x4040);
    let pro = r.pro_in.clone();
    r.sim.tick_with(|| pro.call(p));
    r.cyc += 1;
    let c0 = r.cyc;

    // C1: continuation on lane 1. Lane 1 stays reserved;
    // unreserved lane 2 accepts an independent hit in the
    // same cycle (forms share R lanes, acceptance is per
    // lane, spec 0.3/1.4).
    let cont = r.cont_in.clone();
    let indep1 = r.indep_in[1].clone();
    let indep2 = r.indep_in[2].clone();
    let refused_c1 = Rc::new(Cell::new(false));
    let refused_c1_w = refused_c1.clone();
    r.sim.tick_with(|| {
        cont.call(continuation(&p, 0x4040));
        refused_c1_w.set(
            !indep1.rdy()
                && indep1.try_call(indep(1, 71, 0x2040, MEM_TYPE_CACHEABLE)).is_none()
                && indep2.rdy(),
        );
        indep2.call(indep(2, 72, 0x2000, MEM_TYPE_CACHEABLE));
    });
    r.cyc += 1;
    assert!(refused_c1.get(), "lane 1 refused at C1");
    r.cov.hit("refused_c1");
    r.cov.hit("unreserved_concurrent_accept");

    // C2 and the C3 status cycle: lane 1 still reserved.
    let indep1 = r.indep_in[1].clone();
    let ready_c2 = Rc::new(Cell::new(true));
    let ready_c2_w = ready_c2.clone();
    r.sim.tick_with(|| ready_c2_w.set(indep1.rdy()));
    r.cyc += 1;
    assert!(!ready_c2.get(), "lane 1 reserved at C2");
    let indep1 = r.indep_in[1].clone();
    let ready_c3 = Rc::new(Cell::new(true));
    let ready_c3_w = ready_c3.clone();
    r.sim.tick_with(|| ready_c3_w.set(indep1.rdy()));
    r.cyc += 1;
    let c3 = r.cyc;
    assert!(!ready_c3.get(), "lane 1 reserved through C3 status slot");
    r.cov.hit("refused_c2_c3");
    assert_eq!(c3, c0 + 3, "paired status slot stays at C3 (4.2)");
    let st = r.status.borrow().all();
    assert_eq!(st.len(), 1, "one status slot");
    assert_eq!((st[0].lane, st[0].cflow_hint, st[0].hit), (1, 10, false));
    r.cov.hit("paired_status_c3");

    // Refusals created no state or response (0.3): no echo
    // and no PL2 demand for idx 71; the lane-2 hit echoed
    // exactly once with the resident bytes; the paired
    // miss reached PL2 exactly once.
    assert_eq!(r.resp_count(71), 0, "refused independent read echoes nothing");
    assert!(
        r.pl2_load.borrow().all().iter().all(|q| q.idx != 71),
        "refused independent read creates no PL2 demand"
    );
    r.cov.hit("refusal_no_state");
    assert_eq!(r.resp_count(72), 1, "unreserved lane hit echoes once");
    let resp72 = r.load_resp.borrow().all().into_iter().find(|x| x.idx == 72).unwrap();
    assert_eq!(resp72.data, extract8(0x2000), "unreserved lane hit data");
    assert_eq!(
        r.pl2_load.borrow().all().iter().filter(|q| q.idx == 10 && q.want_refill).count(),
        1,
        "paired miss demand to PL2 once"
    );

    // After the status slot the reservation ends: lane 1
    // accepts the same payload and echoes exactly once.
    let indep1 = r.indep_in[1].clone();
    let ready_after = Rc::new(Cell::new(false));
    let ready_after_w = ready_after.clone();
    r.sim.tick_with(|| {
        ready_after_w.set(indep1.rdy());
        indep1.call(indep(1, 71, 0x2040, MEM_TYPE_CACHEABLE));
    });
    r.cyc += 1;
    assert!(ready_after.get(), "lane 1 ready after reservation ends");
    r.ticks(4);
    assert_eq!(r.resp_count(71), 1, "accepted after reservation echoes once");
    let resp71 = r.load_resp.borrow().all().into_iter().find(|x| x.idx == 71).unwrap();
    assert_eq!(resp71.data, extract8(0x2040), "post-reservation hit data");
    r.cov.hit("accept_after_reservation");

    r.cov.close(&[
        "refused_c1",
        "unreserved_concurrent_accept",
        "refused_c2_c3",
        "paired_status_c3",
        "refusal_no_state",
        "accept_after_reservation",
    ]);
}

#[test]
fn nc_independent_also_refused_on_reserved_lane() {
    let mut r = Rig::new();
    // Paired prologue on lane 0; an NC independent read
    // naming lane 0 is refused at C1, lane 1 accepts it.
    let p = prologue(0, 20, 0x4040);
    let pro = r.pro_in.clone();
    r.sim.tick_with(|| pro.call(p));
    r.cyc += 1;
    let cont = r.cont_in.clone();
    let indep0 = r.indep_in[0].clone();
    let indep1 = r.indep_in[1].clone();
    let refused = Rc::new(Cell::new(false));
    let refused_w = refused.clone();
    r.sim.tick_with(|| {
        cont.call(continuation(&p, 0x4040));
        refused_w.set(
            !indep0.rdy() && indep0.try_call(indep(0, 80, 0x5000, MEM_TYPE_NC)).is_none() && indep1.rdy(),
        );
        indep1.call(indep(1, 80, 0x5000, MEM_TYPE_NC));
    });
    r.cyc += 1;
    assert!(refused.get(), "NC independent read refused on reserved lane");
    r.cov.hit("nc_refused_reserved");
    r.ticks(4);
    let nc: Vec<_> = r
        .pl2_load
        .borrow()
        .all()
        .into_iter()
        .filter(|q| q.idx == 80)
        .collect();
    assert_eq!(nc.len(), 1, "NC read reaches PL2 once, from the unreserved lane");
    assert!(!nc[0].want_refill, "NC independent read want_refill=0 (3.1)");
    r.cov.hit("nc_unreserved_to_pl2");
    r.cov.close(&["nc_refused_reserved", "nc_unreserved_to_pl2"]);
}
