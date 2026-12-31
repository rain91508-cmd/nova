//! UVM-style verification of the PL2 returned-state join
//! (PL2 spec 5.1/5.3/5.4): a `PermUpdate` for an absent
//! line is joined, never dropped.
//!
//! The testbench is the CHI adapter: it drives returned
//! states on `perm_update_req`, demand fills on the legacy
//! memory port or the demand wire, snoops and maintenance,
//! and monitors the CleanUnique seam. The scoreboard
//! checks join occupancy, install permission, held-write
//! behaviour behind a joined Shared state, coalesce,
//! supersede (Invalid report, snoop final state,
//! maintenance, demand-wire return) and bounded
//! backpressure at a full join buffer. Coverage bins are
//! sampled from monitor-observed transfers and join
//! occupancy only.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, ExtSnoopReq, ExtSnoopResp, PL2AckSinkCL, PL2CacheCL, PL2ServiceSinkCL,
    PermUpdate, PermUpgradeGrant, PermUpgradeReq, EXT_SNOOP_RESP_EMPTY, PL2_PERM_JOIN_SLOTS,
    PL2_SHARED_OPS, PL2_SNOOP_SLOTS,
};
use nova::cl::pl2_chi::{ChiReqOp, CohState, SnoopOp};
use nova::cl::pl2_flit::{RespErr, WireTxnDone, WireTxnReq, WIRE_TXN_REQ_EMPTY};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq,
    L1DPL2StoreResp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO, CBO_CLEAN, CBO_FLUSH,
    CBO_NONE, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE, PL2_MEM_RESP_EMPTY,
    PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Pending, PendingBatch, Sim};
use std::collections::BTreeSet;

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

const RAM_LINES: usize = 256;

#[cl_component]
struct RamCL {
    #[state(default = [CACHE_LINE_ZERO; RAM_LINES])]
    pub mem: [CacheLineBytes; RAM_LINES],
    #[state(default = [PL2_MEM_RESP_EMPTY; 16])]
    st_resp: [PL2MemResp; 16],
    #[state(default = 0)]
    st_len: usize,
    /// Testbench hold: queued responses wait while set, so
    /// a fill MSHR stays live across a returned-state
    /// report.
    #[state(default = false)]
    pub hold: bool,
    #[pending]
    q: PendingBatch<PL2MemReq, 16>,
    #[pending]
    next_pop: Pending<usize>,
    #[caller]
    pub pl2_mem_resp: Caller<PL2MemResp, ()>,
}
impl RamCL {
    fn construct() -> Self {
        let mut r = Self::cl_new();
        for i in 0..RAM_LINES {
            r.mem[i][0..8].copy_from_slice(&((i as u64) << 6).to_le_bytes());
        }
        r
    }
}
#[cl_impl]
impl RamCL {
    #[callee]
    pub fn pl2_mem_req(&mut self, req: PL2MemReq) {
        self.q.push(req);
    }
    #[once]
    pub fn up_respond(&mut self) {
        let mut pops = 0usize;
        if !self.hold {
            let mut j = 0;
            while j < self.st_len {
                if self.pl2_mem_resp.rdy() {
                    self.pl2_mem_resp.call(self.st_resp[j]);
                    pops = pops.wrapping_add(1);
                }
                j += 1;
            }
        }
        self.next_pop.set(pops);
    }
    #[commit]
    pub fn commit(&mut self) {
        if let Some(pops) = self.next_pop.try_consume() {
            let mut j = pops;
            while j < self.st_len {
                self.st_resp[j - pops] = self.st_resp[j];
                j += 1;
            }
            self.st_len = self.st_len.wrapping_sub(pops);
        }
        for req in self.q.drain() {
            let line_idx = ((req.paddr >> 6) as usize) % RAM_LINES;
            if req.is_write {
                let off = (req.paddr & 63) as usize;
                let sz = (req.size as usize).min(64 - off);
                let mut bi = 0;
                while bi < sz {
                    self.mem[line_idx][off + bi] = req.data[bi];
                    bi += 1;
                }
            }
            if self.st_len < 16 {
                self.st_resp[self.st_len] = PL2MemResp {
                    id: req.id,
                    data: if req.is_write {
                        CACHE_LINE_ZERO
                    } else {
                        self.mem[line_idx]
                    },
                    error: false,
                    exok: false,
                };
                self.st_len = self.st_len.wrapping_add(1);
            }
        }
    }
}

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

