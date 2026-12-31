//! MMU-PL2 A/D seam acceptance (PL2-3, PL2 spec section 3.6,
//! MMU spec sections 3.4 and 4.10).
//!
//! Block-level only: a real `MMUCL` walker bound directly to a
//! real `PL2CacheCL` service port pair
//! (`mmu_pl2_req`/`mmu_pl2_resp` and
//! `mmu_pl2_ad_write`/`mmu_pl2_ad_resp`; responses return
//! through a registered relay, mirroring the composed bridge
//! queue, because a direct response bind is a combinational
//! schedule cycle), with a reactive backing
//! memory behind the PL2 legacy memory port. No core, LSQ or
//! bridge component is present, so every A/D compare-and-swap the
//! walker issues is executed by PL2 itself and every response the
//! walker consumes is the PL2 response.
//!
//! Checked seam contract:
//! - a load walk over a leaf with A clear and delegation set
//!   issues exactly one A/D write naming the leaf address, the
//!   observed leaf as `expected_pte`, and a `new_pte` that changes
//!   only A/D bits; PL2 answers success with the walker identity
//!   echoed, and the translation completes;
//! - a store walk over a leaf with D clear does the same and sets
//!   D;
//! - with delegation clear, an A shortage (load) and a D shortage
//!   (store) fault with no A/D write at all (refused A/D), while a
//!   load over the D-clear leaf succeeds without a write;
//! - after a fence, a re-walk sees the updated leaf through PL2
//!   (the dirty resident line, not the stale backing store) and
//!   issues no second A/D write;
//! - two concurrent store walks over distinct A/D-clear leaves
//!   each issue exactly one A/D write and both succeed;
//! - every page-table read is 8 bytes and every response echoes
//!   the request identity, exactly once per request.

use std::collections::HashMap;

use nova::cl::mmu::MMUCL;
use nova::cl::pl2_cache::{bind_pl2_service_sink, PL2CacheCL, PL2ServiceSinkCL};
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    CacheCtrlAck, CacheLineBytes, ITLBResp, L1DPL2LoadResp, L1DPL2StoreResp, MMUADResp,
    MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp, PL2MemReq, PL2MemResp,
    PL2RefillPush, TranslateReq, TranslateResult, CACHE_LINE_ZERO, MMU_CMD_LD,
    MMU_CMD_ST, MMU_FENCE_SFENCE_VMA, TRANSLATE_REQ_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Pending, PendingBatch, Sim, TapReceiver};

type Mmu = MMUCL<16, 8, 64, 8, 8, 2, 8, 16, 4, 4, 2, 2, 2, 7, 1, 1, 1, 4, 4>;
type Pl2 = PL2CacheCL<4, 2, 16, 4, 4, 16, 4, 2, 4, 32, 2, 2, 1, 1, 1>;

const PTE_V: u64 = 0x01;
const PTE_R: u64 = 0x02;
const PTE_W: u64 = 0x04;
const PTE_X: u64 = 0x08;
const PTE_A: u64 = 0x40;
const PTE_D: u64 = 0x80;

fn pte(ppn: u64, flags: u64) -> u64 {
    (ppn << 10) | flags
}
fn leaf_addr(page: u64) -> u64 {
    0x1_2000 + page * 8
}
fn leaf_pte(page: u64, flags: u64) -> u64 {
    pte(0x8_0000 + page, flags)
}

macro_rules! sink {
    ($name:ident, $msg:ty) => {
        #[cl_component]
        struct $name {
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$msg, 64>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
        }
        #[cl_impl]
        impl $name {
            #[callee]
            pub fn recv(&mut self, msg: $msg) {
                self.q.push(msg);
            }
            #[commit]
            pub fn commit(&mut self) {
                for _ in self.q.drain() {
                    self.len += 1;
                }
            }
        }
    };
}
sink!(DRespSink, TranslateResult);
sink!(IRespSink, ITLBResp);
sink!(LoadRespSink, L1DPL2LoadResp);
sink!(StoreRespSink, L1DPL2StoreResp);
sink!(MemReqSink, PL2MemReq);
sink!(AckSink, CacheCtrlAck);
sink!(PushSink, PL2RefillPush);

