//! UVM-style verification of the SnpPreferUnique wire
//! decision (PL2 spec 5.3): RXSNP presents
//! `prefer_unique_grant=true` (Unique action
//! permitted/preferred, incl. SnpPreferUniqueFwd 0x16) and
//! PL2 makes the final Shared/Unique choice at its decision
//! point -- Unique only with no L1D/ICache presence and no
//! held write/permission upgrade live for the line,
//! otherwise Shared, protecting active local use (incl. an
//! exclusive sequence whose line is L1-resident; LSQ
//! reservation state is not consulted). Wire scenarios drive
//! `ChiSnoopWire` as the peer HN; PL2 scenarios drive the
//! external-snoop seam with grant=true. Expected
//! opcode/Resp values are CHI-E.b literals.

use nova::cl::pl2_cache::{
    bind_pl2_service_sink, ExtSnoopReq, ExtSnoopResp, PL2AckSinkCL, PL2CacheCL, PL2ServiceSinkCL,
    PermUpdate, PermUpgradeGrant, PermUpgradeReq, EXT_SNOOP_RESP_EMPTY,
};
use nova::cl::pl2_chi::{snoop_decision, CohState, SnoopOp, SnoopRespKind};
use nova::cl::pl2_flit::*;
use nova::cl::types::{
    CacheCtrlAck, CacheLineBytes, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq, L1DPL2StoreResp,
    MMUADResp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO, CBO_NONE,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE, PL2_MEM_RESP_EMPTY,
    PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Pending, PendingBatch, Sim};
use std::collections::BTreeSet;

const LOCAL: u16 = 3;
const HOME: u16 = 64;
const FWD: u16 = 9;

// ------------------------------------------------------------ wire level

fn snp_flit(opcode: u8, addr: u64, txn: u16, ret: bool, do_not_go_to_sd: bool) -> [u64; 2] {
    SnpFlit {
        ns: false,
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id: txn,
        opcode,
        addr,
        ret_to_src: ret,
        fwd_node: if opcode == 0x16 { FWD } else { 0 },
        fwd_txn: if opcode == 0x16 { 55 } else { 0 },
        do_not_go_to_sd,
    }
    .encode()
    .unwrap()
}

fn wire_resp(id: u16, data: Option<u8>, fin: CohState, dirty: bool) -> WireSnoopResp {
    WireSnoopResp {
        snoop_id: id,
        data_valid: data.is_some(),
        line_data: [data.unwrap_or(0); 64],
        final_state: fin,
        dirty_transfer: dirty,
    }
}

