//! UVM-style verification of the PL2 demand-queue
//! head-of-line bypass (PL2 spec 5.1-5.2): a demand held
//! only by a live same-line transaction no longer blocks
//! later independent demand in the SnoopPort demand queue.
//! Same-line order and endpoint-order order are preserved;
//! queue-full backpressures the producer, nothing drops.
//! Bins are sampled from monitor-observed TXREQ/done
//! transfers only.

use nova::cl::o3_cpu::{ChiWireSinkCL, SnoopPortCL};
use nova::cl::pl2_cache::{
    ExtDvmReq, ExtDvmResp, ExtSnoopReq, PermUpdate, PermUpgradeGrant, EXT_SNOOP_REQ_EMPTY,
    PERM_UPDATE_EMPTY, PERM_UPGRADE_GRANT_EMPTY,
};
use nova::cl::pl2_chi::ChiReqOp;
use nova::cl::pl2_flit::*;
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};
use std::collections::BTreeSet;

const LOCAL: u16 = 3;
const HOME: u16 = 64;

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

macro_rules! port_sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 16])]
            pub items: [$ty; 16],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$ty, 16>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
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
                    if self.len < 16 {
                        self.items[self.len] = m;
                        self.len = self.len.wrapping_add(1);
                    }
                }
            }
        }
    };
}
port_sink!(TxReqSink, [u64; 2], [0; 2]);
port_sink!(SnoopReqSink, ExtSnoopReq, EXT_SNOOP_REQ_EMPTY);
port_sink!(GrantSink, PermUpgradeGrant, PERM_UPGRADE_GRANT_EMPTY);
port_sink!(UpdateSink, PermUpdate, PERM_UPDATE_EMPTY);
port_sink!(DoneSink, WireTxnDone, WIRE_TXN_DONE_EMPTY);
port_sink!(CritSink, WireCritBeat, WIRE_CRIT_BEAT_EMPTY);
port_sink!(
    DvmReqSink,
    ExtDvmReq,
    ExtDvmReq {
        dvm_id: 0,
        op: 0,
        part: 0,
        tid: 0,
        addr: 0
    }
);
port_sink!(DvmRespLogSink, ExtDvmResp, ExtDvmResp { dvm_id: 0, op: 0 });
port_sink!(
    EndpointCfgSink,
    EndpointRange,
    EndpointRange {
        base: 0,
        limit: 0,
        space: 0,
        home_node: 0,
        order_domain: 0,
        max_width: 0,
        snoopable: false,
        excl_supported: false,
        force_endpoint_order: false
    }
);

fn demand(op: ChiReqOp, addr: u64, owner: u16) -> WireTxnReq {
    WireTxnReq {
        space: 0,
        op,
        line_addr: addr,
        data: [0; 64],
        exp_comp_ack: false,
        qos: 0,
        upgrade_id: 0,
        owner_id: owner,
        owner_valid: true,
        size: 64,
        order: 0,
        mem_attr: 0,
        excl: false,
        tgt_node: 0,
        tgt_valid: false,
    }
}

fn dat_beat(txn_id: u16, data_id: u8) -> [u64; 6] {
    DatFlit {
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id,
        op: ChiDatOp::CompData,
        resp: 0b010,
        resp_err: RespErr::Ok,
        dbid: 7,
        data_id,
        be: u32::MAX,
        data: [0xA5A5_A5A5_A5A5_A5A5; 4],
    }
    .encode()
    .unwrap()
}

struct Bench {
    sim: Sim,
    sp: ratchet::CompHandle<SnoopPortCL>,
    tx: ratchet::CompHandle<TxReqSink>,
    done: ratchet::CompHandle<DoneSink>,
    config_in: Caller<(u16, u16, u8), ()>,
    link_in: Caller<bool, ()>,
    demand_in: Caller<WireTxnReq, ()>,
    dat_in: Caller<[u64; 6], ()>,
}

