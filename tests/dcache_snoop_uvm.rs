//! UVM-style verification of integrated snoop/back-invalidation.
//!
//! Contract: L1DCache spec 1.18/3.10 and PL2 spec 1.2/2.4/3.8/
//! 5.3/5.4. Monitors are taps on the snoop, acknowledgment,
//! release, refill and drain channels; coverage is sampled from
//! monitor-observed transfers, and each directed scenario carries
//! scoreboard assertions on departed/data/exactly-once semantics.

use nova::cl::bac_v2::BACV2;
use nova::cl::cache_ctrl::CacheCtrlCL;
use nova::cl::icache_v2::{FetchReqLanes, ICacheV2CL};
use nova::cl::l1dcache::{bind_spec_lookup_sink, L1DCacheCL, SpecLookupSinkCL};
use nova::cl::o3_cpu::{O3Cpu, SnoopPortCL};
use nova::cl::params::{DCACHE_READ_PORTS, L2_HIT_LAT};
use nova::cl::pl2_cache::{
    bind_pl2_service_sink_residual, AsyncFault, ExtSnoopReq, ExtSnoopResp, IcPrefetchPush,
    PL2AckSinkCL, PL2CacheCL, PL2ServiceSinkCL, PrefetchFeedback, EXT_SNOOP_RESP_EMPTY,
    IC_PREFETCH_PUSH_EMPTY,
};
use nova::cl::pl2_chi::SnoopOp;
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, EvictNotify, FetchToICacheReq, ICacheFlushAck,
    ICacheToFetchResp, ITLBReq, ITLBResp, IcInvAck, IcInvReq, L1DPL2StoreReq, LoadDCacheResp,
    LoadToDCacheReq, MMUADResp, MMUFence, MMUPL2Resp, PL2MemReq, PL2MemResp, PL2RefillPush,
    PairedLoadResp, PairedLoadStatus, ReleaseAck, ReleaseEvent, SnoopInvAck, SnoopInvReq,
    StoreDCacheResp, StoreToDCacheReq, VAProbeResp, CACHE_LINE_ZERO, CBO_FLUSH, CBO_NONE,
    DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, FETCH_TO_ICACHE_REQ_EMPTY, ICACHE_MEM_RESP_EMPTY,
    ICACHE_TO_FETCH_RESP_EMPTY, IC_INV_ACK_EMPTY, IC_INV_REQ_EMPTY, ITLB_PERM_FULL,
    L1D_PL2_STORE_REQ_EMPTY, MEM_TYPE_CACHEABLE, PL2_MEM_RESP_EMPTY, PL2_REFILL_PUSH_EMPTY,
    REG_CLASS_INT, RELEASE_EVENT_EMPTY, SNOOP_INV_ACK_EMPTY, SNOOP_INV_REQ_EMPTY,
};
use nova::tb::chi_home::{bind_chi_home, ChiHomeMemCL};
use ratchet::{
    bind, cl_component, cl_impl, Caller, CompHandle, Pending, PendingBatch, Sim, TapReceiver,
};

macro_rules! sink {
    ($name:ident, $ty:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = false)]
            pub stall: bool,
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
            #[callee(rdy = !self.stall)]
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
    LoadDCacheResp {tid: 0,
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
    StoreRespSink,
    StoreDCacheResp,
    StoreDCacheResp {tid: 0,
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
sink!(EvictSink, EvictNotify, EvictNotify { line_addr: 0 });
sink!(CtrlAckSink, CacheCtrlAck, CacheCtrlAck { tag: 0 });
sink!(FetchRespSink, ICacheToFetchResp, ICACHE_TO_FETCH_RESP_EMPTY);
sink!(
    FlushAckSink,
    ICacheFlushAck,
    ICacheFlushAck { flush_ack: false }
);
sink!(
    FenceSink,
    MMUFence,
    MMUFence {
        form: 0,
        scope: nova::cl::types::MMUFenceScope {
            addr: None,
            asid: None,
            vmid: None
        }
    }
);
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
        kind: 0,
        line_addr: 0,
        hart: 0,
        priv_mode: 0
    }
);
sink!(ExtRespSink, ExtSnoopResp, EXT_SNOOP_RESP_EMPTY);
sink!(Pl2StoreSink, L1DPL2StoreReq, L1D_PL2_STORE_REQ_EMPTY);
sink!(SnoopAckSink2, SnoopInvAck, SNOOP_INV_ACK_EMPTY);

const RAM_LINES: usize = 1024;