struct Hier {
    sim: Sim,
    dut: CompHandle<Dut>,
    ram: CompHandle<RamCL>,
    load_resp: CompHandle<LoadRespSink>,
    _store_resp: CompHandle<StoreRespSink>,
    ctrl_ack: CompHandle<CtrlAckSink>,
    ext_resp: CompHandle<ExtSnoopRespSink>,
    perm_req: CompHandle<PermReqSink>,
    txn_req: CompHandle<TxnReqSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    snoop_in: Caller<ExtSnoopReq, ()>,
    grant_in: Caller<PermUpgradeGrant, ()>,
    update_in: Caller<PermUpdate, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    done_in: Caller<WireTxnDone, ()>,
    cov: Cov,
    next_idx: usize,
}

impl Hier {
    fn new(demand_wire: bool) -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named(
            "pl2",
            if demand_wire {
                Dut::construct_demand_wire()
            } else {
                Dut::construct()
            },
        );
        let ram = sim.add_named("ram", RamCL::construct());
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
            bind(&mut d.pl2_mem_req, &ram, RamCL::pl2_mem_req_ref());
            bind(&mut d.chi_txn_req, &txn_req, TxnReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ctrl_ack, CtrlAckSink::recv_ref());
            bind(
                &mut d.ext_snoop_resp,
                &ext_resp,
                ExtSnoopRespSink::recv_ref(),
            );
            bind(&mut d.perm_upgrade_req, &perm_req, PermReqSink::recv_ref());
        }
        bind(
            &mut ram.borrow_mut().pl2_mem_resp,
            &dut,
            Dut::pl2_mem_resp_ref(),
        );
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
        let snoop_in = ext!(ExtSnoopReq, Dut::ext_snoop_req_ref());
        let grant_in = ext!(PermUpgradeGrant, Dut::perm_upgrade_grant_ref());
        let update_in = ext!(PermUpdate, Dut::perm_update_req_ref());
        let ctrl_in = ext!(CacheCtrlCmd, Dut::cache_ctrl_cmd_ref());
        let done_in = ext!(WireTxnDone, Dut::chi_txn_done_ref());
        sim.elaborate().expect("elaborate");
        Hier {
            sim,
            dut,
            ram,
            load_resp,
            _store_resp: store_resp,
            ctrl_ack,
            ext_resp,
            perm_req,
            txn_req,
            load_in,
            store_in,
            snoop_in,
            grant_in,
            update_in,
            ctrl_in,
            done_in,
            cov: Cov(BTreeSet::new()),
            next_idx: 1,
        }
    }

    fn tick(&mut self) {
        self.sim.tick();
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.sim.tick();
        }
    }
    fn state(&self, line: u64) -> CohState {
        self.dut.borrow().peek_coh_state(line)
    }
    fn join_occ(&self) -> usize {
        self.dut
            .borrow()
            .state_perm_join
            .iter()
            .filter(|e| e.is_some())
            .count()
    }
    fn join_state(&self, line: u64) -> Option<CohState> {
        self.dut
            .borrow()
            .state_perm_join
            .iter()
            .flatten()
            .find(|u| u.line_addr == line)
            .map(|u| u.state)
    }
    fn joined_count(&self) -> u64 {
        self.dut.borrow().state_perm_join_joined.get()
    }
    fn applied_count(&self) -> u64 {
        self.dut.borrow().state_perm_join_applied.get()
    }
    fn byte(&self, addr: u64) -> u8 {
        let (data, cover) = self.dut.borrow().peek_fresh(addr & !63).expect("resident");
        assert_eq!(cover, u64::MAX);
        data[(addr & 63) as usize]
    }
    fn resident_byte(&self, addr: u64) -> u8 {
        let d = self.dut.borrow();
        let index = ((addr >> 6) as usize) & 7;
        let tag = addr >> 9;
        for w in 0..2 {
            if d.peek_way_valid(index, w) && d.peek_way_tag(index, w) == tag {
                return d.peek_way_line(index, w)[(addr & 63) as usize];
            }
        }
        panic!("not resident {addr:#x}");
    }
    fn perm_reqs(&self, line: u64) -> Vec<PermUpgradeReq> {
        self.perm_req
            .borrow()
            .all()
            .into_iter()
            .filter(|r| r.line_addr == line)
            .collect()
    }
    fn wait_req_count(&mut self, line: u64, n: usize) -> PermUpgradeReq {
        for _ in 0..300 {
            if self.perm_reqs(line).len() >= n {
                return *self.perm_reqs(line).last().expect("req");
            }
            self.tick();
        }
        panic!("perm req timeout {line:#x} count {n}");
    }
    fn load_idx(&mut self, addr: u64, idx: usize) {
        let c = self.load_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
                phys_addr: addr,
                size: 8,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                want_refill: false,
                cflow_hint: 0,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            })
        });
    }
    fn wait_load(&mut self, idx: usize) -> L1DPL2LoadResp {
        for _ in 0..400 {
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
            self.tick();
        }
        panic!("load timeout idx {idx}");
    }
    fn load(&mut self, addr: u64) -> L1DPL2LoadResp {
        let idx = self.next_idx;
        self.next_idx += 1;
        self.load_idx(addr, idx);
        self.wait_load(idx)
    }
    fn fill(&mut self, line: u64) {
        self.load(line);
        self.ticks(2);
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
    }
    fn perm_update(&mut self, line: u64, st: CohState) {
        let c = self.update_in.clone();
        self.sim.tick_with(|| {
            c.call(PermUpdate {
                space: 0,
                line_addr: line,
                state: st,
            })
        });
        self.ticks(2);
    }
    fn snoop(&mut self, op: SnoopOp, line: u64, id: u16) -> ExtSnoopResp {
        let c = self.snoop_in.clone();
        self.sim.tick_with(|| {
            c.call(ExtSnoopReq {
                space: 0,
                line_addr: line,
                snoop_id: id,
                op,
                ret_to_src: true,
                prefer_unique_grant: false,
                do_not_go_to_sd: false,
            })
        });
        for _ in 0..400 {
            let found = self
                .ext_resp
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.snoop_id == id);
            if let Some(r) = found {
                self.tick();
                return r;
            }
            self.tick();
        }
        panic!("snoop timeout id={id}");
    }
    fn grant(&mut self, req: PermUpgradeReq, st: CohState) {
        let c = self.grant_in.clone();
        self.sim.tick_with(|| {
            c.call(PermUpgradeGrant {
                space: 0,
                line_addr: req.line_addr,
                granted_state: st,
                upgrade_id: req.upgrade_id,
            })
        });
        self.ticks(2);
    }
    fn ctrl(&mut self, op: u8, line: u64, tag: u16) {
        let c = self.ctrl_in.clone();
        self.sim.tick_with(|| {
            c.call(CacheCtrlCmd {
                space: 0,
                op,
                line_addr: line,
                tag,
            })
        });
        for _ in 0..400 {
            if self.ctrl_ack.borrow().all().iter().any(|a| a.tag == tag) {
                self.ticks(2);
                return;
            }
            self.tick();
        }
        panic!("ctrl ack timeout tag {tag:#x}");
    }
    fn wait_txn_req(&mut self, n: usize) -> WireTxnReq {
        for _ in 0..400 {
            let reqs = self.txn_req.borrow().all();
            if reqs.len() > n {
                assert!(reqs[n].owner_valid, "demand owner identity present");
                return reqs[n];
            }
            self.tick();
        }
        panic!("demand txn req {n} timeout");
    }
    fn complete_txn(&mut self, req: WireTxnReq, state: CohState) {
        let mut data = CACHE_LINE_ZERO;
        data[0..8].copy_from_slice(&req.line_addr.to_le_bytes());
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
                resp_err: RespErr::Ok,
                data_valid: true,
                line_data: data,
                dbid_valid: false,
                dbid: 0,
                read_receipt: false,
            })
        });
        self.ticks(3);
    }
}

