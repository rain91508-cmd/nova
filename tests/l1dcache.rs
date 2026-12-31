//! Block-level tests for L1DCacheCL (VIPT, buffered write-through Sbuffer,
//! push-only PL2 refills, two-phase VA probe + ADR 0059 cancel leg, dual-
//! trigger CBO maintenance, and freshest-view overlays).

use nova::cl::l1dcache::{bind_l1d_snoop_ack_sink, L1DCacheCL, SnoopAckSinkCL, SpecLookupSinkCL};
use nova::cl::params::CACHE_BLK_SIZE;
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, EvictNotify, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, LoadDCacheResp, LoadToDCacheReq, PL2RefillPush,
    PairedLoadResp, PairedLoadStatus, StoreDCacheResp, StoreToDCacheReq, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, VAProbeCancel, VAProbePA, VAProbeReq, VAProbeResp,
    CACHE_LINE_ZERO, CBO_FLUSH, CBO_INVAL, CBO_NONE, L1D_PL2_STORE_REQ_EMPTY, MEM_TYPE_CACHEABLE,
    MEM_TYPE_NC,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

// Small 4-set x 2-way L1D with 2 read ports, 4-deep resp FIFO, 4-entry Sbuffer for fast exhaustive tests.
type DUT = L1DCacheCL<4, 2, 2, 8, 4>;