#[test]
fn wire_prefer_unique_presentation_and_encode() {
    let mut cov = BTreeSet::new();
    let mut w = ChiSnoopWire::new(LOCAL, HOME, 8);
    w.activate().unwrap();

    // SnpPreferUnique (0x15) presents grant=true; a Unique
    // outcome encodes SnpRespData, Resp I+PassDirty.
    let req = w.rx_snp(snp_flit(0x15, 0x2000, 100, true, false)).unwrap();
    assert_eq!(req.op, SnoopOp::PreferUnique);
    assert!(req.prefer_unique_grant, "unique action permitted");
    w.on_snoop_resp(wire_resp(req.snoop_id, Some(0xAB), CohState::Invalid, true))
        .unwrap();
    let b0 = DatFlit::decode(w.pop_tx_dat().expect("beat0")).unwrap();
    assert_eq!(b0.op, ChiDatOp::SnpRespData);
    assert_eq!((b0.tgt_node, b0.txn_id, b0.resp), (HOME, 100, 0b100));
    assert_eq!(b0.data[0] & 0xFF, 0xAB);
    let _b1 = DatFlit::decode(w.pop_tx_dat().expect("beat1")).unwrap();
    assert!(w.pop_tx_rsp().is_none());
    assert_eq!(
        (w.prefer_unique_unique_action, w.prefer_unique_shared_action),
        (1, 0)
    );
    cov.insert("unique_data");

    // RetToSrc=0, clean Unique outcome: data suppressed to
    // SnpResp (Resp I), still a Unique-action outcome.
    let req = w.rx_snp(snp_flit(0x15, 0x2000, 101, false, false)).unwrap();
    assert!(req.prefer_unique_grant);
    w.on_snoop_resp(wire_resp(
        req.snoop_id,
        Some(0x11),
        CohState::Invalid,
        false,
    ))
    .unwrap();
    let r = RspFlit::decode(w.pop_tx_rsp().expect("snp resp")).unwrap();
    assert_eq!((r.op, r.txn_id, r.resp), (ChiRspOp::SnpResp, 101, 0b000));
    assert!(w.pop_tx_dat().is_none());
    assert_eq!(w.data_suppressed, 1);
    assert_eq!(
        (w.prefer_unique_unique_action, w.prefer_unique_shared_action),
        (2, 0)
    );
    cov.insert("unique_suppressed");

    // Shared outcome (PL2 protected local use): retained
    // SharedDirty encodes Resp SD with data.
    let req = w.rx_snp(snp_flit(0x15, 0x2000, 102, true, false)).unwrap();
    w.on_snoop_resp(wire_resp(
        req.snoop_id,
        Some(0x22),
        CohState::SharedDirty,
        false,
    ))
    .unwrap();
    let b0 = DatFlit::decode(w.pop_tx_dat().expect("beat0")).unwrap();
    assert_eq!((b0.op, b0.resp), (ChiDatOp::SnpRespData, 0b011));
    let _b1 = DatFlit::decode(w.pop_tx_dat().expect("beat1")).unwrap();
    assert_eq!(
        (w.prefer_unique_unique_action, w.prefer_unique_shared_action),
        (2, 1)
    );
    cov.insert("shared_retained");

    // DoNotGoToSD + Shared outcome: retained SharedClean,
    // dirty obligation transfers (Resp SC+PassDirty), no
    // suppression owed.
    let req = w.rx_snp(snp_flit(0x15, 0x2000, 103, true, true)).unwrap();
    assert!(req.do_not_go_to_sd);
    w.on_snoop_resp(wire_resp(
        req.snoop_id,
        Some(0x33),
        CohState::SharedClean,
        true,
    ))
    .unwrap();
    let b0 = DatFlit::decode(w.pop_tx_dat().expect("beat0")).unwrap();
    assert_eq!(b0.resp, 0b101, "SC + PassDirty");
    let _b1 = DatFlit::decode(w.pop_tx_dat().expect("beat1")).unwrap();
    assert_eq!(w.sd_suppression_owed, 0);
    assert_eq!(
        (w.prefer_unique_unique_action, w.prefer_unique_shared_action),
        (2, 2)
    );
    cov.insert("shared_do_not_go_to_sd");

    // Absent line: Unique-action form, SnpResp Resp I, no data.
    let req = w.rx_snp(snp_flit(0x15, 0x3000, 104, true, false)).unwrap();
    w.on_snoop_resp(wire_resp(req.snoop_id, None, CohState::Invalid, false))
        .unwrap();
    let r = RspFlit::decode(w.pop_tx_rsp().expect("snp resp")).unwrap();
    assert_eq!((r.op, r.resp), (ChiRspOp::SnpResp, 0b000));
    assert!(w.pop_tx_dat().is_none());
    cov.insert("absent");

    // SnpPreferUniqueFwd (0x16): same grant presentation;
    // forward data rules unchanged (data to the forward
    // target, SnpRespFwded to the home).
    let req = w.rx_snp(snp_flit(0x16, 0x2000, 105, false, false)).unwrap();
    assert_eq!(req.op, SnoopOp::PreferUnique);
    assert!(req.prefer_unique_grant);
    assert!(req.ret_to_src, "forward data obligation presented");
    w.on_snoop_resp(wire_resp(req.snoop_id, Some(0x44), CohState::Invalid, true))
        .unwrap();
    let b0 = DatFlit::decode(w.pop_tx_dat().expect("fwd beat0")).unwrap();
    assert_eq!(b0.op, ChiDatOp::SnpRespDataFwded);
    assert_eq!((b0.tgt_node, b0.txn_id, b0.resp), (FWD, 55, 0b100));
    let _b1 = DatFlit::decode(w.pop_tx_dat().expect("fwd beat1")).unwrap();
    let r = RspFlit::decode(w.pop_tx_rsp().expect("fwded resp")).unwrap();
    assert_eq!(
        (r.op, r.tgt_node, r.txn_id),
        (ChiRspOp::SnpRespFwded, HOME, 105)
    );
    assert_eq!(
        (w.prefer_unique_unique_action, w.prefer_unique_shared_action),
        (4, 2)
    );
    cov.insert("forward_unique");

    for bin in [
        "unique_data",
        "unique_suppressed",
        "shared_retained",
        "shared_do_not_go_to_sd",
        "absent",
        "forward_unique",
    ] {
        assert!(cov.contains(bin), "coverage bin unhit: {bin}");
    }
}