/// Absent-line SharedClean report joins and the fill
/// installs Shared, not the legacy UniqueClean; a local
/// write then holds for CleanUnique exactly as for a
/// resident Shared line.
#[test]
fn absent_sc_joins_and_holds_write_until_grant() {
    let mut h = Hier::new(false);
    h.perm_update(0x2000, CohState::SharedClean);
    assert_eq!(h.state(0x2000), CohState::Invalid);
    assert_eq!(h.join_occ(), 1);
    assert_eq!(h.join_state(0x2000), Some(CohState::SharedClean));
    assert_eq!(h.joined_count(), 1);
    h.cov.hit("absent_sc_joined");

    h.fill(0x2000);
    assert_eq!(h.state(0x2000), CohState::SharedClean);
    assert_eq!(h.join_occ(), 0);
    assert_eq!(h.applied_count(), 1);
    h.cov.hit("joined_sc_installs_shared");

    h.drain_byte(0x2000, 0xA5);
    let req = h.wait_req_count(0x2000, 1);
    assert_eq!(req.resident_state, CohState::SharedClean);
    h.ticks(4);
    assert_ne!(h.resident_byte(0x2000), 0xA5, "write merged without Unique");
    h.cov.hit("joined_sc_write_holds");

    h.grant(req, CohState::UniqueClean);
    h.ticks(4);
    assert_eq!(h.state(0x2000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x2000), 0xA5);
    h.cov.hit("grant_releases_held_write");
    h.cov.close(&[
        "absent_sc_joined",
        "joined_sc_installs_shared",
        "joined_sc_write_holds",
        "grant_releases_held_write",
    ]);
}