#[cl_component]
struct LoadRespSink {
    #[state(default = [LoadDCacheResp {tid: 0,  idx: 0, is_frag1: false, data: 0, fault: 0, cflow_hint: 0, beat_data: DCACHE_BEAT_ZERO, exok: false }; 16])]
    pub items: [LoadDCacheResp; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<LoadDCacheResp, 16>,
}
impl LoadRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LoadRespSink {
    #[callee]
    pub fn recv(&mut self, msg: LoadDCacheResp) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct StoreRespSink {
    #[state(default = [StoreDCacheResp {tid: 0,  idx: 0, is_frag1: false, fault: 0, exok: false }; 16])]
    pub items: [StoreDCacheResp; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<StoreDCacheResp, 16>,
}
impl StoreRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl StoreRespSink {
    #[callee]
    pub fn recv(&mut self, msg: StoreDCacheResp) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct ProbeRespSink {
    #[state(default = [VAProbeResp { tag: 0, hit: false, data: 0 }; 16])]
    pub items: [VAProbeResp; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<VAProbeResp, 16>,
}
impl ProbeRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl ProbeRespSink {
    #[callee]
    pub fn recv(&mut self, msg: VAProbeResp) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct PL2LoadSink {
    #[state(default = [L1DPL2LoadReq {tid: 0, order: 0,  phys_addr: 0, size: 0, idx: 0, is_frag1: false, memory_type: 0, want_refill: false, cflow_hint: 0, bank_map: DCACHE_BANK_MAP_EMPTY, use_bank_map: false, excl: false }; 16])]
    pub items: [L1DPL2LoadReq; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<L1DPL2LoadReq, 16>,
}
impl PL2LoadSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl PL2LoadSink {
    #[callee]
    pub fn recv(&mut self, msg: L1DPL2LoadReq) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct PL2StoreSink {
    #[state(default = false)]
    pub stall: bool,
    #[state(default = [L1D_PL2_STORE_REQ_EMPTY; 16])]
    pub items: [L1DPL2StoreReq; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<L1DPL2StoreReq, 16>,
}
impl PL2StoreSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl PL2StoreSink {
    #[callee(rdy = !self.stall)]
    pub fn recv(&mut self, msg: L1DPL2StoreReq) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct AckSink {
    #[state(default = [CacheCtrlAck { tag: 0 }; 8])]
    pub items: [CacheCtrlAck; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<CacheCtrlAck, 8>,
}
impl AckSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl AckSink {
    #[callee]
    pub fn recv(&mut self, msg: CacheCtrlAck) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 8 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

#[cl_component]
struct EvictSink {
    #[state(default = [EvictNotify { line_addr: 0 }; 16])]
    pub items: [EvictNotify; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<EvictNotify, 16>,
}
impl EvictSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl EvictSink {
    #[callee]
    pub fn recv(&mut self, msg: EvictNotify) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for m in self.q.drain() {
            if self.len < 16 {
                self.items[self.len] = m;
                self.len += 1;
            }
        }
    }
}

fn mk_line(seed: u8) -> CacheLineBytes {
    let mut b = CACHE_LINE_ZERO;
    for i in 0..CACHE_BLK_SIZE {
        b[i] = seed.wrapping_add(i as u8);
    }
    b
}

#[cl_component]
struct PairedStatusSink {
    #[pending]
    pub q: PendingBatch<PairedLoadStatus, 16>,
}
impl PairedStatusSink {
    fn construct() -> Self { Self::cl_new() }
}
#[cl_impl]
impl PairedStatusSink {
    #[callee]
    pub fn recv(&mut self, msg: PairedLoadStatus) { self.q.push(msg); }
    #[commit]
    pub fn commit(&mut self) { for _m in self.q.drain() {} }
}

#[cl_component]
struct PairedRespSink {
    #[pending]
    pub q: PendingBatch<PairedLoadResp, 16>,
}
impl PairedRespSink {
    fn construct() -> Self { Self::cl_new() }
}
#[cl_impl]
impl PairedRespSink {
    #[callee]
    pub fn recv(&mut self, msg: PairedLoadResp) { self.q.push(msg); }
    #[commit]
    pub fn commit(&mut self) { for _m in self.q.drain() {} }
}

struct Harness {
    sim: Sim,
    dut: CompHandle<DUT>,
    load_resp: CompHandle<LoadRespSink>,
    store_resp: CompHandle<StoreRespSink>,
    probe_resp: CompHandle<ProbeRespSink>,
    pl2_load: CompHandle<PL2LoadSink>,
    pl2_store: CompHandle<PL2StoreSink>,
    ack: CompHandle<AckSink>,
    evict: CompHandle<EvictSink>,
    load_in: Caller<LoadToDCacheReq, ()>,
    store_in: Caller<StoreToDCacheReq, ()>,
    probe_req: Caller<VAProbeReq, ()>,
    probe_pa: Caller<VAProbePA, ()>,
    probe_cancel: Caller<VAProbeCancel, ()>,
    pl2_load_resp: Caller<L1DPL2LoadResp, ()>,
    pl2_store_resp: Caller<L1DPL2StoreResp, ()>,
    refill_in: Caller<PL2RefillPush, ()>,
    ctrl_cmd: Caller<CacheCtrlCmd, ()>,
    sbuf_empty: Caller<(), bool>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("l1d", DUT::construct());
        let snoop_ack_sink = sim.add_named("snoop_ack_sink", SnoopAckSinkCL::construct());
        bind_l1d_snoop_ack_sink(&dut, &snoop_ack_sink);
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let probe_resp = sim.add_named("probe_resp", ProbeRespSink::construct());
        let pl2_load = sim.add_named("pl2_load", PL2LoadSink::construct());
        let pl2_store = sim.add_named("pl2_store", PL2StoreSink::construct());
        let ack = sim.add_named("ack", AckSink::construct());
        let evict = sim.add_named("evict", EvictSink::construct());
        let paired_status = sim.add_named("paired_status", PairedStatusSink::construct());
        let paired_resp = sim.add_named("paired_resp", PairedRespSink::construct());
        let spec_sink = sim.add_named("spec_sink", SpecLookupSinkCL::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.lsq_dcache_load_resp, &load_resp, LoadRespSink::recv_ref());
            bind(&mut d.lsq_dcache_store_resp, &store_resp, StoreRespSink::recv_ref());
            bind(&mut d.lsq_dcache_va_probe_resp, &probe_resp, ProbeRespSink::recv_ref());
            bind(&mut d.l1d_pl2_load_req, &pl2_load, PL2LoadSink::recv_ref());
            bind(&mut d.l1d_pl2_store_req, &pl2_store, PL2StoreSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack, AckSink::recv_ref());
            bind(&mut d.evict_notify, &evict, EvictSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_status, &paired_status, PairedStatusSink::recv_ref());
            bind(&mut d.lsq_dcache_paired_load_resp, &paired_resp, PairedRespSink::recv_ref());
            bind(&mut d.pl2_lookup, &spec_sink, SpecLookupSinkCL::pl2_lookup_in_ref());
            bind(&mut d.pl2_resolve, &spec_sink, SpecLookupSinkCL::pl2_resolve_in_ref());
        }

        let mut load_in = Caller::unbound();
        let mut store_in = Caller::unbound();
        let mut probe_req = Caller::unbound();
        let mut probe_pa = Caller::unbound();
        let mut probe_cancel = Caller::unbound();
        let mut pl2_load_resp = Caller::unbound();
        let mut pl2_store_resp = Caller::unbound();
        let mut refill_in = Caller::unbound();
        let mut ctrl_cmd = Caller::unbound();
        let mut sbuf_empty = Caller::unbound();

        bind(&mut load_in, &dut, DUT::lsq_dcache_load_pa_req_ref());
        bind(&mut store_in, &dut, DUT::lsq_dcache_store_pa_req_ref());
        bind(&mut probe_req, &dut, DUT::lsq_dcache_va_probe_req_ref());
        bind(&mut probe_pa, &dut, DUT::lsq_dcache_va_probe_pa_ref());
        bind(&mut probe_cancel, &dut, DUT::lsq_dcache_va_probe_cancel_ref());
        bind(&mut pl2_load_resp, &dut, DUT::l1d_pl2_load_resp_ref());
        bind(&mut pl2_store_resp, &dut, DUT::l1d_pl2_store_resp_ref());
        bind(&mut refill_in, &dut, DUT::pl2_refill_push_ref());
        bind(&mut ctrl_cmd, &dut, DUT::cache_ctrl_cmd_ref());
        bind(&mut sbuf_empty, &dut, DUT::sbuf_empty_ref());

        sim.declare_external(&load_in);
        sim.declare_external(&store_in);
        sim.declare_external(&probe_req);
        sim.declare_external(&probe_pa);
        sim.declare_external(&probe_cancel);
        sim.declare_external(&pl2_load_resp);
        sim.declare_external(&pl2_store_resp);
        sim.declare_external(&refill_in);
        sim.declare_external(&ctrl_cmd);
        sim.declare_external(&sbuf_empty);
        sim.elaborate().expect("elaborate L1DCacheCL");

        Harness {
            sim,
            dut,
            load_resp,
            store_resp,
            probe_resp,
            pl2_load,
            pl2_store,
            ack,
            evict,
            load_in,
            store_in,
            probe_req,
            probe_pa,
            probe_cancel,
            pl2_load_resp,
            pl2_store_resp,
            refill_in,
            ctrl_cmd,
            sbuf_empty,
        }
    }
}

#[test]
fn test_load_miss_refill_hit_and_clean_evict_notify() {
    let mut h = Harness::new(None);
    let li = h.load_in.clone();
    let rf = h.refill_in.clone();

    // 1. Load miss to 0x1000 -> forwarded to PL2 with want_refill=true (no allocation).
    h.sim.tick_with(|| {
        li.call(LoadToDCacheReq {
            paddr: 0x1000,
            size: 4,
            idx: 3,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: 7,
            ..LoadToDCacheReq::default()
        })
    });
    h.sim.tick();
    assert_eq!(h.pl2_load.borrow().len, 1);
    assert!(h.pl2_load.borrow().items[0].want_refill);
    assert_eq!(h.pl2_load.borrow().items[0].cflow_hint, 7);

    // 2. Push refill for 0x1000 AND issue same-cycle load to 0x1000 (P4 staged-refill hit!).
    let line = mk_line(0x10);
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x1000,
            line_data: line,
        });
        li.call(LoadToDCacheReq {
            paddr: 0x1000,
            size: 4,
            idx: 4,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: 9,
            ..LoadToDCacheReq::default()
        });
    });
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.load_resp.borrow().len, 1);
    let resp = h.load_resp.borrow().items[0];
    assert_eq!(resp.idx, 4);
    assert_eq!(resp.cflow_hint, 9);
    assert_eq!(resp.fault, 0);
    assert_eq!(resp.data, u32::from_le_bytes([0x10, 0x11, 0x12, 0x13]) as u64);

    // 3. Fill set 0 (2-way) with 0x1100 and 0x1200 -> 3rd line evicts a clean victim with evict_notify!
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x1100,
            line_data: mk_line(0x20),
        })
    });
    h.sim.tick();
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x1200,
            line_data: mk_line(0x30),
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.evict.borrow().len, 1);
    assert_eq!(h.evict.borrow().items[0].line_addr, 0x1000);
}