impl Bench {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(42);
        let sp = sim.add_named("snoop_port", SnoopPortCL::construct());
        let sink = sim.add_named("chi_wire_sink", ChiWireSinkCL::construct());
        let tx = sim.add_named("tx_req_sink", TxReqSink::construct());
        let req_sink = sim.add_named("req_sink", SnoopReqSink::construct());
        let grant_sink = sim.add_named("grant_sink", GrantSink::construct());
        let update_sink = sim.add_named("update_sink", UpdateSink::construct());
        let done = sim.add_named("done_sink", DoneSink::construct());
        let crit_sink = sim.add_named("crit_sink", CritSink::construct());
        let dvm_req_sink = sim.add_named("dvm_req_sink", DvmReqSink::construct());
        let dvm_log_sink = sim.add_named("dvm_log_sink", DvmRespLogSink::construct());
        let endpoint_sink = sim.add_named("endpoint_sink", EndpointCfgSink::construct());
        {
            let mut p = sp.borrow_mut();
            bind(&mut p.tx_req_out, &tx, TxReqSink::recv_ref());
            bind(&mut p.tx_rsp_out, &sink, ChiWireSinkCL::tx_rsp_in_ref());
            bind(&mut p.tx_dat_out, &sink, ChiWireSinkCL::tx_dat_in_ref());
            bind(&mut p.rx_snp_credit_out, &sink, ChiWireSinkCL::credit_in_ref());
            bind(
                &mut p.rx_rsp_credit_out,
                &sink,
                ChiWireSinkCL::credit_rsp_in_ref(),
            );
            bind(
                &mut p.rx_dat_credit_out,
                &sink,
                ChiWireSinkCL::credit_dat_in_ref(),
            );
            bind(&mut p.link_state_out, &sink, ChiWireSinkCL::link_state_in_ref());
            bind(&mut p.ext_snoop_req_out, &req_sink, SnoopReqSink::recv_ref());
            bind(
                &mut p.perm_upgrade_grant_out,
                &grant_sink,
                GrantSink::recv_ref(),
            );
            bind(&mut p.perm_update_out, &update_sink, UpdateSink::recv_ref());
            bind(&mut p.demand_txn_done_out, &done, DoneSink::recv_ref());
            bind(&mut p.demand_crit_out, &crit_sink, CritSink::recv_ref());
            bind(&mut p.ext_dvm_req_out, &dvm_req_sink, DvmReqSink::recv_ref());
            bind(
                &mut p.ext_dvm_resp_log_out,
                &dvm_log_sink,
                DvmRespLogSink::recv_ref(),
            );
            bind(
                &mut p.endpoint_cfg_out,
                &endpoint_sink,
                EndpointCfgSink::recv_ref(),
            );
            bind(
                &mut p.warm_shutdown_req_out,
                &sink,
                ChiWireSinkCL::warm_shutdown_req_in_ref(),
            );
            bind(
                &mut p.warm_shutdown_resume_out,
                &sink,
                ChiWireSinkCL::warm_shutdown_resume_in_ref(),
            );
        }
        macro_rules! ext {
            ($ty:ty, $callee:expr) => {{
                let mut caller = Caller::<$ty, ()>::unbound();
                bind(&mut caller, &sp, $callee);
                sim.declare_external(&caller);
                caller
            }};
        }
        let config_in = ext!((u16, u16, u8), SnoopPortCL::chi_config_in_ref());
        let link_in = ext!(bool, SnoopPortCL::chi_link_cmd_in_ref());
        let demand_in = ext!(WireTxnReq, SnoopPortCL::demand_txn_req_in_ref());
        let dat_in = ext!([u64; 6], SnoopPortCL::rx_dat_in_ref());
        sim.elaborate().expect("elaborate snoop port");
        Bench {
            sim,
            sp,
            tx,
            done,
            config_in,
            link_in,
            demand_in,
            dat_in,
        }
    }
    fn tick(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn configure(&mut self) {
        let c = self.config_in.clone();
        self.sim.tick_with(|| c.call((LOCAL, HOME, 8)));
        self.tick(3);
    }
    fn activate(&mut self) {
        let l = self.link_in.clone();
        self.sim.tick_with(|| l.call(true));
        self.tick(5);
        assert_eq!(self.sp.borrow().state_link_state, LinkState::Active);
    }
    fn send(&mut self, req: WireTxnReq) {
        assert!(self.demand_in.rdy(), "demand intake ready");
        let d = self.demand_in.clone();
        self.sim.tick_with(|| d.call(req));
        self.tick(3);
    }
    fn tx_addrs(&self) -> Vec<u64> {
        let tx = self.tx.borrow();
        (0..tx.len)
            .map(|i| ReqFlit::decode(tx.items[i]).unwrap().addr)
            .collect()
    }
    fn complete_read(&mut self, tx_index: usize) {
        let id = ReqFlit::decode(self.tx.borrow().items[tx_index])
            .unwrap()
            .txn_id;
        for data_id in [0b00u8, 0b10] {
            let d = self.dat_in.clone();
            let beat = dat_beat(id, data_id);
            self.sim.tick_with(|| d.call(beat));
            self.tick(3);
        }
        self.tick(5);
    }
    fn done_owners(&self) -> Vec<u16> {
        let done = self.done.borrow();
        (0..done.len).map(|i| done.items[i].owner_id).collect()
    }
}

