//! Census-partials directed tests: MMU spec section 0
//! single-hit invariant and section 4.15 standalone form.
//! Expected values derive from docs/spec/block/MMU_Block_Spec.md
//! sections 0, 4.2, 4.12, and 4.15. A new file, not an extension
//! of one slice suite, because the slice spans the composed
//! form, the standalone form, and the fill mechanism itself.

#![allow(dead_code)]

use nova::cl::itlb::{ITLBEntry, ItlbMemReq, ItlbMemResp, ITLBCL, PTE_G as SA_PTE_G};
use nova::cl::mmu::pure;
use nova::cl::mmu::{TLBEntry, MMUCL, PAGE_1G, PAGE_2M, PAGE_4K, TLB_ENTRY_EMPTY};
use nova::cl::types::{ITLB_FAULT_NONE, ITLB_PERM_X, ITLB_REQ_EMPTY as SA_REQ_EMPTY};
use ratchet::{CompHandle, Pending};

use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, ITLB_RESP_EMPTY, MMU_CMD_LD,
    MMU_FENCE_SFENCE_VMA, TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};
use std::collections::HashMap;

// DTLB 16, ITLB 8, walk cache 8 per array, L2 16x4, 2 walkers.
type DUT = MMUCL<16, 8, 8, 16, 4, 2, 8, 16, 4, 4, 2, 2, 2, 7, 1, 1, 1, 4, 4>;

const VS_ROOT_GPA: u64 = 0x10_0000;
const G_ROOT_HPA: u64 = 0x20_0000;
const PTE_V: u64 = 0x01;
const PTE_R: u64 = 0x02;
const PTE_W: u64 = 0x04;
const PTE_X: u64 = 0x08;
const PTE_U: u64 = 0x10;
const PTE_A: u64 = 0x40;
const PTE_D: u64 = 0x80;
const RWUAD: u64 = PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D;
// VS-stage supervisor leaf: no user bit (guest priv 1, no SUM).
const VS_RWAD: u64 = PTE_V | PTE_R | PTE_W | PTE_A | PTE_D;

fn pte(ppn: u64, flags: u64) -> u64 {
    (ppn << 10) | flags
}
fn idx(addr: u64, level: u8) -> u64 {
    (addr >> (12 + 9 * level as u64)) & 0x1FF
}

macro_rules! sink {
    ($name:ident, $msg:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 64])]
            pub items: [$msg; 64],
            #[state(default = 0)]
            pub len: usize,
            #[state(default = true)]
            pub ready: bool,
            #[pending]
            pub q: PendingBatch<$msg, 8>,
        }
        impl $name {
            fn construct() -> Self {
                Self::cl_new()
            }
        }
        #[cl_impl]
        impl $name {
            #[callee(rdy = self.ready)]
            pub fn recv(&mut self, msg: $msg) {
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
    };
}
sink!(DRespSink, TranslateResult, TRANSLATE_RESULT_EMPTY);
sink!(IRespSink, ITLBResp, ITLB_RESP_EMPTY);
sink!(
    Pl2ReqSink,
    MMUPL2Req,
    MMUPL2Req {
        space: 0,
        paddr: 0,
        size: 0,
        id: 0
    }
);
sink!(
    AdWriteSink,
    MMUADWrite,
    MMUADWrite {
        space: 0,
        paddr: 0,
        expected_pte: 0,
        new_pte: 0,
        id: 0
    }
);

struct Harness {
    sim: Sim,
    dut: ratchet::CompHandle<DUT>,
    d_resp: ratchet::CompHandle<DRespSink>,
    i_resp: ratchet::CompHandle<IRespSink>,
    pl2_req: ratchet::CompHandle<Pl2ReqSink>,
    ad_wr: ratchet::CompHandle<AdWriteSink>,
    d_in: Caller<TranslateReq, ()>,
    i_in: Caller<ITLBReq, ()>,
    fence_in: Caller<MMUFence, ()>,
    pl2_resp_in: Caller<MMUPL2Resp, ()>,
    ad_resp_in: Caller<MMUADResp, ()>,
    mem: HashMap<u64, u64>,
    vs_page_hpa: HashMap<u64, u64>,
    next_vs_gpa: u64,
    next_hpa: u64,
    next_g_table: u64,
    next_single_table: u64,
    pl2_answered: usize,
    ad_answered: usize,
}