#[test]
fn test_sbuffer_absorb_freshest_overlay_drain_merge_and_nc_exclusion() {
    let mut h = Harness::new(None);
    // Stall PL2 store channel briefly so absorbed store stays live in Sbuffer for observation!
    h.pl2_store.borrow_mut().stall = true;

    let si = h.store_in.clone();
    let li = h.load_in.clone();
    let pr = h.pl2_load_resp.clone();
    let se = h.sbuf_empty.clone();

    // Absorb 4-byte store 0xAABBCCDD at 0x2004 -> completes immediately with fault=0!
    h.sim.tick_with(|| {
        si.call(StoreToDCacheReq {
            phys_addr: 0x2004,
            size: 4,
            data: 0xAABB_CCDD,
            cbo_type: CBO_NONE,
            idx: 5,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            barrier: false,
            ..StoreToDCacheReq::default()
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.store_resp.borrow().len, 1);
    assert_eq!(h.store_resp.borrow().items[0].idx, 5);
    assert_eq!(h.store_resp.borrow().items[0].fault, 0);

    // Sbuffer is non-empty; load hitting Sbuffer-only covered span returns 0xAABBCCDD without PL2 traffic!
    let mut empty = true;
    h.sim.tick_with(|| {
        empty = se.call(());
        li.call(LoadToDCacheReq {
            paddr: 0x2004,
            size: 4,
            idx: 6,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: 6,
            ..LoadToDCacheReq::default()
        });
    });
    assert!(!empty);
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.pl2_load.borrow().len, 0);
    assert_eq!(h.load_resp.borrow().len, 1);
    assert_eq!(h.load_resp.borrow().items[0].data, 0xAABB_CCDD);

    // PL2 load-miss response relay overlays buffered bytes on echoed span (0x2002..0x2006)!
    h.sim.tick_with(|| {
        pr.call(L1DPL2LoadResp {tid: 0,
            idx: 7,
            is_frag1: false,
            data: 0x1122_3344, // bytes at +2,+3,+4,+5 -> +4,+5 overlaid by 0xDD, 0xCC!
            fault: 0,
            cflow_hint: 7,
            phys_addr: 0x2002,
            size: 4,
                    beat_data: DCACHE_BEAT_ZERO,
            bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            exok: false,
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.load_resp.borrow().len, 2);
    assert_eq!(h.load_resp.borrow().items[1].data, 0xCCDD_3344);

    // Unstall PL2 store channel -> Sbuffer drains fire-and-forget masked cacheline write (line_mask != 0)!
    h.pl2_store.borrow_mut().stall = false;
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.pl2_store.borrow().len, 1);
    let dr = h.pl2_store.borrow().items[0];
    assert_eq!(dr.phys_addr, 0x2000);
    assert_eq!(dr.line_mask, 0xF0u64); // bytes 4..7

    // NC load forwards with want_refill=false!
    h.sim.tick_with(|| {
        li.call(LoadToDCacheReq {
            paddr: 0x3000,
            size: 4,
            idx: 8,
            is_frag1: false,
            memory_type: MEM_TYPE_NC,
            cflow_hint: 8,
            ..LoadToDCacheReq::default()
        })
    });
    h.sim.tick();
    assert_eq!(h.pl2_load.borrow().len, 1);
    assert!(!h.pl2_load.borrow().items[0].want_refill);
}

#[test]
fn test_vipt_va_probe_cancel_cbo_maintenance_and_fst_trace() {
    let mut h = Harness::new(Some(42));
    let rf = h.refill_in.clone();
    let pq = h.probe_req.clone();
    let pp = h.probe_pa.clone();
    let pc = h.probe_cancel.clone();
    let cc = h.ctrl_cmd.clone();

    // Load 0x4000 via refill push.
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x4000,
            line_data: mk_line(0x50),
        })
    });
    h.sim.tick();

    // Two-phase VA probe hit (tag 1) + ADR 0059 VA probe cancel (tag 2).
    h.sim.tick_with(|| {
        pq.call(VAProbeReq {
            tag: 1,
            vaddr: 0x4000,
            memory_type: 0,
        });
        pq.call(VAProbeReq {
            tag: 2,
            vaddr: 0x4040,
            memory_type: 0,
        });
    });
    h.sim.tick();
    h.sim.tick_with(|| {
        pp.call(VAProbePA {
            tag: 1,
            paddr: 0x4000,
            memory_type: MEM_TYPE_CACHEABLE,
        });
        pc.call(VAProbeCancel { tag: 2 });
    });
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.probe_resp.borrow().len, 2);
    assert!(h.probe_resp.borrow().items[0].hit);
    assert_eq!(h.probe_resp.borrow().items[0].tag, 1);
    assert!(!h.probe_resp.borrow().items[1].hit);
    assert_eq!(h.probe_resp.borrow().items[1].tag, 2);

    // CacheCtrl INVAL on 0x4000 -> invalidates line, emits evict_notify + cache_ctrl_ack!
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd {
            op: CBO_INVAL,
            line_addr: 0x4000,
            tag: 0x12,
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.ack.borrow().len, 1);
    assert_eq!(h.ack.borrow().items[0].tag, 0x12);
    assert_eq!(h.evict.borrow().len, 1);
    assert_eq!(h.evict.borrow().items[0].line_addr, 0x4000);

    // Same-cycle CacheCtrl FLUSH suppresses refill push to same line (no eviction, ack emitted).
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x5000,
            line_data: mk_line(0x70),
        });
        cc.call(CacheCtrlCmd {
            op: CBO_FLUSH,
            line_addr: 0x5000,
            tag: 0x34,
        });
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.ack.borrow().len, 2);
    assert_eq!(h.ack.borrow().items[1].tag, 0x34);
    assert!(!h.dut.borrow().state_tag_valid[0][0]);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_l1dcache_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = &h.pl2_store_resp;
}