#[test]
fn prefer_unique_decision_table() {
    use CohState::*;
    // Idle PL2-only dirty line, grant: Unique action.
    let (fin, resp, dt, bi, bd, ev) = snoop_decision(
        SnoopOp::PreferUnique,
        UniqueDirty,
        false,
        false,
        true,
        false,
        true,
        false,
    );
    assert_eq!(
        (fin, resp, dt, bi, bd, ev),
        (Invalid, SnoopRespKind::DataToSrc, true, false, false, true)
    );
    // L1D presence protects: Shared action, D copy withdrawn
    // on downgrade, release event for the lost Unique copy.
    let (fin, resp, dt, bi, bd, ev) = snoop_decision(
        SnoopOp::PreferUnique,
        UniqueDirty,
        false,
        true,
        true,
        false,
        true,
        false,
    );
    assert_eq!(
        (fin, resp, dt, bi, bd, ev),
        (
            SharedDirty,
            SnoopRespKind::DataToSrc,
            false,
            false,
            true,
            true
        )
    );
    // ICache presence protects likewise; clean I copy stays.
    let (fin, _, _, bi, bd, _) = snoop_decision(
        SnoopOp::PreferUnique,
        UniqueClean,
        true,
        false,
        true,
        false,
        true,
        false,
    );
    assert_eq!((fin, bi, bd), (SharedClean, false, false));
    // Grant=false forces Shared even when idle.
    let (fin, ..) = snoop_decision(
        SnoopOp::PreferUnique,
        UniqueDirty,
        false,
        false,
        true,
        false,
        false,
        false,
    );
    assert_eq!(fin, SharedDirty);
    // Absent: Unique-action form, Invalid, no data, event.
    let (fin, resp, dt, bi, bd, ev) = snoop_decision(
        SnoopOp::PreferUnique,
        Invalid,
        false,
        false,
        true,
        false,
        true,
        false,
    );
    assert_eq!(
        (fin, resp, dt, bi, bd, ev),
        (Invalid, SnoopRespKind::NoData, false, false, false, true)
    );
    // DoNotGoToSD on the Shared action: SC retained, dirty
    // transfers with the data.
    let (fin, resp, dt, ..) = snoop_decision(
        SnoopOp::PreferUnique,
        UniqueDirty,
        false,
        true,
        true,
        false,
        true,
        true,
    );
    assert_eq!(
        (fin, resp, dt),
        (SharedClean, SnoopRespKind::DataToSrc, true)
    );
    // Forward variant decision: data forwards.
    let (fin, resp, ..) = snoop_decision(
        SnoopOp::PreferUnique,
        UniqueDirty,
        false,
        false,
        false,
        true,
        true,
        false,
    );
    assert_eq!((fin, resp), (Invalid, SnoopRespKind::DataForward));
}

// ------------------------------------------------------------- PL2 seam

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
sink!(
    AdRespSink,
    MMUADResp,
    MMUADResp {
        id: 0,
        success: false,
        fault: 0
    }
);

const RAM_LINES: usize = 256;

