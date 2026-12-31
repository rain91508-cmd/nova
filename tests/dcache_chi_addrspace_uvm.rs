//! UVM-style verification of CHI address-space identity
//! (PL2 spec 0/1.5/2.1/5: the line key is the aligned PA
//! plus the CHI address space, the space participates in
//! tag equality, and the platform address map names the
//! space of each range).
//!
//! The space is the CHI-E.b NS bit: 0 Secure, 1 Non-secure.
//! Directed scenarios at three levels, coverage sampled
//! from monitor-observed transfers only:
//! - flit/wire: NS round-trips on REQ/SNP, a space-1 TXREQ
//!   carries NS=1, the same PA in both spaces is not a
//!   duplicate transaction, an NS=1 RXSNP presents space 1,
//!   and a DVM flit with NS set refuses;
//! - hierarchy: L1D+PL2 over a backing store keyed by
//!   (space, PA) hold the same PA in both spaces at once,
//!   each load hits its own copy, a store/drain in one
//!   space never touches the other, refills and copybacks
//!   carry their space, and a snoop in one space departs
//!   only that space's copy;
//! - endpoint map: a range mapped in space 1 classifies
//!   only space-1 accesses.

use nova::cl::cache_ctrl::CacheCtrlCL;
use nova::cl::l1dcache::L1DCacheCL;
use nova::cl::pl2_cache::{
    bind_pl2_service_sink_residual, AsyncFault, ExtSnoopReq, ExtSnoopResp, IcPrefetchPush,
    PL2AckSinkCL, PL2CacheCL, PL2ServiceSinkCL, PrefetchFeedback, EXT_SNOOP_RESP_EMPTY,
    IC_PREFETCH_PUSH_EMPTY,
};
use nova::cl::pl2_chi::{ChiReqOp, CohState, SnoopOp};
use nova::cl::pl2_flit::*;
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, ICacheMemResp, IcInvReq, LoadDCacheResp,
    LoadToDCacheReq, MMUADResp, MMUPL2Resp, PL2MemReq, PL2MemResp, PL2RefillPush,
    PairedLoadResp, PairedLoadStatus, ReleaseAck, ReleaseEvent, SnoopInvAck, SnoopInvReq,
    StoreDCacheResp, StoreToDCacheReq, CACHE_LINE_ZERO, CBO_FLUSH, CBO_NONE,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, ICACHE_MEM_RESP_EMPTY, IC_INV_REQ_EMPTY,
    MEM_TYPE_CACHEABLE,
    PL2_MEM_REQ_EMPTY, PL2_MEM_RESP_EMPTY, PL2_REFILL_PUSH_EMPTY, RELEASE_EVENT_EMPTY,
    RELEASE_ID_NONE, SNOOP_INV_ACK_EMPTY, SNOOP_INV_REQ_EMPTY,
};
use ratchet::{
    bind, cl_component, cl_impl, Caller, CompHandle, Pending, PendingBatch, Sim, TapReceiver,
};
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

const LOCAL: u16 = 3;
const HOME: u16 = 64;

fn up(cap: u8) -> ChiSnoopWire {
    let mut w = ChiSnoopWire::new(LOCAL, HOME, cap);
    w.activate().unwrap();
    w
}