#[test]
fn test_bank_map_load_miss_pl2_relay_and_sbuf_overlay() {
    let mut h = Harness::new(None);
    let ld = h.load_in.clone();
    let st = h.store_in.clone();
    let pr = h.pl2_load_resp.clone();

    // Non-contiguous bank_map: bank 0 -> offset 0, bank 1 -> offset 17 (1 + 16*1), bank 2 -> offset 34 (2 + 16*2)
    let mut bm = DCACHE_BANK_MAP_EMPTY;
    bm[0] = DcacheBankByte { present: true, bankaddr: 0 };
    bm[1] = DcacheBankByte { present: true, bankaddr: 1 };
    bm[2] = DcacheBankByte { present: true, bankaddr: 2 };

    // 1. Issue bank-mapped load that misses L1D -> forwarded to PL2 with bank_map & excl.
    h.sim.tick_with(|| {
        ld.call(LoadToDCacheReq {tid: 0, order: 0,
            paddr: 0x6000,
            size: 16,
            idx: 7,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: 11,
            bank_map: bm,
            use_bank_map: true,
            excl: true,
        });
    });
    h.sim.tick();
    assert_eq!(h.pl2_load.borrow().len, 1);
    let fwd = h.pl2_load.borrow().items[0];
    assert!(fwd.use_bank_map);
    assert!(fwd.excl);
    assert_eq!(fwd.bank_map[1].bankaddr, 1);

    // 2. Stall PL2 store drain and absorb a store to byte offset 17 (0x6011) into Sbuffer.
    h.pl2_store.borrow_mut().stall = true;
    h.sim.tick_with(|| {
        st.call(StoreToDCacheReq {tid: 0, order: 0,
            phys_addr: 0x6011,
            size: 1,
            data: 0xEE,
            cbo_type: CBO_NONE,
            idx: 1,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            barrier: false,
            beat_data: DCACHE_BEAT_ZERO,
            bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            excl: false,
        });
    });

    // 3. Return PL2 beat_data = [0x11, 0x22, 0x33, ...]. The load is
    // exclusive: §3.1 bypass class, so the §3.5 relay must NOT overlay
    // the Sbuffer byte at bank 1 (offset 17); system bytes stand.
    let mut pl2_beat = DCACHE_BEAT_ZERO;
    pl2_beat[0] = 0x11;
    pl2_beat[1] = 0x22;
    pl2_beat[2] = 0x33;
    h.sim.tick_with(|| {
        pr.call(L1DPL2LoadResp {tid: 0,
            idx: 7,
            is_frag1: false,
            data: 0,
            fault: 0,
            cflow_hint: 11,
            phys_addr: 0x6000,
            size: 16,
            beat_data: pl2_beat,
            bank_map: bm,
            use_bank_map: true,
            exok: true,
        });
    });
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.load_resp.borrow().len, 1);
    let resp = h.load_resp.borrow().items[0];
    assert_eq!(resp.idx, 7);
    assert_eq!(resp.cflow_hint, 11);
    assert!(resp.exok);
    assert_eq!(resp.beat_data[0], 0x11);
    assert_eq!(resp.beat_data[1], 0x22, "exclusive relay must not overlay Sbuffer bytes");
    assert_eq!(resp.beat_data[2], 0x33);

    // 4. Same span as an ordinary cacheable miss: §3.5 overlay applies,
    // so the Sbuffer-fresh byte replaces bank 1 (offset 17) -> 0xEE.
    h.sim.tick_with(|| {
        ld.call(LoadToDCacheReq {tid: 0, order: 0,
            paddr: 0x6000,
            size: 16,
            idx: 8,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            cflow_hint: 12,
            bank_map: bm,
            use_bank_map: true,
            excl: false,
        });
    });
    h.sim.tick();
    assert_eq!(h.pl2_load.borrow().len, 2);
    assert!(h.pl2_load.borrow().items[1].want_refill);
    h.sim.tick_with(|| {
        pr.call(L1DPL2LoadResp {tid: 0,
            idx: 8,
            is_frag1: false,
            data: 0,
            fault: 0,
            cflow_hint: 12,
            phys_addr: 0x6000,
            size: 16,
            beat_data: pl2_beat,
            bank_map: bm,
            use_bank_map: true,
            exok: false,
        });
    });
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.load_resp.borrow().len, 2);
    let resp = h.load_resp.borrow().items[1];
    assert_eq!(resp.idx, 8);
    assert_eq!(resp.beat_data[0], 0x11);
    assert_eq!(resp.beat_data[1], 0xEE, "Sbuffer-fresh byte must overlay PL2 beat_data");
    assert_eq!(resp.beat_data[2], 0x33);
}