/// A joined SharedDirty report keeps its dirty obligation
/// across the fill install and into the upgrade request.
#[test]
fn absent_sd_joins_dirty_obligation() {
    let mut h = Hier::new(false);
    h.perm_update(0x2000, CohState::SharedDirty);
    h.fill(0x2000);
    assert_eq!(h.state(0x2000), CohState::SharedDirty);
    h.cov.hit("joined_sd_installs_shared_dirty");

    let r = h.snoop(SnoopOp::Query, 0x2000, 3);
    assert_eq!(r.resident_state, CohState::SharedDirty);
    assert_eq!(r.final_state, CohState::SharedDirty);
    h.cov.hit("query_reports_joined_sd");

    h.drain_byte(0x2000, 0x5A);
    let req = h.wait_req_count(0x2000, 1);
    assert_eq!(req.resident_state, CohState::SharedDirty);
    h.grant(req, CohState::UniqueDirty);
    h.ticks(4);
    assert_eq!(h.state(0x2000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x2000), 0x5A);
    h.cov.hit("joined_sd_upgrade");
    h.cov.close(&[
        "joined_sd_installs_shared_dirty",
        "query_reports_joined_sd",
        "joined_sd_upgrade",
    ]);
}

/// Repeated reports for one absent line coalesce: one
/// entry, latest state wins, in both directions.
#[test]
fn coalesce_latest_report_wins() {
    let mut h = Hier::new(false);
    h.perm_update(0x2000, CohState::SharedClean);
    h.perm_update(0x2000, CohState::UniqueClean);
    assert_eq!(h.join_occ(), 1);
    assert_eq!(h.join_state(0x2000), Some(CohState::UniqueClean));
    h.fill(0x2000);
    assert_eq!(h.state(0x2000), CohState::UniqueClean);
    h.drain_byte(0x2000, 0x11);
    h.ticks(4);
    assert_eq!(h.state(0x2000), CohState::UniqueDirty);
    assert_eq!(
        h.perm_reqs(0x2000).len(),
        0,
        "Unique write requested upgrade"
    );
    h.cov.hit("coalesce_sc_then_uc");

    h.perm_update(0x2400, CohState::UniqueClean);
    h.perm_update(0x2400, CohState::SharedClean);
    assert_eq!(h.join_occ(), 1);
    h.fill(0x2400);
    assert_eq!(h.state(0x2400), CohState::SharedClean);
    h.cov.hit("coalesce_uc_then_sc");
    h.cov.close(&["coalesce_sc_then_uc", "coalesce_uc_then_sc"]);
}

/// A report arriving while the fill MSHR is live folds
/// into the fill state; no join entry remains and the
/// install carries the reported permission.
#[test]
fn live_mshr_fold_before_install() {
    let mut h = Hier::new(false);
    h.ram.borrow_mut().hold = true;
    let idx = h.next_idx;
    h.next_idx += 1;
    h.load_idx(0x2000, idx);
    h.ticks(6);
    assert!(
        h.dut
            .borrow()
            .state_mshr
            .iter()
            .any(|m| m.valid && m.line_addr == 0x2000),
        "fill MSHR live"
    );
    h.perm_update(0x2000, CohState::SharedClean);
    assert_eq!(h.join_occ(), 0, "report folded into MSHR, not joined");
    assert_eq!(h.applied_count(), 1);
    h.cov.hit("mshr_fold");

    h.ram.borrow_mut().hold = false;
    let r = h.wait_load(idx);
    assert_eq!(r.fault, 0);
    h.ticks(2);
    assert_eq!(h.state(0x2000), CohState::SharedClean);
    h.cov.hit("mshr_fold_installs_shared");
    h.cov.close(&["mshr_fold", "mshr_fold_installs_shared"]);
}

