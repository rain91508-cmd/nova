//! UVM-style verification of the PL2 order-cut table
//! capacity (PL2 spec 6.2/6.3): `NUM_ORDER` live cuts
//! (default 16) so more than four harts hold concurrent
//! cuts, a full table backpressures `order_req` with no
//! loss, a duplicate live `(tid, id)` cut is held in the
//! intake register instead of becoming a second live entry
//! or being silently dropped, and NC fair rotation / cut
//! completion work for `tid >= 4`. Coverage bins are
//! sampled from monitor-observed transfers and live-table
//! state only.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, OrderDone, OrderReq, PL2CacheCL, PL2ServiceSinkCL, ORDER_CLASS_NC,
};
use nova::cl::types::{
    CacheCtrlAck, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreResp, PL2MemReq, PL2MemResp,
    PL2RefillPush, CACHE_LINE_ZERO, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_IO,
    MEM_TYPE_NC, PL2_MEM_REQ_EMPTY, PL2_REFILL_PUSH_EMPTY,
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
    L1DPL2LoadResp,
    L1DPL2LoadResp {
        space: 0,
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
    StoreRespSink,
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
sink!(OrderDoneSink, OrderDone, OrderDone { tid: 0, id: 0 });

// NUM_NC=32 so twelve predecessor + twelve successor NC
// slots coexist; NUM_ORDER is the parameter under test.
type Dut<const N: usize> = PL2CacheCL<8, 2, 16, 8, 4, 32, 8, 2, 4, 64, 2, 4, 1, 1, 1, N>;
// Same geometry with NUM_ORDER omitted: the default.
type DutDefault = PL2CacheCL<8, 2, 16, 8, 4, 32, 8, 2, 4, 64, 2, 4, 1, 1, 1>;

struct Rig<const N: usize> {
    sim: Sim,
    dut: CompHandle<Dut<N>>,
    mem_req: CompHandle<MemReqSink>,
    order_done: CompHandle<OrderDoneSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    order_in: Caller<OrderReq, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    cov: Cov,
}

impl<const N: usize> Rig<N> {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named("pl2", Dut::<N>::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let push = sim.add_named("push", PushSink::construct());
        let mem_req = sim.add_named("mem_req", MemReqSink::construct());
        let ack = sim.add_named("ack", CtrlAckSink::construct());
        let order_done = sim.add_named("order_done", OrderDoneSink::construct());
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
            bind(&mut d.pl2_mem_req, &mem_req, MemReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack, CtrlAckSink::recv_ref());
            // Order-cut consumer rebind (last bind wins over sink).
            bind(&mut d.order_done, &order_done, OrderDoneSink::recv_ref());
        }
        let mut load_in = Caller::unbound();
        let mut order_in = Caller::unbound();
        let mut mem_resp_in = Caller::unbound();
        bind(&mut load_in, &dut, Dut::<N>::l1d_pl2_load_req_ref());
        bind(&mut order_in, &dut, Dut::<N>::order_req_ref());
        bind(&mut mem_resp_in, &dut, Dut::<N>::pl2_mem_resp_ref());
        sim.declare_external(&load_in);
        sim.declare_external(&order_in);
        sim.declare_external(&mem_resp_in);
        sim.elaborate().expect("elaborate PL2");
        Rig {
            sim,
            dut,
            mem_req,
            order_done,
            load_in,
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
        for _ in 0..100 {
            if self.load_in.rdy() {
                break;
            }
            self.sim.tick();
        }
        assert!(self.load_in.rdy(), "load intake never ready");
        let li = self.load_in.clone();
        self.sim.tick_with(|| {
            li.call(L1DPL2LoadReq {
                space: 0,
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

    fn order(&mut self, tid: usize, cut: u64, id: usize) {
        // The intake register drains on the tick after
        // acceptance; wait for ready like a real producer.
        for _ in 0..100 {
            if self.order_in.rdy() {
                break;
            }
            self.sim.tick();
        }
        assert!(
            self.order_in.rdy(),
            "order intake not ready for tid {tid} id {id}"
        );
        let oi = self.order_in.clone();
        self.sim.tick_with(|| {
            oi.call(OrderReq {
                tid,
                cut,
                pred: ORDER_CLASS_NC,
                succ: ORDER_CLASS_NC,
                id,
            })
        });
    }

    fn mem_addrs(&self) -> Vec<u64> {
        self.mem_req
            .borrow()
            .all()
            .iter()
            .map(|r| r.paddr)
            .collect()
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

    fn live(&self) -> Vec<(usize, usize)> {
        self.dut
            .borrow()
            .state_order
            .iter()
            .filter(|o| o.valid)
            .map(|o| (o.tid, o.id))
            .collect()
    }

    fn done(&self) -> Vec<(usize, usize)> {
        self.order_done
            .borrow()
            .all()
            .iter()
            .map(|m| (m.tid, m.id))
            .collect()
    }
}

#[test]
fn pl2_order_default_capacity() {
    // The omitted trailing parameter is the production
    // default: sixteen live cuts, well past four harts.
    assert_eq!(DutDefault::construct().state_order.len(), 16);
    assert_eq!(Dut::<8>::construct().state_order.len(), 8);
}

#[test]
fn pl2_order_many_harts_concurrent() {
    let mut r = Rig::<16>::new();
    // Twelve harts, each with an NC predecessor at order 10.
    // Distinct offsets in one NC page share one endpoint
    // record; spans do not overlap.
    for tid in 0..12usize {
        r.nc_load(tid, 10, tid, 0x10_0000 + (tid as u64) * 16, MEM_TYPE_NC);
    }
    r.ticks(8);
    for tid in 0..12usize {
        assert!(
            r.mem_addrs().contains(&(0x10_0000 + (tid as u64) * 16)),
            "predecessor tid {tid} issued: {:x?}",
            r.mem_addrs()
        );
    }
    // Twelve concurrent cuts: eight of them tid >= 4, beyond
    // the old four-entry table.
    for tid in 0..12usize {
        r.order(tid, 10, 100 + tid);
    }
    r.ticks(3);
    let live: BTreeSet<_> = r.live().into_iter().collect();
    assert_eq!(live.len(), 12, "all twelve cuts live: {live:?}");
    assert!(live.iter().any(|&(tid, _)| tid >= 4));
    assert!(r.done().is_empty());
    r.cov.hit("many_cuts_live");
    r.cov.hit("tid_ge4_cut_live");
    // Successors at order 11 are held by their hart's cut.
    for tid in 0..12usize {
        r.nc_load(
            tid,
            11,
            50 + tid,
            0x10_0800 + (tid as u64) * 16,
            MEM_TYPE_NC,
        );
    }
    r.ticks(8);
    for tid in 0..12usize {
        assert!(
            !r.mem_addrs().contains(&(0x10_0800 + (tid as u64) * 16)),
            "successor tid {tid} held by cut"
        );
    }
    assert!(r.done().is_empty());
    r.cov.hit("successor_held_ge4");
    // Completing every predecessor completes each cut
    // exactly once and releases every successor.
    for tid in 0..12usize {
        r.complete_addr(0x10_0000 + (tid as u64) * 16);
    }
    r.ticks(30);
    let done = r.done();
    assert_eq!(done.len(), 12, "exactly twelve completions: {done:?}");
    let done_set: BTreeSet<_> = done.iter().copied().collect();
    let expect: BTreeSet<_> = (0..12usize).map(|tid| (tid, 100 + tid)).collect();
    assert_eq!(done_set, expect);
    assert!(r.live().is_empty());
    r.cov.hit("many_done_exactly_once");
    for tid in 0..12usize {
        assert!(
            r.mem_addrs().contains(&(0x10_0800 + (tid as u64) * 16)),
            "successor tid {tid} released"
        );
    }
    r.cov.hit("successor_released_ge4");
    for tid in 0..12usize {
        r.complete_addr(0x10_0800 + (tid as u64) * 16);
    }
    r.ticks(10);
    assert_eq!(r.done().len(), 12, "no duplicate completion");
    r.cov.close(&[
        "many_cuts_live",
        "tid_ge4_cut_live",
        "successor_held_ge4",
        "many_done_exactly_once",
        "successor_released_ge4",
    ]);
}

#[test]
fn pl2_order_table_full_backpressure_no_loss() {
    let mut r = Rig::<8>::new();
    // Fill all eight slots with held cuts from tid 4..=11.
    for tid in 4..12usize {
        r.nc_load(
            tid,
            10,
            tid,
            0x10_0000 + ((tid - 4) as u64) * 16,
            MEM_TYPE_NC,
        );
    }
    r.ticks(8);
    for tid in 4..12usize {
        r.order(tid, 10, 200 + tid);
    }
    r.ticks(3);
    assert_eq!(r.live().len(), 8);
    assert!(!r.order_in.rdy(), "full table backpressures order_req");
    assert!(r.done().is_empty());
    r.cov.hit("full_backpressure");
    // A ninth hart's predecessor still issues on the load
    // path while its cut waits for a slot upstream.
    r.nc_load(12, 10, 12, 0x10_0080, MEM_TYPE_NC);
    r.ticks(6);
    assert!(r.mem_addrs().contains(&0x10_0080));
    assert!(!r.order_in.rdy(), "still full, cut not yet accepted");
    // One completion frees exactly one slot.
    r.complete_addr(0x10_0000);
    r.ticks(4);
    assert_eq!(r.done(), vec![(4, 204)]);
    assert!(r.order_in.rdy(), "slot freed");
    r.cov.hit("full_slot_frees");
    // The waiting cut is now accepted and installs: no loss.
    r.order(12, 10, 212);
    r.ticks(3);
    assert_eq!(r.live().len(), 8, "ninth cut installed: {:?}", r.live());
    assert!(r.live().contains(&(12, 212)));
    assert_eq!(r.done().len(), 1);
    r.cov.hit("full_no_loss_install");
    // Drain the rest: nine cuts, each exactly once.
    for tid in 5..12usize {
        r.complete_addr(0x10_0000 + ((tid - 4) as u64) * 16);
    }
    r.complete_addr(0x10_0080);
    r.ticks(30);
    let done = r.done();
    assert_eq!(done.len(), 9, "nine completions: {done:?}");
    let done_set: BTreeSet<_> = done.iter().copied().collect();
    let expect: BTreeSet<_> = (4..13usize).map(|tid| (tid, 200 + tid)).collect();
    assert_eq!(done_set, expect);
    assert!(r.live().is_empty());
    r.cov.hit("full_drain_exactly_once");
    r.cov.close(&[
        "full_backpressure",
        "full_slot_frees",
        "full_no_loss_install",
        "full_drain_exactly_once",
    ]);
}

#[test]
fn pl2_order_duplicate_live_held_not_dropped() {
    let mut r = Rig::<8>::new();
    r.nc_load(5, 10, 1, 0x10_0000, MEM_TYPE_NC);
    r.ticks(4);
    assert_eq!(r.mem_addrs(), vec![0x10_0000]);
    r.order(5, 10, 42);
    r.ticks(3);
    assert_eq!(r.live(), vec![(5, 42)]);
    // Duplicate live (tid, id): accepted into the intake
    // register, held there -- not a second live entry, not
    // silently dropped, and ready stays low behind it.
    r.order(5, 10, 42);
    r.ticks(3);
    assert_eq!(r.live(), vec![(5, 42)], "still one live entry");
    assert!(!r.order_in.rdy(), "duplicate held in intake register");
    assert!(r.done().is_empty());
    r.cov.hit("dup_held_not_live");
    // Predecessor completion completes the original; the
    // held duplicate then installs and completes in turn.
    // Two acceptances, exactly two completions, in order.
    r.complete_addr(0x10_0000);
    r.ticks(10);
    assert_eq!(r.done(), vec![(5, 42), (5, 42)]);
    assert!(r.live().is_empty());
    assert!(r.order_in.rdy());
    r.ticks(5);
    assert_eq!(r.done().len(), 2, "no third completion");
    r.cov.hit("dup_exactly_once_each");
    r.cov.close(&["dup_held_not_live", "dup_exactly_once_each"]);
}

#[test]
fn pl2_nc_fair_rotation_tid_ge4() {
    let mut r = Rig::<16>::new();
    // Hart 5 (strong IO) queues orders 1..3; hart 6 (device
    // NC) queues orders 1..2. Accept order makes hart 5
    // order 3 older than hart 6 order 2, so global-oldest
    // would pick hart 5 again; fair rotation must pick
    // hart 6 -- the rotation span covers tid >= 4.
    r.nc_load(5, 1, 1, 0x10_0000, MEM_TYPE_IO);
    r.ticks(2);
    r.nc_load(5, 2, 2, 0x11_0000, MEM_TYPE_IO);
    r.nc_load(5, 3, 3, 0x12_0000, MEM_TYPE_IO);
    r.nc_load(6, 1, 4, 0x20_0000, MT_DEV_NC);
    r.ticks(3);
    assert_eq!(r.mem_addrs(), vec![0x10_0000, 0x20_0000]);
    r.nc_load(6, 2, 5, 0x21_0000, MT_DEV_NC);
    r.ticks(2);
    r.complete_addr(0x10_0000);
    r.ticks(4);
    assert_eq!(r.mem_addrs(), vec![0x10_0000, 0x20_0000, 0x11_0000]);
    r.complete_addr(0x20_0000);
    r.complete_addr(0x11_0000);
    r.ticks(4);
    assert_eq!(
        r.mem_addrs(),
        vec![0x10_0000, 0x20_0000, 0x11_0000, 0x21_0000, 0x12_0000],
        "fair rotation picks hart 6 before older hart 5 slot"
    );
    r.cov.hit("fair_rotation_ge4");
    r.cov.close(&["fair_rotation_ge4"]);
}