fn store_req(addr: u64, data: u64, idx: usize) -> StoreToDCacheReq {
    StoreToDCacheReq {
        phys_addr: addr,
        size: 4,
        data,
        cbo_type: CBO_NONE,
        idx,
        memory_type: MEM_TYPE_CACHEABLE,
        ..StoreToDCacheReq::default()
    }
}

fn load_req(addr: u64, idx: usize) -> LoadToDCacheReq {
    LoadToDCacheReq {
        paddr: addr,
        size: 4,
        idx,
        memory_type: MEM_TYPE_CACHEABLE,
        cflow_hint: idx,
        ..LoadToDCacheReq::default()
    }
}

#[test]
fn test_s4_full_sbuffer_merge_held_alloc_and_oldest_drain() {
    let mut h = Harness::new(None);
    h.pl2_store.borrow_mut().stall = true;
    let si = h.store_in.clone();
    let li = h.load_in.clone();
    // Fill all 4 Sbuffer entries (drain stalled).
    for (i, la) in [0x2000u64, 0x2100, 0x2200, 0x2300].iter().enumerate() {
        h.sim.tick_with(|| si.call(store_req(*la, 0x10 + i as u64, i)));
        h.sim.tick();
        h.sim.tick();
    }
    assert_eq!(h.store_resp.borrow().len, 4);
    // §3.9: a full buffer still accepts an eligible merge.
    h.sim.tick_with(|| si.call(store_req(0x2004, 0xAABB_CCDD, 9)));
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.store_resp.borrow().len, 5);
    assert!(!h.store_resp.borrow().items[4].exok);
    // A new-line alloc holds with no response; a same-line load holds too.
    h.sim.tick_with(|| {
        si.call(store_req(0x2400, 0x1234_5678, 10));
        li.call(load_req(0x2400, 11));
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.store_resp.borrow().len, 5);
    assert_eq!(h.load_resp.borrow().len, 0);
    assert_eq!(h.pl2_load.borrow().len, 0);
    // Unstall: oldest eligible drains first, merged bytes included.
    h.pl2_store.borrow_mut().stall = false;
    for _ in 0..8 {
        h.sim.tick();
    }
    assert!(h.pl2_store.borrow().len >= 2);
    assert_eq!(h.pl2_store.borrow().items[0].phys_addr, 0x2000);
    assert_eq!(h.pl2_store.borrow().items[0].line_mask, 0xFF);
    assert_eq!(h.pl2_store.borrow().items[1].phys_addr, 0x2100);
    // Held alloc absorbed once an entry freed; held load got its bytes.
    assert_eq!(h.store_resp.borrow().len, 6);
    assert_eq!(h.load_resp.borrow().len, 1);
    assert_eq!(h.load_resp.borrow().items[0].data, 0x1234_5678);
}