impl Harness {
    fn new() -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("mmu", DUT::construct());
        let d_resp = sim.add_named("d_resp", DRespSink::construct());
        let i_resp = sim.add_named("i_resp", IRespSink::construct());
        let pl2_req = sim.add_named("pl2_req", Pl2ReqSink::construct());
        let ad_wr = sim.add_named("ad_wr", AdWriteSink::construct());
        let tlbi_sink1 = sim.add_named("tlbi_sink1", TidSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            bind(&mut d.translate_result, &d_resp, DRespSink::recv_ref());
            bind(&mut d.itlb_resp, &i_resp, IRespSink::recv_ref());
            bind(&mut d.itlb_resp2, &i_resp, IRespSink::recv_ref());
            bind(&mut d.mmu_pl2_req, &pl2_req, Pl2ReqSink::recv_ref());
            bind(&mut d.mmu_pl2_ad_write, &ad_wr, AdWriteSink::recv_ref());
            bind(
                &mut d.mmu_tlbi_sweep_done,
                &tlbi_sink1,
                TidSinkCL::recv_ref(),
            );
        }
        let mut d_in = Caller::unbound();
        let mut i_in = Caller::unbound();
        let mut fence_in = Caller::unbound();
        let mut pl2_resp_in = Caller::unbound();
        let mut ad_resp_in = Caller::unbound();
        bind(&mut d_in, &dut, DUT::translate_req_ref());
        bind(&mut i_in, &dut, DUT::itlb_req_ref());
        bind(&mut fence_in, &dut, DUT::mmu_fence_ref());
        bind(&mut pl2_resp_in, &dut, DUT::mmu_pl2_resp_ref());
        bind(&mut ad_resp_in, &dut, DUT::mmu_pl2_ad_resp_ref());
        sim.declare_external(&d_in);
        sim.declare_external(&i_in);
        sim.declare_external(&fence_in);
        sim.declare_external(&pl2_resp_in);
        sim.declare_external(&ad_resp_in);
        sim.elaborate().expect("elaborate MMUCL");
        let mut h = Harness {
            sim,
            dut,
            d_resp,
            i_resp,
            pl2_req,
            ad_wr,
            d_in,
            i_in,
            fence_in,
            pl2_resp_in,
            ad_resp_in,
            mem: HashMap::new(),
            vs_page_hpa: HashMap::new(),
            next_vs_gpa: VS_ROOT_GPA + 0x1_0000,
            next_hpa: 0x30_0000,
            next_g_table: G_ROOT_HPA + 0x1_0000,
            next_single_table: 0x60_0000,
            pl2_answered: 0,
            ad_answered: 0,
        };
        // VS root table page itself is guest memory.
        h.alloc_vs_page(VS_ROOT_GPA);
        h
    }

    fn alloc_hpa(&mut self) -> u64 {
        let a = self.next_hpa;
        self.next_hpa += 0x1000;
        a
    }
    fn alloc_vs_page(&mut self, gpa: u64) -> u64 {
        if let Some(h) = self.vs_page_hpa.get(&gpa) {
            return *h;
        }
        let hpa = self.alloc_hpa();
        self.vs_page_hpa.insert(gpa, hpa);
        self.install_g_leaf(gpa, hpa, RWUAD, 0);
        hpa
    }
    fn alloc_vs_table(&mut self) -> u64 {
        let gpa = self.next_vs_gpa;
        self.next_vs_gpa += 0x1000;
        self.alloc_vs_page(gpa);
        gpa
    }
    /// Install a G-stage leaf mapping `gpa` to `hpa` at `level`
    /// (0 = 4K, 1 = 2M, 2 = 1G). Returns the leaf PTE HPA.
    fn install_g_leaf(&mut self, gpa: u64, hpa: u64, flags: u64, level: u8) -> u64 {
        let mut table = G_ROOT_HPA;
        let mut lvl = 2u8;
        while lvl > level {
            let slot = table + idx(gpa, lvl) * 8;
            let cur = *self.mem.get(&slot).unwrap_or(&0);
            if cur & PTE_V != 0 && cur & (PTE_R | PTE_W | PTE_X) == 0 {
                table = (cur >> 10) << 12;
            } else {
                let nt = self.next_g_table;
                self.next_g_table += 0x1000;
                self.mem.insert(slot, pte(nt >> 12, PTE_V));
                table = nt;
            }
            lvl -= 1;
        }
        let slot = table + idx(gpa, level) * 8;
        self.mem.insert(slot, pte(hpa >> 12, flags));
        slot
    }
    /// Install a VS-stage leaf mapping `va` to `gpa` at `level`.
    /// Returns the leaf PTE guest address.
    fn install_vs_leaf(&mut self, va: u64, gpa: u64, flags: u64, level: u8) -> u64 {
        let mut table_gpa = VS_ROOT_GPA;
        let mut lvl = 2u8;
        while lvl > level {
            let table_hpa = self.alloc_vs_page(table_gpa);
            let slot = table_hpa + idx(va, lvl) * 8;
            let cur = *self.mem.get(&slot).unwrap_or(&0);
            if cur & PTE_V != 0 && cur & (PTE_R | PTE_W | PTE_X) == 0 {
                table_gpa = (cur >> 10) << 12;
            } else {
                let nt = self.alloc_vs_table();
                self.mem.insert(slot, pte(nt >> 12, PTE_V));
                table_gpa = nt;
            }
            lvl -= 1;
        }
        let table_hpa = self.alloc_vs_page(table_gpa);
        let slot_hpa = table_hpa + idx(va, level) * 8;
        self.mem.insert(slot_hpa, pte(gpa >> 12, flags));
        table_gpa + idx(va, level) * 8
    }
    /// Single-stage leaf under the root table at `root` (HPA),
    /// allocating intermediate tables on demand. Level 0 is 4K,
    /// level 1 is 2M. Distinct roots model distinct address
    /// spaces whose fills overlap without a fence between them.
    fn install_single_leaf(&mut self, root: u64, va: u64, pa: u64, flags: u64, level: u8) {
        let mut table = root;
        let mut lvl = 2u8;
        while lvl > level {
            let slot = table + idx(va, lvl) * 8;
            let cur = *self.mem.get(&slot).unwrap_or(&0);
            if cur & PTE_V != 0 && cur & (PTE_R | PTE_W | PTE_X) == 0 {
                table = (cur >> 10) << 12;
            } else {
                let nt = self.next_single_table;
                self.next_single_table += 0x1000;
                self.mem.insert(slot, pte(nt >> 12, PTE_V));
                table = nt;
            }
            lvl -= 1;
        }
        self.mem
            .insert(table + idx(va, level) * 8, pte(pa >> 12, flags));
    }

    fn tick(&mut self) {
        let mut pl2_resps = Vec::new();
        {
            let sink = self.pl2_req.borrow();
            while self.pl2_answered < sink.len {
                let r = sink.items[self.pl2_answered];
                pl2_resps.push(MMUPL2Resp {
                    id: r.id,
                    data: *self.mem.get(&r.paddr).unwrap_or(&0),
                    fault: 0,
                });
                self.pl2_answered += 1;
            }
        }
        let mut ad_resps = Vec::new();
        {
            let sink = self.ad_wr.borrow();
            while self.ad_answered < sink.len {
                let w = sink.items[self.ad_answered];
                let cur = *self.mem.get(&w.paddr).unwrap_or(&0);
                let success = cur == w.expected_pte;
                if success {
                    self.mem.insert(w.paddr, w.new_pte);
                }
                ad_resps.push(MMUADResp {
                    id: w.id,
                    success,
                    fault: 0,
                });
                self.ad_answered += 1;
            }
        }
        let pr = self.pl2_resp_in.clone();
        let ar = self.ad_resp_in.clone();
        self.sim.tick_with(|| {
            for r in &pl2_resps {
                pr.call(*r);
            }
            for r in &ad_resps {
                ar.call(*r);
            }
        });
    }
    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn send_d(&mut self, req: TranslateReq) {
        let di = self.d_in.clone();
        self.sim.tick_with(|| di.call(req));
    }
    fn send_i(&mut self, req: ITLBReq) {
        let ii = self.i_in.clone();
        self.sim.tick_with(|| ii.call(req));
    }
    fn send_fence(&mut self, form: u8) {
        let fi = self.fence_in.clone();
        self.sim.tick_with(|| {
            fi.call(MMUFence {
                form,
                scope: MMUFenceScope {
                    addr: None,
                    asid: None,
                    vmid: None,
                },
            })
        });
    }
    fn d_len(&self) -> usize {
        self.d_resp.borrow().len
    }
    fn i_len(&self) -> usize {
        self.i_resp.borrow().len
    }
    fn reads(&self) -> usize {
        self.pl2_req.borrow().len
    }
    fn ad_len(&self) -> usize {
        self.ad_wr.borrow().len
    }
    fn d_item(&self, i: usize) -> TranslateResult {
        self.d_resp.borrow().items[i]
    }
    fn wait_d(&mut self, n: usize) -> TranslateResult {
        for _ in 0..400 {
            if self.d_len() >= n {
                return self.d_item(n - 1);
            }
            self.tick();
        }
        panic!("timeout waiting for {n} D responses, have {}", self.d_len());
    }
    fn wait_i(&mut self, n: usize) -> ITLBResp {
        for _ in 0..400 {
            if self.i_len() >= n {
                return self.i_resp.borrow().items[n - 1];
            }
            self.tick();
        }
        panic!("timeout waiting for {n} I responses, have {}", self.i_len());
    }
    fn wait_fence_done(&mut self) {
        self.ticks(2);
        for _ in 0..600 {
            if !self.dut.borrow().state_fence_active {
                return;
            }
            self.tick();
        }
        panic!("timeout waiting for fence completion");
    }
}