/// Registered response relay, mirroring the composed bridge:
/// requests and A/D writes bind MMU->PL2 directly, responses
/// return through a registered queue. A direct response bind
/// elaborates a combinational MMU<->PL2 schedule cycle, which is
/// why the composed CPU registers this direction.
#[cl_component]
struct RespRelay {
    #[state(default = [MMUPL2Resp { id: 0, data: 0, fault: 0 }; 16])]
    pub resp_items: [MMUPL2Resp; 16],
    #[state(default = 0)]
    pub resp_head: usize,
    #[state(default = 0)]
    pub resp_count: usize,
    #[state(default = [MMUADResp { id: 0, success: false, fault: 0 }; 16])]
    pub ad_items: [MMUADResp; 16],
    #[state(default = 0)]
    pub ad_head: usize,
    #[state(default = 0)]
    pub ad_count: usize,
    #[pending]
    pub q_resp: PendingBatch<MMUPL2Resp, 16>,
    #[pending]
    pub q_ad: PendingBatch<MMUADResp, 16>,
    #[pending]
    pub next_resp_pop: Pending<usize>,
    #[pending]
    pub next_ad_pop: Pending<usize>,
    #[caller]
    pub resp_out: Caller<MMUPL2Resp, ()>,
    #[caller]
    pub ad_out: Caller<MMUADResp, ()>,
}
impl RespRelay {
    fn construct() -> Self { Self::cl_new() }
}
#[cl_impl]
impl RespRelay {
    #[callee(rdy = self.resp_count + self.q_resp.len() < 16)]
    pub fn recv_resp(&mut self, msg: MMUPL2Resp) { self.q_resp.push(msg); }
    #[callee(rdy = self.ad_count + self.q_ad.len() < 16)]
    pub fn recv_ad(&mut self, msg: MMUADResp) { self.q_ad.push(msg); }
    #[once]
    pub fn up_relay(&mut self) {
        let mut pops = 0usize;
        while pops < self.resp_count && self.resp_out.rdy() {
            self.resp_out.call(self.resp_items[(self.resp_head + pops) % 16]);
            pops += 1;
        }
        self.next_resp_pop.set(pops);
        let mut pops = 0usize;
        while pops < self.ad_count && self.ad_out.rdy() {
            self.ad_out.call(self.ad_items[(self.ad_head + pops) % 16]);
            pops += 1;
        }
        self.next_ad_pop.set(pops);
    }
    #[commit]
    pub fn commit(&mut self) {
        if let Some(pops) = self.next_resp_pop.try_consume() {
            self.resp_head = (self.resp_head + pops) % 16;
            self.resp_count -= pops;
        }
        for m in self.q_resp.drain() {
            let idx = (self.resp_head + self.resp_count) % 16;
            self.resp_items[idx] = m;
            self.resp_count += 1;
        }
        if let Some(pops) = self.next_ad_pop.try_consume() {
            self.ad_head = (self.ad_head + pops) % 16;
            self.ad_count -= pops;
        }
        for m in self.q_ad.drain() {
            let idx = (self.ad_head + self.ad_count) % 16;
            self.ad_items[idx] = m;
            self.ad_count += 1;
        }
    }
}

struct H {
    sim: Sim,
    #[allow(dead_code)]
    mmu: CompHandle<Mmu>,
    #[allow(dead_code)]
    pl2: CompHandle<Pl2>,
    d_in: Caller<TranslateReq, ()>,
    fence_in: Caller<MMUFence, ()>,
    mem_resp_in: Caller<PL2MemResp, ()>,
    d_resp: TapReceiver<TranslateResult, ()>,
    pl2_req: TapReceiver<MMUPL2Req, ()>,
    pl2_resp: TapReceiver<MMUPL2Resp, ()>,
    ad_write: TapReceiver<MMUADWrite, ()>,
    ad_resp: TapReceiver<MMUADResp, ()>,
    mem_req: TapReceiver<PL2MemReq, ()>,
    backing: HashMap<u64, CacheLineBytes>,
    results: Vec<TranslateResult>,
    pl2_reqs: Vec<MMUPL2Req>,
    pl2_resps: Vec<MMUPL2Resp>,
    ad_writes: Vec<MMUADWrite>,
    ad_resps: Vec<MMUADResp>,
    coverage: Vec<&'static str>,
}

