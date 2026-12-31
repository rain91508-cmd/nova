//! Block-level tests for PL2CacheCL (write-back private L2, MSHR coalescing,
//! ADR 0045 masked drain writes, dirty victim writeback, NC/IO one-shot,
//! dual-trigger CBO maintenance, and L2_HIT_LAT floor).

use nova::cl::params::CACHE_BLK_SIZE;
use nova::cl::pl2_cache::{bind_pl2_service_sink, PL2CacheCL, PL2ServiceSinkCL};
use nova::cl::types::{
    CacheCtrlAck, CacheCtrlCmd, CacheLineBytes, DcacheBankByte, L1DPL2LoadReq, L1DPL2LoadResp,
    L1DPL2StoreReq, L1DPL2StoreResp, PL2MemReq, PL2MemResp, PL2RefillPush, CACHE_LINE_ZERO,
    CBO_FLUSH, CBO_NONE, CBO_ZERO, DCACHE_BANK_MAP_EMPTY, DCACHE_BEAT_ZERO, MEM_TYPE_CACHEABLE,
    MEM_TYPE_IO, MEM_TYPE_NC, PL2_MEM_REQ_EMPTY, PL2_REFILL_PUSH_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

// Small 4-set x 2-way PL2 with 4 MSHRs, 4 waiters, 4 WBs, 2 NC, 4 push depth, 2 rd ports, L2_LAT=4.
type DUT = PL2CacheCL<4, 2, 4, 4, 4, 2, 4, 2, 4, 16, 2, 2, 1, 1, 1>;

#[cl_component]
struct LoadRespSink {
    #[state(default = false)]
    pub stall: bool,
    #[state(default = [L1DPL2LoadResp { space: 0,tid: 0,  idx: 0, is_frag1: false, data: 0, fault: 0, cflow_hint: 0, phys_addr: 0, size: 0, beat_data: DCACHE_BEAT_ZERO, bank_map: DCACHE_BANK_MAP_EMPTY, use_bank_map: false, exok: false }; 64])]
    pub items: [L1DPL2LoadResp; 64],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<L1DPL2LoadResp, 64>,
}
impl LoadRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl LoadRespSink {
    #[callee(rdy = !self.stall)]
    pub fn recv(&mut self, msg: L1DPL2LoadResp) {
        self.q.push(msg);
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

#[cl_component]
struct StoreRespSink {
    #[state(default = [L1DPL2StoreResp {tid: 0,  idx: 0, is_frag1: false, fault: 0, exok: false }; 16])]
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
    #[state(default = [PL2_MEM_REQ_EMPTY; 64])]
    pub items: [PL2MemReq; 64],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<PL2MemReq, 64>,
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
            if self.len < 64 {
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
        let svc_sink = sim.add_named("svc_sink", PL2ServiceSinkCL::construct());
        bind_pl2_service_sink(&dut, &svc_sink);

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
        li.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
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
        li.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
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
            exok: false,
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
        li.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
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
            space: 0,
            phys_addr: 0x2000,
            size: CACHE_BLK_SIZE as u8,
            data: 0,
            cbo_type: CBO_NONE,
            idx: 0,
            is_frag1: false,
            memory_type: MEM_TYPE_CACHEABLE,
            line_data: line,
            line_mask: !0u64,
            ..L1DPL2StoreReq::default()
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.mem_req.borrow().len, 0); // zero-fetch overwrite!
    assert_eq!(h.store_resp.borrow().len, 0); // fire-and-forget!
    assert!(h.dut.borrow().peek_way_valid(0, 0));
    assert!(h.dut.borrow().peek_way_dirty(0, 0));

    // CacheCtrl FLUSH on dirty 0x2000 -> captures writeback, issues WB to
    // memory, and acks only after the writeback completes.
    let mr = h.mem_resp_in.clone();
    h.sim.tick_with(|| {
        cc.call(CacheCtrlCmd {
            space: 0,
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
    assert_eq!(h.ack.borrow().len, 0, "ack must wait for WB completion");
    let wb_id = h.mem_req.borrow().items[0].id;
    h.sim.tick_with(|| {
        mr.call(PL2MemResp {
            id: wb_id,
            data: CACHE_LINE_ZERO,
            error: false,
            exok: false,
        })
    });
    h.sim.tick();
    h.sim.tick();
    assert_eq!(h.ack.borrow().len, 1);
    assert_eq!(h.ack.borrow().items[0].tag, 0x55);
    assert!(!h.dut.borrow().peek_way_valid(0, 0));
}

#[test]
fn test_nc_oneshot_fault_propagation_seed_and_fst_trace() {
    let mut h = Harness::new(Some(42));
    let li = h.load_in.clone();
    let mr = h.mem_resp_in.clone();

    // NC load -> 1 access-sized memory req, no push, error propagates as fault=1.
    h.sim.tick_with(|| {
        li.call(L1DPL2LoadReq { space: 0,tid: 0, order: 0,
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
            exok: false,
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


fn load_req(addr: u64, size: u8, idx: usize, mem: u8) -> L1DPL2LoadReq {
    L1DPL2LoadReq { space: 0,tid: 0, order: 0,
        phys_addr: addr,
        size,
        idx,
        is_frag1: false,
        memory_type: mem,
        want_refill: false,
        cflow_hint: 0,
        bank_map: DCACHE_BANK_MAP_EMPTY,
        use_bank_map: false,
        excl: false,
    }
}

fn bank_load_req(
    addr: u64,
    size: u8,
    idx: usize,
    mem: u8,
    bm: [DcacheBankByte; 16],
) -> L1DPL2LoadReq {
    L1DPL2LoadReq {
        space: 0,
        bank_map: bm,
        use_bank_map: true,
        ..load_req(addr, size, idx, mem)
    }
}

fn store_req(
    addr: u64,
    size: u8,
    data: u64,
    cbo: u8,
    idx: usize,
    mem: u8,
    mask: u64,
    line: CacheLineBytes,
) -> L1DPL2StoreReq {
    L1DPL2StoreReq {
        space: 0,
        phys_addr: addr,
        size,
        data,
        cbo_type: cbo,
        idx,
        is_frag1: false,
        memory_type: mem,
        line_data: line,
        line_mask: mask,
        ..L1DPL2StoreReq::default()
    }
}

fn find_way(h: &Harness, addr: u64) -> Option<usize> {
    let index = ((addr >> 6) as usize) & 3;
    let tag = addr >> 8;
    let d = h.dut.borrow();
    (0..2).find(|&w| d.peek_way_valid(index, w) && d.peek_way_tag(index, w) == tag)
}

#[test]
fn test_nc_exact_no_widen_scattered_contiguous_and_io_fault() {
    let mut h = Harness::new(None);
    let li = h.load_in.clone();
    let mr = h.mem_resp_in.clone();

    // Scattered normal-NC beat (offsets 0, 17, 34): exact 1-byte transfers,
    // never a widened 64-byte line read.
    let mut bm = DCACHE_BANK_MAP_EMPTY;
    bm[0] = DcacheBankByte { present: true, bankaddr: 0 };
    bm[1] = DcacheBankByte { present: true, bankaddr: 1 };
    bm[2] = DcacheBankByte { present: true, bankaddr: 2 };
    h.sim.tick_with(|| li.call(bank_load_req(0x3000, 16, 9, MEM_TYPE_NC, bm)));
    for (i, (addr, val)) in [(0x3000u64, 0xA0u8), (0x3011, 0xA1), (0x3022, 0xA2)]
        .into_iter()
        .enumerate()
    {
        for _ in 0..10 {
            if h.mem_req.borrow().len > i {
                break;
            }
            h.sim.tick();
        }
        let req = h.mem_req.borrow().items[i];
        assert_eq!(req.paddr, addr);
        assert_eq!(req.size, 1, "NC transfer must be exact, not widened");
        assert_eq!(req.memory_type, MEM_TYPE_NC);
        let mut data = CACHE_LINE_ZERO;
        data[0] = val;
        h.sim.tick_with(|| mr.call(PL2MemResp { id: req.id, data, error: false, exok: false }));
    }
    for _ in 0..10 {
        if h.load_resp.borrow().len >= 1 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.mem_req.borrow().len, 3);
    assert_eq!(h.load_resp.borrow().len, 1);
    assert_eq!(h.load_resp.borrow().items[0].fault, 0);
    assert_eq!(&h.load_resp.borrow().items[0].beat_data[0..3], &[0xA0, 0xA1, 0xA2]);

    // Gap-free NC span (offsets 16..=19): one exact 4-byte transfer.
    let mut bm2 = DCACHE_BANK_MAP_EMPTY;
    for n in 0..4 {
        bm2[n] = DcacheBankByte { present: true, bankaddr: 1 };
    }
    h.sim.tick_with(|| li.call(bank_load_req(0x4010, 4, 10, MEM_TYPE_NC, bm2)));
    for _ in 0..10 {
        if h.mem_req.borrow().len >= 4 {
            break;
        }
        h.sim.tick();
    }
    let req = h.mem_req.borrow().items[3];
    assert_eq!(req.paddr, 0x4010);
    assert_eq!(req.size, 4);
    let mut data = CACHE_LINE_ZERO;
    data[0..4].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
    h.sim.tick_with(|| mr.call(PL2MemResp { id: req.id, data, error: false, exok: false }));
    for _ in 0..10 {
        if h.load_resp.borrow().len >= 2 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(&h.load_resp.borrow().items[1].beat_data[0..4], &[0x11, 0x22, 0x33, 0x44]);

    // Scattered device/IO beat: fault before issue, no transfer at all.
    h.sim.tick_with(|| li.call(bank_load_req(0x5000, 16, 11, MEM_TYPE_IO, bm)));
    for _ in 0..8 {
        h.sim.tick();
    }
    assert_eq!(h.mem_req.borrow().len, 4, "IO scattered beat must not issue");
    assert_eq!(h.load_resp.borrow().len, 3);
    assert_eq!(h.load_resp.borrow().items[2].idx, 11);
    assert_eq!(h.load_resp.borrow().items[2].fault, 1);

    // Scalar NC wider than the u64 payload: fault before issue, no
    // truncated transfer, on both channels.
    let si = h.store_in.clone();
    h.sim.tick_with(|| li.call(load_req(0x8000, 16, 12, MEM_TYPE_NC)));
    for _ in 0..8 {
        h.sim.tick();
    }
    assert_eq!(h.mem_req.borrow().len, 4);
    assert_eq!(h.load_resp.borrow().len, 4);
    assert_eq!(h.load_resp.borrow().items[3].fault, 1);
    h.sim.tick_with(|| {
        si.call(store_req(0x8000, 16, 0xFF, CBO_NONE, 13, MEM_TYPE_NC, 0, CACHE_LINE_ZERO))
    });
    for _ in 0..8 {
        h.sim.tick();
    }
    assert_eq!(h.mem_req.borrow().len, 4);
    assert_eq!(h.store_resp.borrow().len, 1);
    assert_eq!(h.store_resp.borrow().items[0].idx, 13);
    assert_eq!(h.store_resp.borrow().items[0].fault, 1);
}

#[test]
fn test_mem_id_never_reused_while_outstanding_across_wrap() {
    let mut h = Harness::new(None);
    let li = h.load_in.clone();
    let mr = h.mem_resp_in.clone();

    // Long-lived fill holds its ID while 16 short NC transfers cycle the
    // 16-entry ID space (DUT pool 4+4+2 -> mask 15) past it.
    h.sim.tick_with(|| li.call(load_req(0x1000, 4, 1, MEM_TYPE_CACHEABLE)));
    for _ in 0..10 {
        if h.mem_req.borrow().len >= 1 {
            break;
        }
        h.sim.tick();
    }
    let fill_id = h.mem_req.borrow().items[0].id;
    for i in 0..16usize {
        h.sim.tick_with(|| {
            li.call(load_req(0x8000 + (i as u64) * 4, 4, 20 + i, MEM_TYPE_NC))
        });
        for _ in 0..10 {
            if h.mem_req.borrow().len > 1 + i {
                break;
            }
            h.sim.tick();
        }
        let req = h.mem_req.borrow().items[1 + i];
        assert_ne!(req.id, fill_id, "mem_id reused while fill outstanding");
        h.sim.tick_with(|| {
            mr.call(PL2MemResp { id: req.id, data: CACHE_LINE_ZERO, error: false, exok: false })
        });
        for _ in 0..10 {
            if h.load_resp.borrow().len > i {
                break;
            }
            h.sim.tick();
        }
    }
    // The wrap candidate (fill_id) was skipped for the next free ID.
    assert_eq!(h.mem_req.borrow().items[16].id, fill_id.wrapping_add(1) & 15);

    // The long-lived fill still completes under its original ID.
    h.sim.tick_with(|| {
        mr.call(PL2MemResp { id: fill_id, data: mk_line(0x30), error: false, exok: false })
    });
    for _ in 0..20 {
        if h.load_resp.borrow().items[..h.load_resp.borrow().len]
            .iter()
            .any(|r| r.idx == 1)
        {
            break;
        }
        h.sim.tick();
    }
    assert!(h.load_resp.borrow().items[..h.load_resp.borrow().len]
        .iter()
        .any(|r| r.idx == 1 && r.fault == 0));
}

#[test]
fn test_waiter_full_backpressures_no_second_mshr_load_and_store() {
    // Load side: MAX_W=4 waiters coalesce; the 5th same-line load is held.
    let mut h = Harness::new(None);
    let li = h.load_in.clone();
    let mr = h.mem_resp_in.clone();
    h.sim.tick_with(|| {
        li.call(load_req(0x1000, 4, 1, MEM_TYPE_CACHEABLE));
        li.call(load_req(0x1004, 4, 2, MEM_TYPE_CACHEABLE));
    });
    h.sim.tick_with(|| {
        li.call(load_req(0x1008, 4, 3, MEM_TYPE_CACHEABLE));
        li.call(load_req(0x100C, 4, 4, MEM_TYPE_CACHEABLE));
    });
    h.sim.tick_with(|| li.call(load_req(0x1010, 4, 5, MEM_TYPE_CACHEABLE)));
    for _ in 0..4 {
        h.sim.tick();
    }
    assert_eq!(
        h.dut.borrow().state_mshr.iter().filter(|m| m.valid).count(),
        1,
        "waiter-full must not allocate a second same-line MSHR"
    );
    assert_eq!(h.mem_req.borrow().len, 1);
    let fill_id = h.mem_req.borrow().items[0].id;
    h.sim.tick_with(|| {
        mr.call(PL2MemResp { id: fill_id, data: mk_line(0x40), error: false, exok: false })
    });
    for _ in 0..30 {
        if h.load_resp.borrow().len >= 5 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.load_resp.borrow().len, 5);
    assert_eq!(h.mem_req.borrow().len, 1, "held load hits after install");
    for idx in 1..=5usize {
        assert!(h.load_resp.borrow().items[..5].iter().any(|r| r.idx == idx));
    }

    // Store side: 4 partial-mask drains coalesce; the 5th is held, then
    // merges as a hit after install. All bytes land, one fill only.
    let mut h = Harness::new(None);
    let si = h.store_in.clone();
    let mr = h.mem_resp_in.clone();
    for i in 0..5u64 {
        let mut line = CACHE_LINE_ZERO;
        line[i as usize] = 0x50 + i as u8;
        h.sim.tick_with(|| {
            si.call(store_req(
                0x2000,
                64,
                0,
                CBO_NONE,
                0,
                MEM_TYPE_CACHEABLE,
                1u64 << i,
                line,
            ))
        });
    }
    for _ in 0..4 {
        h.sim.tick();
    }
    assert_eq!(h.dut.borrow().state_mshr.iter().filter(|m| m.valid).count(), 1);
    assert_eq!(h.mem_req.borrow().len, 1);
    let fill_id = h.mem_req.borrow().items[0].id;
    h.sim.tick_with(|| {
        mr.call(PL2MemResp { id: fill_id, data: mk_line(0x10), error: false, exok: false })
    });
    for _ in 0..20 {
        h.sim.tick();
    }
    assert_eq!(h.mem_req.borrow().len, 1);
    let way = find_way(&h, 0x2000).expect("line installed");
    let index = ((0x2000u64 >> 6) as usize) & 3;
    let data = h.dut.borrow().peek_way_line(index, way);
    assert_eq!(&data[0..5], &[0x50, 0x51, 0x52, 0x53, 0x54]);
    assert_eq!(data[5], 0x15);
}

#[test]
fn test_hit_response_token_reservation_no_drop_when_full() {
    let mut h = Harness::new(None);
    let li = h.load_in.clone();
    let si = h.store_in.clone();

    // Install a line, then stall load responses so hit tokens accumulate.
    h.sim.tick_with(|| {
        si.call(store_req(0x2000, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, !0u64, mk_line(0x80)))
    });
    for _ in 0..4 {
        h.sim.tick();
    }
    assert!(find_way(&h, 0x2000).is_some());
    h.load_resp.borrow_mut().stall = true;
    // RESP_SLOTS=16: 8 cycles x 2 hits fill every token.
    for c in 0..8usize {
        h.sim.tick_with(|| {
            li.call(load_req(0x2000, 4, 1 + 2 * c, MEM_TYPE_CACHEABLE));
            li.call(load_req(0x2004, 4, 2 + 2 * c, MEM_TYPE_CACHEABLE));
        });
    }
    // Two more hits with no token free: held, not consumed-and-dropped.
    h.sim.tick_with(|| {
        li.call(load_req(0x2008, 4, 17, MEM_TYPE_CACHEABLE));
        li.call(load_req(0x200C, 4, 18, MEM_TYPE_CACHEABLE));
    });
    for _ in 0..3 {
        h.sim.tick();
    }
    assert_eq!(h.load_resp.borrow().len, 0);
    h.load_resp.borrow_mut().stall = false;
    for _ in 0..40 {
        if h.load_resp.borrow().len >= 18 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.load_resp.borrow().len, 18, "every hit response delivered");
    for idx in 1..=18usize {
        assert!(h.load_resp.borrow().items[..18].iter().any(|r| r.idx == idx));
    }
}

#[test]
fn test_zero_mask_store_no_wedge_scalar_zero_and_illegal() {
    let mut h = Harness::new(None);
    let si = h.store_in.clone();
    let mr = h.mem_resp_in.clone();

    // Scalar cacheable store, line_mask=0, miss: fill, merge, respond.
    h.sim.tick_with(|| {
        si.call(store_req(0x4004, 4, 0xDEAD_BEEF, CBO_NONE, 7, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO))
    });
    for _ in 0..10 {
        if h.mem_req.borrow().len >= 1 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.mem_req.borrow().items[0].paddr, 0x4000);
    assert_eq!(h.store_resp.borrow().len, 0, "no response before install");
    let fill_id = h.mem_req.borrow().items[0].id;
    h.sim.tick_with(|| {
        mr.call(PL2MemResp { id: fill_id, data: mk_line(0x20), error: false, exok: false })
    });
    for _ in 0..20 {
        if h.store_resp.borrow().len >= 1 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.store_resp.borrow().items[0].idx, 7);
    assert_eq!(h.store_resp.borrow().items[0].fault, 0);
    let way = find_way(&h, 0x4000).expect("line installed");
    let index = ((0x4000u64 >> 6) as usize) & 3;
    let data = h.dut.borrow().peek_way_line(index, way);
    assert_eq!(&data[4..8], &[0xEF, 0xBE, 0xAD, 0xDE]);
    assert_eq!(data[0], 0x20);

    // Scalar hit store: merge + respond, no memory traffic.
    h.sim.tick_with(|| {
        si.call(store_req(0x4008, 2, 0x1234, CBO_NONE, 8, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO))
    });
    for _ in 0..20 {
        if h.store_resp.borrow().len >= 2 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.store_resp.borrow().items[1].idx, 8);
    assert_eq!(h.mem_req.borrow().len, 1);
    let data = h.dut.borrow().peek_way_line(index, way);
    assert_eq!(&data[8..10], &[0x34, 0x12]);

    // CBO.ZERO miss, line_mask=0: zero overwrite, no fetch, respond.
    h.sim.tick_with(|| {
        si.call(store_req(0x5000, 64, 0, CBO_ZERO, 9, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO))
    });
    for _ in 0..20 {
        if h.store_resp.borrow().len >= 3 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.store_resp.borrow().items[2].idx, 9);
    assert_eq!(h.store_resp.borrow().items[2].fault, 0);
    assert_eq!(h.mem_req.borrow().len, 1, "CBO.ZERO must not fetch");
    let way = find_way(&h, 0x5000).expect("zero line installed");
    let index = ((0x5000u64 >> 6) as usize) & 3;
    assert_eq!(h.dut.borrow().peek_way_line(index, way), CACHE_LINE_ZERO);
    assert!(h.dut.borrow().peek_way_dirty(index, way));

    // Zero-size store completes; crossing scalar faults. Neither wedges.
    h.sim.tick_with(|| {
        si.call(store_req(0x4000, 0, 0, CBO_NONE, 10, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO))
    });
    for _ in 0..20 {
        if h.store_resp.borrow().len >= 4 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.store_resp.borrow().items[3].idx, 10);
    assert_eq!(h.store_resp.borrow().items[3].fault, 0);
    h.sim.tick_with(|| {
        si.call(store_req(0x403E, 4, 0xFFFF_FFFF, CBO_NONE, 11, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO))
    });
    for _ in 0..20 {
        if h.store_resp.borrow().len >= 5 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.store_resp.borrow().items[4].idx, 11);
    assert_eq!(h.store_resp.borrow().items[4].fault, 1);
}

#[test]
fn test_maintenance_ack_completion_and_mshr_serialization() {
    let mut h = Harness::new(None);
    let li = h.load_in.clone();
    let si = h.store_in.clone();
    let cc = h.ctrl_in.clone();
    let mr = h.mem_resp_in.clone();

    // FLUSH racing an outstanding fill: ack waits for install + retire,
    // then removes the line; a later load misses again.
    h.sim.tick_with(|| li.call(load_req(0x6000, 4, 1, MEM_TYPE_CACHEABLE)));
    for _ in 0..10 {
        if h.mem_req.borrow().len >= 1 {
            break;
        }
        h.sim.tick();
    }
    h.sim.tick_with(|| cc.call(CacheCtrlCmd { space: 0, op: CBO_FLUSH, line_addr: 0x6000, tag: 0x66 }));
    for _ in 0..4 {
        h.sim.tick();
    }
    assert_eq!(h.ack.borrow().len, 0, "ack must not precede the fill install");
    let fill_id = h.mem_req.borrow().items[0].id;
    h.sim.tick_with(|| {
        mr.call(PL2MemResp { id: fill_id, data: mk_line(0x60), error: false, exok: false })
    });
    for _ in 0..30 {
        if h.ack.borrow().len >= 1 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.ack.borrow().len, 1);
    assert_eq!(h.ack.borrow().items[0].tag, 0x66);
    assert!(find_way(&h, 0x6000).is_none(), "flush removed the filled line");
    h.sim.tick_with(|| li.call(load_req(0x6000, 4, 2, MEM_TYPE_CACHEABLE)));
    for _ in 0..10 {
        if h.mem_req.borrow().len >= 2 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.mem_req.borrow().len, 2, "post-flush load misses again");
    let fill2_id = h.mem_req.borrow().items[1].id;
    h.sim.tick_with(|| {
        mr.call(PL2MemResp { id: fill2_id, data: mk_line(0x60), error: false, exok: false })
    });
    for _ in 0..10 {
        h.sim.tick();
    }

    // Store-channel FLUSH of a dirty line: response waits for WB completion.
    h.sim.tick_with(|| {
        si.call(store_req(0x7000, 64, 0, CBO_NONE, 0, MEM_TYPE_CACHEABLE, !0u64, mk_line(0x70)))
    });
    for _ in 0..4 {
        h.sim.tick();
    }
    assert!(find_way(&h, 0x7000).is_some());
    let mem_before = h.mem_req.borrow().len;
    h.sim.tick_with(|| {
        si.call(store_req(0x7000, 64, 0, CBO_FLUSH, 5, MEM_TYPE_CACHEABLE, 0, CACHE_LINE_ZERO))
    });
    for _ in 0..10 {
        if h.mem_req.borrow().len > mem_before {
            break;
        }
        h.sim.tick();
    }
    let wb = h.mem_req.borrow().items[mem_before];
    assert!(wb.is_write);
    assert_eq!(wb.paddr, 0x7000);
    for _ in 0..3 {
        h.sim.tick();
    }
    assert_eq!(h.store_resp.borrow().len, 0, "store resp waits for WB completion");
    h.sim.tick_with(|| {
        mr.call(PL2MemResp { id: wb.id, data: CACHE_LINE_ZERO, error: false, exok: false })
    });
    for _ in 0..20 {
        if h.store_resp.borrow().len >= 1 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.store_resp.borrow().items[0].idx, 5);
    assert_eq!(h.store_resp.borrow().items[0].fault, 0);
    assert!(find_way(&h, 0x7000).is_none());
}