#[cl_component]
struct RespSink {
    #[state(default = false)]
    pub stall: bool,
    #[state(default = [ITLB_RESP_EMPTY; 32])]
    pub items: [ITLBResp; 32],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub in_q: PendingBatch<ITLBResp, 32>,
}
impl RespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl RespSink {
    #[callee(rdy = !self.stall)]
    pub fn recv(&mut self, resp: ITLBResp) {
        self.in_q.push(resp);
    }
    #[commit]
    pub fn commit(&mut self) {
        for resp in self.in_q.drain() {
            if self.len < 32 {
                self.items[self.len] = resp;
                self.len += 1;
            }
        }
    }
}

/// Memory peer for the standalone form port: request handshake
/// with an optional stall, response handshake after a delay.
#[cl_component]
struct MockMem {
    #[state(default = [0; 64])]
    pub addrs: [u64; 64],
    #[state(default = [0; 64])]
    pub vals: [u64; 64],
    #[state(default = 0)]
    pub count: usize,
    #[state(default = 0)]
    pub read_count: usize,
    #[state(default = false)]
    pub stall_req: bool,
    #[state(default = 0)]
    pub resp_delay: usize,
    #[state(default = 0)]
    pub resp_fault: u16,
    #[state(default = false)]
    resp_valid: bool,
    #[state(default = 0)]
    resp_data: u64,
    #[state(default = 0)]
    resp_wait: usize,
    #[pending]
    pub reads_pending: PendingBatch<u64, 16>,
    #[pending]
    next_resp_sent: Pending<()>,
    #[caller]
    pub resp_out: Caller<ItlbMemResp, ()>,
}
impl MockMem {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MockMem {
    #[callee(rdy = !self.stall_req)]
    pub fn mem_req(&mut self, req: ItlbMemReq) {
        self.reads_pending.push(req.paddr);
    }
    #[once]
    pub fn up_resp(&mut self) {
        if self.resp_valid && self.resp_wait == 0 {
            let resp = ItlbMemResp {
                data: self.resp_data,
                fault: self.resp_fault,
            };
            if self.resp_out.try_call(resp).is_some() {
                self.next_resp_sent.set(());
            }
        }
    }
    #[commit]
    pub fn commit(&mut self) {
        if self.next_resp_sent.try_consume().is_some() {
            self.resp_valid = false;
        }
        if self.resp_wait > 0 {
            self.resp_wait -= 1;
        }
        for paddr in self.reads_pending.drain() {
            self.read_count += 1;
            let mut data = 0;
            let mut i = 0;
            while i < self.count {
                if self.addrs[i] == paddr {
                    data = self.vals[i];
                }
                i += 1;
            }
            self.resp_data = data;
            self.resp_valid = true;
            self.resp_wait = self.resp_delay;
        }
    }
}

fn mk_satp(mode: u64, asid: u16, ppn: u64) -> u64 {
    (mode << 60) | ((asid as u64) << 44) | (ppn & 0x0FFF_FFFF_FFFF)
}

fn mk_pte(ppn: u64, flags: u64) -> u64 {
    ((ppn & 0x0FFF_FFFF_FFFF) << 10) | flags
}

fn entry(vpage: u64, ppage: u64, asid: u16, perm: u8, global: bool, user: bool) -> ITLBEntry {
    ITLBEntry {
        valid: true,
        vbase: vpage << 12,
        pbase: ppage << 12,
        asid,
        perm,
        global,
        user,
        page_shift: 12,
        pbmt: 0,
        allow_user: user,
        allow_supervisor: !user,
    }
}

struct SaHarness<
    const SZ: usize = 16,
    const WQ: usize = 8,
    const RQ: usize = 8,
    const WAYS: usize = 4,
> {
    sim: Sim,
    dut: CompHandle<ITLBCL<SZ, WQ, RQ, WAYS>>,
    sink: CompHandle<RespSink>,
    mem: CompHandle<MockMem>,
    req_in: Caller<ITLBReq, ()>,
}

impl<const SZ: usize, const WQ: usize, const RQ: usize, const WAYS: usize>
    SaHarness<SZ, WQ, RQ, WAYS>
{
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("itlb", ITLBCL::<SZ, WQ, RQ, WAYS>::construct());
        let sink = sim.add_named("resp_sink", RespSink::construct());
        let mem = sim.add_named("mock_mem", MockMem::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.itlb_resp, &sink, RespSink::recv_ref());
            bind(&mut d.itlb_mem_req, &mem, MockMem::mem_req_ref());
        }
        {
            let mut m = mem.borrow_mut();
            bind(
                &mut m.resp_out,
                &dut,
                ITLBCL::<SZ, WQ, RQ, WAYS>::itlb_mem_resp_ref(),
            );
        }