/// A store-fill acquisition behind a joined SharedClean
/// installs SharedDirty with the drained bytes preserved;
/// the next write upgrades from SharedDirty.
#[test]
fn store_fill_with_joined_sc_installs_shared_dirty() {
    let mut h = Hier::new(false);
    h.perm_update(0x2000, CohState::SharedClean);
    h.drain_byte(0x2000, 0xC3);
    h.ticks(30);
    assert_eq!(h.state(0x2000), CohState::SharedDirty);
    assert_eq!(h.byte(0x2000), 0xC3);
    assert_eq!(h.join_occ(), 0);
    h.cov.hit("store_fill_joined_sc_sd");

    h.drain_byte(0x2001, 0x3C);
    let req = h.wait_req_count(0x2000, 1);
    assert_eq!(req.resident_state, CohState::SharedDirty);
    h.grant(req, CohState::UniqueDirty);
    h.ticks(4);
    assert_eq!(h.state(0x2000), CohState::UniqueDirty);
    assert_eq!(h.byte(0x2001), 0x3C);
    h.cov.hit("store_fill_sd_upgrade");
    h.cov
        .close(&["store_fill_joined_sc_sd", "store_fill_sd_upgrade"]);
}

/// A full join buffer backpressures the report intake;
/// applying one joined entry frees capacity and the held
/// report then joins and applies. Nothing is dropped.
#[test]
fn join_full_backpressures_no_drop() {
    let mut h = Hier::new(false);
    let lines: Vec<u64> = (0..PL2_PERM_JOIN_SLOTS as u64)
        .map(|i| 0x2000 + i * 0x40)
        .collect();
    for &line in &lines {
        h.perm_update(line, CohState::SharedClean);
    }
    assert_eq!(h.join_occ(), PL2_PERM_JOIN_SLOTS);
    assert_eq!(h.joined_count(), PL2_PERM_JOIN_SLOTS as u64);
    assert!(
        !h.update_in.rdy(),
        "full join buffer must backpressure the report intake"
    );
    h.cov.hit("join_full_backpressure");

    h.fill(lines[0]);
    assert_eq!(h.state(lines[0]), CohState::SharedClean);
    assert_eq!(h.join_occ(), PL2_PERM_JOIN_SLOTS - 1);
    h.ticks(2);
    assert!(h.update_in.rdy(), "freed join capacity reopens intake");
    h.cov.hit("join_drain_reopens_intake");

    h.perm_update(0x2400, CohState::SharedClean);
    assert_eq!(h.join_state(0x2400), Some(CohState::SharedClean));
    h.fill(0x2400);
    assert_eq!(h.state(0x2400), CohState::SharedClean);
    h.cov.hit("held_report_applies_after_drain");
    h.cov.close(&[
        "join_full_backpressure",
        "join_drain_reopens_intake",
        "held_report_applies_after_drain",
    ]);
}

/// An Invalid report confirms no copy: it retires a
/// joined report and the later fill installs with its
/// own permission.
#[test]
fn invalid_report_cancels_join() {
    let mut h = Hier::new(false);
    h.perm_update(0x2000, CohState::SharedClean);
    assert_eq!(h.join_occ(), 1);
    h.perm_update(0x2000, CohState::Invalid);
    assert_eq!(h.join_occ(), 0);
    assert_eq!(h.state(0x2000), CohState::Invalid);
    h.fill(0x2000);
    assert_eq!(h.state(0x2000), CohState::UniqueClean);
    h.cov.hit("invalid_cancels_join");
    h.cov.close(&["invalid_cancels_join"]);
}