#[cl_component]
struct RamCL {
    #[state(default = [CACHE_LINE_ZERO; RAM_LINES])]
    pub mem: [CacheLineBytes; RAM_LINES],
    #[state(default = false)]
    pub stall: bool,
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
        Self::cl_new()
    }
    fn write_u64(&mut self, paddr: u64, v: u64) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        self.mem[line][off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn write_word(&mut self, paddr: u64, word: u32) {
        let line = ((paddr >> 6) as usize) % RAM_LINES;
        let off = (paddr & 63) as usize;
        self.mem[line][off..off + 4].copy_from_slice(&word.to_le_bytes());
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
        if !self.stall {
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

/// LSQ release consumer: records events, stalls on request, and
/// returns acceptance for identified events (PL2 spec 5.4).
#[cl_component]
struct ReleaseSinkCL {
    #[state(default = false)]
    pub stall: bool,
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
    #[callee(rdy = !self.stall && !self.pending_ack.valid() && self.ack_hold.is_none())]
    pub fn recv(&mut self, ev: ReleaseEvent) {
        self.q.push(ev);
        if ev.snoop_id != nova::cl::types::RELEASE_ID_NONE {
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

/// Identity ITLB responder for the ICache (registered).
#[cl_component]
struct ItlbAutoCL {
    #[pending]
    q: PendingBatch<ITLBReq, 4>,
    #[state(default = None)]
    hold: Option<ITLBReq>,
    #[pending]
    next_pop: Pending<bool>,
    #[caller]
    pub itlb_resp_out: Caller<ITLBResp, ()>,
}
impl ItlbAutoCL {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ItlbAutoCL {
    #[callee(rdy = self.q.len() < 4)]
    pub fn recv(&mut self, req: ITLBReq) {
        self.q.push(req);
    }
    #[once]
    pub fn up_respond(&mut self) {
        if let Some(req) = self.hold {
            if self.itlb_resp_out.rdy() {
                self.itlb_resp_out.call(ITLBResp {
                    valid: true,
                    txn_id: req.txn_id,
                    paddr: req.vaddr,
                    perm: ITLB_PERM_FULL,
                    fault: 0,
                    fault_addr: 0,
                    fault_addr2: 0,
                    fault_inst: 0,
                });
                self.next_pop.set(true);
            }
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        if let Some(pop) = self.next_pop.try_consume() {
            if pop {
                self.hold = None;
            }
        }
        for req in self.q.drain() {
            if self.hold.is_none() {
                self.hold = Some(req);
            }
        }
    }
}

/// Registered relay breaking once-cycle between hierarchy peers
/// (the composed CPU uses its bridge FIFOs for the same edges).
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
    nova::cl::types::L1DPL2LoadResp {tid: 0,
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
    nova::cl::types::L1DPL2StoreResp {tid: 0,
        idx: 0,
        is_frag1: false,
        fault: 0,
        exok: false
    }
);
relay!(RefillRelay, PL2RefillPush, PL2_REFILL_PUSH_EMPTY);
relay!(SnoopReqRelay, SnoopInvReq, SNOOP_INV_REQ_EMPTY);
relay!(SnoopAckRelay, SnoopInvAck, SNOOP_INV_ACK_EMPTY);
relay!(IcInvRelay, IcInvReq, IC_INV_REQ_EMPTY);
relay!(IcAckRelay, IcInvAck, IC_INV_ACK_EMPTY);
relay!(
    IcMemRelay,
    nova::cl::types::ICacheMemResp,
    ICACHE_MEM_RESP_EMPTY
);

type L1dT = L1DCacheCL<4, 2, 2, 8, 4>;
type Pl2T = PL2CacheCL<8, 2, 16, 8, 4, 4, 8, 2, 10, 32, 2, 4, 1, 1, 1>;
type IcT = ICacheV2CL<4, 2, 64, 4, 8, 4, 36>;
type CcT = CacheCtrlCL<8, 64>;

/// Monitor-observed coverage bins (sampled from taps only).
#[derive(Default, Debug)]
struct Coverage {
    snoop_req: usize,
    snoop_ack_departed: usize,
    snoop_ack_absent: usize,
    ic_inv: usize,
    ic_ack: usize,
    release: usize,
    ext_resp_departed: usize,
    ext_resp_absent: usize,
    refill: usize,
}

struct Hier {
    sim: Sim,
    cyc: u64,
    l1d: CompHandle<L1dT>,
    pl2: CompHandle<Pl2T>,
    icache: CompHandle<IcT>,
    ram: CompHandle<RamCL>,
    load_resp: CompHandle<LoadRespSink>,
    ctrl_ack: CompHandle<CtrlAckSink>,
    fetch_resp: CompHandle<FetchRespSink>,
    release_sink: CompHandle<ReleaseSinkCL>,
    ext_resp_sink: CompHandle<ExtRespSink>,
    load_in: Caller<LoadToDCacheReq, ()>,
    store_in: Caller<StoreToDCacheReq, ()>,
    fetch_in: Caller<FetchReqLanes, usize>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    ext_in: Caller<ExtSnoopReq, ()>,
    snoop_req_tap: TapReceiver<SnoopInvReq, ()>,
    snoop_ack_tap: TapReceiver<SnoopInvAck, ()>,
    ic_inv_tap: TapReceiver<IcInvReq, ()>,
    ic_ack_tap: TapReceiver<IcInvAck, ()>,
    release_tap: TapReceiver<ReleaseEvent, ()>,
    refill_tap: TapReceiver<PL2RefillPush, ()>,
    snoop_req_log: Vec<(u64, SnoopInvReq)>,
    snoop_ack_log: Vec<(u64, SnoopInvAck)>,
    ic_inv_log: Vec<(u64, IcInvReq)>,
    ic_ack_log: Vec<(u64, IcInvAck)>,
    release_log: Vec<(u64, ReleaseEvent)>,
    refill_log: Vec<(u64, PL2RefillPush)>,
}

impl Hier {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(42);
        let l1d = sim.add_named("l1d", L1dT::construct());
        let pl2 = sim.add_named("pl2", Pl2T::construct());
        let icache = sim.add_named("icache", IcT::construct());
        let cache_ctrl = sim.add_named("cctrl", CcT::construct());
        let mut ram_init = RamCL::construct();
        ram_init.write_u64(0x1000, 0xA0);
        ram_init.write_u64(0x1400, 0xB0);
        ram_init.write_u64(0x1800, 0xC0);
        ram_init.write_u64(0x2000, 0xD0);
        let ram = sim.add_named("ram", ram_init);
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let probe_resp = sim.add_named("probe_resp", ProbeRespSink::construct());
        let paired_status = sim.add_named("paired_status", PairedStatusSink::construct());
        let paired_resp = sim.add_named("paired_resp", PairedRespSink::construct());
        let _evict = sim.add_named("evict", EvictSink::construct());
        let ctrl_ack = sim.add_named("ctrl_ack", CtrlAckSink::construct());
        let fetch_resp = sim.add_named("fetch_resp", FetchRespSink::construct());
        let flush_ack = sim.add_named("flush_ack", FlushAckSink::construct());
        let fence = sim.add_named("fence", FenceSink::construct());
        let itlb = sim.add_named("itlb", ItlbAutoCL::construct());
        let mmu_resp = sim.add_named("mmu_resp", MmuRespSink::construct());
        let ad_resp = sim.add_named("ad_resp", AdRespSink::construct());
        let ic_pf = sim.add_named("ic_pf", IcPfSink::construct());
        let feedback = sim.add_named("feedback", FeedbackSink::construct());
        let async_fault = sim.add_named("async_fault", AsyncFaultSink::construct());
        let release_sink = sim.add_named("release_sink", ReleaseSinkCL::construct());
        let ext_resp_sink = sim.add_named("ext_resp_sink", ExtRespSink::construct());
        let svc_sink = sim.add_named("svc_sink", PL2ServiceSinkCL::construct());
        let load_resp_relay = sim.add_named("load_resp_relay", LoadRespRelay::construct());
        let store_resp_relay = sim.add_named("store_resp_relay", StoreRespRelay::construct());
        let refill_relay = sim.add_named("refill_relay", RefillRelay::construct());
        let snoop_req_relay = sim.add_named("snoop_req_relay", SnoopReqRelay::construct());
        let snoop_ack_relay = sim.add_named("snoop_ack_relay", SnoopAckRelay::construct());
        let ic_inv_relay = sim.add_named("ic_inv_relay", IcInvRelay::construct());
        let ic_ack_relay = sim.add_named("ic_ack_relay", IcAckRelay::construct());
        let ic_mem_relay = sim.add_named("ic_mem_relay", IcMemRelay::construct());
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
        bind(
            &mut ic_inv_relay.borrow_mut().out,
            &icache,
            IcT::ic_inv_req_ref(),
        );
        bind(
            &mut ic_ack_relay.borrow_mut().out,
            &pl2,
            Pl2T::ic_inv_ack_ref(),
        );
        bind(
            &mut ic_mem_relay.borrow_mut().out,
            &icache,
            IcT::mem_resp_ref(),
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
                &mut d.lsq_dcache_va_probe_resp,
                &probe_resp,
                ProbeRespSink::recv_ref(),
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
            // Integrated speculative demand: real PL2 capture.
            bind(&mut d.pl2_lookup, &pl2, Pl2T::pl2_lookup_ref());
            bind(&mut d.pl2_resolve, &pl2, Pl2T::pl2_resolve_ref());
        }
        {
            let mut ic = icache.borrow_mut();
            bind(
                &mut ic.icache_to_fetch,
                &fetch_resp,
                FetchRespSink::recv_ref(),
            );
            // Single-lane form never drives lane 2; bind its
            // callers to the same sinks for elaboration.
            bind(
                &mut ic.icache_to_fetch2,
                &fetch_resp,
                FetchRespSink::recv_ref(),
            );
            bind(&mut ic.itlb_req2, &itlb, ItlbAutoCL::recv_ref());
            bind(&mut ic.flush_ack, &flush_ack, FlushAckSink::recv_ref());
            bind(&mut ic.mmu_fence, &fence, FenceSink::recv_ref());
            bind(&mut ic.itlb_req, &itlb, ItlbAutoCL::recv_ref());
            bind(&mut ic.mem_req, &pl2, Pl2T::ic_mem_req_ref());
            bind(&mut ic.ic_inv_ack, &ic_ack_relay, IcAckRelay::recv_ref());
        }
        bind(
            &mut itlb.borrow_mut().itlb_resp_out,
            &icache,
            IcT::itlb_resp_ref(),
        );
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
            bind(&mut l2.ic_mem_resp, &ic_mem_relay, IcMemRelay::recv_ref());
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
            bind(&mut l2.ic_inv_req, &ic_inv_relay, IcInvRelay::recv_ref());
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
        let snoop_ack_tap = sim.tap(&l1d.borrow().snoop_inv_ack.clone(), "snoop_ack");
        let ic_inv_tap = sim.tap(&pl2.borrow().ic_inv_req.clone(), "ic_inv");
        let ic_ack_tap = sim.tap(&icache.borrow().ic_inv_ack.clone(), "ic_ack");
        let release_tap = sim.tap(&cache_ctrl.borrow().release.clone(), "release");
        let refill_tap = sim.tap(&pl2.borrow().pl2_refill_push.clone(), "refill");

        macro_rules! ext {
            ($ty:ty, $handle:expr, $callee:expr) => {{
                let mut caller = Caller::<$ty, ()>::unbound();
                bind(&mut caller, $handle, $callee);
                sim.declare_external(&caller);
                caller
            }};
            ($ty:ty, $ret:ty, $handle:expr, $callee:expr) => {{
                let mut caller = Caller::<$ty, $ret>::unbound();
                bind(&mut caller, $handle, $callee);
                sim.declare_external(&caller);
                caller
            }};
        }
        let load_in = ext!(LoadToDCacheReq, &l1d, L1dT::lsq_dcache_load_pa_req_ref());
        let store_in = ext!(StoreToDCacheReq, &l1d, L1dT::lsq_dcache_store_pa_req_ref());
        let fetch_in = ext!(FetchReqLanes, usize, &icache, IcT::icache_from_fetch_ref());
        let ctrl_in = ext!(CacheCtrlCmd, &cache_ctrl, CcT::cache_ctrl_cmd_ref());
        let ext_in = ext!(ExtSnoopReq, &pl2, Pl2T::ext_snoop_req_ref());
        sim.elaborate().expect("elaborate snoop hierarchy");
        Hier {
            sim,
            cyc: 0,
            l1d,
            pl2,
            icache,
            ram,
            load_resp,
            ctrl_ack,
            fetch_resp,
            release_sink,
            ext_resp_sink,
            load_in,
            store_in,
            fetch_in,
            ctrl_in,
            ext_in,
            snoop_req_tap,
            snoop_ack_tap,
            ic_inv_tap,
            ic_ack_tap,
            release_tap,
            refill_tap,
            snoop_req_log: Vec::new(),
            snoop_ack_log: Vec::new(),
            ic_inv_log: Vec::new(),
            ic_ack_log: Vec::new(),
            release_log: Vec::new(),
            refill_log: Vec::new(),
        }
    }

    fn tick(&mut self) {
        self.sim.tick();
        self.cyc += 1;
        self.collect();
    }
    fn tick_with<F: FnMut()>(&mut self, f: F) {
        self.sim.tick_with(f);
        self.cyc += 1;
        self.collect();
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for e in self.snoop_req_tap.drain() {
            self.snoop_req_log.push((c, e.args));
        }
        for e in self.snoop_ack_tap.drain() {
            self.snoop_ack_log.push((c, e.args));
        }
        for e in self.ic_inv_tap.drain() {
            self.ic_inv_log.push((c, e.args));
        }
        for e in self.ic_ack_tap.drain() {
            self.ic_ack_log.push((c, e.args));
        }
        for e in self.release_tap.drain() {
            self.release_log.push((c, e.args));
        }
        for e in self.refill_tap.drain() {
            self.refill_log.push((c, e.args));
        }
    }
    fn run(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn coverage(&self) -> Coverage {
        let mut cov = Coverage::default();
        cov.snoop_req = self.snoop_req_log.len();
        cov.snoop_ack_departed = self
            .snoop_ack_log
            .iter()
            .filter(|(_, a)| a.departed)
            .count();
        cov.snoop_ack_absent = self
            .snoop_ack_log
            .iter()
            .filter(|(_, a)| !a.departed)
            .count();
        cov.ic_inv = self.ic_inv_log.len();
        cov.ic_ack = self.ic_ack_log.len();
        cov.release = self.release_log.len();
        cov.refill = self.refill_log.len();
        for r in self.ext_resp_sink.borrow().all() {
            if r.departed_d {
                cov.ext_resp_departed += 1;
            } else {
                cov.ext_resp_absent += 1;
            }
        }
        cov
    }
    fn load(&mut self, addr: u64, idx: usize) -> LoadDCacheResp {
        let caller = self.load_in.clone();
        self.tick_with(|| {
            caller.call(LoadToDCacheReq {tid: 0, order: 0,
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
        panic!("load timeout addr={addr:#x} idx={idx}");
    }
    fn store(&mut self, addr: u64, data: u64, idx: usize) {
        let caller = self.store_in.clone();
        self.tick_with(|| {
            caller.call(StoreToDCacheReq {tid: 0, order: 0,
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
    fn snoop(&mut self, op: SnoopOp, line: u64, id: u16) -> ExtSnoopResp {
        let caller = self.ext_in.clone();
        self.tick_with(|| {
            caller.call(ExtSnoopReq {
                line_addr: line,
                snoop_id: id,
                op,
                ret_to_src: true,
                prefer_unique_grant: false,
                do_not_go_to_sd: false,
            })
        });
        self.wait_ext_resp(id)
    }
    fn wait_ext_resp(&mut self, id: u16) -> ExtSnoopResp {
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
    fn fetch(&mut self, vaddr: u64, txn: u16) -> ICacheToFetchResp {
        let caller = self.fetch_in.clone();
        self.tick_with(|| {
            let mut r = FETCH_TO_ICACHE_REQ_EMPTY;
            r.valid = true;
            r.vaddr = vaddr;
            r.txn_id = txn;
            r.size = 32;
            caller.call(FetchReqLanes::single(r));
        });
        for _ in 0..300 {
            if let Some(r) = self
                .fetch_resp
                .borrow()
                .all()
                .into_iter()
                .find(|r| r.txn_id == txn && r.valid)
            {
                return r;
            }
            self.tick();
        }
        panic!("fetch timeout vaddr={vaddr:#x}");
    }
    fn ctrl(&mut self, op: u8, line: u64, tag: u16) {
        let caller = self.ctrl_in.clone();
        self.tick_with(|| {
            caller.call(CacheCtrlCmd {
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
    fn l1d_has(&self, line: u64) -> bool {
        self.l1d.borrow().peek_line(line).is_some()
    }
    fn pl2_has(&self, line: u64) -> bool {
        self.pl2
            .borrow()
            .peek_fresh(line)
            .map(|(_, cover)| cover == u64::MAX)
            .unwrap_or(false)
    }
    fn ic_has(&self, line: u64) -> bool {
        let ic = self.icache.borrow();
        // Banked arrays (single bank here): half-line entries
        // index*2+chunk in bank 0.
        let index = ((line >> 6) as usize) % 4;
        let ptag = line >> 8;
        (0..2).any(|c| {
            (0..2).any(|w| {
                ic.state_tag_valid[0][index * 2 + c][w]
                    && ic.state_tag_ptag[0][index * 2 + c][w] == ptag
            })
        })
    }
}

#[test]
fn snoop_hit_departs_clears_exactly_once() {
    let mut h = Hier::new();
    let r = h.load(0x1000, 1);
    assert_eq!(r.data, 0xA0);
    h.run(10);
    assert!(h.l1d_has(0x1000) && h.pl2_has(0x1000));
    let resp = h.snoop(SnoopOp::Unique, 0x1000, 7);
    assert!(resp.departed_d, "resident D copy must depart: {resp:?}");
    assert!(resp.data_valid && resp.final_invalid);
    assert_eq!(
        u64::from_le_bytes(resp.line_data[0..8].try_into().unwrap()),
        0xA0
    );
    h.run(10);
    assert!(!h.l1d_has(0x1000), "L1D way cleared");
    assert!(!h.pl2_has(0x1000), "PL2 line invalidated");
    assert_eq!(
        h.snoop_ack_log
            .iter()
            .filter(|(_, a)| a.snoop_id == 7)
            .count(),
        1
    );
    assert_eq!(
        h.release_log
            .iter()
            .filter(|(_, e)| e.snoop_id == 7)
            .count(),
        1
    );
    assert_eq!(
        h.release_sink
            .borrow()
            .all()
            .iter()
            .filter(|e| e.snoop_id == 7)
            .count(),
        1
    );
    let cov = h.coverage();
    assert!(
        cov.snoop_req >= 1 && cov.snoop_ack_departed >= 1 && cov.release >= 1 && cov.refill >= 1,
        "{cov:?}"
    );
    // Reload after invalidation obtains the backing data again.
    let r2 = h.load(0x1000, 2);
    assert_eq!(r2.data, 0xA0);
}

#[test]
fn snoop_miss_departed_zero_one_release() {
    let mut h = Hier::new();
    let resp = h.snoop(SnoopOp::Unique, 0x2000, 8);
    assert!(!resp.departed_d, "absent line departed=0: {resp:?}");
    assert!(!resp.data_valid && resp.final_invalid);
    h.run(10);
    assert_eq!(
        h.release_log
            .iter()
            .filter(|(_, e)| e.snoop_id == 8)
            .count(),
        1
    );
    assert_eq!(
        h.snoop_ack_log
            .iter()
            .filter(|(_, a)| a.snoop_id == 8)
            .count(),
        0
    );
    assert!(h.coverage().ext_resp_absent >= 1);
}

#[test]
fn buffered_store_bytes_reach_snoop_response() {
    let mut h = Hier::new();
    assert_eq!(h.load(0x1000, 1).data, 0xA0);
    h.run(10);
    h.store(0x1008, 0x5A5A, 3);
    // Snoop immediately: the store either drains first or is
    // overlaid at the order point; it is never discarded.
    let resp = h.snoop(SnoopOp::Unique, 0x1000, 9);
    assert!(resp.departed_d && resp.data_valid);
    assert_eq!(
        u64::from_le_bytes(resp.line_data[8..16].try_into().unwrap()),
        0x5A5A,
        "buffered store bytes in snoop data"
    );
}

#[test]
fn backinv_revokes_older_fill_and_blocks_new_copy() {
    let mut h = Hier::new();
    h.ram.borrow_mut().stall = true;
    // Demand miss in flight (PL2 MSHR, RAM response held).
    let caller = h.load_in.clone();
    h.tick_with(|| {
        caller.call(LoadToDCacheReq {tid: 0, order: 0,
            paddr: 0x1000,
            size: 8,
            idx: 5,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: 0,
            bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            excl: false,
        })
    });
    h.run(20);
    let ext = h.ext_in.clone();
    h.tick_with(|| {
        ext.call(ExtSnoopReq {
            line_addr: 0x1000,
            snoop_id: 10,
            op: SnoopOp::Unique,
            ret_to_src: true,
            prefer_unique_grant: false,
            do_not_go_to_sd: false,
        })
    });
    h.run(30);
    assert!(
        h.ext_resp_sink
            .borrow()
            .all()
            .iter()
            .all(|r| r.snoop_id != 10),
        "snoop orders behind the older fill"
    );
    h.ram.borrow_mut().stall = false;
    let resp = h.wait_ext_resp(10);
    assert!(resp.final_invalid);
    // The demand response is still delivered, but no L1 copy of
    // the revoked fill survives the invalidation.
    let mut load_data = None;
    for _ in 0..100 {
        if let Some(r) = h.load_resp.borrow().all().into_iter().find(|r| r.idx == 5) {
            load_data = Some(r.data);
            break;
        }
        h.tick();
    }
    assert_eq!(load_data, Some(0xA0));
    h.run(10);
    assert!(!h.l1d_has(0x1000), "revoked fill left no L1 copy");
    assert!(!h.pl2_has(0x1000));
    // A new demand after release installs a fresh copy.
    assert_eq!(h.load(0x1000, 6).data, 0xA0);
    h.run(10);
    assert!(h.l1d_has(0x1000));
}

#[test]
fn icache_backinv_clears_copy_and_presence() {
    let mut h = Hier::new();
    let fr = h.fetch(0x1000, 1);
    assert_eq!(fr.fault, 0);
    h.run(10);
    assert!(h.ic_has(0x1000), "I copy installed");
    let resp = h.snoop(SnoopOp::Unique, 0x1000, 11);
    assert!(resp.final_invalid && !resp.departed_d);
    h.run(10);
    assert!(!h.ic_has(0x1000), "I copy withdrawn");
    assert_eq!(
        h.ic_inv_log
            .iter()
            .filter(|(_, r)| r.snoop_id == 11)
            .count(),
        1
    );
    assert_eq!(
        h.ic_ack_log
            .iter()
            .filter(|(_, a)| a.snoop_id == 11)
            .count(),
        1
    );
    let cov = h.coverage();
    assert!(cov.ic_inv >= 1 && cov.ic_ack >= 1, "{cov:?}");
}

#[test]
fn victim_withdrawal_before_way_reuse() {
    let mut h = Hier::new();
    assert_eq!(h.load(0x1000, 1).data, 0xA0);
    assert_eq!(h.load(0x1400, 2).data, 0xB0);
    h.run(10);
    assert!(h.l1d_has(0x1000) && h.l1d_has(0x1400));
    // Third line in the same PL2 set: the victim's L1 copy is
    // withdrawn before its way is reused.
    assert_eq!(h.load(0x1800, 3).data, 0xC0);
    h.run(20);
    assert!(h.pl2_has(0x1800));
    let victim_gone = !h.l1d_has(0x1000) || !h.l1d_has(0x1400);
    assert!(victim_gone, "victim L1 copy withdrawn");
    assert!(
        !h.snoop_req_log.is_empty(),
        "withdrawal drove snoop_inv_req"
    );
    assert!(h.coverage().snoop_ack_departed >= 1);
}

#[test]
fn maintenance_flush_withdraws_both_l1_copies() {
    let mut h = Hier::new();
    assert_eq!(h.load(0x1000, 1).data, 0xA0);
    assert_eq!(h.fetch(0x1000, 1).fault, 0);
    h.run(10);
    assert!(h.l1d_has(0x1000) && h.ic_has(0x1000));
    h.ctrl(CBO_FLUSH, 0x1000, 3);
    h.run(20);
    assert!(!h.l1d_has(0x1000), "FLUSH withdrew D copy");
    assert!(!h.ic_has(0x1000), "FLUSH withdrew I copy");
    assert!(!h.pl2_has(0x1000), "FLUSH removed PL2 line");
    let releases = h
        .release_sink
        .borrow()
        .all()
        .into_iter()
        .filter(|e| e.line_addr == 0x1000)
        .count();
    assert_eq!(releases, 1, "exactly one release for the departed D copy");
}

#[test]
fn release_stall_holds_external_completion() {
    let mut h = Hier::new();
    assert_eq!(h.load(0x1000, 1).data, 0xA0);
    h.run(10);
    h.release_sink.borrow_mut().stall = true;
    let ext = h.ext_in.clone();
    h.tick_with(|| {
        ext.call(ExtSnoopReq {
            line_addr: 0x1000,
            snoop_id: 12,
            op: SnoopOp::Unique,
            ret_to_src: true,
            prefer_unique_grant: false,
            do_not_go_to_sd: false,
        })
    });
    h.run(60);
    assert!(
        h.ext_resp_sink
            .borrow()
            .all()
            .iter()
            .all(|r| r.snoop_id != 12),
        "completion waits for LSQ release acceptance"
    );
    assert_eq!(
        h.snoop_ack_log
            .iter()
            .filter(|(_, a)| a.snoop_id == 12)
            .count(),
        1
    );
    h.release_sink.borrow_mut().stall = false;
    let resp = h.wait_ext_resp(12);
    assert!(resp.departed_d);
    h.run(10);
    assert_eq!(
        h.release_log
            .iter()
            .filter(|(_, e)| e.snoop_id == 12)
            .count(),
        1
    );
    assert_eq!(
        h.snoop_ack_log
            .iter()
            .filter(|(_, a)| a.snoop_id == 12)
            .count(),
        1
    );
}

/// L1D standalone rig for drain ordering and ack backpressure.
struct L1Rig {
    sim: Sim,
    cyc: u64,
    dut: CompHandle<L1dT>,
    pl2_store: CompHandle<Pl2StoreSink>,
    ack_sink: CompHandle<SnoopAckSink2>,
    store_in: Caller<StoreToDCacheReq, ()>,
    refill_in: Caller<PL2RefillPush, ()>,
    snoop_in: Caller<SnoopInvReq, ()>,
    drain_tap: TapReceiver<L1DPL2StoreReq, ()>,
    ack_tap: TapReceiver<SnoopInvAck, ()>,
    drain_log: Vec<(u64, L1DPL2StoreReq)>,
    ack_log: Vec<(u64, SnoopInvAck)>,
}

impl L1Rig {
    fn new() -> Self {
        let mut sim = Sim::new();
        sim.set_sched_seed(7);
        let dut = sim.add_named("l1d", L1dT::construct());
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let probe_resp = sim.add_named("probe_resp", ProbeRespSink::construct());
        let paired_status = sim.add_named("paired_status", PairedStatusSink::construct());
        let paired_resp = sim.add_named("paired_resp", PairedRespSink::construct());
        let evict = sim.add_named("evict", EvictSink::construct());
        let ctrl_ack = sim.add_named("ctrl_ack", CtrlAckSink::construct());
        let pl2_store = sim.add_named("pl2_store", Pl2StoreSink::construct());
        let ack_sink = sim.add_named("ack_sink", SnoopAckSink2::construct());
        // PL2 load requests sink into the store sink shape is not
        // possible; use a dedicated generic sink via EvictSink is
        // also wrong type, so bind to a small local component.
        let pl2_load = sim.add_named("pl2_load", Pl2LoadSink::construct());
        let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());
        bind_spec_lookup_sink(&dut, &spec_sink);
        {
            let mut d = dut.borrow_mut();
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
                &mut d.lsq_dcache_va_probe_resp,
                &probe_resp,
                ProbeRespSink::recv_ref(),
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
            bind(&mut d.evict_notify, &evict, EvictSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ctrl_ack, CtrlAckSink::recv_ref());
            bind(&mut d.l1d_pl2_load_req, &pl2_load, Pl2LoadSink::recv_ref());
            bind(
                &mut d.l1d_pl2_store_req,
                &pl2_store,
                Pl2StoreSink::recv_ref(),
            );
            bind(&mut d.snoop_inv_ack, &ack_sink, SnoopAckSink2::recv_ref());
        }
        let drain_tap = sim.tap(&dut.borrow().l1d_pl2_store_req.clone(), "drain");
        let ack_tap = sim.tap(&dut.borrow().snoop_inv_ack.clone(), "ack");
        macro_rules! ext {
            ($ty:ty, $callee:expr) => {{
                let mut caller = Caller::<$ty, ()>::unbound();
                bind(&mut caller, &dut, $callee);
                sim.declare_external(&caller);
                caller
            }};
        }
        let store_in = ext!(StoreToDCacheReq, L1dT::lsq_dcache_store_pa_req_ref());
        let refill_in = ext!(PL2RefillPush, L1dT::pl2_refill_push_ref());
        let snoop_in = ext!(SnoopInvReq, L1dT::snoop_inv_req_ref());
        sim.elaborate().expect("elaborate L1D snoop rig");
        L1Rig {
            sim,
            cyc: 0,
            dut,
            pl2_store,
            ack_sink,
            store_in,
            refill_in,
            snoop_in,
            drain_tap,
            ack_tap,
            drain_log: Vec::new(),
            ack_log: Vec::new(),
        }
    }
    fn tick(&mut self) {
        self.sim.tick();
        self.cyc += 1;
        self.collect();
    }
    fn tick_with<F: FnMut()>(&mut self, f: F) {
        self.sim.tick_with(f);
        self.cyc += 1;
        self.collect();
    }
    fn collect(&mut self) {
        let c = self.cyc;
        for e in self.drain_tap.drain() {
            self.drain_log.push((c, e.args));
        }
        for e in self.ack_tap.drain() {
            self.ack_log.push((c, e.args));
        }
    }
    fn run(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn refill(&mut self, line: u64, byte: u8) {
        let caller = self.refill_in.clone();
        self.tick_with(|| {
            caller.call(PL2RefillPush {
                line_addr: line,
                line_data: [byte; 64],
            })
        });
        self.run(5);
    }
    fn store(&mut self, addr: u64, data: u64, idx: usize) {
        let caller = self.store_in.clone();
        self.tick_with(|| {
            caller.call(StoreToDCacheReq {tid: 0, order: 0,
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
    fn snoop(&mut self, line: u64, id: u16) {
        let caller = self.snoop_in.clone();
        self.tick_with(|| {
            caller.call(SnoopInvReq {
                line_addr: line,
                snoop_id: id,
            })
        });
    }
}

sink!(
    Pl2LoadSink,
    nova::cl::types::L1DPL2LoadReq,
    nova::cl::types::L1DPL2LoadReq {tid: 0, order: 0,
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

#[test]
fn l1d_stalled_drain_precedes_snoop_ack() {
    let mut h = L1Rig::new();
    h.refill(0x1000, 0x11);
    assert!(h.dut.borrow().peek_line(0x1000).is_some());
    // Drain channel stalled: the buffered store is drain-selected
    // but cannot present, so the snoop acknowledgment must wait
    // (spec 3.10: a stalled drain prevents snoop acceptance
    // completing ahead of it).
    h.pl2_store.borrow_mut().stall = true;
    h.store(0x1008, 0xBEEF, 1);
    h.run(10);
    h.snoop(0x1000, 21);
    h.run(30);
    assert!(
        h.ack_log.iter().all(|(_, a)| a.snoop_id != 21),
        "ack held behind stalled prerequisite drain"
    );
    h.pl2_store.borrow_mut().stall = false;
    h.run(30);
    let drain_cyc = h
        .drain_log
        .iter()
        .find(|(_, d)| (d.phys_addr & !63) == 0x1000 && d.line_mask != 0)
        .map(|(c, _)| *c)
        .expect("drain presented after unstall");
    let ack = h
        .ack_log
        .iter()
        .find(|(_, a)| a.snoop_id == 21)
        .expect("ack after drain");
    assert!(ack.1.departed);
    assert!(
        drain_cyc <= ack.0,
        "drain {drain_cyc} precedes ack {}",
        ack.0
    );
    assert_eq!(
        h.ack_log.iter().filter(|(_, a)| a.snoop_id == 21).count(),
        1
    );
    assert!(h.dut.borrow().peek_line(0x1000).is_none());
}

#[test]
fn l1d_ack_backpressure_exactly_once_and_miss() {
    let mut h = L1Rig::new();
    h.refill(0x1000, 0x22);
    h.ack_sink.borrow_mut().stall = true;
    h.snoop(0x1000, 22);
    h.run(20);
    assert!(
        h.ack_log.is_empty(),
        "ack held by backpressure, not dropped"
    );
    h.ack_sink.borrow_mut().stall = false;
    h.run(20);
    assert_eq!(h.ack_log.len(), 1);
    assert!(h.ack_log[0].1.departed && h.ack_log[0].1.snoop_id == 22);
    // Miss: departed=0, exactly once.
    h.snoop(0x2000, 23);
    h.run(20);
    let miss: Vec<_> = h.ack_log.iter().filter(|(_, a)| a.snoop_id == 23).collect();
    assert_eq!(miss.len(), 1);
    assert!(!miss[0].1.departed);
}

#[test]
fn composed_cpu_snoop_departs_and_core_continues() {
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            type Pl2T2 = PL2CacheCL<32, 4, 8, 8, 4, 2, 8, DCACHE_READ_PORTS, L2_HIT_LAT, 32, 2, 4, 4, 2, 2>;
            let mut sim = Sim::new();
            sim.set_sched_seed(42);
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "cpu", 1, false);
            let mut ram_init = ChiHomeMemCL::construct();
            // lui x3,2 (0x2000); ld x4,0(x3); jal x0,0
            ram_init.write_word(0x1000, 0x0000_21b7);
            ram_init.write_word(0x1004, 0x0001_8203);
            ram_init.write_word(0x1008, 0x0000_006f);
            for i in 3..32 {
                ram_init.write_word(0x1000 + i * 4, 0x0000_0013);
            }
            ram_init.write_u64(0x2000, 42);
            let ram = sim.add_named("ram", ram_init);
            bind_chi_home(&cpu.snoop_port, &ram);
            let mut set_pc: Caller<(usize, u64), ()> = Caller::unbound();
            bind(
                &mut set_pc,
                &cpu.core.frontend.bac,
                BACV2::<1>::set_pc_ref(),
            );
            sim.declare_external(&set_pc);
            let mut ext_in: Caller<ExtSnoopReq, ()> = Caller::unbound();
            bind(
                &mut ext_in,
                &cpu.snoop_port,
                SnoopPortCL::ext_snoop_req_in_ref(),
            );
            sim.declare_external(&ext_in);
            sim.elaborate().expect("elaborate composed cpu");
            let sp = set_pc.clone();
            sim.tick_with(|| sp.call((0, 0x1000)));
            for _ in 0..200 {
                sim.tick();
            }
            let x4 = {
                let rm = cpu.core.control.rename_map.borrow();
                let prf = cpu.core.iew.prf.borrow();
                prf.read_reg(0, rm.state_arch_map[0][REG_CLASS_INT][4])
            };
            assert_eq!(x4, 42, "load landed before snoop");
            assert!(
                cpu.l1d.borrow().peek_line(0x2000).is_some(),
                "D copy resident"
            );
            let releases_before = cpu.bridge.borrow().state_release_count.get();
            let ext = ext_in.clone();
            sim.tick_with(|| {
                ext.call(ExtSnoopReq {
                    line_addr: 0x2000,
                    snoop_id: 31,
                    op: SnoopOp::Unique,
                    ret_to_src: true,
                    prefer_unique_grant: false,
                    do_not_go_to_sd: false,
                })
            });
            for _ in 0..200 {
                sim.tick();
                if cpu.snoop_port.borrow().state_resp_count >= 1 {
                    break;
                }
            }
            let port = cpu.snoop_port.borrow();
            assert_eq!(port.state_resp_count, 1, "one external completion");
            assert!(port.state_last_resp.departed_d);
            assert_eq!(port.state_last_resp.snoop_id, 31);
            drop(port);
            assert!(
                cpu.l1d.borrow().peek_line(0x2000).is_none(),
                "D copy departed"
            );
            assert!(
                cpu.bridge.borrow().state_release_count.get() > releases_before,
                "release reached the LSQ through the bridge"
            );
            let committed = cpu.core.control.commit.borrow().state_committed_inst_count[0];
            for _ in 0..50 {
                sim.tick();
            }
            assert!(
                cpu.core.control.commit.borrow().state_committed_inst_count[0] > committed,
                "core keeps retiring after snoop"
            );
        })
        .expect("spawn");
    handle.join().expect("thread panicked");
}