        let mut req_in = Caller::unbound();
        bind(
            &mut req_in,
            &dut,
            ITLBCL::<SZ, WQ, RQ, WAYS>::itlb_req_ref(),
        );
        sim.declare_external(&req_in);
        sim.elaborate().expect("elaborate ITLBCL");

        SaHarness {
            sim,
            dut,
            sink,
            mem,
            req_in,
        }
    }

    fn write_mem(&mut self, paddr: u64, val: u64) {
        let mut m = self.mem.borrow_mut();
        for i in 0..m.count {
            if m.addrs[i] == paddr {
                m.vals[i] = val;
                return;
            }
        }
        let idx = m.count;
        m.addrs[idx] = paddr;
        m.vals[idx] = val;
        m.count += 1;
    }

    fn map_page(&mut self, root: u64, l1: u64, l0: u64, vaddr: u64, leaf_ppn: u64, flags: u64) {
        let vpn2 = (vaddr >> 30) & 0x1FF;
        let vpn1 = (vaddr >> 21) & 0x1FF;
        let vpn0 = (vaddr >> 12) & 0x1FF;
        self.write_mem(root + vpn2 * 8, mk_pte(l1 >> 12, PTE_V));
        self.write_mem(l1 + vpn1 * 8, mk_pte(l0 >> 12, PTE_V));
        self.write_mem(l0 + vpn0 * 8, mk_pte(leaf_ppn, flags));
    }

    /// Place a preloaded entry in the set its vpage indexes.
    fn preload(&mut self, e: ITLBEntry, way: usize) {
        let sets = SZ / WAYS;
        let set = ((e.vbase >> 12) as usize) & (sets - 1);
        self.dut.borrow_mut().state_entries[set * WAYS + way] = e;
    }

    fn translate(&mut self, req: ITLBReq) -> ITLBResp {
        let before = self.sink.borrow().len;
        let r = self.req_in.clone();
        self.sim.tick_with(|| r.call(req));
        for _ in 0..60 {
            if self.sink.borrow().len > before {
                return self.sink.borrow().items[before];
            }
            self.sim.tick();
        }
        panic!("ITLB translate timed out for txn_id={}", req.txn_id);
    }
}

