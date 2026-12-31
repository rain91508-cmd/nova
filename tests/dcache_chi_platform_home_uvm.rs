//! UVM-style block verification of the CHI platform binding
//! at the SnoopPort/home boundary (slice C): a narrow bound
//! width set (node 5, txn 8, dbid 8, PA 40; local 5, home 2,
//! cap 2) configures the port through `chi_platform_in` from
//! `ChiHomeMemCL::platform_out`, a generic transaction issued
//! on `chi_txn_req_in` completes through the home under those
//! widths, an endpoint range whose home node does not fit the
//! bound node width is refused counted at the port and never
//! forwarded, and a TXREQ addressed to a different home is
//! counted unanswered at the home (wrong source likewise).
//! Block level only: standalone `SnoopPortCL` + home, no
//! core/LSQ/PL2.

use nova::cl::o3_cpu::SnoopPortCL;
use nova::cl::pl2_cache::{
    ExtDvmReq, ExtDvmResp, ExtSnoopReq, PermUpdate, PermUpgradeGrant, EXT_SNOOP_REQ_EMPTY,
    PERM_UPDATE_EMPTY, PERM_UPGRADE_GRANT_EMPTY,
};
use nova::cl::pl2_chi::ChiReqOp;
use nova::cl::pl2_flit::*;
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};
use std::collections::BTreeSet;

const LOCAL: u16 = 5;
const HOME: u16 = 2;
const NARROW: ChiLinkWidths = ChiLinkWidths {
    node_id_bits: 5,
    txn_id_bits: 8,
    dbid_bits: 8,
    pa_bits: 40,
};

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
port_sink!(UnitSink, (), ());
port_sink!(LinkStateSink, LinkState, LinkState::Down);

fn txn(op: ChiReqOp, addr: u64) -> WireTxnReq {
    WireTxnReq {
        space: 0,
        op,
        line_addr: addr,
        data: [0; 64],
        exp_comp_ack: false,
        qos: 0,
        upgrade_id: 0,
        owner_id: 0,
        owner_valid: false,
        size: 64,
        order: 0,
        mem_attr: 0,
        excl: false,
        tgt_node: 0,
        tgt_valid: false,
    }
}

fn range(home_node: u16) -> EndpointRange {
    EndpointRange {
        base: 0x4000,
        limit: 0x5000,
        space: 0,
        home_node,
        order_domain: 1,
        max_width: 8,
        snoopable: false,
        excl_supported: true,
        force_endpoint_order: false,
    }
}

fn req_flit(tgt_node: u16, src_node: u16, txn_id: u16, addr: u64) -> [u64; 2] {
    ReqFlit {
        ns: false,
        qos: 0,
        tgt_node,
        src_node,
        txn_id,
        return_node: tgt_node,
        return_txn: txn_id,
        opcode: ChiReqOp::ReadClean.opcode(),
        addr,
        size: 6,
        order: 0,
        mem_attr: 0,
        allow_retry: true,
        pcrd_type: 0,
        exp_comp_ack: false,
        excl: false,
    }
    .encode_with(NARROW)
    .unwrap()
}