impl H {
    fn new() -> Self {
        let mut sim = Sim::new();
        let mmu = sim.add_named("mmu", Mmu::construct());
        let pl2 = sim.add_named("pl2", Pl2::construct());
        let d_sink = sim.add_named("d_sink", DRespSink::construct());
        let i_sink = sim.add_named("i_sink", IRespSink::construct());
        let tlbi_sink = sim.add_named("tlbi_sink", TidSinkCL::construct());
        let load_sink = sim.add_named("load_sink", LoadRespSink::construct());
        let store_sink = sim.add_named("store_sink", StoreRespSink::construct());
        let mem_sink = sim.add_named("mem_sink", MemReqSink::construct());
        let ack_sink = sim.add_named("ack_sink", AckSink::construct());
        let push_sink = sim.add_named("push_sink", PushSink::construct());
        let svc_sink = sim.add_named("svc_sink", PL2ServiceSinkCL::construct());
        let relay = sim.add_named("resp_relay", RespRelay::construct());
        // Service sink first; the real MMU binds below win for the
        // two MMU response ports (last bind wins).
        bind_pl2_service_sink(&pl2, &svc_sink);
        {
            let mut m = mmu.borrow_mut();
            bind(&mut m.translate_result, &d_sink, DRespSink::recv_ref());
            bind(&mut m.itlb_resp, &i_sink, IRespSink::recv_ref());
            bind(&mut m.itlb_resp2, &i_sink, IRespSink::recv_ref());
            bind(&mut m.mmu_tlbi_sweep_done, &tlbi_sink, TidSinkCL::recv_ref());
            // The seam under test: walker ports straight to PL2.
            bind(&mut m.mmu_pl2_req, &pl2, Pl2::mmu_pl2_req_ref());
            bind(&mut m.mmu_pl2_ad_write, &pl2, Pl2::mmu_pl2_ad_write_ref());
        }
        {
            let mut p = pl2.borrow_mut();
            bind(&mut p.mmu_pl2_resp, &relay, RespRelay::recv_resp_ref());
            bind(&mut p.mmu_pl2_ad_resp, &relay, RespRelay::recv_ad_ref());
            bind(&mut p.l1d_pl2_load_resp, &load_sink, LoadRespSink::recv_ref());
            bind(&mut p.l1d_pl2_store_resp, &store_sink, StoreRespSink::recv_ref());
            bind(&mut p.pl2_mem_req, &mem_sink, MemReqSink::recv_ref());
            bind(&mut p.cache_ctrl_ack, &ack_sink, AckSink::recv_ref());
            bind(&mut p.pl2_refill_push, &push_sink, PushSink::recv_ref());
        }
        {
            let mut r = relay.borrow_mut();
            bind(&mut r.resp_out, &mmu, Mmu::mmu_pl2_resp_ref());
            bind(&mut r.ad_out, &mmu, Mmu::mmu_pl2_ad_resp_ref());
        }
        let taps = (
            sim.tap(&mmu.borrow().translate_result.clone(), "d_resp"),
            sim.tap(&mmu.borrow().mmu_pl2_req.clone(), "pl2_req"),
            sim.tap(&pl2.borrow().mmu_pl2_resp.clone(), "pl2_resp"),
            sim.tap(&mmu.borrow().mmu_pl2_ad_write.clone(), "ad_write"),
            sim.tap(&pl2.borrow().mmu_pl2_ad_resp.clone(), "ad_resp"),
            sim.tap(&pl2.borrow().pl2_mem_req.clone(), "mem_req"),
        );
        macro_rules! input {
            ($ty:ty, $handle:expr, $refn:expr) => {{
                let mut c = Caller::<$ty, ()>::unbound();
                bind(&mut c, $handle, $refn);
                sim.declare_external(&c);
                c
            }};
        }
        let d_in = input!(TranslateReq, &mmu, Mmu::translate_req_ref());
        let fence_in = input!(MMUFence, &mmu, Mmu::mmu_fence_ref());
        let mem_resp_in = input!(PL2MemResp, &pl2, Pl2::pl2_mem_resp_ref());
        sim.elaborate().expect("elaborate MMU-PL2 seam sim");
        let mut h = H {
            sim,
            mmu,
            pl2,
            d_in,
            fence_in,
            mem_resp_in,
            d_resp: taps.0,
            pl2_req: taps.1,
            pl2_resp: taps.2,
            ad_write: taps.3,
            ad_resp: taps.4,
            mem_req: taps.5,
            backing: HashMap::new(),
            results: Vec::new(),
            pl2_reqs: Vec::new(),
            pl2_resps: Vec::new(),
            ad_writes: Vec::new(),
            ad_resps: Vec::new(),
            coverage: Vec::new(),
        };
        h.seed_tables();
        h
    }

