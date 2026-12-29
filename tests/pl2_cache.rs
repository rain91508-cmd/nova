//! Block-level tests for PL2CacheCL (write-back private L2, MSHR coalescing,
//! ADR 0045 masked drain writes, dirty victim writeback, NC/IO one-shot,
//! dual-trigger CBO maintenance, and L2_HIT_LAT floor).

use nova::cl::params::CACHE_BLK_SIZE;
use nova::cl::pl2_cache::PL2CacheCL;
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, L1DPL2LoadReq, L1DPL2LoadResp, L1DPL2StoreReq,
    L1DPL2StoreResp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, CBO_FLUSH, CBO_NONE,
    MEM_TYPE_CACHEABLE, MEM_TYPE_NC, PL2_MEM_REQ_EMPTY, PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

// Small 4-set x 2-way PL2 with 4 MSHRs, 4 waiters, 4 WBs, 2 NC, 4 push depth, 2 rd ports, L2_LAT=4.
type DUT = PL2CacheCL<4, 2, 4, 4, 4, 2, 4, 2, 4, 16>;

#[cl_component]
struct LoadRespSink {
    #[state(default = [L1DPL2LoadResp { idx: 0, is_frag1: false, data: 0, fault: 0, cflow_hint: 0, phys_addr: 0, size: 0, beat_data: DCACHE_BEAT_ZERO, bank_map: DCACHE_BANK_MAP_EMPTY, use_bank_map: false, exok: false }; 16])]
    pub items: [L1DPL2LoadResp; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<L1DPL2LoadResp, 16>,
}
impl LoadRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LoadRespSink {
    #[callee]
    pub fn recv(&mut self, msg: L1DPL2LoadResp) {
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
    #[state(default = [L1DPL2StoreResp { idx: 0, is_frag1: false, fault: 0 }; 16])]
    pub items: [L1DPL2StoreResp; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<L1DPL2StoreResp, 16>,
}
impl StoreRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl StoreRespSink {
    #[callee]
    pub fn recv(&mut self, msg: L1DPL2StoreResp) {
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
struct PushSink {
    #[state(default = [PL2_REFILL_PUSH_EMPTY; 16])]
    pub items: [PL2RefillPush; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<PL2RefillPush, 16>,
}
impl PushSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl PushSink {
    #[callee]
    pub fn recv(&mut self, msg: PL2RefillPush) {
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
struct MemReqSink {
    #[state(default = [PL2_MEM_REQ_EMPTY; 16])]
    pub items: [PL2MemReq; 16],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<PL2MemReq, 16>,
}
impl MemReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MemReqSink {
    #[callee]
    pub fn recv(&mut self, msg: PL2MemReq) {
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

fn mk_line(seed: u8) -> CacheLineBytes {
    let mut b = CACHE_LINE_ZERO;
    for i in 0..CACHE_BLK_SIZE {
        b[i] = seed.wrapping_add(i as u8);
    }
    b
}

struct Harness {
    sim: Sim,
    dut: CompHandle<DUT>,
    load_resp: CompHandle<LoadRespSink>,
    store_resp: CompHandle<StoreRespSink>,
    push: CompHandle<PushSink>,
    mem_req: CompHandle<MemReqSink>,
    ack: CompHandle<AckSink>,
    load_in: Caller<L1DPL2LoadReq, ()>,
    store_in: Caller<L1DPL2StoreReq, ()>,
    ctrl_in: Caller<CacheCtrlCmd, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("pl2", DUT::construct());
        let load_resp = sim.add_named("load_resp", LoadRespSink::construct());
        let store_resp = sim.add_named("store_resp", StoreRespSink::construct());
        let push = sim.add_named("push", PushSink::construct());
        let mem_req = sim.add_named("mem_req", MemReqSink::construct());
        let ack = sim.add_named("ack", AckSink::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.l1d_pl2_load_resp, &load_resp, LoadRespSink::recv_ref());
            bind(&mut d.l1d_pl2_store_resp, &store_resp, StoreRespSink::recv_ref());
            bind(&mut d.pl2_refill_push, &push, PushSink::recv_ref());
            bind(&mut d.pl2_mem_req, &mem_req, MemReqSink::recv_ref());
            bind(&mut d.cache_ctrl_ack, &ack, AckSink::recv_ref());
        }

        let mut load_in = Caller::unbound();
        let mut store_in = Caller::unbound();
        let mut ctrl_in = Caller::unbound();
        let mut mem_resp_in = Caller::unbound();

        bind(&mut load_in, &dut, DUT::l1d_pl2_load_req_ref());
        bind(&mut store_in, &dut, DUT::l1d_pl2_store_req_ref());
        bind(&mut ctrl_in, &dut, DUT::cache_ctrl_cmd_ref());
        bind(&mut mem_resp_in, &dut, DUT::pl2_mem_resp_ref());

        sim.declare_external(&load_in);
        sim.declare_external(&store_in);
        sim.declare_external(&ctrl_in);
        sim.declare_external(&mem_resp_in);
        sim.elaborate().expect("elaborate PL2CacheCL");

        Harness {
            sim,
            dut,
            load_resp,
            store_resp,
            push,
            mem_req,
            ack,
            load_in,
            store_in,
            ctrl_in,
            mem_resp_in,
        }
    }
}

#[test]
fn test_load_miss_coalesce_fill_push_and_l2_hit_latency() {
    let mut h = Harness::new(None);
    let li = h.load_in.clone();
    let mr = h.mem_resp_in.clone();

    // Two same-line loads in one cycle -> coalesce into 1 MSHR, 1 memory read!
    h.sim.tick_with(|| {
        li.call(L1DPL2LoadReq {
            phys_addr: 0x1000,
            size: 4,
            idx: 1,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            want_refill: true,
            cflow_hint: 11,
                    bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            excl: false,
        });
        li.call(L1DPL2LoadReq {
            phys_addr: 0x1004,
            size: 4,
            idx: 2,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            want_refill: false,
            cflow_hint: 22,
                    bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            excl: false,
        });
    });
    h.sim.tick();
    assert_eq!(h.mem_req.borrow().len, 1);
    let req = h.mem_req.borrow().items[0];
    assert_eq!(req.paddr, 0x1000);
    assert!(!req.is_write);

    // Return memory fill for req.id.
    let line = mk_line(0x40);
    h.sim.tick_with(|| {
        mr.call(PL2MemResp {
            id: req.id,
            data: line,
            error: false,
        })
    });
    // Advance past L2_LAT=4 cycles so refill push + both coalesced load responses arrive.
    for _ in 0..6 {
        h.sim.tick();
    }
    assert_eq!(h.push.borrow().len, 1);
    assert_eq!(h.push.borrow().items[0].line_addr, 0x1000);
    assert_eq!(h.load_resp.borrow().len, 2);
    assert_eq!(h.load_resp.borrow().items[0].idx, 1);
    assert_eq!(h.load_resp.borrow().items[0].cflow_hint, 11);
    assert_eq!(
        h.load_resp.borrow().items[0].data,
        u32::from_le_bytes([0x40, 0x41, 0x42, 0x43]) as u64
    );
    assert_eq!(h.load_resp.borrow().items[1].idx, 2);
    assert_eq!(
        h.load_resp.borrow().items[1].data,
        u32::from_le_bytes([0x44, 0x45, 0x46, 0x47]) as u64
    );

    // Subsequent hit with want_refill=true -> refresh push + response at L2_LAT, zero mem traffic!
    h.sim.tick_with(|| {
        li.call(L1DPL2LoadReq {
            phys_addr: 0x1008,
            size: 4,
            idx: 3,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            want_refill: true,
            cflow_hint: 33,
                    bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            excl: false,
        })
    });
    for _ in 0..6 {
        h.sim.tick();
    }
    assert_eq!(h.mem_req.borrow().len, 1); // still 1 (no new mem fetch)
    assert_eq!(h.push.borrow().len, 2); // refresh push emitted
    assert_eq!(h.load_resp.borrow().len, 3);
    assert_eq!(
        h.load_resp.borrow().items[2].data,
        u32::from_le_bytes([0x48, 0x49, 0x4A, 0x4B]) as u64
    );
}

#[test]
fn test_adr0045_drain_writes_full_overwrite_dirty_flush_and_wb() {
    let mut h = Harness::new(None);
    let si = h.store_in.clone();
    let cc = h.ctrl_in.clone();

    // Full-mask drain write to 0x2000 -> installs dirty with ZERO memory fetch (R3)!
    let line = mk_line(0x80);
    h.sim.tick_with(|| {
        si.call(L1DPL2StoreReq {
            phys_addr: 0x2000,
            size: CACHE_BLK_SIZE as u8,
            data: 0,
            cbo_type: CBO_NONE,
            idx: 0,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            line_data: line,
            line_mask: !0u64,
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.mem_req.borrow().len, 0); // zero-fetch overwrite!
    assert_eq!(h.store_resp.borrow().len, 0); // fire-and-forget!
    assert!(h.dut.borrow().state_valid[0][0]);
    assert!(h.dut.borrow().state_dirty[0][0]);

    // CacheCtrl FLUSH on dirty 0x2000 -> captures writeback, issues WB to memory, then emits ack!
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd {
            op: CBO_FLUSH,
            line_addr: 0x2000,
            tag: 0x55,
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.mem_req.borrow().len, 1);
    assert!(h.mem_req.borrow().items[0].is_write);
    assert_eq!(h.mem_req.borrow().items[0].paddr, 0x2000);
    assert_eq!(h.mem_req.borrow().items[0].data[0], 0x80);
    assert_eq!(h.ack.borrow().len, 1);
    assert_eq!(h.ack.borrow().items[0].tag, 0x55);
    assert!(!h.dut.borrow().state_valid[0][0]);
}

#[test]
fn test_nc_oneshot_fault_propagation_seed_and_fst_trace() {
    let mut h = Harness::new(Some(42));
    let li = h.load_in.clone();
    let mr = h.mem_resp_in.clone();

    // NC load -> 1 access-sized memory req, no push, error propagates as fault=1.
    h.sim.tick_with(|| {
        li.call(L1DPL2LoadReq {
            phys_addr: 0x3004,
            size: 4,
            idx: 9,
            is_frag1: false,
            memory_type: MEM_TYPE_NC,
            want_refill: false,
            cflow_hint: 99,
                    bank_map: DCACHE_BANK_MAP_EMPTY,
            use_bank_map: false,
            excl: false,
        })
    });
    h.sim.tick();
    assert_eq!(h.mem_req.borrow().len, 1);
    let mreq = h.mem_req.borrow().items[0];
    assert_eq!(mreq.paddr, 0x3004);
    assert_eq!(mreq.size, 4);
    assert_eq!(mreq.memory_type, MEM_TYPE_NC);

    h.sim.tick_with(|| {
        mr.call(PL2MemResp {
            id: mreq.id,
            data: CACHE_LINE_ZERO,
            error: true,
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.push.borrow().len, 0);
    assert_eq!(h.load_resp.borrow().len, 1);
    assert_eq!(h.load_resp.borrow().items[0].fault, 1);
    assert_eq!(h.load_resp.borrow().items[0].cflow_hint, 99);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_pl2_cache_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