#[test]
fn test_s4_barrier_drains_entry_first_and_ordered_entry_rejects_merge() {
    let mut h = Harness::new(None);
    h.pl2_store.borrow_mut().stall = true;
    let si = h.store_in.clone();
    h.sim.tick_with(|| si.call(store_req(0x2000, 0xAAAA, 1)));
    h.sim.tick();
    h.sim.tick();
    h.sim.tick_with(|| si.call(store_req(0x2100, 0xBBBB, 2)));
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.store_resp.borrow().len, 2);
    // Barrier against the live 0x2100 entry holds (§3.9).
    let mut barrier = store_req(0x2104, 0xCCCC, 3);
    barrier.barrier = true;
    h.sim.tick_with(|| si.call(barrier));
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.store_resp.borrow().len, 2);
    // Unstall: 0x2000 then pre-barrier 0x2100 drain before barrier absorbs.
    h.pl2_store.borrow_mut().stall = false;
    for _ in 0..8 {
        if h.pl2_store.borrow().len == 2 {
            break;
        }
        h.sim.tick();
    }
    h.sim.tick(); // barrier absorbs; stall before its ordered entry drains
    h.pl2_store.borrow_mut().stall = true;
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.pl2_store.borrow().items[0].phys_addr, 0x2000);
    assert_eq!(h.pl2_store.borrow().items[1].phys_addr, 0x2100);
    assert_eq!(h.pl2_store.borrow().items[1].line_mask, 0xF);
    assert_eq!(h.store_resp.borrow().len, 3);
    // Barrier entry is ordered: a later merge holds until it drains.
    // (Fresh line, drain stalled from the start for determinism.)
    for _ in 0..4 {
        h.sim.tick();
    }
    h.pl2_store.borrow_mut().stall = true;
    let mut barrier2 = store_req(0x2200, 0xEEEE, 5);
    barrier2.barrier = true;
    h.sim.tick_with(|| si.call(barrier2));
    h.sim.tick();
    h.sim.tick();
    let resp_before = h.store_resp.borrow().len;
    h.sim.tick_with(|| si.call(store_req(0x2208, 0xDDDD, 6)));
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.store_resp.borrow().len, resp_before);
    h.pl2_store.borrow_mut().stall = false;
    for _ in 0..8 {
        h.sim.tick();
    }
    assert_eq!(h.store_resp.borrow().len, resp_before + 1);
    // Drain order: barrier entry (mask 0xF) before the held merge entry.
    let n = h.pl2_store.borrow().len;
    assert_eq!(h.pl2_store.borrow().items[n - 2].phys_addr, 0x2200);
    assert_eq!(h.pl2_store.borrow().items[n - 2].line_mask, 0xF);
    assert_eq!(h.pl2_store.borrow().items[n - 1].phys_addr, 0x2200);
    assert_eq!(h.pl2_store.borrow().items[n - 1].line_mask, 0xF00);
}