    fn set_pte(&mut self, addr: u64, value: u64) {
        let line = addr & !63;
        let off = (addr & 63) as usize;
        let entry = self.backing.entry(line).or_insert(CACHE_LINE_ZERO);
        entry[off..off + 8].copy_from_slice(&value.to_le_bytes());
    }

    /// Root 0x1_0000 -> L1 0x1_1000 -> L0 0x1_2000, leaves for
    /// pages 0..64 RWX with A/D set unless a scenario clears them.
    fn seed_tables(&mut self) {
        self.set_pte(0x1_0000, pte(0x11, PTE_V));
        self.set_pte(0x1_1000, pte(0x12, PTE_V));
        for page in 0..64u64 {
            self.set_pte(
                leaf_addr(page),
                leaf_pte(page, PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D),
            );
        }
    }

    fn set_leaf(&mut self, page: u64, flags: u64) {
        self.set_pte(leaf_addr(page), leaf_pte(page, flags));
    }

    /// One cycle, then service every PL2 memory request from the
    /// backing store (writebacks update it) and collect seam taps.
    fn step(&mut self) {
        self.sim.tick();
        let reqs: Vec<PL2MemReq> = self.mem_req.drain().into_iter().map(|e| e.args).collect();
        for req in reqs {
            let line = req.paddr & !63;
            let data = if req.is_write {
                self.backing.insert(line, req.data);
                CACHE_LINE_ZERO
            } else {
                *self.backing.get(&line).unwrap_or(&CACHE_LINE_ZERO)
            };
            let c = self.mem_resp_in.clone();
            self.sim.tick_with(|| {
                c.call(PL2MemResp { id: req.id, data, error: false, exok: false })
            });
        }
        self.results.extend(self.d_resp.drain().into_iter().map(|e| e.args));
        self.pl2_reqs.extend(self.pl2_req.drain().into_iter().map(|e| e.args));
        self.pl2_resps.extend(self.pl2_resp.drain().into_iter().map(|e| e.args));
        self.ad_writes.extend(self.ad_write.drain().into_iter().map(|e| e.args));
        self.ad_resps.extend(self.ad_resp.drain().into_iter().map(|e| e.args));
    }

    fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.step();
        }
    }

    fn translate(&mut self, tag: usize, page: u64, cmd: u8, hade: bool) -> TranslateResult {
        let mut req = TRANSLATE_REQ_EMPTY;
        req.tag = tag;
        req.vaddr = (page << 12) | 0x40;
        req.cmd = cmd;
        req.cur_priv = 1;
        req.satp = (8u64 << 60) | (1u64 << 44) | 0x10;
        req.hade_m = hade;
        let c = self.d_in.clone();
        self.sim.tick_with(|| c.call(req));
        for _ in 0..400 {
            self.step();
            if let Some(r) = self.results.iter().find(|r| r.tag == tag) {
                return *r;
            }
        }
        panic!("timeout waiting for translate tag {tag}");
    }

    fn fence_all(&mut self) {
        let c = self.fence_in.clone();
        self.sim.tick_with(|| {
            c.call(MMUFence {
                form: MMU_FENCE_SFENCE_VMA,
                scope: MMUFenceScope { addr: None, asid: None, vmid: None },
            })
        });
        self.steps(40);
    }

    fn cover(&mut self, label: &'static str) {
        if !self.coverage.contains(&label) {
            self.coverage.push(label);
        }
    }

    /// Seam invariants over everything observed so far: 8-byte
    /// reads, identity echo, exactly one response per request.
    fn check_seam_invariants(&self) {
        assert!(self.pl2_reqs.iter().all(|r| r.size == 8), "PTE reads are 8 bytes");
        let mut req_ids: Vec<usize> = self.pl2_reqs.iter().map(|r| r.id).collect();
        let mut resp_ids: Vec<usize> = self.pl2_resps.iter().map(|r| r.id).collect();
        req_ids.sort_unstable();
        resp_ids.sort_unstable();
        assert_eq!(req_ids, resp_ids, "one PL2 read response per request, identity echoed");
        let mut w_ids: Vec<usize> = self.ad_writes.iter().map(|w| w.id).collect();
        let mut r_ids: Vec<usize> = self.ad_resps.iter().map(|r| r.id).collect();
        w_ids.sort_unstable();
        r_ids.sort_unstable();
        assert_eq!(w_ids, r_ids, "one A/D response per write, identity echoed");
        for w in &self.ad_writes {
            assert_eq!(w.paddr & 7, 0, "A/D write names an aligned leaf");
            assert_eq!(
                w.new_pte & !(PTE_A | PTE_D),
                w.expected_pte & !(PTE_A | PTE_D),
                "only A/D bits change"
            );
            assert_eq!(w.new_pte & (PTE_A | PTE_D) | (w.expected_pte & (PTE_A | PTE_D)),
                       w.new_pte & (PTE_A | PTE_D), "A/D bits only set, never clear");
        }
    }
}

#[test]
fn mmu_pl2_ad_seam_load_a_store_d_and_refused() {
    let mut h = H::new();
    h.steps(2);
    let rwx = PTE_V | PTE_R | PTE_W | PTE_X;
    // Scenario pages are 8 apart so each leaf occupies its own
    // PL2 line; a backing-store edit to a resident line would
    // otherwise be invisible to the walker.

    // Load, A clear, delegation set: one CAS sets A through PL2.
    h.set_leaf(8, rwx);
    let r = h.translate(1, 8, MMU_CMD_LD, true);
    assert!(!r.fault.fault_valid, "load A update succeeds: {:?}", r.fault);
    assert_eq!(r.paddr, (0x8_0008u64 << 12) | 0x40);
    assert_eq!(h.ad_writes.len(), 1);
    let w = h.ad_writes[0];
    assert_eq!(w.paddr, leaf_addr(8));
    assert_eq!(w.expected_pte, leaf_pte(8, rwx));
    assert_eq!(w.new_pte & PTE_A, PTE_A, "load sets A");
    assert_eq!(h.ad_resps.len(), 1);
    assert!(h.ad_resps[0].success && h.ad_resps[0].fault == 0);
    assert_eq!(h.ad_resps[0].id, w.id);
    h.cover("load_a_cas_success");

    // Fence, then re-walk: the updated leaf is visible through
    // PL2's dirty resident line; no second A/D write.
    h.fence_all();
    let r = h.translate(2, 8, MMU_CMD_LD, true);
    assert!(!r.fault.fault_valid);
    assert_eq!(r.paddr, (0x8_0008u64 << 12) | 0x40);
    assert_eq!(h.ad_writes.len(), 1, "re-walk sees A set, no second CAS");
    h.cover("fence_rewalk_sees_update");

    // Store, A set D clear, delegation set: one CAS sets D.
    h.set_leaf(16, rwx | PTE_A);
    let r = h.translate(3, 16, MMU_CMD_ST, true);
    assert!(!r.fault.fault_valid, "store D update succeeds: {:?}", r.fault);
    assert_eq!(r.paddr, (0x8_0010u64 << 12) | 0x40);
    assert_eq!(h.ad_writes.len(), 2);
    let w = h.ad_writes[1];
    assert_eq!(w.paddr, leaf_addr(16));
    assert_eq!(w.expected_pte, leaf_pte(16, rwx | PTE_A));
    assert_eq!(w.new_pte & (PTE_A | PTE_D), PTE_A | PTE_D, "store sets D, keeps A");
    assert!(h.ad_resps[1].success && h.ad_resps[1].id == w.id);
    h.cover("store_d_cas_success");

    // Refused A/D: delegation clear faults, no A/D write issued.
    h.set_leaf(24, rwx);
    let r = h.translate(4, 24, MMU_CMD_LD, false);
    assert!(r.fault.fault_valid && r.fault.fault_code == 13, "load A shortage faults: {:?}", r.fault);
    assert_eq!(h.ad_writes.len(), 2, "refused A issues no CAS");
    h.cover("refused_a_fault_no_cas");

    h.set_leaf(32, rwx | PTE_A);
    let r = h.translate(5, 32, MMU_CMD_ST, false);
    assert!(r.fault.fault_valid && r.fault.fault_code == 15, "store D shortage faults: {:?}", r.fault);
    assert_eq!(h.ad_writes.len(), 2, "refused D issues no CAS");
    h.cover("refused_d_fault_no_cas");

    // A load over the same D-clear leaf needs no update at all.
    let r = h.translate(6, 32, MMU_CMD_LD, false);
    assert!(!r.fault.fault_valid);
    assert_eq!(h.ad_writes.len(), 2, "load over D-clear leaf issues no CAS");
    h.cover("load_d_clear_no_cas");

    h.steps(10);
    h.check_seam_invariants();
    for label in [
        "load_a_cas_success",
        "fence_rewalk_sees_update",
        "store_d_cas_success",
        "refused_a_fault_no_cas",
        "refused_d_fault_no_cas",
        "load_d_clear_no_cas",
    ] {
        assert!(h.coverage.contains(&label), "coverage bin {label} unhit");
    }
}