#[test]
fn hazard_held_head_bypassed_same_line_order_kept() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut cov = Cov(BTreeSet::new());
            let mut b = Bench::new();
            b.configure();
            b.activate();

            // A issues and stays live on 0x2000.
            b.send(demand(ChiReqOp::ReadClean, 0x2000, 1));
            assert_eq!(b.tx_addrs(), vec![0x2000]);
            // B, same line, is hazard-held in the queue.
            b.send(demand(ChiReqOp::ReadClean, 0x2000, 2));
            assert_eq!(b.tx_addrs(), vec![0x2000], "B held by live A");
            assert_eq!(b.sp.borrow().state_demand_queue_len, 1);
            cov.hit("hazard_held_head");
            // C, independent line, bypasses B.
            b.send(demand(ChiReqOp::ReadClean, 0x3000, 3));
            assert_eq!(b.tx_addrs(), vec![0x2000, 0x3000], "C bypasses B");
            assert_eq!(b.sp.borrow().state_demand_queue_len, 1);
            cov.hit("independent_bypass");
            // D, same line as B, stays behind B.
            b.send(demand(ChiReqOp::ReadClean, 0x2000, 4));
            assert_eq!(b.tx_addrs(), vec![0x2000, 0x3000], "D behind B");
            assert_eq!(b.sp.borrow().state_demand_queue_len, 2);
            cov.hit("same_line_no_overtake");

            // A completes: B (older) issues, D still held.
            b.complete_read(0);
            assert_eq!(b.tx_addrs(), vec![0x2000, 0x3000, 0x2000]);
            assert_eq!(b.sp.borrow().state_demand_queue_len, 1);
            cov.hit("held_head_issues_on_clear");
            // B completes: D issues. C completes last.
            b.complete_read(2);
            assert_eq!(b.tx_addrs(), vec![0x2000, 0x3000, 0x2000, 0x2000]);
            assert_eq!(b.sp.borrow().state_demand_queue_len, 0);
            b.complete_read(3);
            b.complete_read(1);
            b.tick(5);
            let mut owners = b.done_owners();
            owners.sort_unstable();
            assert_eq!(owners, vec![1, 2, 3, 4], "exactly one done each");
            cov.hit("exactly_once_done");

            cov.close(&[
                "hazard_held_head",
                "independent_bypass",
                "same_line_no_overtake",
                "held_head_issues_on_clear",
                "exactly_once_done",
            ]);
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}

#[test]
fn endpoint_order_no_overtake_unordered_bypasses() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut cov = Cov(BTreeSet::new());
            let mut b = Bench::new();
            b.configure();
            b.activate();

            b.send(demand(ChiReqOp::ReadClean, 0x2000, 1));
            assert_eq!(b.tx_addrs(), vec![0x2000]);
            // E1 endpoint-ordered NC on the live line: held.
            let mut e1 = demand(ChiReqOp::ReadNoSnp, 0x2004, 5);
            e1.size = 4;
            e1.order = 0b11;
            b.send(e1);
            assert_eq!(b.tx_addrs(), vec![0x2000]);
            // E2 endpoint-ordered NC, other line, same
            // target: must not overtake E1.
            let mut e2 = demand(ChiReqOp::ReadNoSnp, 0x3004, 6);
            e2.size = 4;
            e2.order = 0b11;
            b.send(e2);
            assert_eq!(b.tx_addrs(), vec![0x2000], "E2 behind E1");
            assert_eq!(b.sp.borrow().state_demand_queue_len, 2);
            cov.hit("endpoint_order_no_overtake");
            // Unordered demand bypasses both.
            b.send(demand(ChiReqOp::ReadClean, 0x4000, 7));
            assert_eq!(b.tx_addrs(), vec![0x2000, 0x4000]);
            cov.hit("unordered_bypasses_ordered");

            // Live read completes: E1 issues, then E2.
            b.complete_read(0);
            b.tick(5);
            assert_eq!(b.tx_addrs(), vec![0x2000, 0x4000, 0x2004, 0x3004]);
            assert_eq!(b.sp.borrow().state_demand_queue_len, 0);
            cov.hit("ordered_issue_in_order");

            cov.close(&[
                "endpoint_order_no_overtake",
                "unordered_bypasses_ordered",
                "ordered_issue_in_order",
            ]);
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}

#[test]
fn queue_full_backpressures_then_drains_on_activate() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut cov = Cov(BTreeSet::new());
            let mut b = Bench::new();
            b.configure();
            // Link down: four queue entries plus the
            // registered intake hold five demands; the
            // producer then backpressures, nothing drops.
            for i in 0..5u16 {
                b.send(demand(
                    ChiReqOp::ReadClean,
                    0x2000 + 0x1000 * i as u64,
                    10 + i,
                ));
            }
            assert_eq!(b.sp.borrow().state_demand_queue_len, 4);
            assert!(!b.demand_in.rdy(), "intake backpressured when full");
            assert!(b.tx_addrs().is_empty());
            cov.hit("queue_full_backpressure");

            b.activate();
            b.tick(20);
            assert_eq!(
                b.tx_addrs(),
                vec![0x2000, 0x3000, 0x4000, 0x5000, 0x6000],
                "held demands drain in age order"
            );
            assert_eq!(b.sp.borrow().state_demand_queue_len, 0);
            cov.hit("drain_on_activate");

            cov.close(&["queue_full_backpressure", "drain_on_activate"]);
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}