#[test]
fn test_s4_exclusive_bypasses_local_hit_and_absorb() {
    let mut h = Harness::new(None);
    let si = h.store_in.clone();
    let li = h.load_in.clone();
    let rf = h.refill_in.clone();
    let pr = h.pl2_load_resp.clone();
    let ps = h.pl2_store_resp.clone();
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x2000,
            line_data: mk_line(0x40),
        })
    });
    h.sim.tick();
    // Cacheable exclusive load must not local-hit with a fabricated verdict.
    let mut excl_load = load_req(0x2000, 1);
    excl_load.excl = true;
    h.sim.tick_with(|| li.call(excl_load));
    h.sim.tick();
    assert_eq!(h.load_resp.borrow().len, 0);
    assert_eq!(h.pl2_load.borrow().len, 1);
    assert!(h.pl2_load.borrow().items[0].excl);
    assert!(!h.pl2_load.borrow().items[0].want_refill);
    h.sim.tick_with(|| {
        pr.call(L1DPL2LoadResp {
            idx: 1,
            data: 0x99,
            phys_addr: 0x2000,
            size: 4,
            exok: true,
            ..L1DPL2LoadResp::default()
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.load_resp.borrow().len, 1);
    assert!(h.load_resp.borrow().items[0].exok);
    // Exclusive store waits for the Sbuffer, then takes the ordered path.
    h.pl2_store.borrow_mut().stall = true;
    h.sim.tick_with(|| si.call(store_req(0x2100, 0x77, 2)));
    h.sim.tick();
    h.sim.tick();
    let mut excl_store = store_req(0x2000, 0x55, 3);
    excl_store.excl = true;
    h.sim.tick_with(|| si.call(excl_store));
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.store_resp.borrow().len, 1); // only the absorbed store
    h.pl2_store.borrow_mut().stall = false;
    for _ in 0..5 {
        h.sim.tick();
    }
    // Drain write first, then the ordered exclusive beat (line_mask = 0).
    assert_eq!(h.pl2_store.borrow().items[0].phys_addr, 0x2100);
    assert_ne!(h.pl2_store.borrow().items[0].line_mask, 0);
    assert_eq!(h.pl2_store.borrow().items[1].phys_addr, 0x2000);
    assert_eq!(h.pl2_store.borrow().items[1].line_mask, 0);
    // Spec 1.10: the ordered beat carries excl; the drain does not.
    assert!(h.pl2_store.borrow().items[1].excl);
    assert!(!h.pl2_store.borrow().items[0].excl);
    assert_eq!(h.store_resp.borrow().len, 1);
    h.sim.tick_with(|| {
        ps.call(L1DPL2StoreResp {tid: 0,
            idx: 3,
            is_frag1: false,
            fault: 0,
            exok: true,
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.store_resp.borrow().len, 2);
    assert_eq!(h.store_resp.borrow().items[1].idx, 3);
    // Spec 1.11/3.5: PL2 exok verdict relays, not hardcoded false.
    assert!(h.store_resp.borrow().items[1].exok);
}

#[test]
fn test_s5_refill_lowest_invalid_suppressed_invisible_unaligned_and_fault_zero() {
    let mut h = Harness::new(None);
    let li = h.load_in.clone();
    let rf = h.refill_in.clone();
    let cc = h.ctrl_cmd.clone();
    let pr = h.pl2_load_resp.clone();
    // Set 0 (4 sets): 0x2000 way0, 0x2100 way1. Touch 0x2100 so the tree
    // points at 0x2000, then invalidate 0x2100.
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x2000,
            line_data: mk_line(0x10),
        })
    });
    h.sim.tick();
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x2100,
            line_data: mk_line(0x20),
        })
    });
    h.sim.tick();
    h.sim.tick_with(|| li.call(load_req(0x2100, 1)));
    h.sim.tick();
    h.sim.tick();
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd {
            op: CBO_INVAL,
            line_addr: 0x2100,
            tag: 1,
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.evict.borrow().len, 1);
    // §2.2: refill takes the invalid way, evicting nothing.
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x2200,
            line_data: mk_line(0x30),
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.evict.borrow().len, 1);
    h.sim.tick_with(|| li.call(load_req(0x2000, 2)));
    h.sim.tick();
    h.sim.tick();
    let n = h.load_resp.borrow().len;
    assert_eq!(h.load_resp.borrow().items[n - 1].data, 0x1312_1110);
    // Same-cycle INVAL suppresses the refill and holds the load; the load
    // then misses to PL2 instead of seeing staged or resident bytes.
    let pl2_before = h.pl2_load.borrow().len;
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x2000,
            line_data: mk_line(0x60),
        });
        cc.call(CacheCtrlCmd {
            op: CBO_INVAL,
            line_addr: 0x2000,
            tag: 2,
        });
        li.call(load_req(0x2000, 3));
    });
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.pl2_load.borrow().len, pl2_before + 1);
    // Unaligned push installs its aligned line.
    h.sim.tick_with(|| {
        rf.call(PL2RefillPush {
            line_addr: 0x3010,
            line_data: mk_line(0x70),
        })
    });
    h.sim.tick();
    h.sim.tick_with(|| li.call(load_req(0x3000, 4)));
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    let n = h.load_resp.borrow().len;
    assert_eq!(h.load_resp.borrow().items[n - 1].idx, 4);
    assert_eq!(h.load_resp.borrow().items[n - 1].data, 0x7372_7170);
    // Fault relay supplies no usable data.
    h.sim.tick_with(|| {
        pr.call(L1DPL2LoadResp {
            idx: 9,
            data: 0xDEAD_BEEF,
            fault: 5,
            phys_addr: 0x3000,
            size: 4,
            ..L1DPL2LoadResp::default()
        })
    });
    h.sim.tick();
    h.sim.tick();
    let n = h.load_resp.borrow().len;
    assert_eq!(h.load_resp.borrow().items[n - 1].fault, 5);
    assert_eq!(h.load_resp.borrow().items[n - 1].data, 0);
}