#[test]
fn mmu_pl2_ad_seam_concurrent_store_walks() {
    let mut h = H::new();
    h.steps(2);
    let rwx = PTE_V | PTE_R | PTE_W | PTE_X;
    h.set_leaf(40, rwx);
    h.set_leaf(48, rwx);

    // Two store walks over distinct A/D-clear leaves, issued in
    // the same cycle; each must CAS exactly once through PL2.
    let mk = |tag: usize, page: u64| {
        let mut req = TRANSLATE_REQ_EMPTY;
        req.tag = tag;
        req.vaddr = (page << 12) | 0x40;
        req.cmd = MMU_CMD_ST;
        req.cur_priv = 1;
        req.satp = (8u64 << 60) | (1u64 << 44) | 0x10;
        req.hade_m = true;
        req
    };
    let c = h.d_in.clone();
    let (a, b) = (mk(11, 40), mk(12, 48));
    h.sim.tick_with(|| {
        c.call(a);
        c.call(b);
    });
    for _ in 0..400 {
        h.step();
        if h.results.iter().filter(|r| r.tag == 11 || r.tag == 12).count() == 2 {
            break;
        }
    }
    let r5 = h.results.iter().find(|r| r.tag == 11).expect("page 40 result");
    let r6 = h.results.iter().find(|r| r.tag == 12).expect("page 48 result");
    assert!(!r5.fault.fault_valid && !r6.fault.fault_valid);
    assert_eq!(r5.paddr, (0x8_0028u64 << 12) | 0x40);
    assert_eq!(r6.paddr, (0x8_0030u64 << 12) | 0x40);
    assert_eq!(h.ad_writes.len(), 2, "exactly one CAS per concurrent walk");
    let mut addrs: Vec<u64> = h.ad_writes.iter().map(|w| w.paddr).collect();
    addrs.sort_unstable();
    assert_eq!(addrs, vec![leaf_addr(40), leaf_addr(48)]);
    assert!(h.ad_writes.iter().all(|w| w.new_pte & (PTE_A | PTE_D) == PTE_A | PTE_D));
    assert_eq!(h.ad_resps.len(), 2);
    assert!(h.ad_resps.iter().all(|r| r.success && r.fault == 0));
    h.cover("concurrent_store_cas");

    h.steps(10);
    h.check_seam_invariants();
    assert!(h.coverage.contains(&"concurrent_store_cas"));
}