// ---- Section 0: fill-mechanism invariant enumeration ----

fn census_entry(vaddr: u64, size: u8, asid: u16, vmid: u16, global: bool, kind: u8) -> TLBEntry {
    TLBEntry {
        valid: true,
        vtag: pure::l1_vtag(vaddr, size),
        ppn: 0x80000,
        size,
        asid,
        vmid,
        perm: 0x7,
        vs_perm: 0x7,
        a: true,
        d: true,
        global,
        user: false,
        pbmt: 0,
        combined: kind == 1,
        kind,
        allow: pure::allow_bits(0x7, false),
    }
}

/// Count matches one lookup would see: the probed set only,
/// kind-filtered as at each lookup site in the composed form.
fn census_match_count(
    entries: &[TLBEntry; 16],
    ways: usize,
    vaddr: u64,
    asid: u16,
    vmid: u16,
    kind: u8,
) -> usize {
    let sets = 16 / ways;
    let set = pure::set_index(vaddr, sets);
    let mut n = 0;
    for w in 0..ways {
        let e = &entries[set * ways + w];
        if e.kind == kind && pure::entry_matches(e, vaddr, asid, vmid) {
            n += 1;
        }
    }
    n
}

#[test]
fn census_l1_fill_never_creates_a_multi_hit() {
    // Every ordered pair and triple of overlapping fills across
    // sizes, identities, global, and kind, in both orders: the
    // probed set never holds two entries one lookup matches.
    // This is the construction proof behind section 0 for the
    // L1 arrays; the L2 and walk-cache sites assert the same
    // bound at lookup and are exercised behaviorally below.
    let ways = 4usize;
    let va = 0x20_3000u64;
    let mut pool = Vec::new();
    for size in [PAGE_4K, PAGE_2M, PAGE_1G] {
        for (asid, global) in [(1u16, false), (2, false), (1, true)] {
            pool.push(census_entry(va, size, asid, 0, global, 0));
            pool.push(census_entry(va, size, asid, 5, global, 1));
            pool.push(census_entry(va, size, asid, 6, global, 1));
        }
    }
    let probes: [(u64, u16, u16, u8); 8] = [
        (va, 1, 0, 0),
        (va, 2, 0, 0),
        (va, 3, 0, 0),
        (va, 1, 5, 1),
        (va, 2, 5, 1),
        (va, 1, 6, 1),
        (va + 0x1000, 1, 5, 1),
        (va + 0x1F_0000, 2, 0, 0),
    ];
    let check = |entries: &[TLBEntry; 16]| {
        for (pv, pa, pm, pk) in probes {
            assert!(
                census_match_count(entries, ways, pv, pa, pm, pk) <= 1,
                "multi-hit at va={pv:#x} asid={pa} vmid={pm} kind={pk}"
            );
        }
    };
    for a in &pool {
        for b in &pool {
            let mut entries = [TLB_ENTRY_EMPTY; 16];
            let mut plru = [0u8; 4];
            plru = pure::l1_fill(&mut entries, &plru, ways, a);
            plru = pure::l1_fill(&mut entries, &plru, ways, b);
            check(&entries);
            for c in &pool {
                let mut e3 = entries;
                let _ = pure::l1_fill(&mut e3, &plru, ways, c);
                check(&e3);
            }
        }
    }
}