#[test]
fn test_s4_dual_inval_drops_both_sbuffer_entries() {
    let mut h = Harness::new(None);
    h.pl2_store.borrow_mut().stall = true;
    let si = h.store_in.clone();
    let cc = h.ctrl_cmd.clone();
    let se = h.sbuf_empty.clone();
    h.sim.tick_with(|| si.call(store_req(0x2000, 0x11, 1)));
    h.sim.tick();
    h.sim.tick();
    h.sim.tick_with(|| si.call(store_req(0x2100, 0x22, 2)));
    h.sim.tick();
    h.sim.tick();
    // Store-port INVAL of 0x2000 and CacheCtrl INVAL of 0x2100 same cycle:
    // both drops land (previously one slot overwrote the other).
    let mut inval = store_req(0x2000, 0, 3);
    inval.cbo_type = CBO_INVAL;
    h.sim.tick_with(|| {
        si.call(inval);
        cc.call(CacheCtrlCmd {
            op: CBO_INVAL,
            line_addr: 0x2100,
            tag: 7,
        });
    });
    // The store-port INVAL beat needs the PL2 store channel; unstall it.
    h.pl2_store.borrow_mut().stall = false;
    h.sim.tick();
    h.sim.tick();
    h.sim.tick();
    let mut empty = false;
    h.sim.tick_with(|| empty = se.call(()));
    assert!(empty);
    for _ in 0..4 {
        h.sim.tick();
    }
    // Only the store-port maintenance beat reached PL2; no drain writes.
    assert_eq!(h.pl2_store.borrow().len, 1);
    assert_eq!(h.pl2_store.borrow().items[0].cbo_type, CBO_INVAL);
    assert_eq!(h.ack.borrow().len, 1);
}
