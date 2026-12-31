//! UVM-style verification of the B3 identity/order seam
//! (L1DCache spec 0.3/1.4/1.5/1.8/1.10, PL2 spec 1.2/6.2/6.3):
//! hart (`tid`) and per-hart order position ride every
//! legacy/independent and PL2 port form with aligned field
//! names, the ordered store carries `barrier`, the NC
//! scheduler selects the oldest ready slot per hart with
//! fair rotation across harts, and order cuts compare
//! (tid, order) instead of an accept-sequence proxy.
//! Coverage bins are sampled from monitor-observed
//! transfers only.

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::pl2_cache::{
    bind_pl2_service_sink, OrderDone, OrderReq, PL2CacheCL, PL2ServiceSinkCL,
    ORDER_CLASS_CACHEABLE, ORDER_CLASS_IO, ORDER_CLASS_NC,
};
use nova::cl::types::{
    CacheCtrlAck, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp,
    LoadDCacheResp, LoadToDCacheReq, PL2MemReq, PL2MemResp, PL2RefillPush, PairedLoadResp,
    PairedLoadStatus, StoreDCacheResp, StoreToDCacheReq, VAProbeResp, CACHE_LINE_ZERO, CBO_NONE,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, L1D_PL2_STORE_REQ_EMPTY, MEM_TYPE_CACHEABLE,
    MEM_TYPE_IO, MEM_TYPE_NC, PL2_MEM_REQ_EMPTY, PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};
use std::collections::BTreeSet;