// ---- Section 0: composed-form behavior ----

fn satp_root(asid: u64, root: u64) -> u64 {
    (8u64 << 60) | (asid << 44) | (root >> 12)
}

fn d_single(tag: usize, vaddr: u64, asid: u64, root: u64) -> TranslateReq {
    let mut r = TRANSLATE_REQ_EMPTY;
    r.tag = tag;
    r.vaddr = vaddr;
    r.cmd = MMU_CMD_LD;
    r.cur_priv = 1;
    r.satp = satp_root(asid, root);
    r.hade_m = true;
    r
}

const RWAD: u64 = PTE_V | PTE_R | PTE_W | PTE_A | PTE_D;
const ROOT1: u64 = 0x10_0000;
const ROOT2: u64 = 0x18_0000;
const ROOT3: u64 = 0x1C_0000;

#[test]
fn census_overlap_superpage_and_4k_both_orders() {
    // Order 1: 4K fill (ASID 1), then a 2M fill over it from a
    // second address space (ASID 2), then a global 4K fill.
    // Each lookup answers from exactly one entry: the newest
    // same-scope fill, never a stale shadow.
    let mut h = Harness::new();
    h.install_single_leaf(ROOT1, 0x20_3000, 0x8000_3000, RWAD, 0);
    h.install_single_leaf(ROOT2, 0x20_0000, 0x9000_0000, RWAD, 1);
    h.install_single_leaf(ROOT3, 0x20_3000, 0xA000_3000, RWAD | SA_PTE_G, 0);
    h.send_d(d_single(1, 0x20_3000, 1, ROOT1));
    assert_eq!(h.wait_d(1).paddr, 0x8000_3000);
    h.send_d(d_single(2, 0x20_3000, 2, ROOT2));
    assert_eq!(h.wait_d(2).paddr, 0x9000_3000);
    // ASID 1 still answers its own 4K entry, ASID 2 its 2M.
    h.send_d(d_single(3, 0x20_3000, 1, ROOT1));
    let r = h.wait_d(3);
    assert_eq!(r.paddr, 0x8000_3000);
    assert!(r.l1_hit);
    h.send_d(d_single(4, 0x20_3000, 2, ROOT2));
    let r = h.wait_d(4);
    assert_eq!(r.paddr, 0x9000_3000);
    assert!(r.l1_hit);
    // A global 4K fill evicts each overlapping entry in scope:
    // both address spaces now answer the global entry.
    h.send_d(d_single(5, 0x20_3000, 3, ROOT3));
    assert_eq!(h.wait_d(5).paddr, 0xA000_3000);
    h.send_d(d_single(6, 0x20_3000, 1, ROOT1));
    let r = h.wait_d(6);
    assert_eq!(r.paddr, 0xA000_3000, "global fill must shadow ASID 1");
    assert!(r.l1_hit);
    h.send_d(d_single(7, 0x20_3000, 2, ROOT2));
    let r = h.wait_d(7);
    assert_eq!(r.paddr, 0xA000_3000, "global fill must shadow ASID 2");
    assert!(r.l1_hit);

    // Order 2 (fresh form): 2M first, then the 4K, then global.
    let mut h = Harness::new();
    h.install_single_leaf(ROOT1, 0x20_3000, 0x8000_3000, RWAD, 0);
    h.install_single_leaf(ROOT2, 0x20_0000, 0x9000_0000, RWAD, 1);
    h.install_single_leaf(ROOT3, 0x20_3000, 0xA000_3000, RWAD | SA_PTE_G, 0);
    h.send_d(d_single(1, 0x20_3000, 2, ROOT2));
    assert_eq!(h.wait_d(1).paddr, 0x9000_3000);
    h.send_d(d_single(2, 0x20_3000, 1, ROOT1));
    assert_eq!(h.wait_d(2).paddr, 0x8000_3000);
    h.send_d(d_single(3, 0x20_3000, 2, ROOT2));
    let r = h.wait_d(3);
    assert_eq!(r.paddr, 0x9000_3000);
    assert!(r.l1_hit);
    h.send_d(d_single(4, 0x20_3000, 3, ROOT3));
    assert_eq!(h.wait_d(4).paddr, 0xA000_3000);
    h.send_d(d_single(5, 0x20_3000, 1, ROOT1));
    assert_eq!(h.wait_d(5).paddr, 0xA000_3000);
    h.send_d(d_single(6, 0x20_3000, 2, ROOT2));
    assert_eq!(h.wait_d(6).paddr, 0xA000_3000);
}