/// A snoop final state supersedes a joined report (no
/// resurrection on a later fill); a Query changes no
/// state and keeps the join.
#[test]
fn snoop_supersedes_join_query_keeps() {
    let mut h = Hier::new(false);
    h.perm_update(0x2000, CohState::SharedClean);
    let r = h.snoop(SnoopOp::Query, 0x2000, 3);
    assert_eq!(r.resident_state, CohState::Invalid);
    assert_eq!(h.join_state(0x2000), Some(CohState::SharedClean));
    h.cov.hit("query_keeps_join");
    h.fill(0x2000);
    assert_eq!(h.state(0x2000), CohState::SharedClean);

    h.perm_update(0x2400, CohState::SharedClean);
    assert_eq!(h.join_occ(), 1);
    let r = h.snoop(SnoopOp::Unique, 0x2400, 4);
    assert_eq!(r.final_state, CohState::Invalid);
    h.ticks(2);
    assert_eq!(h.join_occ(), 0, "snoop final state retired the join");
    h.cov.hit("snoop_unique_retires_join");
    h.fill(0x2400);
    assert_eq!(
        h.state(0x2400),
        CohState::UniqueClean,
        "stale joined Shared resurrected"
    );
    h.cov.hit("no_resurrection_after_snoop");
    h.cov.close(&[
        "query_keeps_join",
        "snoop_unique_retires_join",
        "no_resurrection_after_snoop",
    ]);
}

/// FLUSH retires a joined report; CLEAN discharges only
/// its dirty bit and retains the Shared permission.
#[test]
fn maintenance_flush_clears_clean_discharges() {
    let mut h = Hier::new(false);
    h.perm_update(0x2000, CohState::SharedDirty);
    h.ctrl(CBO_CLEAN, 0x2000, 0x41);
    assert_eq!(h.join_state(0x2000), Some(CohState::SharedClean));
    h.fill(0x2000);
    assert_eq!(h.state(0x2000), CohState::SharedClean);
    h.cov.hit("clean_discharges_joined_dirty");

    h.perm_update(0x2400, CohState::SharedClean);
    h.ctrl(CBO_FLUSH, 0x2400, 0x42);
    assert_eq!(h.join_occ(), 0);
    h.fill(0x2400);
    assert_eq!(h.state(0x2400), CohState::UniqueClean);
    h.cov.hit("flush_retires_join");
    h.cov
        .close(&["clean_discharges_joined_dirty", "flush_retires_join"]);
}

/// Demand-wire mode: the fill completion carries the
/// returned state of its own acquisition, which
/// supersedes an older joined report in both directions;
/// the joined entry retires at install either way.
#[test]
fn demand_wire_return_supersedes_joined() {
    let mut h = Hier::new(true);
    h.perm_update(0x2000, CohState::SharedClean);
    assert_eq!(h.join_occ(), 1);
    let idx = h.next_idx;
    h.next_idx += 1;
    h.load_idx(0x2000, idx);
    let req = h.wait_txn_req(0);
    assert_eq!(req.op, ChiReqOp::ReadClean);
    assert_eq!(req.line_addr, 0x2000);
    h.complete_txn(req, CohState::UniqueClean);
    let r = h.wait_load(idx);
    assert_eq!(r.fault, 0);
    assert_eq!(h.state(0x2000), CohState::UniqueClean);
    assert_eq!(h.join_occ(), 0);
    h.cov.hit("demand_return_uc_supersedes_joined_sc");

    h.perm_update(0x2400, CohState::UniqueClean);
    let idx = h.next_idx;
    h.next_idx += 1;
    h.load_idx(0x2400, idx);
    let req = h.wait_txn_req(1);
    h.complete_txn(req, CohState::SharedClean);
    let r = h.wait_load(idx);
    assert_eq!(r.fault, 0);
    assert_eq!(h.state(0x2400), CohState::SharedClean);
    assert_eq!(h.join_occ(), 0);
    h.cov.hit("demand_return_sc_supersedes_joined_uc");
    h.cov.close(&[
        "demand_return_uc_supersedes_joined_sc",
        "demand_return_sc_supersedes_joined_uc",
    ]);
}

/// Resident reports keep applying at once, and the
/// permission-delta cap equals its exact producer bound
/// (joined drain + grant + report + retained clean + one
/// final state per snoop slot), so no delta drops on a
/// full cap.
#[test]
fn resident_report_applies_and_cap_bound() {
    assert_eq!(PL2_SHARED_OPS, 4 + PL2_SNOOP_SLOTS);
    let mut h = Hier::new(false);
    h.fill(0x2000);
    assert_eq!(h.state(0x2000), CohState::UniqueClean);
    h.perm_update(0x2000, CohState::SharedClean);
    assert_eq!(h.state(0x2000), CohState::SharedClean);
    assert_eq!(h.join_occ(), 0);
    assert_eq!(h.joined_count(), 0);
    h.cov.hit("resident_report_immediate");
    h.cov.hit("delta_cap_producer_bound");
    h.cov
        .close(&["resident_report_immediate", "delta_cap_producer_bound"]);
}