#[cl_component]
struct RamCL {
    #[state(default = [CACHE_LINE_ZERO; RAM_LINES])]
    pub mem: [CacheLineBytes; RAM_LINES],
    #[state(default = [PL2_MEM_RESP_EMPTY; 16])]
    st_resp: [PL2MemResp; 16],
    #[state(default = 0)]
    st_len: usize,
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
        let mut j = 0;
        while j < self.st_len {
            if self.pl2_mem_resp.rdy() {
                self.pl2_mem_resp.call(self.st_resp[j]);
                pops = pops.wrapping_add(1);
            }
            j += 1;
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

struct Hier {
    sim: Sim,
    dut: CompHandle<Dut>,
    load_resp: CompHandle<LoadRespSink>,
    ext_resp: CompHandle<ExtSnoopRespSink>,
    perm_req: CompHandle<PermReqSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    snoop_in: Caller<ExtSnoopReq, ()>,
    grant_in: Caller<PermUpgradeGrant, ()>,
    update_in: Caller<PermUpdate, ()>,
    next_idx: usize,
}

impl Hier {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(11);
        let dut = sim.add_named("pl2", Dut::construct());
        let ram = sim.add_named("ram", RamCL::construct());
        let svc = sim.add_named("svc", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc);
        let ack_sink = sim.add_named("ack_sink", PL2AckSinkCL::construct());
        // Manual permission grant from the testbench adapter.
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
        let ad_resp = sim.add_named("ad_resp", AdRespSink::construct());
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
            bind(&mut d.cache_ctrl_ack, &ctrl_ack, CtrlAckSink::recv_ref());
            bind(
                &mut d.ext_snoop_resp,
                &ext_resp,
                ExtSnoopRespSink::recv_ref(),
            );
            bind(&mut d.perm_upgrade_req, &perm_req, PermReqSink::recv_ref());
            bind(&mut d.mmu_pl2_ad_resp, &ad_resp, AdRespSink::recv_ref());
        }
        bind(
            &mut ram.borrow_mut().pl2_mem_resp,
            &dut,
            Dut::pl2_mem_resp_ref(),
        );
        macro_rules! ext {
            ($ty:ty, $handle:expr, $callee:expr) => {{
                let mut caller = Caller::<$ty, ()>::unbound();
                bind(&mut caller, $handle, $callee);
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(L1DPL2LoadReq, &dut, Dut::l1d_pl2_load_req_ref());
        let store_in = ext!(L1DPL2StoreReq, &dut, Dut::l1d_pl2_store_req_ref());
        let snoop_in = ext!(ExtSnoopReq, &dut, Dut::ext_snoop_req_ref());
        let grant_in = ext!(PermUpgradeGrant, &dut, Dut::perm_upgrade_grant_ref());
        let update_in = ext!(PermUpdate, &dut, Dut::perm_update_req_ref());
        sim.elaborate().expect("elaborate");
        Hier {
            sim,
            dut,
            load_resp,
            ext_resp,
            perm_req,
            load_in,
            store_in,
            snoop_in,
            grant_in,
            update_in,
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
    fn pres_d(&self, line: u64) -> bool {
        let d = self.dut.borrow();
        let index = ((line >> 6) as usize) & 7;
        let tag = line >> 9;
        (0..2).any(|w| {
            d.peek_way_valid(index, w) && d.peek_way_tag(index, w) == tag && d.peek_way_pres_d(index, w)
        })
    }
    fn counters(&self) -> (u64, u64) {
        let d = self.dut.borrow();
        (
            d.state_prefer_unique_unique_action.get(),
            d.state_prefer_unique_shared_action.get(),
        )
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
        for _ in 0..200 {
            if self.perm_reqs(line).len() >= n {
                return *self.perm_reqs(line).last().unwrap();
            }
            self.tick();
        }
        panic!("perm req timeout {line:#x} count {n}");
    }
    fn fill(&mut self, line: u64) {
        let idx = self.next_idx;
        self.next_idx += 1;
        let c = self.load_in.clone();
        self.sim.tick_with(|| {
            c.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
                phys_addr: line,
                size: 8,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                // Refill push presents the L1D copy (pres_d).
                want_refill: true,
                cflow_hint: 0,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            })
        });
        for _ in 0..300 {
            if self.load_resp.borrow().all().iter().any(|r| r.idx == idx) {
                self.ticks(2);
                return;
            }
            self.tick();
        }
        panic!("load timeout idx {idx}");
    }
    fn drain_byte(&mut self, addr: u64, val: u8) {
        let c = self.store_in.clone();
        let mut line_data = CACHE_LINE_ZERO;
        line_data[(addr & 63) as usize] = val;
        self.sim.tick_with(|| {
            c.call(L1DPL2StoreReq {
                space: 0,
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
    }
    fn snoop_full(
        &mut self,
        op: SnoopOp,
        line: u64,
        id: u16,
        prefer_unique_grant: bool,
        do_not_go_to_sd: bool,
        ret_to_src: bool,
    ) -> ExtSnoopResp {
        let c = self.snoop_in.clone();
        self.sim.tick_with(|| {
            c.call(ExtSnoopReq {
                space: 0,
                line_addr: line,
                snoop_id: id,
                op,
                ret_to_src,
                prefer_unique_grant,
                do_not_go_to_sd,
            })
        });
        for _ in 0..300 {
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
    /// PreferUnique as the wire presents it: grant=true.
    fn prefer_unique(&mut self, line: u64, id: u16) -> ExtSnoopResp {
        self.snoop_full(SnoopOp::PreferUnique, line, id, true, false, true)
    }
}

#[test]
fn pl2_idle_line_unique_action() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.drain_byte(0x1000, 0xA5);
    h.ticks(3);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
    assert!(h.pres_d(0x1000), "fill leaves an L1D copy present");
    // Downgrade withdraws the L1D copy: PL2-only resident.
    let r = h.snoop_full(SnoopOp::Shared, 0x1000, 1, false, false, true);
    assert_eq!(r.final_state, CohState::SharedDirty);
    h.ticks(2);
    assert!(!h.pres_d(0x1000), "back-invalidation cleared presence");

    // Idle PL2-only line + grant: Unique action.
    let r = h.prefer_unique(0x1000, 2);
    assert_eq!(r.resident_state, CohState::SharedDirty);
    assert_eq!(r.final_state, CohState::Invalid);
    assert!(r.final_invalid && r.data_valid && r.dirty_transfer);
    assert_eq!(r.line_data[0], 0xA5);
    assert_eq!(h.state(0x1000), CohState::Invalid);
    assert_eq!(h.counters(), (1, 0));
}

#[test]
fn pl2_l1_present_shared_action() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.drain_byte(0x1000, 0xA5);
    h.ticks(3);
    assert!(h.pres_d(0x1000));

    // L1-resident (exclusive-sequence protection): grant=true
    // still takes the Shared action, line retained.
    let r = h.prefer_unique(0x1000, 1);
    assert_eq!(r.final_state, CohState::SharedDirty);
    assert!(!r.final_invalid && r.data_valid && !r.dirty_transfer);
    assert_eq!(r.line_data[0], 0xA5);
    assert_eq!(h.state(0x1000), CohState::SharedDirty);
    assert_eq!(h.counters(), (0, 1));

    // Retained copy stays usable: a write upgrades and merges.
    h.drain_byte(0x1001, 0x5A);
    let req = h.wait_req_count(0x1000, 1);
    h.grant(req, CohState::UniqueDirty);
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
}

#[test]
fn pl2_held_write_upgrade_shared_action() {
    let mut h = Hier::new();
    h.fill(0x1000);
    h.perm_update(0x1000, CohState::SharedClean);
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    // Held write behind a live CleanUnique upgrade.
    h.drain_byte(0x1002, 0xC3);
    let req = h.wait_req_count(0x1000, 1);
    h.ticks(2);

    // Held write/upgrade live: Shared action, held bytes
    // excluded from snoop data, copy retained.
    let r = h.prefer_unique(0x1000, 1);
    assert_eq!(r.resident_state, CohState::SharedClean);
    assert_eq!(r.final_state, CohState::SharedClean);
    assert!(!r.final_invalid && !r.data_valid);
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    assert_eq!(h.counters(), (0, 1));

    // The upgrade still completes and the held write merges.
    h.grant(req, CohState::UniqueClean);
    h.ticks(4);
    assert_eq!(h.state(0x1000), CohState::UniqueDirty);
}

#[test]
fn pl2_absent_and_grant_false_and_do_not_go_to_sd() {
    let mut h = Hier::new();
    // Absent line: Unique-action form, Invalid, no data.
    let r = h.prefer_unique(0x4000, 1);
    assert_eq!(r.resident_state, CohState::Invalid);
    assert_eq!(r.final_state, CohState::Invalid);
    assert!(r.final_invalid && !r.data_valid && !r.dirty_transfer);
    assert_eq!(h.counters(), (1, 0));

    // DoNotGoToSD on the presence-forced Shared action:
    // SharedClean retained, dirty transfers with the data.
    h.fill(0x1000);
    h.drain_byte(0x1000, 0xA5);
    h.ticks(3);
    assert!(h.pres_d(0x1000));
    let r = h.snoop_full(SnoopOp::PreferUnique, 0x1000, 2, true, true, true);
    assert_eq!(r.final_state, CohState::SharedClean);
    assert!(r.dirty_transfer && r.data_valid);
    assert_eq!(r.line_data[0], 0xA5);
    assert_eq!(h.state(0x1000), CohState::SharedClean);
    assert_eq!(h.counters(), (1, 1));

    // Grant=false forces Shared even on an idle PL2-only line.
    h.fill(0x2000);
    h.drain_byte(0x2000, 0x3C);
    h.ticks(3);
    let r = h.snoop_full(SnoopOp::Shared, 0x2000, 3, false, false, true);
    assert_eq!(r.final_state, CohState::SharedDirty);
    h.ticks(2);
    assert!(!h.pres_d(0x2000));
    let r = h.snoop_full(SnoopOp::PreferUnique, 0x2000, 4, false, false, true);
    assert_eq!(r.final_state, CohState::SharedDirty);
    assert_eq!(h.state(0x2000), CohState::SharedDirty);
    assert_eq!(h.counters(), (1, 2));
}