#[test]
fn narrow_platform_binding_port_home_endpoint_and_wrong_home() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let mut cov = Cov(BTreeSet::new());
            let mut sim = Sim::new();
            sim.set_sched_seed(42);
            let sp = sim.add_named("snoop_port", SnoopPortCL::construct());
            let mut home_init = ChiHomeMemCL::construct();
            home_init.local_node = LOCAL;
            home_init.home_node = HOME;
            home_init.cap = 2;
            home_init.widths = NARROW;
            home_init.write_u64(0x2000, 0x1122_3344_5566_7788);
            let home = sim.add_named("home", home_init);
            bind_chi_home(&sp, &home);
            let req_sink = sim.add_named("req_sink", SnoopReqSink::construct());
            let grant_sink = sim.add_named("grant_sink", GrantSink::construct());
            let update_sink = sim.add_named("update_sink", UpdateSink::construct());
            let done_sink = sim.add_named("done_sink", DoneSink::construct());
            let crit_sink = sim.add_named("crit_sink", CritSink::construct());
            let dvm_req_sink = sim.add_named("dvm_req_sink", DvmReqSink::construct());
            let dvm_log_sink = sim.add_named("dvm_log_sink", DvmRespLogSink::construct());
            let endpoint_sink = sim.add_named("endpoint_sink", EndpointCfgSink::construct());
            let ws_sink = sim.add_named("ws_sink", UnitSink::construct());
            let link_sink = sim.add_named("link_sink", LinkStateSink::construct());
            {
                let mut p = sp.borrow_mut();
                bind(
                    &mut p.ext_snoop_req_out,
                    &req_sink,
                    SnoopReqSink::recv_ref(),
                );
                bind(
                    &mut p.perm_upgrade_grant_out,
                    &grant_sink,
                    GrantSink::recv_ref(),
                );
                bind(&mut p.perm_update_out, &update_sink, UpdateSink::recv_ref());
                bind(&mut p.demand_txn_done_out, &done_sink, DoneSink::recv_ref());
                bind(&mut p.demand_crit_out, &crit_sink, CritSink::recv_ref());
                bind(
                    &mut p.ext_dvm_req_out,
                    &dvm_req_sink,
                    DvmReqSink::recv_ref(),
                );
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
                bind(&mut p.warm_shutdown_req_out, &ws_sink, UnitSink::recv_ref());
                bind(
                    &mut p.warm_shutdown_resume_out,
                    &ws_sink,
                    UnitSink::recv_ref(),
                );
                bind(&mut p.link_state_out, &link_sink, LinkStateSink::recv_ref());
            }
            macro_rules! ext_sp {
                ($ty:ty, $callee:expr) => {{
                    let mut caller = Caller::<$ty, ()>::unbound();
                    bind(&mut caller, &sp, $callee);
                    sim.declare_external(&caller);
                    caller
                }};
            }
            let txn_in = ext_sp!(WireTxnReq, SnoopPortCL::chi_txn_req_in_ref());
            let endpoint_in = ext_sp!(EndpointRange, SnoopPortCL::endpoint_cfg_in_ref());
            // Direct TXREQ drive into the home (wrong-home /
            // wrong-source scenarios), alongside the port's
            // own TXREQ caller.
            let home_req_in = {
                let mut caller = Caller::<[u64; 2], ()>::unbound();
                bind(&mut caller, &home, ChiHomeMemCL::manual_req_in_ref());
                sim.declare_external(&caller);
                caller
            };
            sim.elaborate().expect("elaborate snoop port + home");

            // Home stage 0 sends the platform binding, stage 1
            // activates: exactly one config application, the
            // narrow binding in force at the port.
            for _ in 0..20 {
                sim.tick();
                if sp.borrow().state_link_state == LinkState::Active {
                    break;
                }
            }
            assert_eq!(sp.borrow().state_link_state, LinkState::Active);
            assert_eq!(
                sp.borrow().state_platform_binding,
                ChiPlatformBinding {
                    local_node: LOCAL,
                    home_node: HOME,
                    cap: 2,
                    widths: NARROW,
                }
            );
            assert_eq!(sp.borrow().state_wire_error_count, 0);
            cov.hit("narrow_binding_applied");

            // Generic ReadClean completes through the home
            // under the bound widths.
            let t = txn_in.clone();
            sim.tick_with(|| t.call(txn(ChiReqOp::ReadClean, 0x2000)));
            for _ in 0..100 {
                sim.tick();
                if sp.borrow().state_txn_done_count == 1 {
                    break;
                }
            }
            assert_eq!(sp.borrow().state_txn_done_count, 1, "generic txn completes");
            assert_eq!(sp.borrow().state_fill_count, 1);
            assert_eq!(sp.borrow().state_last_fill_addr, 0x2000);
            assert_eq!(
                u64::from_le_bytes(sp.borrow().state_last_fill_data[0..8].try_into().unwrap()),
                0x1122_3344_5566_7788
            );
            let reqs = home.borrow().req_flits();
            assert_eq!(reqs.len(), 1);
            assert_eq!((reqs[0].tgt_node, reqs[0].src_node), (HOME, LOCAL));
            assert_eq!(reqs[0].addr, 0x2000);
            assert!(reqs[0].txn_id < (1 << NARROW.txn_id_bits));
            cov.hit("generic_txn_completes_narrow");

            // Endpoint range homed outside the bound node
            // width (32 needs 6 bits): refused counted at the
            // port, never forwarded to the PL2 sink.
            let e = endpoint_in.clone();
            sim.tick_with(|| e.call(range(32)));
            for _ in 0..10 {
                sim.tick();
            }
            assert_eq!(sp.borrow().state_endpoint_cfg_refused_count, 1);
            assert_eq!(endpoint_sink.borrow().len, 0, "not forwarded");
            // A range homed inside the width forwards.
            let e = endpoint_in.clone();
            sim.tick_with(|| e.call(range(HOME)));
            for _ in 0..10 {
                sim.tick();
                if endpoint_sink.borrow().len == 1 {
                    break;
                }
            }
            assert_eq!(endpoint_sink.borrow().len, 1);
            assert_eq!(endpoint_sink.borrow().items[0].home_node, HOME);
            assert_eq!(sp.borrow().state_endpoint_cfg_refused_count, 1);
            cov.hit("endpoint_home_outside_width_refused");

            // TXREQ to a different home: counted at the home,
            // unanswered (no RX data, no new completion).
            let done_before = sp.borrow().state_txn_done_count;
            let h = home_req_in.clone();
            sim.tick_with(|| h.call(req_flit(3, LOCAL, 9, 0x3000)));
            for _ in 0..20 {
                sim.tick();
            }
            assert_eq!(home.borrow().state_wrong_home_count, 1);
            assert_eq!(home.borrow().st.dat_count, 0, "wrong-home unanswered");
            assert_eq!(home.borrow().st.rsp_count, 0);
            assert_eq!(sp.borrow().state_txn_done_count, done_before);
            cov.hit("wrong_home_counted_unanswered");

            // TXREQ from a different source: counted, also
            // unanswered.
            let h = home_req_in.clone();
            sim.tick_with(|| h.call(req_flit(HOME, 7, 10, 0x3000)));
            for _ in 0..20 {
                sim.tick();
            }
            assert_eq!(home.borrow().state_wrong_src_count, 1);
            assert_eq!(home.borrow().st.dat_count, 0, "wrong-source unanswered");
            assert_eq!(sp.borrow().state_txn_done_count, done_before);
            cov.hit("wrong_src_counted_unanswered");

            cov.close(&[
                "narrow_binding_applied",
                "generic_txn_completes_narrow",
                "endpoint_home_outside_width_refused",
                "wrong_home_counted_unanswered",
                "wrong_src_counted_unanswered",
            ]);
        })
        .unwrap();
    handle.join().unwrap();
}