#[test]
fn census_same_va_asid_vmid_and_stage_isolation() {
    // One virtual address under three scopes at once: single
    // stage ASID 1, combined VMID 5, combined VMID 6. Each
    // scope answers its own entry; no scope sees another.
    let mut h = Harness::new();
    h.install_single_leaf(ROOT1, 0x1000, 0x8000_1000, RWAD, 0);
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(d_single(1, 0x1000, 1, ROOT1));
    assert_eq!(h.wait_d(1).paddr, 0x8000_1000);
    let mut q = d_req(2, 0x1000, MMU_CMD_LD);
    h.send_d(q);
    assert_eq!(h.wait_d(2).paddr, 0x4000_0000);
    q = d_req(3, 0x1000, MMU_CMD_LD);
    q.hgatp = hgatp(6);
    h.send_d(q);
    assert_eq!(h.wait_d(3).paddr, 0x4000_0000);
    // All three resident: each answers from L1 with no reads.
    let reads = h.reads();
    h.send_d(d_single(4, 0x1000, 1, ROOT1));
    let r = h.wait_d(4);
    assert_eq!(r.paddr, 0x8000_1000);
    assert!(r.l1_hit);
    h.send_d(d_req(5, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(5);
    assert_eq!(r.paddr, 0x4000_0000);
    assert!(r.l1_hit);
    let mut q = d_req(6, 0x1000, MMU_CMD_LD);
    q.hgatp = hgatp(6);
    h.send_d(q);
    let r = h.wait_d(6);
    assert_eq!(r.paddr, 0x4000_0000);
    assert!(r.l1_hit);
    assert_eq!(h.reads(), reads, "resident scopes must not re-walk");
}

fn vsatp(asid: u64) -> u64 {
    (8u64 << 60) | (asid << 44) | (VS_ROOT_GPA >> 12)
}
fn hgatp(vmid: u64) -> u64 {
    (8u64 << 60) | (vmid << 44) | (G_ROOT_HPA >> 12)
}
fn d_req(tag: usize, vaddr: u64, cmd: u8) -> TranslateReq {
    let mut r = TRANSLATE_REQ_EMPTY;
    r.tag = tag;
    r.vaddr = vaddr;
    r.cmd = cmd;
    r.cur_priv = 1;
    r.v = true;
    r.satp = (8u64 << 60) | (9u64 << 44) | 0x10;
    r.vsatp = vsatp(3);
    r.hgatp = hgatp(5);
    r.hade_m = true;
    r.hade_h = true;
    r
}

#[test]
fn census_fence_then_refill_answers_new_mapping_once() {
    // Fill, fence, remap, refill: the post-fence fill is the
    // one answer, and the pre-fence entry never shadows it.
    let mut h = Harness::new();
    h.install_single_leaf(ROOT1, 0x20_3000, 0x8000_3000, RWAD, 0);
    h.send_d(d_single(1, 0x20_3000, 1, ROOT1));
    assert_eq!(h.wait_d(1).paddr, 0x8000_3000);
    h.send_fence(MMU_FENCE_SFENCE_VMA);
    h.wait_fence_done();
    h.install_single_leaf(ROOT1, 0x20_3000, 0x9000_3000, RWAD, 0);
    h.send_d(d_single(2, 0x20_3000, 1, ROOT1));
    let r = h.wait_d(2);
    assert_eq!(r.paddr, 0x9000_3000, "refill must answer the new mapping");
    assert!(!r.l1_hit);
    h.send_d(d_single(3, 0x20_3000, 1, ROOT1));
    let r = h.wait_d(3);
    assert_eq!(r.paddr, 0x9000_3000);
    assert!(r.l1_hit);
}

#[test]
#[should_panic(expected = "multi-hit")]
fn census_composed_multi_hit_asserts() {
    // No fill path constructs this state (enumeration above);
    // preload two matching entries directly and the section 0
    // assertion fails the run instead of a priority pick.
    let mut h = Harness::new();
    let e = census_entry(0x20_3000, PAGE_4K, 1, 0, false, 0);
    let sets = 16 / 4;
    let set = pure::set_index(0x20_3000, sets);
    {
        let mut d = h.dut.borrow_mut();
        d.state_dtlb[set * 4] = e;
        d.state_dtlb[set * 4 + 1] = e;
    }
    h.send_d(d_single(1, 0x20_3000, 1, ROOT1));
    h.ticks(4);
}

// ---- Section 4.15: standalone form ----

fn sa_req(txn_id: u16, vaddr: u64, satp: u64) -> ITLBReq {
    let mut r = SA_REQ_EMPTY;
    r.valid = true;
    r.txn_id = txn_id;
    r.vaddr = vaddr;
    r.cur_priv = 1;
    r.satp = satp;
    r
}

#[test]
#[should_panic(expected = "virtualized presentation")]
fn census_standalone_virtualized_v_asserts() {
    let mut h = SaHarness::<16, 8, 8, 4>::new(None);
    let mut r = sa_req(1, 0x1000, mk_satp(8, 1, 0x10));
    r.v = true;
    r.vsatp = mk_satp(8, 3, 0x20);
    r.hgatp = mk_satp(8, 5, 0x30);
    let _ = h.translate(r);
}

#[test]
#[should_panic(expected = "virtualized presentation")]
fn census_standalone_virtualized_force_virt_asserts() {
    let mut h = SaHarness::<16, 8, 8, 4>::new(None);
    let mut r = sa_req(1, 0x1000, mk_satp(8, 1, 0x10));
    r.force_virt = true;
    r.vsatp = mk_satp(8, 3, 0x20);
    r.hgatp = mk_satp(8, 5, 0x30);
    let _ = h.translate(r);
}

#[test]
fn census_standalone_execute_perm_returned_walk_and_hit() {
    // The execute bit returns in perm on the walk answer and
    // on the hit answer; a leaf without it fills and answers
    // with the bit clear for the instruction cache to check.
    let mut h = SaHarness::<16, 8, 8, 4>::new(None);
    let satp = mk_satp(8, 1, 0x10);
    h.map_page(
        0x1_0000,
        0x11_0000,
        0x12_0000,
        0x3000,
        0x80003,
        PTE_V | PTE_R | PTE_X | PTE_A,
    );
    let r = h.translate(sa_req(1, 0x3000, satp));
    assert_eq!(r.fault, ITLB_FAULT_NONE);
    assert_eq!(r.paddr, 0x8000_3000);
    assert_eq!(r.perm & ITLB_PERM_X, ITLB_PERM_X, "walk perm carries X");
    let reads = h.mem.borrow().read_count;
    let r = h.translate(sa_req(2, 0x3000, satp));
    assert_eq!(r.perm & ITLB_PERM_X, ITLB_PERM_X, "hit perm carries X");
    assert_eq!(h.mem.borrow().read_count, reads, "second answer is a hit");
    // Non-execute leaf: answers, X clear, no fault here.
    h.map_page(
        0x1_0000,
        0x11_0000,
        0x12_0000,
        0x4000,
        0x80004,
        PTE_V | PTE_R | PTE_A,
    );
    let r = h.translate(sa_req(3, 0x4000, satp));
    assert_eq!(r.fault, ITLB_FAULT_NONE);
    assert_eq!(r.paddr, 0x8000_4000);
    assert_eq!(r.perm & ITLB_PERM_X, 0, "non-X leaf returns X clear");
    let r = h.translate(sa_req(4, 0x4000, satp));
    assert_eq!(r.perm & ITLB_PERM_X, 0, "hit returns X clear");
}

#[test]
#[should_panic(expected = "multi-hit")]
fn census_standalone_multi_hit_asserts() {
    let mut h = SaHarness::<16, 8, 8, 4>::new(None);
    let e = entry(0x3, 0x80003, 1, 0x5, false, false);
    h.preload(e, 0);
    h.preload(e, 1);
    let _ = h.translate(sa_req(1, 0x3000, mk_satp(8, 1, 0x10)));
}