fn txn(space: u8, op: ChiReqOp, addr: u64) -> WireTxnReq {
    WireTxnReq {
        space,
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

#[test]
fn flit_ns_roundtrip_and_dvm_refusal() {
    let mut cov = Cov(BTreeSet::new());
    // REQ: NS set survives encode/decode; default clear.
    let f = ReqFlit {
        ns: true,
        qos: 0,
        tgt_node: HOME,
        src_node: LOCAL,
        txn_id: 7,
        return_node: 0,
        return_txn: 0,
        opcode: ChiReqOp::ReadUnique.opcode(),
        addr: 0x4000,
        size: 6,
        order: 0,
        mem_attr: 0,
        allow_retry: false,
        pcrd_type: 0,
        exp_comp_ack: false,
        excl: false,
    };
    let d = ReqFlit::decode(f.encode().unwrap()).unwrap();
    assert!(d.ns && d.addr == 0x4000 && d.txn_id == 7);
    cov.hit("req_ns_roundtrip");
    let f0 = ReqFlit { ns: false, ..f };
    assert!(!ReqFlit::decode(f0.encode().unwrap()).unwrap().ns);
    cov.hit("req_ns_default_clear");

    // SNP: NS set survives; the two encodings differ.
    let s = SnpFlit {
        ns: true,
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id: 9,
        opcode: SnoopOp::Unique.opcode(false).unwrap(),
        addr: 0x4000,
        ret_to_src: true,
        fwd_node: 0,
        fwd_txn: 0,
        do_not_go_to_sd: false,
    };
    let sd = SnpFlit::decode(s.encode().unwrap()).unwrap();
    assert!(sd.ns && sd.addr == 0x4000);
    let s0 = SnpFlit { ns: false, ..s };
    assert_ne!(s.encode().unwrap(), s0.encode().unwrap());
    cov.hit("snp_ns_roundtrip");

    // DVM carries no address space in this profile: NS set
    // is a reserved-field refusal, never a widened op.
    let mut dvm = SnpFlit::dvm(0, LOCAL, HOME, 11, 0, 0, 1, 0x4000).unwrap();
    assert!(dvm.dvm_payload().is_some());
    dvm.ns = true;
    assert!(dvm.dvm_payload().is_none(), "NS DVM must refuse");
    cov.hit("dvm_ns_refused");

    cov.close(&[
        "req_ns_roundtrip",
        "req_ns_default_clear",
        "snp_ns_roundtrip",
        "dvm_ns_refused",
    ]);
}

#[test]
fn wire_space_carriage_and_duplicate_rule() {
    let mut cov = Cov(BTreeSet::new());
    let mut w = up(8);
    w.grant_tx_req_credit(8);

    // Same PA, both spaces, live at once: not duplicates,
    // and each TXREQ carries its own NS.
    let id0 = w
        .issue_txn(txn(0, ChiReqOp::ReadUnique, 0x4000))
        .expect("space-0 issue");
    let id1 = w
        .issue_txn(txn(1, ChiReqOp::ReadUnique, 0x4000))
        .expect("space-1 same PA is a distinct line");
    assert_ne!(id0, id1);
    cov.hit("same_pa_both_spaces_live");
    let f0 = ReqFlit::decode(w.pop_tx_req().expect("txreq0")).unwrap();
    let f1 = ReqFlit::decode(w.pop_tx_req().expect("txreq1")).unwrap();
    assert!(!f0.ns && f0.addr == 0x4000);
    assert!(f1.ns && f1.addr == 0x4000, "space-1 TXREQ carries NS=1");
    cov.hit("txreq_ns_carried");

    // A second live request for the same (space, PA) is
    // still a duplicate.
    assert_eq!(
        w.issue_txn(txn(1, ChiReqOp::ReadClean, 0x4000)),
        Err(WireError::DuplicateTxn)
    );
    cov.hit("same_space_duplicate_refused");

    // A space above the NS width refuses, never truncates.
    assert_eq!(
        w.issue_txn(txn(2, ChiReqOp::ReadClean, 0x8000)),
        Err(WireError::BadFlit)
    );
    cov.hit("space_above_ns_refused");

    // RXSNP with NS=1 presents space 1 to the hierarchy.
    let snp = SnpFlit {
        ns: true,
        qos: 0,
        tgt_node: LOCAL,
        src_node: HOME,
        txn_id: 21,
        opcode: SnoopOp::Unique.opcode(false).unwrap(),
        addr: 0x4000,
        ret_to_src: true,
        fwd_node: 0,
        fwd_txn: 0,
        do_not_go_to_sd: false,
    };
    let req = w.rx_snp(snp.encode().unwrap()).unwrap();
    assert_eq!(req.space, 1);
    assert_eq!(req.line_addr, 0x4000);
    cov.hit("rxsnp_ns_presented");
    w.on_snoop_resp(WireSnoopResp {
        snoop_id: req.snoop_id,
        data_valid: false,
        line_data: [0; 64],
        final_state: CohState::Invalid,
        dirty_transfer: false,
    })
    .unwrap();

    cov.close(&[
        "same_pa_both_spaces_live",
        "txreq_ns_carried",
        "same_space_duplicate_refused",
        "space_above_ns_refused",
        "rxsnp_ns_presented",
    ]);
}

#[test]
fn endpoint_map_space_classifies() {
    let mut cov = Cov(BTreeSet::new());
    let mut map = EndpointMap::<16>::default();
    // One NC range mapped in the Non-secure space only.
    let range = EndpointRange {
        base: 0x10_0000,
        limit: 0x11_0000,
        space: 1,
        home_node: HOME,
        order_domain: 5,
        max_width: 8,
        snoopable: false,
        excl_supported: false,
        force_endpoint_order: false,
    };
    map.add(range).expect("space-1 range installs");
    let hit1 = map.lookup(1, 0x10_0040, 8, 1, false, 0).unwrap();
    assert!(hit1.range.is_some(), "space-1 access classifies mapped");
    let hit0 = map.lookup(0, 0x10_0040, 8, 1, false, 0).unwrap();
    assert!(hit0.range.is_none(), "space-0 same PA stays on fallback seam");
    assert_ne!(hit1.endpoint_key, hit0.endpoint_key);
    cov.hit("endpoint_space_scoped");
    // A range above the NS width refuses at install.
    let bad = EndpointRange { space: 2, ..range };
    assert!(map.add(bad).is_err());
    cov.hit("endpoint_space_above_ns_refused");
    cov.close(&["endpoint_space_scoped", "endpoint_space_above_ns_refused"]);
}

// ---- hierarchy: L1D + PL2 over a (space, PA)-keyed store ----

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
        retry: false,
    }
);
sink!(
    StoreRespSink,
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
sink!(CtrlAckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });
sink!(
    MmuRespSink,
    MMUPL2Resp,
    MMUPL2Resp {
        id: 0,
        data: 0,
        fault: 0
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
sink!(IcPfSink, IcPrefetchPush, IC_PREFETCH_PUSH_EMPTY);
sink!(
    FeedbackSink,
    PrefetchFeedback,
    PrefetchFeedback {
        source_id: 0,
        event: 0
    }
);
sink!(
    AsyncFaultSink,
    AsyncFault,
    AsyncFault {
        space: 0,
        kind: 0,
        line_addr: 0,
        hart: 0,
        priv_mode: 0
    }
);
sink!(ExtRespSink, ExtSnoopResp, EXT_SNOOP_RESP_EMPTY);
sink!(IcInvSink, IcInvReq, IC_INV_REQ_EMPTY);
sink!(IcMemSink, ICacheMemResp, ICACHE_MEM_RESP_EMPTY);

const RAM_LINES: usize = 1024;

/// Backing store keyed by (space, PA): the same PA in the
/// two spaces is two different lines of memory, and every
/// request is logged so copyback space is scoreboarded.
#[cl_component]
struct RamCL {
    #[state(default = [[CACHE_LINE_ZERO; RAM_LINES]; 2])]
    pub mem: [[CacheLineBytes; RAM_LINES]; 2],
    #[state(default = [PL2_MEM_RESP_EMPTY; 16])]
    st_resp: [PL2MemResp; 16],
    #[state(default = 0)]
    st_len: usize,
    #[state(default = [PL2_MEM_REQ_EMPTY; 64])]
    pub req_log: [PL2MemReq; 64],
    #[state(default = 0)]
    pub req_len: usize,
    #[pending]
    q: PendingBatch<PL2MemReq, 16>,
    #[pending]
    next_pop: Pending<usize>,
    #[caller]
    pub pl2_mem_resp: Caller<PL2MemResp, ()>,
}
impl RamCL {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn write_u64(&mut self, space: u8, paddr: u64, v: u64) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        self.mem[space as usize][line][off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn read_u64(&self, space: u8, paddr: u64) -> u64 {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        u64::from_le_bytes(
            self.mem[space as usize][line][off..off + 8]
                .try_into()
                .unwrap(),
        )
    }
    fn reqs(&self) -> Vec<PL2MemReq> {
        self.req_log[..self.req_len].to_vec()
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
            if self.req_len < 64 {
                self.req_log[self.req_len] = req;
                self.req_len += 1;
            }
            let line_idx = ((req.paddr >> 6) as usize) % RAM_LINES;
            let sp = (req.space & 1) as usize;
            if req.is_write {
                let off = (req.paddr & 63) as usize;
                let sz = (req.size as usize).min(64 - off);
                let mut bi = 0;
                while bi < sz {
                    self.mem[sp][line_idx][off + bi] = req.data[bi];
                    bi += 1;
                }
            }
            if self.st_len < 16 {
                self.st_resp[self.st_len] = PL2MemResp {
                    id: req.id,
                    data: if req.is_write {
                        CACHE_LINE_ZERO
                    } else {
                        self.mem[sp][line_idx]
                    },
                    error: false,
                    exok: false,
                };
                self.st_len = self.st_len.wrapping_add(1);
            }
        }
    }
}

/// Release consumer returning acceptance (PL2 spec 5.4).
#[cl_component]
struct ReleaseSinkCL {
    #[state(default = [RELEASE_EVENT_EMPTY; 64])]
    pub items: [ReleaseEvent; 64],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    q: PendingBatch<ReleaseEvent, 64>,
    #[pending]
    pending_ack: Pending<ReleaseAck>,
    #[state(default = None)]
    ack_hold: Option<ReleaseAck>,
    #[pending]
    next_pop: Pending<bool>,
    #[caller]
    pub release_ack_out: Caller<ReleaseAck, ()>,
}
impl ReleaseSinkCL {
    fn construct() -> Self {
        Self::cl_new()
    }
    fn all(&self) -> Vec<ReleaseEvent> {
        let mut out = self.items[..self.len].to_vec();
        out.extend_from_slice(self.q.as_slice());
        out
    }
}
#[cl_impl]
impl ReleaseSinkCL {
    #[callee(rdy = !self.pending_ack.valid() && self.ack_hold.is_none())]
    pub fn recv(&mut self, ev: ReleaseEvent) {
        self.q.push(ev);
        if ev.snoop_id != RELEASE_ID_NONE {
            self.pending_ack.set(ReleaseAck {
                snoop_id: ev.snoop_id,
            });
        }
    }
    #[once]
    pub fn up_ack(&mut self) {
        if let Some(ack) = self.ack_hold {
            if self.release_ack_out.rdy() {
                self.release_ack_out.call(ack);
                self.next_pop.set(true);
            }
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        for ev in self.q.drain() {
            if self.len < 64 {
                self.items[self.len] = ev;
                self.len += 1;
            }
        }
        if let Some(pop) = self.next_pop.try_consume() {
            if pop {
                self.ack_hold = None;
            }
        }
        if self.ack_hold.is_none() {
            if let Some(ack) = self.pending_ack.try_consume() {
                self.ack_hold = Some(ack);
            }
        }
    }
}

macro_rules! relay {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 8])]
            st: [$ty; 8],
            #[state(default = 0)]
            head: usize,
            #[state(default = 0)]
            count: usize,
            #[pending]
            q: PendingBatch<$ty, 8>,
            #[pending]
            next_pop: Pending<usize>,
            #[caller]
            pub out: Caller<$ty, ()>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
        }
        #[cl_impl]
        impl $name {
            #[callee(rdy = self.count + self.q.len() < 8)]
            pub fn recv(&mut self, m: $ty) {
                self.q.push(m);
            }
            #[once]
            pub fn up_forward(&mut self) {
                let mut pops = 0usize;
                while pops < self.count && self.out.rdy() {
                    let idx = self.head.wrapping_add(pops) % 8;
                    self.out.call(self.st[idx]);
                    pops = pops.wrapping_add(1);
                }
                self.next_pop.set(pops);
            }
            #[commit]
            pub fn commit(&mut self) {
                if let Some(pops) = self.next_pop.try_consume() {
                    if pops > 0 {
                        self.head = self.head.wrapping_add(pops) % 8;
                        self.count = self.count.wrapping_sub(pops);
                    }
                }
                for m in self.q.drain() {
                    if self.count < 8 {
                        let tail = self.head.wrapping_add(self.count) % 8;
                        self.st[tail] = m;
                        self.count = self.count.wrapping_add(1);
                    }
                }
            }
        }
    };
}
relay!(
    LoadRespRelay,
    nova::cl::types::L1DPL2LoadResp,
    nova::cl::types::L1DPL2LoadResp {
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
relay!(
    StoreRespRelay,
    nova::cl::types::L1DPL2StoreResp,
    nova::cl::types::L1DPL2StoreResp {
        tid: 0,
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false
    }
);
relay!(RefillRelay, PL2RefillPush, PL2_REFILL_PUSH_EMPTY);
relay!(SnoopReqRelay, SnoopInvReq, SNOOP_INV_REQ_EMPTY);
relay!(SnoopAckRelay, SnoopInvAck, SNOOP_INV_ACK_EMPTY);

type L1dT = L1DCacheCL<4, 2, 2, 8, 4, 2>;
type Pl2T = PL2CacheCL<8, 2, 16, 8, 4, 4, 8, 2, 10, 32, 2, 4, 1, 1, 1>;
type CcT = CacheCtrlCL<8, 64>;

struct Hier {
    sim: Sim,
    l1d: CompHandle<L1dT>,
    pl2: CompHandle<Pl2T>,
    ram: CompHandle<RamCL>,
    load_resp: CompHandle<LoadRespSink>,
    ctrl_ack: CompHandle<CtrlAckSink>,
    release_sink: CompHandle<ReleaseSinkCL>,
    ext_resp_sink: CompHandle<ExtRespSink>,
    load_in: Caller<LoadToDCacheReq, ()>,
    store_in: Caller<StoreToDCacheReq, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    ext_in: Caller<ExtSnoopReq, ()>,
    snoop_req_tap: TapReceiver<SnoopInvReq, ()>,
    refill_tap: TapReceiver<PL2RefillPush, ()>,
    snoop_req_log: Vec<SnoopInvReq>,
    refill_log: Vec<PL2RefillPush>,
}

impl Hier {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(42);
        let l1d = sim.add_named("l1d", L1dT::construct());
        let pl2 = sim.add_named("pl2", Pl2T::construct());
        let cache_ctrl = sim.add_named("cctrl", CcT::construct());
        let mut ram_init = RamCL::construct();
        // Same PA, different backing data per space.
        ram_init.write_u64(0, 0x4000, 0xA0);
        ram_init.write_u64(1, 0x4000, 0xB0);
        ram_init.write_u64(0, 0x8000, 0xC0);
        let ram = sim.add_named("ram", ram_init);
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let paired_status = sim.add_named("paired_status", PairedStatusSink::construct());
        let paired_resp = sim.add_named("paired_resp", PairedRespSink::construct());
        let ctrl_ack = sim.add_named("ctrl_ack", CtrlAckSink::construct());
        let mmu_resp = sim.add_named("mmu_resp", MmuRespSink::construct());
        let ad_resp = sim.add_named("ad_resp", AdRespSink::construct());
        let ic_pf = sim.add_named("ic_pf", IcPfSink::construct());
        let feedback = sim.add_named("feedback", FeedbackSink::construct());
        let async_fault = sim.add_named("async_fault", AsyncFaultSink::construct());
        let release_sink = sim.add_named("release_sink", ReleaseSinkCL::construct());
        let ext_resp_sink = sim.add_named("ext_resp_sink", ExtRespSink::construct());
        let ic_inv_sink = sim.add_named("ic_inv_sink", IcInvSink::construct());
        let ic_mem_sink = sim.add_named("ic_mem_sink", IcMemSink::construct());
        let svc_sink = sim.add_named("svc_sink", PL2ServiceSinkCL::construct());
        let load_resp_relay = sim.add_named("load_resp_relay", LoadRespRelay::construct());
        let store_resp_relay = sim.add_named("store_resp_relay", StoreRespRelay::construct());
        let refill_relay = sim.add_named("refill_relay", RefillRelay::construct());
        let snoop_req_relay = sim.add_named("snoop_req_relay", SnoopReqRelay::construct());
        let snoop_ack_relay = sim.add_named("snoop_ack_relay", SnoopAckRelay::construct());
        bind(
            &mut load_resp_relay.borrow_mut().out,
            &l1d,
            L1dT::l1d_pl2_load_resp_ref(),
        );
        bind(
            &mut store_resp_relay.borrow_mut().out,
            &l1d,
            L1dT::l1d_pl2_store_resp_ref(),
        );
        bind(
            &mut refill_relay.borrow_mut().out,
            &l1d,
            L1dT::pl2_refill_push_ref(),
        );
        bind(
            &mut snoop_req_relay.borrow_mut().out,
            &l1d,
            L1dT::snoop_inv_req_ref(),
        );
        bind(
            &mut snoop_ack_relay.borrow_mut().out,
            &pl2,
            Pl2T::snoop_inv_ack_ref(),
        );
        let ack_sink = sim.add_named("ack_sink", PL2AckSinkCL::construct());
        bind_pl2_service_sink_residual(&pl2, &svc_sink, &ack_sink);
        {
            let mut d = l1d.borrow_mut();
            bind(
                &mut d.lsq_dcache_load_resp,
                &load_resp,
                LoadRespSink::recv_ref(),
            );
            bind(
                &mut d.lsq_dcache_store_resp,
                &store_resp,
                StoreRespSink::recv_ref(),
            );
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
            bind(&mut d.evict_notify, &cache_ctrl, CcT::evict_notify_ref());
            bind(
                &mut d.cache_ctrl_ack,
                &cache_ctrl,
                CcT::cache_ctrl_ack_l1d_ref(),
            );
            bind(&mut d.l1d_pl2_load_req, &pl2, Pl2T::l1d_pl2_load_req_ref());
            bind(
                &mut d.l1d_pl2_store_req,
                &pl2,
                Pl2T::l1d_pl2_store_req_ref(),
            );
            bind(
                &mut d.snoop_inv_ack,
                &snoop_ack_relay,
                SnoopAckRelay::recv_ref(),
            );
            bind(&mut d.pl2_lookup, &pl2, Pl2T::pl2_lookup_ref());
            bind(&mut d.pl2_resolve, &pl2, Pl2T::pl2_resolve_ref());
        }
        {
            let mut l2 = pl2.borrow_mut();
            bind(
                &mut l2.l1d_pl2_load_resp,
                &load_resp_relay,
                LoadRespRelay::recv_ref(),
            );
            bind(
                &mut l2.l1d_pl2_store_resp,
                &store_resp_relay,
                StoreRespRelay::recv_ref(),
            );
            bind(
                &mut l2.pl2_refill_push,
                &refill_relay,
                RefillRelay::recv_ref(),
            );
            bind(&mut l2.pl2_mem_req, &ram, RamCL::pl2_mem_req_ref());
            bind(
                &mut l2.chi_txn_req,
                &svc_sink,
                PL2ServiceSinkCL::chi_txn_req_in_ref(),
            );
            bind(
                &mut l2.cache_ctrl_ack,
                &cache_ctrl,
                CcT::cache_ctrl_ack_pl2_ref(),
            );
            bind(&mut l2.mmu_pl2_resp, &mmu_resp, MmuRespSink::recv_ref());
            bind(&mut l2.mmu_pl2_ad_resp, &ad_resp, AdRespSink::recv_ref());
            bind(&mut l2.ic_prefetch_push, &ic_pf, IcPfSink::recv_ref());
            bind(&mut l2.ipf_feedback, &feedback, FeedbackSink::recv_ref());
            bind(&mut l2.dpf_feedback, &feedback, FeedbackSink::recv_ref());
            bind(
                &mut l2.async_fault,
                &async_fault,
                AsyncFaultSink::recv_ref(),
            );
            bind(
                &mut l2.snoop_inv_req,
                &snoop_req_relay,
                SnoopReqRelay::recv_ref(),
            );
            bind(&mut l2.ic_inv_req, &ic_inv_sink, IcInvSink::recv_ref());
            bind(&mut l2.ic_mem_resp, &ic_mem_sink, IcMemSink::recv_ref());
            bind(&mut l2.release_event, &cache_ctrl, CcT::release_event_ref());
            bind(
                &mut l2.ext_snoop_resp,
                &ext_resp_sink,
                ExtRespSink::recv_ref(),
            );
            bind(
                &mut l2.l1d_undrained_probe,
                &l1d,
                L1dT::undrained_probe_ref(),
            );
            bind(
                &mut l2.bridge_undrained_probe,
                &svc_sink,
                PL2ServiceSinkCL::undrained_probe_in_ref(),
            );
        }
        bind(
            &mut ram.borrow_mut().pl2_mem_resp,
            &pl2,
            Pl2T::pl2_mem_resp_ref(),
        );
        {
            let mut cc = cache_ctrl.borrow_mut();
            bind(&mut cc.release, &release_sink, ReleaseSinkCL::recv_ref());
            bind(&mut cc.cache_ctrl_cmd_l1d, &l1d, L1dT::cache_ctrl_cmd_ref());
            bind(&mut cc.cache_ctrl_cmd_pl2, &pl2, Pl2T::cache_ctrl_cmd_ref());
            bind(&mut cc.cache_ctrl_ack, &ctrl_ack, CtrlAckSink::recv_ref());
            bind(&mut cc.release_ack_out, &pl2, Pl2T::release_ack_ref());
        }
        bind(
            &mut release_sink.borrow_mut().release_ack_out,
            &cache_ctrl,
            CcT::release_ack_in_ref(),
        );
        let snoop_req_tap = sim.tap(&pl2.borrow().snoop_inv_req.clone(), "snoop_req");
        let refill_tap = sim.tap(&pl2.borrow().pl2_refill_push.clone(), "refill");
        macro_rules! ext {
            ($ty:ty, $handle:expr, $callee:expr) => {{
                let mut caller = Caller::<$ty, ()>::unbound();
                bind(&mut caller, $handle, $callee);
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(LoadToDCacheReq, &l1d, L1dT::lsq_dcache_load_pa_req_ref(0));
        let store_in = ext!(StoreToDCacheReq, &l1d, L1dT::lsq_dcache_store_pa_req_ref());
        let ctrl_in = ext!(CacheCtrlCmd, &cache_ctrl, CcT::cache_ctrl_cmd_ref());
        let ext_in = ext!(ExtSnoopReq, &pl2, Pl2T::ext_snoop_req_ref());
        sim.elaborate().expect("elaborate addrspace hierarchy");
        Hier {
            sim,
            l1d,
            pl2,
            ram,
            load_resp,
            ctrl_ack,
            release_sink,
            ext_resp_sink,
            load_in,
            store_in,
            ctrl_in,
            ext_in,
            snoop_req_tap,
            refill_tap,
            snoop_req_log: Vec::new(),
            refill_log: Vec::new(),
        }
    }

    fn tick(&mut self) {
        self.sim.tick();
        self.collect();
    }
    fn tick_with<F: FnMut()>(&mut self, f: F) {
        self.sim.tick_with(f);
        self.collect();
    }
    fn collect(&mut self) {
        for e in self.snoop_req_tap.drain() {
            self.snoop_req_log.push(e.args);
        }
        for e in self.refill_tap.drain() {
            self.refill_log.push(e.args);
        }
    }
    fn run(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn load(&mut self, space: u8, addr: u64, idx: usize) -> LoadDCacheResp {
        let caller = self.load_in.clone();
        self.tick_with(|| {
            caller.call(LoadToDCacheReq {
                lane: 0,
                space,
                tid: 0,
                order: 0,
                paddr: addr,
                size: 8,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                cflow_hint: 0,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            })
        });
        for _ in 0..300 {
            if let Some(r) = self
                .load_resp
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.idx == idx)
            {
                return r;
            }
            self.tick();
        }
        panic!("load timeout space={space} addr={addr:#x} idx={idx}");
    }
    fn store(&mut self, space: u8, addr: u64, data: u64, idx: usize) {
        let caller = self.store_in.clone();
        self.tick_with(|| {
            caller.call(StoreToDCacheReq {
                space,
                tid: 0,
                order: 0,
                phys_addr: addr,
                size: 8,
                data,
                cbo_type: CBO_NONE,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                barrier: false,
                beat_data: DCACHE_BEAT_ZERO,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            })
        });
    }
    fn cbo_flush(&mut self, space: u8, addr: u64, idx: usize) {
        let caller = self.store_in.clone();
        self.tick_with(|| {
            caller.call(StoreToDCacheReq {
                space,
                tid: 0,
                order: 0,
                phys_addr: addr,
                size: 8,
                data: 0,
                cbo_type: CBO_FLUSH,
                idx,
                is_frag1: false,
                memory_type: MEM_TYPE_CACHEABLE,
                barrier: false,
                beat_data: DCACHE_BEAT_ZERO,
                bank_map: DCACHE_BANK_MAP_EMPTY,
                use_bank_map: false,
                excl: false,
            })
        });
    }
    fn snoop(&mut self, space: u8, op: SnoopOp, line: u64, id: u16) -> ExtSnoopResp {
        let caller = self.ext_in.clone();
        self.tick_with(|| {
            caller.call(ExtSnoopReq {
                space,
                line_addr: line,
                snoop_id: id,
                op,
                ret_to_src: true,
                prefer_unique_grant: false,
                do_not_go_to_sd: false,
            })
        });
        for _ in 0..400 {
            if let Some(r) = self
                .ext_resp_sink
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.snoop_id == id)
            {
                return r;
            }
            self.tick();
        }
        panic!("ext snoop resp timeout id={id}");
    }
    fn ctrl(&mut self, space: u8, op: u8, line: u64, tag: u16) {
        let caller = self.ctrl_in.clone();
        self.tick_with(|| {
            caller.call(CacheCtrlCmd {
                space,
                op,
                line_addr: line,
                tag,
            })
        });
        for _ in 0..400 {
            if self.ctrl_ack.borrow().all().iter().any(|a| a.tag == tag) {
                return;
            }
            self.tick();
        }
        panic!("ctrl ack timeout tag={tag}");
    }
    fn l1d_has(&self, space: u8, line: u64) -> bool {
        self.l1d.borrow().peek_line_in_space(space, line).is_some()
    }
    fn pl2_has(&self, space: u8, line: u64) -> bool {
        self.pl2
            .borrow()
            .peek_fresh_in_space(space, line)
            .map(|(_, cover)| cover == u64::MAX)
            .unwrap_or(false)
    }
}

#[test]
fn same_pa_both_spaces_coexist_and_snoop_scoped() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = Hier::new();

    // Fill the same PA in both spaces: each load returns
    // its own space's backing data, never the alias.
    let r0 = h.load(0, 0x4000, 1);
    assert_eq!(r0.data, 0xA0);
    let r1 = h.load(1, 0x4000, 2);
    assert_eq!(r1.data, 0xB0, "space-1 load must not hit space-0 copy");
    h.run(10);
    assert!(h.l1d_has(0, 0x4000) && h.l1d_has(1, 0x4000));
    assert!(h.pl2_has(0, 0x4000) && h.pl2_has(1, 0x4000));
    cov.hit("both_spaces_resident");

    // Refills carried their space on the port.
    assert!(h
        .refill_log
        .iter()
        .any(|p| p.space == 0 && p.line_addr == 0x4000));
    assert!(h
        .refill_log
        .iter()
        .any(|p| p.space == 1 && p.line_addr == 0x4000));
    cov.hit("refill_space_carried");

    // Hits stay in their space.
    assert_eq!(h.load(0, 0x4000, 3).data, 0xA0);
    assert_eq!(h.load(1, 0x4000, 4).data, 0xB0);
    cov.hit("hit_own_space");

    // A snoop in space 1 departs only the space-1 copy,
    // returning space-1 data; space 0 stays resident.
    let resp = h.snoop(1, SnoopOp::Unique, 0x4000, 7);
    assert!(resp.departed_d && resp.data_valid && resp.final_invalid);
    assert_eq!(
        u64::from_le_bytes(resp.line_data[0..8].try_into().unwrap()),
        0xB0
    );
    h.run(10);
    assert!(!h.l1d_has(1, 0x4000) && !h.pl2_has(1, 0x4000));
    assert!(h.l1d_has(0, 0x4000) && h.pl2_has(0, 0x4000));
    assert_eq!(h.load(0, 0x4000, 5).data, 0xA0);
    // The back-invalidation request named space 1.
    assert!(h
        .snoop_req_log
        .iter()
        .any(|r| r.space == 1 && r.line_addr == 0x4000));
    assert!(!h
        .snoop_req_log
        .iter()
        .any(|r| r.space == 0 && r.line_addr == 0x4000));
    // Release event carried space 1.
    assert!(h
        .release_sink
        .borrow()
        .all()
        .iter()
        .any(|e| e.snoop_id == 7 && e.space == 1));
    cov.hit("snoop_scoped_to_space");

    // A snoop for a space with no copy misses cleanly and
    // disturbs nothing: space 1 is gone, space 0 resident.
    let resp = h.snoop(1, SnoopOp::Query, 0x4000, 8);
    assert!(!resp.departed_d && !resp.data_valid);
    h.run(5);
    assert!(h.l1d_has(0, 0x4000) && h.pl2_has(0, 0x4000));
    cov.hit("snoop_wrong_space_misses");

    // Maintenance names its space too: refilling space 1
    // then flushing it through CacheCtrl leaves the
    // space-0 copy resident and hitting.
    assert_eq!(h.load(1, 0x4000, 6).data, 0xB0);
    h.run(10);
    assert!(h.l1d_has(1, 0x4000));
    h.ctrl(1, CBO_FLUSH, 0x4000, 9);
    h.run(10);
    assert!(!h.l1d_has(1, 0x4000), "ctrl flush departed space 1");
    assert!(h.l1d_has(0, 0x4000) && h.pl2_has(0, 0x4000));
    assert_eq!(h.load(0, 0x4000, 7).data, 0xA0);
    cov.hit("ctrl_scoped_to_space");

    cov.close(&[
        "both_spaces_resident",
        "refill_space_carried",
        "hit_own_space",
        "snoop_scoped_to_space",
        "snoop_wrong_space_misses",
        "ctrl_scoped_to_space",
    ]);
}

#[test]
fn store_and_copyback_scoped_to_space() {
    let mut cov = Cov(BTreeSet::new());
    let mut h = Hier::new();
    assert_eq!(h.load(0, 0x4000, 1).data, 0xA0);
    assert_eq!(h.load(1, 0x4000, 2).data, 0xB0);
    h.run(10);

    // Store into space 1 only; space 0 still reads its own.
    h.store(1, 0x4000, 0xB1, 3);
    h.run(30);
    assert_eq!(h.load(1, 0x4000, 4).data, 0xB1);
    assert_eq!(h.load(0, 0x4000, 5).data, 0xA0);
    cov.hit("store_scoped_to_space");

    // Flush space 1: the copyback writes space-1 backing
    // store with space 1 on the memory request; space-0
    // backing data and residency are untouched.
    h.cbo_flush(1, 0x4000, 6);
    h.run(60);
    assert_eq!(h.ram.borrow().read_u64(1, 0x4000), 0xB1);
    assert_eq!(h.ram.borrow().read_u64(0, 0x4000), 0xA0);
    assert!(h
        .ram
        .borrow()
        .reqs()
        .iter()
        .any(|r| r.is_write && r.space == 1 && r.paddr == 0x4000));
    assert!(!h
        .ram
        .borrow()
        .reqs()
        .iter()
        .any(|r| r.is_write && r.space == 0 && r.paddr == 0x4000));
    cov.hit("copyback_space_carried");
    assert_eq!(h.load(0, 0x4000, 7).data, 0xA0);
    cov.hit("other_space_survives_flush");

    cov.close(&[
        "store_scoped_to_space",
        "copyback_space_carried",
        "other_space_survives_flush",
    ]);
}