const MT_DEV_NC: u8 = 5;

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
    Pl2LoadRespSink,
    L1DPL2LoadResp,
    L1DPL2LoadResp {
        tid: 0,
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
    Pl2StoreRespSink,
    L1DPL2StoreResp,
    L1DPL2StoreResp {
        tid: 0,
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false
    }
);
sink!(PushSink, PL2RefillPush, PL2_REFILL_PUSH_EMPTY);
sink!(MemReqSink, PL2MemReq, PL2_MEM_REQ_EMPTY);
sink!(CtrlAckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });
sink!(
    OrderDoneSink,
    OrderDone,
    OrderDone { tid: 0, id: 0 }
);
sink!(
    LsqLoadRespSink,
    LoadDCacheResp,
    LoadDCacheResp {
        tid: 0,
        idx: 0,
        is_frag1: false,
        data: 0,
        fault: 0,
        cflow_hint: 0,
        beat_data: DCACHE_BEAT_ZERO,
        exok: false
    }
);
sink!(
    LsqStoreRespSink,
    StoreDCacheResp,
    StoreDCacheResp {
        tid: 0,
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false
    }
);
sink!(
    ProbeRespSink,
    VAProbeResp,
    VAProbeResp {
        tag: 0,
        hit: false,
        data: 0
    }
);
sink!(
    Pl2LoadReqSink,
    L1DPL2LoadReq,
    L1DPL2LoadReq {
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
sink!(Pl2StoreReqSink, L1DPL2StoreReq, L1D_PL2_STORE_REQ_EMPTY);
sink!(EvictSink, EvictNotify, EvictNotify { line_addr: 0 });
sink!(
    PairedStatusSink,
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

// ---------------------------------------------------------------- PL2 rig

type Pl2 = PL2CacheCL<8, 2, 8, 8, 4, 8, 8, 2, 4, 64, 2, 4, 1, 1, 1>;

struct Pl2Rig {
    sim: Sim,
    load_resp: CompHandle<Pl2LoadRespSink>,
    store_resp: CompHandle<Pl2StoreRespSink>,
    mem_req: CompHandle<MemReqSink>,
    order_done: CompHandle<OrderDoneSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    order_in: Caller<OrderReq, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    cov: Cov,
}

impl Pl2Rig {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(3);
        let dut = sim.add_named("pl2", Pl2::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        let load_resp = sim.add_named("load_resp", Pl2LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", Pl2StoreRespSink::construct());
        let push = sim.add_named("push", PushSink::construct());
        let mem_req = sim.add_named("mem_req", MemReqSink::construct());
        let ack = sim.add_named("ack", CtrlAckSink::construct());
        let order_done = sim.add_named("order_done", OrderDoneSink::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.l1d_pl2_load_resp, &load_resp, Pl2LoadRespSink::recv_ref());
            bind(
                &mut d.l1d_pl2_store_resp,
                &store_resp,
                Pl2StoreRespSink::recv_ref(),
            );
            bind(&mut d.pl2_refill_push, &push, PushSink::recv_ref());
            bind(&mut d.pl2_mem_req, &mem_req, MemReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack, CtrlAckSink::recv_ref());
            // Order-cut consumer rebind (last bind wins over sink).
            bind(&mut d.order_done, &order_done, OrderDoneSink::recv_ref());
        }
        let mut load_in = Caller::unbound();
        let mut store_in = Caller::unbound();
        let mut order_in = Caller::unbound();
        let mut mem_resp_in = Caller::unbound();
        bind(&mut load_in, &dut, Pl2::l1d_pl2_load_req_ref());
        bind(&mut store_in, &dut, Pl2::l1d_pl2_store_req_ref());
        bind(&mut order_in, &dut, Pl2::order_req_ref());
        bind(&mut mem_resp_in, &dut, Pl2::pl2_mem_resp_ref());
        sim.declare_external(&load_in);
        sim.declare_external(&store_in);
        sim.declare_external(&order_in);
        sim.declare_external(&mem_resp_in);
        sim.elaborate().expect("elaborate PL2");
        Pl2Rig {
            sim,
            load_resp,
            store_resp,
            mem_req,
            order_done,
            load_in,
            store_in,
            order_in,
            mem_resp_in,
            cov: Cov(BTreeSet::new()),
        }
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }

    fn nc_load(&mut self, tid: usize, order: u64, idx: usize, addr: u64, mt: u8) {
        let li = self.load_in.clone();
        self.sim.tick_with(|| {
            li.call(L1DPL2LoadReq {
                tid,
                order,
                phys_addr: addr,
                size: 4,
                idx,
                memory_type: mt,
                ..L1DPL2LoadReq::default()
            })
        });
    }

    fn mem_addrs(&self) -> Vec<u64> {
        self.mem_req.borrow().all().iter().map(|r| r.paddr).collect()
    }

    fn complete_addr(&mut self, addr: u64) {
        let id = self
            .mem_req
            .borrow()
            .all()
            .iter()
            .find(|r| r.paddr == addr)
            .unwrap_or_else(|| panic!("no mem req for {addr:#x}"))
            .id;
        let mr = self.mem_resp_in.clone();
        self.sim.tick_with(|| {
            mr.call(PL2MemResp {
                id,
                data: CACHE_LINE_ZERO,
                error: false,
                exok: false,
            })
        });
    }
}

#[test]
fn pl2_identity_echo_and_barrier_gate() {
    let mut r = Pl2Rig::new();
    // Same idx on two harts: identity is (tid, idx), not idx.
    r.nc_load(2, 4, 9, 0x10_0000, MEM_TYPE_IO);
    r.ticks(3);
    assert_eq!(r.mem_addrs(), vec![0x10_0000]);
    // Barrier store from hart 2 at order 5 waits for the older
    // same-hart NC load, even on a disjoint address.
    let si = r.store_in.clone();
    r.sim.tick_with(|| {
        si.call(L1DPL2StoreReq {
            tid: 2,
            order: 5,
            barrier: true,
            phys_addr: 0x20_0000,
            size: 4,
            data: 0xAB,
            cbo_type: CBO_NONE,
            idx: 9,
            memory_type: MEM_TYPE_IO,
            ..L1DPL2StoreReq::default()
        })
    });
    r.ticks(4);
    assert_eq!(r.mem_addrs(), vec![0x10_0000], "barrier store held");
    r.cov.hit("barrier_held");
    // An unrelated hart proceeds meanwhile.
    r.nc_load(1, 1, 9, 0x30_0000, MT_DEV_NC);
    r.ticks(3);
    assert!(r.mem_addrs().contains(&0x30_0000));
    r.cov.hit("cross_hart_proceeds");
    // Completing the predecessor releases the barrier store.
    r.complete_addr(0x10_0000);
    r.ticks(4);
    assert!(r.mem_addrs().contains(&0x20_0000), "barrier store issued");
    r.cov.hit("barrier_released");
    r.complete_addr(0x20_0000);
    r.complete_addr(0x30_0000);
    r.ticks(6);
    let lresp = r.load_resp.borrow().all();
    assert!(lresp.iter().any(|m| m.tid == 2 && m.idx == 9));
    assert!(lresp.iter().any(|m| m.tid == 1 && m.idx == 9));
    r.cov.hit("load_resp_tid_echo");
    let sresp = r.store_resp.borrow().all();
    assert!(sresp.iter().any(|m| m.tid == 2 && m.idx == 9));
    r.cov.hit("store_resp_tid_echo");
    r.cov.close(&[
        "barrier_held",
        "cross_hart_proceeds",
        "barrier_released",
        "load_resp_tid_echo",
        "store_resp_tid_echo",
    ]);
}

#[test]
fn pl2_fair_rotation_across_harts() {
    let mut r = Pl2Rig::new();
    // Hart 0 (strong IO) queues orders 1..3; hart 1 (device NC)
    // queues orders 1..2. Accept order makes hart 0 order 3
    // older than hart 1 order 2, so global-oldest would pick
    // hart 0 again; fair rotation must pick hart 1.
    r.nc_load(0, 1, 1, 0x10_0000, MEM_TYPE_IO);
    r.ticks(2);
    r.nc_load(0, 2, 2, 0x11_0000, MEM_TYPE_IO);
    r.nc_load(0, 3, 3, 0x12_0000, MEM_TYPE_IO);
    r.nc_load(1, 1, 4, 0x20_0000, MT_DEV_NC);
    r.ticks(3);
    assert_eq!(r.mem_addrs(), vec![0x10_0000, 0x20_0000]);
    r.nc_load(1, 2, 5, 0x21_0000, MT_DEV_NC);
    r.ticks(2);
    // Release hart 0 order 1: hart 0 order 2 issues (cursor -> 1).
    r.complete_addr(0x10_0000);
    r.ticks(4);
    assert_eq!(r.mem_addrs(), vec![0x10_0000, 0x20_0000, 0x11_0000]);
    // Release both predecessors: hart 1 order 2 and hart 0
    // order 3 are ready; rotation starts at hart 1.
    r.complete_addr(0x20_0000);
    r.complete_addr(0x11_0000);
    r.ticks(4);
    let addrs = r.mem_addrs();
    assert_eq!(
        addrs,
        vec![0x10_0000, 0x20_0000, 0x11_0000, 0x21_0000, 0x12_0000],
        "fair rotation picks hart 1 before older hart 0 slot"
    );
    r.cov.hit("fair_rotation");
    r.cov.close(&["fair_rotation"]);
}

#[test]
fn pl2_order_cut_by_tid_and_order() {
    let mut r = Pl2Rig::new();
    // Predecessor: hart 3 order 10, normal NC page A.
    r.nc_load(3, 10, 1, 0x10_0000, MEM_TYPE_NC);
    r.ticks(3);
    assert_eq!(r.mem_addrs(), vec![0x10_0000]);
    // Cut at order 10; successor order 11 on another page and
    // an unrelated hart must be separated by (tid, order).
    let oi = r.order_in.clone();
    r.sim.tick_with(|| {
        oi.call(OrderReq {
            tid: 3,
            cut: 10,
            pred: ORDER_CLASS_NC,
            succ: ORDER_CLASS_NC,
            id: 77,
        })
    });
    r.nc_load(3, 11, 2, 0x20_0000, MEM_TYPE_NC);
    r.nc_load(4, 1, 3, 0x30_0000, MEM_TYPE_NC);
    r.ticks(4);
    assert!(r.mem_addrs().contains(&0x30_0000), "unrelated hart proceeds: {:x?}", r.mem_addrs());
    assert!(
        !r.mem_addrs().contains(&0x20_0000),
        "successor held by cut"
    );
    assert!(r.order_done.borrow().all().is_empty());
    r.cov.hit("cut_successor_held");
    // Predecessor completion completes the cut and releases
    // the successor.
    r.complete_addr(0x10_0000);
    r.ticks(5);
    let done = r.order_done.borrow().all();
    assert_eq!(done.len(), 1);
    assert_eq!((done[0].tid, done[0].id), (3, 77));
    r.cov.hit("cut_done_tid_id");
    assert!(r.mem_addrs().contains(&0x20_0000), "successor released");
    r.cov.hit("cut_successor_released");
    // Empty predecessor set completes immediately.
    let oi = r.order_in.clone();
    r.sim.tick_with(|| {
        oi.call(OrderReq {
            tid: 9,
            cut: 1,
            pred: ORDER_CLASS_CACHEABLE | ORDER_CLASS_NC | ORDER_CLASS_IO,
            succ: ORDER_CLASS_NC,
            id: 78,
        })
    });
    r.ticks(4);
    assert!(r
        .order_done
        .borrow()
        .all()
        .iter()
        .any(|m| m.tid == 9 && m.id == 78));
    r.cov.hit("cut_empty_immediate");
    r.cov.close(&[
        "cut_successor_held",
        "cut_done_tid_id",
        "cut_successor_released",
        "cut_empty_immediate",
    ]);
}

// ---------------------------------------------------------------- L1D rig

type L1d = L1DCacheCL<4, 2, 2, 8, 4>;

struct L1dRig {
    sim: Sim,
    load_resp: CompHandle<LsqLoadRespSink>,
    store_resp: CompHandle<LsqStoreRespSink>,
    pl2_load: CompHandle<Pl2LoadReqSink>,
    pl2_store: CompHandle<Pl2StoreReqSink>,
    load_in: Caller<LoadToDCacheReq, ()>,
    store_in: Caller<StoreToDCacheReq, ()>,
    pl2_load_resp: Caller<L1DPL2LoadResp, ()>,
    pl2_store_resp: Caller<L1DPL2StoreResp, ()>,
    cov: Cov,
}

impl L1dRig {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(5);
        let dut = sim.add_named("l1d", L1d::construct());
        let snoop_ack = sim.add_named("snoop_ack", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&dut, &snoop_ack);
        let load_resp = sim.add_named("load_resp", LsqLoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", LsqStoreRespSink::construct());
        let probe_resp = sim.add_named("probe_resp", ProbeRespSink::construct());
        let pl2_load = sim.add_named("pl2_load", Pl2LoadReqSink::construct());
        let pl2_store = sim.add_named("pl2_store", Pl2StoreReqSink::construct());
        let ack = sim.add_named("ack", CtrlAckSink::construct());
        let evict = sim.add_named("evict", EvictSink::construct());
        let paired_status = sim.add_named("paired_status", PairedStatusSink::construct());
        let paired_resp = sim.add_named("paired_resp", PairedRespSink::construct());
        let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.lsq_dcache_load_resp, &load_resp, LsqLoadRespSink::recv_ref());
            bind(
                &mut d.lsq_dcache_store_resp,
                &store_resp,
                LsqStoreRespSink::recv_ref(),
            );
            bind(
                &mut d.lsq_dcache_va_probe_resp,
                &probe_resp,
                ProbeRespSink::recv_ref(),
            );
            bind(&mut d.l1d_pl2_load_req, &pl2_load, Pl2LoadReqSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &pl2_store, Pl2StoreReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack, CtrlAckSink::recv_ref());
            bind(&mut d.evict_notify, &evict, EvictSink::recv_ref());
            bind(
                &mut d.lsq_dcache_paired_status,
                &paired_status,
                PairedStatusSink::recv_ref(),
            );
            bind(
                &mut d.lsq_dcache_paired_load_resp,
                &paired_resp,
                PairedRespSink::recv_ref(),
            );
            bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
            bind(
                &mut d.pl2_resolve,
                &spec_sink,
                SpecLookupSinkCL::pl2_resolve_in_ref(),
            );
        }
        let mut load_in = Caller::unbound();
        let mut store_in = Caller::unbound();
        let mut pl2_load_resp = Caller::unbound();
        let mut pl2_store_resp = Caller::unbound();
        bind(&mut load_in, &dut, L1d::lsq_dcache_load_pa_req_ref());
        bind(&mut store_in, &dut, L1d::lsq_dcache_store_pa_req_ref());
        bind(&mut pl2_load_resp, &dut, L1d::l1d_pl2_load_resp_ref());
        bind(&mut pl2_store_resp, &dut, L1d::l1d_pl2_store_resp_ref());
        sim.declare_external(&load_in);
        sim.declare_external(&store_in);
        sim.declare_external(&pl2_load_resp);
        sim.declare_external(&pl2_store_resp);
        sim.elaborate().expect("elaborate L1D");
        L1dRig {
            sim,
            load_resp,
            store_resp,
            pl2_load,
            pl2_store,
            load_in,
            store_in,
            pl2_load_resp,
            pl2_store_resp,
            cov: Cov(BTreeSet::new()),
        }
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
}

#[test]
fn l1d_identity_order_barrier_carriage() {
    let mut r = L1dRig::new();
    // Independent NC load: tid/order ride to the PL2 port and
    // tid echoes on both response forms.
    let li = r.load_in.clone();
    r.sim.tick_with(|| {
        li.call(LoadToDCacheReq {
            tid: 5,
            order: 42,
            paddr: 0x10_0000,
            size: 4,
            idx: 9,
            memory_type: MEM_TYPE_NC,
            ..LoadToDCacheReq::default()
        })
    });
    r.ticks(4);
    let reqs = r.pl2_load.borrow().all();
    assert_eq!(reqs.len(), 1);
    assert_eq!((reqs[0].tid, reqs[0].order, reqs[0].idx), (5, 42, 9));
    r.cov.hit("indep_load_tid_order");
    let pr = r.pl2_load_resp.clone();
    r.sim.tick_with(|| {
        pr.call(L1DPL2LoadResp {
            tid: 5,
            idx: 9,
            data: 0x1234,
            phys_addr: 0x10_0000,
            size: 4,
            ..L1DPL2LoadResp::default()
        })
    });
    r.ticks(4);
    let resp = r.load_resp.borrow().all();
    assert!(resp.iter().any(|m| m.tid == 5 && m.idx == 9 && m.data == 0x1234));
    r.cov.hit("lsq_load_resp_tid");

    // Ordered NC store: barrier rides the ordered form.
    let si = r.store_in.clone();
    r.sim.tick_with(|| {
        si.call(StoreToDCacheReq {
            tid: 6,
            order: 43,
            phys_addr: 0x20_0000,
            size: 4,
            data: 0xAB,
            cbo_type: CBO_NONE,
            idx: 10,
            memory_type: MEM_TYPE_NC,
            barrier: true,
            ..StoreToDCacheReq::default()
        })
    });
    r.ticks(4);
    let sreqs = r.pl2_store.borrow().all();
    assert!(sreqs.iter().any(|m| {
        m.tid == 6 && m.order == 43 && m.barrier && m.line_mask == 0 && m.idx == 10
    }));
    r.cov.hit("ordered_store_barrier");
    let ps = r.pl2_store_resp.clone();
    r.sim.tick_with(|| {
        ps.call(L1DPL2StoreResp {
            tid: 6,
            idx: 10,
            ..L1DPL2StoreResp::default()
        })
    });
    r.ticks(4);
    assert!(r
        .store_resp
        .borrow()
        .all()
        .iter()
        .any(|m| m.tid == 6 && m.idx == 10));
    r.cov.hit("lsq_store_resp_tid");

    // Cacheable barrier store: absorb then drain carries the
    // youngest identity and barrier on the drain form.
    let si = r.store_in.clone();
    r.sim.tick_with(|| {
        si.call(StoreToDCacheReq {
            tid: 7,
            order: 44,
            phys_addr: 0x40_0000,
            size: 4,
            data: 0xCD,
            cbo_type: CBO_NONE,
            idx: 11,
            memory_type: MEM_TYPE_CACHEABLE,
            barrier: true,
            ..StoreToDCacheReq::default()
        })
    });
    r.ticks(24);
    assert!(r.pl2_store.borrow().all().iter().any(|m| {
        m.tid == 7 && m.order == 44 && m.barrier && m.line_mask != 0
    }));
    r.cov.hit("drain_tid_order_barrier");
    r.cov.close(&[
        "indep_load_tid_order",
        "lsq_load_resp_tid",
        "ordered_store_barrier",
        "lsq_store_resp_tid",
        "drain_tid_order_barrier",
    ]);
}
