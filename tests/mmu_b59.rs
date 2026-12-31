//! B59 directed block tests: two-stage walk, Q30(a) fault taxonomy,
//! walk cache (spec sections 4.7, 4.9, 4.10, 4.11, 4.13).
//! Expected values derive from docs/spec/block/MMU_Block_Spec.md.

use nova::cl::mmu::MMUCL;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, ITLB_REQ_EMPTY, ITLB_RESP_EMPTY, MMU_CMD_LD, MMU_CMD_LD_X,
    MMU_CMD_ST,
    TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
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
const PTE_G: u64 = 0x20;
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
    pl2_answered: usize,
    ad_answered: usize,
    pl2_fault_addrs: Vec<u64>,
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
            bind(&mut d.mmu_tlbi_sweep_done, &tlbi_sink1, TidSinkCL::recv_ref());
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
            pl2_answered: 0,
            ad_answered: 0,
            pl2_fault_addrs: Vec::new(),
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
        let g_idx = |addr: u64, lvl: u8| -> u64 {
            let mask = if lvl == 2 { 0x7FF } else { 0x1FF };
            (addr >> (12 + 9 * lvl as u64)) & mask
        };
        let mut table = G_ROOT_HPA;
        let mut lvl = 2u8;
        while lvl > level {
            let slot = table + g_idx(gpa, lvl) * 8;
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
        let slot = table + g_idx(gpa, level) * 8;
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
    /// Single-stage tables rooted at HPA 0x10_0000 (satp ppn 0x10):
    /// root -> 0x11_0000 -> 0x12_0000, leaf per page.
    fn install_single_leaf(&mut self, va: u64, pa: u64, flags: u64) {
        self.mem
            .insert(0x1_0000 + idx(va, 2) * 8, pte(0x110, PTE_V));
        self.mem
            .insert(0x11_0000 + idx(va, 1) * 8, pte(0x120, PTE_V));
        self.mem
            .insert(0x12_0000 + idx(va, 0) * 8, pte(pa >> 12, flags));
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
                    fault: if self.pl2_fault_addrs.contains(&r.paddr) {
                        1
                    } else {
                        0
                    },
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
    fn send_fence_scope(&mut self, form: u8, addr: Option<u64>, vmid: Option<u16>) {
        let fi = self.fence_in.clone();
        self.sim.tick_with(|| {
            fi.call(MMUFence {
                form,
                scope: MMUFenceScope {
                    addr,
                    asid: None,
                    vmid,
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
    // HS root deliberately points at the single-stage tables: a
    // guest request must never walk them (spec section 4.9).
    r.satp = (8u64 << 60) | (9u64 << 44) | 0x10;
    r.vsatp = vsatp(3);
    r.hgatp = hgatp(5);
    r.hade_m = true;
    r.hade_h = true;
    r
}
fn i_req(txn: u16, vaddr: u64) -> ITLBReq {
    let mut r = ITLB_REQ_EMPTY;
    r.txn_id = txn;
    r.vaddr = vaddr;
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
fn nested_walk_combined_fill_and_context_isolation() {
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x1234, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert!(!r.fault.fault_valid, "fault {:#x}", r.fault.fault_code);
    assert_eq!(r.paddr, 0x4000_0234);
    assert!(!r.l1_hit);
    // Combined entry answers the next request from L1, no reads.
    let reads = h.reads();
    h.send_d(d_req(2, 0x1234, MMU_CMD_LD));
    let r = h.wait_d(2);
    assert_eq!(r.paddr, 0x4000_0234);
    assert!(r.l1_hit);
    assert_eq!(h.reads(), reads, "combined hit must not walk");
    // A different VMID must not hit the combined entry.
    let mut q = d_req(3, 0x1234, MMU_CMD_LD);
    q.hgatp = hgatp(6);
    h.send_d(q);
    let r = h.wait_d(3);
    assert_eq!(r.paddr, 0x4000_0234);
    assert!(h.reads() > reads, "VMID change must re-walk");
    // A different VS ASID must not hit either.
    let reads = h.reads();
    let mut q = d_req(4, 0x1234, MMU_CMD_LD);
    q.vsatp = vsatp(4);
    h.send_d(q);
    let r = h.wait_d(4);
    assert_eq!(r.paddr, 0x4000_0234);
    assert!(h.reads() > reads, "ASID change must re-walk");
}

#[test]
fn guest_superpage_and_vs_superpage() {
    let mut h = Harness::new();
    // VS 4K leaf into a G 2M leaf.
    h.install_vs_leaf(0x1000, 0x60_0000, VS_RWAD, 0);
    h.install_g_leaf(0x60_0000, 0x4020_0000, RWUAD, 1);
    h.send_d(d_req(1, 0x1234, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x4020_0234, "fault {:#x}", r.fault.fault_code);
    // VS 2M leaf, G 4K leaf inside it.
    h.install_vs_leaf(0x20_0000, 0x80_0000, VS_RWAD, 1);
    h.install_g_leaf(0x80_1000, 0x5000_0000, RWUAD, 0);
    h.send_d(d_req(2, 0x20_1234, MMU_CMD_LD));
    let r = h.wait_d(2);
    assert_eq!(r.paddr, 0x5000_0234, "fault {:#x}", r.fault.fault_code);
}

#[test]
fn permission_fold_and_fault_taxonomy() {
    // VS read-only, G read-write: store is a VS page fault.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_A | PTE_D, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 15);
    assert_eq!(r.fault.fault_addr, 0x1000);
    assert_eq!(r.fault.fault_addr2, 0);
    assert_eq!(r.fault.fault_inst, 0);

    // VS read-write, G read-only: store is a guest page fault.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(
        0x40_0000,
        0x4000_0000,
        PTE_V | PTE_R | PTE_U | PTE_A | PTE_D,
        0,
    );
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 23);
    assert_eq!(r.fault.fault_addr2, 0x40_0000 >> 2);
    assert_eq!(r.fault.fault_inst, 0);
    // Load still succeeds through the fold.
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(2);
    assert_eq!(r.paddr, 0x4000_0000);

    // Fetch: VS execute, G read-only is a guest fetch fault (20).
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_U | PTE_A, 0);
    h.send_i(i_req(1, 0x1000));
    let r = h.wait_i(1);
    assert_eq!(r.fault, 20);
    assert_eq!(r.fault_addr2, 0x40_0000 >> 2);
    assert_eq!(r.fault_inst, 0);
}

#[test]
fn implicit_fetch_and_store_denial_taxonomy() {
    // G leaf for the VS root table page denies read: implicit
    // fetch denial, guest code, tail fields filled (section 4.11).
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    let root_hpa = h.vs_page_hpa[&VS_ROOT_GPA];
    h.install_g_leaf(VS_ROOT_GPA, root_hpa, PTE_V | PTE_U | PTE_A | PTE_D, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 21);
    assert_eq!(r.fault.fault_addr2, VS_ROOT_GPA >> 2);
    assert_eq!(r.fault.fault_inst, 0x3000);

    // VS leaf A clear with delegation: the A/D update is an
    // implicit store. G denies write on the VS leaf table page.
    let mut h = Harness::new();
    let leaf_gpa = h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_W, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    let leaf_table_gpa = leaf_gpa & !0xFFF;
    let leaf_table_hpa = h.vs_page_hpa[&leaf_table_gpa];
    h.install_g_leaf(
        leaf_table_gpa,
        leaf_table_hpa,
        PTE_V | PTE_R | PTE_U | PTE_A | PTE_D,
        0,
    );
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 21);
    assert_eq!(r.fault.fault_addr2, leaf_gpa >> 2);
    assert_eq!(r.fault.fault_inst, 0x3020);
    assert_eq!(h.ad_len(), 0, "no CAS after a guest write denial");
}

#[test]
fn ad_update_each_stage_and_delegation() {
    // VS A clear, delegation on: one CAS on the VS leaf.
    let mut h = Harness::new();
    let leaf_gpa = h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_W | PTE_D, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x4000_0000);
    assert_eq!(h.ad_len(), 1);
    let leaf_hpa = h.vs_page_hpa[&(leaf_gpa & !0xFFF)] + (leaf_gpa & 0xFFF);
    assert_eq!(h.ad_wr.borrow().items[0].paddr, leaf_hpa);
    assert!(h.mem[&leaf_hpa] & PTE_A != 0);

    // G A clear, machine delegation on: one CAS on the G leaf.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    let g_leaf = h.install_g_leaf(
        0x40_0000,
        0x4000_0000,
        PTE_V | PTE_R | PTE_W | PTE_U | PTE_D,
        0,
    );
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x4000_0000);
    assert_eq!(h.ad_len(), 1);
    assert_eq!(h.ad_wr.borrow().items[0].paddr, g_leaf);
    assert!(h.mem[&g_leaf] & PTE_A != 0);

    // VS D clear, hypervisor delegation off: store page fault.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_W | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    let mut q = d_req(1, 0x1000, MMU_CMD_ST);
    q.hade_h = false;
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 15);
    assert_eq!(h.ad_len(), 0);

    // G D clear, machine delegation off: store guest fault.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(
        0x40_0000,
        0x4000_0000,
        PTE_V | PTE_R | PTE_W | PTE_U | PTE_A,
        0,
    );
    let mut q = d_req(1, 0x1000, MMU_CMD_ST);
    q.hade_m = false;
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 23);
    assert_eq!(h.ad_len(), 0);
}

#[test]
fn walk_cache_hit_skips_reads_and_fence_kills() {
    // Single stage: second page in the same 2M region reads only
    // the leaf; the pointer levels come from the walk cache.
    let mut h = Harness::new();
    let flags = PTE_V | PTE_R | PTE_W | PTE_A | PTE_D;
    h.install_single_leaf(0x1000, 0x8000_1000, flags);
    h.install_single_leaf(0x2000, 0x8000_2000, flags);
    let mut q = d_req(1, 0x1000, MMU_CMD_LD);
    q.v = false;
    q.satp = (8u64 << 60) | (1u64 << 44) | 0x10;
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x8000_1000);
    let cold = h.reads();
    assert_eq!(cold, 3, "root, middle, leaf");
    let mut q = d_req(2, 0x2000, MMU_CMD_LD);
    q.v = false;
    q.satp = (8u64 << 60) | (1u64 << 44) | 0x10;
    h.send_d(q);
    assert_eq!(h.wait_d(2).paddr, 0x8000_2000);
    assert_eq!(h.reads() - cold, 1, "walk cache supplies both pointers");
    // sfence kills the pointers: the walk reads all levels again.
    h.send_fence(0);
    h.wait_fence_done();
    let before = h.reads();
    let mut q = d_req(3, 0x1000, MMU_CMD_LD);
    q.v = false;
    q.satp = (8u64 << 60) | (1u64 << 44) | 0x10;
    h.send_d(q);
    assert_eq!(h.wait_d(3).paddr, 0x8000_1000);
    assert_eq!(h.reads() - before, 3);

    // Two stage: a second guest page under warm VS and G pointers
    // reads far fewer than the cold nested walk.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_vs_leaf(0x2000, 0x40_1000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.install_g_leaf(0x40_1000, 0x4000_1000, RWUAD, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    let cold = h.reads();
    h.send_d(d_req(2, 0x2000, MMU_CMD_LD));
    assert_eq!(h.wait_d(2).paddr, 0x4000_1000);
    let warm = h.reads() - cold;
    assert!(warm < cold, "warm {warm} must beat cold {cold}");
    assert!(warm <= 3, "warm nested walk reads {warm}");
    // hfence.vvma kills VS pointers and the combined entry.
    h.send_fence(1);
    h.wait_fence_done();
    let before = h.reads();
    h.send_d(d_req(3, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(3).paddr, 0x4000_0000);
    assert!(h.reads() - before > warm, "fence must kill walk cache");
}

#[test]
fn bare_stage_forms() {
    // Bare VS root: the guest stage translates the address.
    let mut h = Harness::new();
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    let mut q = d_req(1, 0x40_0123, MMU_CMD_LD);
    q.vsatp = 0;
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x4000_0123, "fault {:#x}", r.fault.fault_code);
    // Bare guest root: the guest physical address is physical.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    // Bare guest stage: guest physical is physical, so the VS
    // table pages stand at their guest addresses.
    let pages: Vec<(u64, u64)> = h.vs_page_hpa.iter().map(|(g, hp)| (*g, *hp)).collect();
    for (gpa, hpa) in pages {
        let entries: Vec<(u64, u64)> = h
            .mem
            .iter()
            .filter(|(a, _)| **a >= hpa && **a < hpa + 0x1000)
            .map(|(a, v)| (*a, *v))
            .collect();
        for (a, v) in entries {
            h.mem.insert(gpa + (a - hpa), v);
        }
    }
    let mut q = d_req(1, 0x1123, MMU_CMD_LD);
    q.hgatp = 0;
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x40_0123, "fault {:#x}", r.fault.fault_code);
}

#[test]
fn fence_during_nested_walk_epoch_kills() {
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    h.ticks(3);
    h.send_fence(2); // hfence.gvma
    h.wait_fence_done();
    h.ticks(20);
    assert_eq!(h.d_len(), 0, "pre-fence nested walk must not answer");
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.tag, 2);
    assert_eq!(r.paddr, 0x4000_0000);
}

#[test]
#[should_panic]
fn walk_cache_capacity_refuses_zero() {
    let _ = MMUCL::<16, 8, 0, 16, 4, 2, 8, 16, 4, 4, 2, 2, 2, 7>::construct();
}

#[test]
#[should_panic]
fn walk_cache_lookups_refuses_zero() {
    let _ = MMUCL::<16, 8, 8, 16, 4, 2, 8, 16, 4, 4, 2, 2, 2, 7, 0>::construct();
}

// ---- PBMTE gating, two stages (spec sections 4.8, 4.9) ----

fn pbmte_req(tag: usize, vaddr: u64, menv: bool, henv: bool) -> TranslateReq {
    let mut r = d_req(tag, vaddr, MMU_CMD_LD);
    r.menvcfg_pbmt = menv;
    r.henvcfg_pbmt = henv;
    r
}

/// Virtual-supervisor leaf PBMT 1, guest leaf PBMT 0: the
/// stage takes both enable bits. Either bit clear faults
/// with the load page-fault code 13, never the guest code.
#[test]
fn pbmte_vs_leaf_needs_both_bits() {
    for (menv, henv, stands) in [
        (true, true, true),
        (true, false, false),
        (false, true, false),
        (false, false, false),
    ] {
        let mut h = Harness::new();
        h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD | (1u64 << 61), 0);
        h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
        h.send_d(pbmte_req(1, 0x1234, menv, henv));
        let r = h.wait_d(1);
        assert_eq!(
            !r.fault.fault_valid, stands,
            "menv {menv} henv {henv} fault {:#x}",
            r.fault.fault_code
        );
        if stands {
            assert_eq!(r.paddr, 0x4000_0234);
            assert_eq!(r.memory_type, 1, "VS NC value folds");
        } else {
            assert_eq!(r.fault.fault_code, 13, "VS stage fault taxonomy");
        }
    }
}

/// Guest leaf PBMT 2, virtual-supervisor leaf PBMT 0: the
/// stage takes the machine bit alone. A clear hypervisor
/// bit stands; a clear machine bit faults with the guest
/// load page-fault code 21.
#[test]
fn pbmte_guest_leaf_needs_machine_bit() {
    for (menv, henv, stands) in [
        (true, true, true),
        (true, false, true),
        (false, true, false),
        (false, false, false),
    ] {
        let mut h = Harness::new();
        h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
        h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD | (2u64 << 61), 0);
        h.send_d(pbmte_req(1, 0x1234, menv, henv));
        let r = h.wait_d(1);
        assert_eq!(
            !r.fault.fault_valid, stands,
            "menv {menv} henv {henv} fault {:#x}",
            r.fault.fault_code
        );
        if stands {
            assert_eq!(r.paddr, 0x4000_0234);
            assert_eq!(r.memory_type, 2, "guest IO value folds");
        } else {
            assert_eq!(r.fault.fault_code, 21, "guest stage fault taxonomy");
        }
    }
}

/// Reserved PBMT 3 faults in its stage taxonomy with both
/// enable bits clear too; the gate never rescues it.
#[test]
fn pbmte_reserved_faults_gate_clear() {
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD | (3u64 << 61), 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(pbmte_req(1, 0x1234, false, false));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 13, "VS reserved value faults 13");

    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD | (3u64 << 61), 0);
    h.send_d(pbmte_req(1, 0x1234, false, false));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 21, "guest reserved value faults 21");
}

/// Hit under a later clear, guest source (section 4.8):
/// the combined entry holds the folded guest value. A
/// clear hypervisor bit re-walks and stands, because only
/// the guest leaf holds a nonzero value and the machine
/// bit stands. A clear machine bit faults 21. The entry
/// stands through each case; no fence is presented.
#[test]
fn pbmte_combined_hit_guest_source() {
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD | (1u64 << 61), 0);
    h.send_d(pbmte_req(1, 0x1234, true, true));
    let r = h.wait_d(1);
    assert!(!r.fault.fault_valid && !r.l1_hit, "fill walk stands");
    h.send_d(pbmte_req(2, 0x1234, true, true));
    let r = h.wait_d(2);
    assert!(r.l1_hit, "combined hit stands gate set");
    let reads = h.reads();
    h.send_d(pbmte_req(3, 0x1234, true, false));
    let r = h.wait_d(3);
    assert!(!r.fault.fault_valid, "guest value stands, henv clear");
    assert_eq!(r.paddr, 0x4000_0234);
    assert_eq!(r.memory_type, 1);
    assert!(h.reads() > reads, "refused combined hit re-walks");
    h.send_d(pbmte_req(4, 0x1234, false, true));
    let r = h.wait_d(4);
    assert_eq!(r.fault.fault_code, 21, "machine bit clear faults guest");
    assert!(!r.l1_hit, "fault answers from the walk");
    h.send_d(pbmte_req(5, 0x1234, true, true));
    let r = h.wait_d(5);
    assert!(r.l1_hit, "entry stands through the fault");
}

/// Hit under a later clear, virtual-supervisor source: a
/// clear hypervisor bit faults 13 and a clear machine bit
/// faults 13, each from the re-walk.
#[test]
fn pbmte_combined_hit_vs_source() {
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD | (1u64 << 61), 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(pbmte_req(1, 0x1234, true, true));
    let r = h.wait_d(1);
    assert!(!r.fault.fault_valid, "fill walk stands");
    h.send_d(pbmte_req(2, 0x1234, true, false));
    let r = h.wait_d(2);
    assert_eq!(r.fault.fault_code, 13, "henv clear faults VS source");
    assert!(!r.l1_hit, "fault answers from the walk");
    h.send_d(pbmte_req(3, 0x1234, false, true));
    let r = h.wait_d(3);
    assert_eq!(r.fault.fault_code, 13, "menv clear faults VS source");
    h.send_d(pbmte_req(4, 0x1234, true, true));
    let r = h.wait_d(4);
    assert!(r.l1_hit, "entry stands through the faults");
}

// ---- Combined-entry fault taxonomy by denying stage ----
// A combined hit, L2 answer, or waiter answer faults in the
// taxonomy of the stage that denies the access. The walk
// checks the virtual-supervisor leaf first, so a denial by
// both stages answers the virtual-supervisor code.

fn send_d2(h: &mut Harness, a: TranslateReq, b: TranslateReq) {
    let di = h.d_in.clone();
    h.sim.tick_with(|| {
        di.call(a);
        di.call(b);
    });
}

fn d_by_tag(h: &Harness, tag: usize) -> TranslateResult {
    let sink = h.d_resp.borrow();
    for i in 0..sink.len {
        if sink.items[i].tag == tag {
            return sink.items[i];
        }
    }
    panic!("no D response for tag {tag}");
}

#[test]
fn combined_hit_taxonomy_by_denying_stage() {
    // Store hit: virtual-supervisor read-only, guest
    // read-write. The denial is virtual-supervisor: 15.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_A | PTE_D, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    let reads = h.reads();
    h.send_d(d_req(2, 0x1000, MMU_CMD_ST));
    let r = h.wait_d(2);
    assert_eq!(r.fault.fault_code, 15, "VS-deny store hit");
    assert!(r.l1_hit);
    assert_eq!(h.reads(), reads, "hit fault walks nothing");

    // Store hit: virtual-supervisor read-write, guest
    // read-only. The denial is guest: 23.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_U | PTE_A | PTE_D, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    let reads = h.reads();
    h.send_d(d_req(2, 0x1000, MMU_CMD_ST));
    let r = h.wait_d(2);
    assert_eq!(r.fault.fault_code, 23, "guest-deny store hit");
    assert_eq!(r.fault.fault_addr2, 0x40_0000 >> 2);
    assert!(!r.l1_hit, "guest-deny hit re-walks");
    assert!(h.reads() > reads, "guest-deny hit walks");

    // Store hit: both stages read-only. The walk checks the
    // virtual-supervisor leaf first: 15.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_A | PTE_D, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_U | PTE_A | PTE_D, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    h.send_d(d_req(2, 0x1000, MMU_CMD_ST));
    assert_eq!(h.wait_d(2).fault.fault_code, 15, "both-deny store hit");

    // Load hit after an MXR fill: virtual-supervisor
    // execute-only, guest read-execute. MXR clear denies in
    // the virtual-supervisor stage: 13.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A, 0);
    let mut q = d_req(1, 0x1000, MMU_CMD_LD);
    q.mxr = true;
    h.send_d(q);
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(2).fault.fault_code, 13, "VS-deny load hit");

    // Load hit after an MXR fill: virtual-supervisor
    // read-execute, guest execute-only. MXR clear denies in
    // the guest stage: 21.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_X | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    let mut q = d_req(1, 0x1000, MMU_CMD_LD);
    q.mxr = true;
    h.send_d(q);
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(2);
    assert_eq!(r.fault.fault_code, 21, "guest-deny load hit");
    assert_eq!(r.fault.fault_addr2, 0x40_0000 >> 2);
    assert!(!r.l1_hit, "guest-deny hit re-walks");

    // Fetch hit: user page in both stages. A supervisor
    // fetch denies in the virtual-supervisor stage: 12.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    let mut q = i_req(1, 0x1000);
    q.cur_priv = 0;
    h.send_i(q);
    assert_eq!(h.wait_i(1).paddr, 0x4000_0000);
    h.send_i(i_req(2, 0x1000));
    assert_eq!(h.wait_i(2).fault, 12, "VS-deny fetch hit");
}

#[test]
fn combined_l2_taxonomy_by_denying_stage() {
    // Fetch probes the L2 row a data fill wrote. The
    // virtual-supervisor leaf lacks execute; the guest leaf
    // holds it: 12, with no table reads.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_A | PTE_D, 0);
    h.install_g_leaf(
        0x40_0000,
        0x4000_0000,
        PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D,
        0,
    );
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    let reads = h.reads();
    h.send_i(i_req(1, 0x1000));
    assert_eq!(h.wait_i(1).fault, 12, "VS-deny fetch L2");
    assert_eq!(h.reads(), reads, "L2 fault walks nothing");

    // Guest leaf lacks execute: 20.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_X | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_U | PTE_A, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    let reads = h.reads();
    h.send_i(i_req(1, 0x1000));
    let r = h.wait_i(1);
    assert_eq!(r.fault, 20, "guest-deny fetch L2");
    assert_eq!(r.fault_addr2, 0x40_0000 >> 2);
    assert!(h.reads() > reads, "guest-deny L2 answer re-walks");

    // Both leaves lack execute: 12.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_U | PTE_A, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    h.send_i(i_req(1, 0x1000));
    assert_eq!(h.wait_i(1).fault, 12, "both-deny fetch L2");

    // Load probes the L2 row a fetch fill wrote. The guest
    // leaf is execute-only and MXR is clear: 21.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_X | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.send_i(i_req(1, 0x1000));
    assert_eq!(h.wait_i(1).paddr, 0x4000_0000);
    let reads = h.reads();
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 21, "guest-deny load L2");
    assert_eq!(r.fault.fault_addr2, 0x40_0000 >> 2);
    assert!(h.reads() > reads, "guest-deny L2 answer re-walks");

    // Virtual-supervisor leaf execute-only, guest readable:
    // 13.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A, 0);
    h.send_i(i_req(1, 0x1000));
    assert_eq!(h.wait_i(1).paddr, 0x4000_0000);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).fault.fault_code, 13, "VS-deny load L2");
}

#[test]
fn combined_waiter_taxonomy_by_denying_stage() {
    // A store waiter joins the load walk. The waiter faults
    // in the taxonomy of its denying stage.
    for (vs_flags, g_flags, code, name) in [
        (PTE_V | PTE_R | PTE_A | PTE_D, RWUAD, 15, "VS-deny waiter"),
        (
            VS_RWAD,
            PTE_V | PTE_R | PTE_U | PTE_A | PTE_D,
            23,
            "guest-deny waiter",
        ),
        (
            PTE_V | PTE_R | PTE_A | PTE_D,
            PTE_V | PTE_R | PTE_U | PTE_A | PTE_D,
            15,
            "both-deny waiter",
        ),
    ] {
        let mut h = Harness::new();
        h.install_vs_leaf(0x1000, 0x40_0000, vs_flags, 0);
        h.install_g_leaf(0x40_0000, 0x4000_0000, g_flags, 0);
        h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
        h.send_d(d_req(2, 0x1000, MMU_CMD_ST));
        h.wait_d(2);
        assert_eq!(d_by_tag(&h, 1).paddr, 0x4000_0000, "{name} primary");
        let r = d_by_tag(&h, 2);
        assert_eq!(r.fault.fault_code, code, "{name}");
        assert_eq!(
            r.fault.fault_addr2,
            if code == 23 { 0x40_0000 >> 2 } else { 0 },
            "{name} tail"
        );
        assert!(!r.l1_hit, "{name} answers from the walk");
    }
}

#[test]
fn combined_l2_waiter_taxonomy_by_denying_stage() {
    // A fetch fill writes the L2 row. A single-stage miss in
    // the same L2 bank probes first and holds the bank, so
    // the combined load queues; a store waiter joins it.
    // The L2 fan-out faults the waiter by denying stage.
    for (vs_flags, g_flags, code, name) in [
        (
            PTE_V | PTE_R | PTE_X | PTE_A | PTE_D,
            PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D,
            15,
            "VS-deny L2 waiter",
        ),
        (
            PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D,
            PTE_V | PTE_R | PTE_X | PTE_U | PTE_A | PTE_D,
            23,
            "guest-deny L2 waiter",
        ),
        (
            PTE_V | PTE_R | PTE_X | PTE_A | PTE_D,
            PTE_V | PTE_R | PTE_X | PTE_U | PTE_A | PTE_D,
            15,
            "both-deny L2 waiter",
        ),
    ] {
        let mut h = Harness::new();
        h.install_vs_leaf(0x1000, 0x40_0000, vs_flags, 0);
        h.install_g_leaf(0x40_0000, 0x4000_0000, g_flags, 0);
        h.install_single_leaf(0x2000, 0x8000_2000, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D);
        h.send_i(i_req(1, 0x1000));
        assert_eq!(h.wait_i(1).paddr, 0x4000_0000, "{name} fill");
        let reads = h.reads();
        let mut other = d_req(10, 0x2000, MMU_CMD_LD);
        other.v = false;
        other.satp = (8u64 << 60) | (1u64 << 44) | 0x10;
        send_d2(&mut h, other, d_req(1, 0x1000, MMU_CMD_LD));
        h.send_d(d_req(2, 0x1000, MMU_CMD_ST));
        h.wait_d(3);
        assert_eq!(d_by_tag(&h, 10).paddr, 0x8000_2000, "{name} bank holder");
        assert_eq!(d_by_tag(&h, 1).paddr, 0x4000_0000, "{name} primary");
        let r = d_by_tag(&h, 2);
        assert_eq!(r.fault.fault_code, code, "{name}");
        assert_eq!(
            r.fault.fault_addr2,
            if code == 23 { 0x40_0000 >> 2 } else { 0 },
            "{name} tail"
        );
        if code == 23 {
            assert!(h.reads() > reads + 3, "{name}: guest waiter re-walks");
        } else {
            assert_eq!(h.reads(), reads + 3, "{name}: only the bank holder walks");
        }
    }
}

#[test]
fn guest_denial_fills_no_guest_row() {
    // Spec section 4.9: the faulting translation fills
    // nothing. A guest leaf that denies the final access
    // must leave no guest-stage L2 row: after the leaf in
    // memory grants write, a fence-free re-request re-walks
    // and succeeds. A filled row would answer the stale
    // denial with no fence to kill it.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    let g_slot = h.install_g_leaf(
        0x40_0000,
        0x4000_0000,
        PTE_V | PTE_R | PTE_U | PTE_A | PTE_D,
        0,
    );
    h.send_d(d_req(1, 0x1000, MMU_CMD_ST));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 23, "guest store denial");
    assert_eq!(r.fault.fault_addr2, 0x40_0000 >> 2);
    // The same request faults the same way before any
    // page-table change.
    h.send_d(d_req(2, 0x1000, MMU_CMD_ST));
    let r = h.wait_d(2);
    assert_eq!(r.fault.fault_code, 23, "repeat guest store denial");
    // Grant write in memory. No fence: only a stale filled
    // row can still deny.
    h.mem.insert(g_slot, pte(0x4000_0000 >> 12, RWUAD));
    h.send_d(d_req(3, 0x1000, MMU_CMD_ST));
    let r = h.wait_d(3);
    assert!(
        !r.fault.fault_valid,
        "denied guest leaf filled a row: fault {:#x}",
        r.fault.fault_code
    );
    assert_eq!(r.paddr, 0x4000_0000);
}

// ---- GPA cluster (audit items ii.1, ii.2, ii.7; ruled C) ----
// No GPA field stands in a combined entry. A guest denial on a
// hit, L2 answer, or waiter answer is a miss and re-walks, so
// the walk re-derives the guest address tail. A guest fence
// address scope over-invalidates combined entries.

#[test]
fn gpa_sv39x4_root_index_canonical_and_root_alignment() {
    // Root index bit 9: a GPA at 2^39 names its own root slot,
    // never the low alias at the same 9-bit index.
    let mut h = Harness::new();
    let high_gpa = (1u64 << 39) + 0x40_0000;
    h.install_vs_leaf(0x1000, high_gpa, VS_RWAD, 0);
    h.install_g_leaf(high_gpa, 0x4000_0000, RWUAD, 0);
    h.install_g_leaf(0x40_0000, 0x5000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x1234, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x4000_0234, "fault {:#x}", r.fault.fault_code);

    // A GPA at 2^41 is not canonical: guest page fault with
    // the tail, never the low alias translation.
    let mut h = Harness::new();
    let bad_gpa = (1u64 << 41) + 0x40_0000;
    h.install_vs_leaf(0x1000, bad_gpa, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x5000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 21, "non-canonical GPA faults guest");
    assert_eq!(r.fault.fault_addr2, bad_gpa >> 2);
    assert_eq!(r.fault.fault_inst, 0);

    // A non-canonical implicit table address faults the same
    // way, with the implicit fetch pseudoinstruction.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    let bad_root_gpa = (1u64 << 41) + VS_ROOT_GPA;
    let mut q = d_req(1, 0x1000, MMU_CMD_LD);
    q.vsatp = (8u64 << 60) | (3u64 << 44) | (bad_root_gpa >> 12);
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 21, "non-canonical table GPA");
    assert_eq!(r.fault.fault_addr2, bad_root_gpa >> 2);
    assert_eq!(r.fault.fault_inst, 0x3000);

    // The guest root table is 16 KiB aligned: low root PPN
    // bits name no table offset.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    let mut q = d_req(1, 0x1000, MMU_CMD_LD);
    q.hgatp = hgatp(5) | 1;
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x4000_0000, "fault {:#x}", r.fault.fault_code);
}

#[test]
fn guest_hit_denial_rewalks_with_htval() {
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(
        0x40_0000,
        0x4000_0000,
        PTE_V | PTE_R | PTE_U | PTE_A | PTE_D,
        0,
    );
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    assert!(h.wait_d(2).l1_hit, "combined hit stands");
    let reads = h.reads();
    h.send_d(d_req(3, 0x1000, MMU_CMD_ST));
    let r = h.wait_d(3);
    assert_eq!(r.fault.fault_code, 23);
    assert_eq!(r.fault.fault_addr2, 0x40_0000 >> 2);
    assert_eq!(r.fault.fault_inst, 0);
    assert!(!r.l1_hit, "guest-deny hit answers from the walk");
    assert!(h.reads() > reads, "guest-deny hit re-walks");
    // The entry stands: a load hits again with no fence.
    h.send_d(d_req(4, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(4);
    assert_eq!(r.paddr, 0x4000_0000);
    assert!(r.l1_hit, "entry stands through the re-walk fault");
}

#[test]
fn gvma_addr_scope_kills_combined() {
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    let g_slot = h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x1000, MMU_CMD_LD));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000);
    // Remap the guest page, then fence by its guest address.
    // The combined entry is guest-virtual tagged, so the
    // address scope over-invalidates it.
    h.mem.insert(g_slot, pte(0x5000_0000 >> 12, RWUAD));
    h.send_fence_scope(2, Some(0x40_0000), Some(5));
    h.wait_fence_done();
    let reads = h.reads();
    h.send_d(d_req(2, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(2);
    assert_eq!(r.paddr, 0x5000_0000, "stale combined entry survived gvma");
    assert!(h.reads() > reads, "gvma killed the combined entry");
    // An unrelated guest address scope over-invalidates the
    // combined entry too: the widening is the ruled form.
    // The mapping stands, so the re-walk answers the same
    // address; the guest-stage row tests the scope exactly
    // and can stand.
    h.send_fence_scope(2, Some(0x80_0000), Some(5));
    h.wait_fence_done();
    let reads = h.reads();
    h.send_d(d_req(3, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(3);
    assert_eq!(r.paddr, 0x5000_0000, "gvma widening re-walk");
    assert!(!r.l1_hit, "combined entry died to the widening");
    assert!(h.reads() > reads, "gvma widening walks");
    // A different VMID scope leaves the entry standing.
    h.mem.insert(g_slot, pte(0x7000_0000 >> 12, RWUAD));
    h.send_fence_scope(2, Some(0x40_0000), Some(6));
    h.wait_fence_done();
    h.send_d(d_req(4, 0x1000, MMU_CMD_LD));
    let r = h.wait_d(4);
    assert_eq!(r.paddr, 0x5000_0000, "VMID scope still applies");
    assert!(r.l1_hit);
}

#[test]
fn implicit_denial_tail_and_access_class() {
    // Implicit fetch denial at guest address zero: the tail
    // address is zero, so the instruction value is zero too.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.install_g_leaf(0, 0x6000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    let mut q = d_req(1, 0x1000, MMU_CMD_LD);
    q.vsatp = (8u64 << 60) | (3u64 << 44);
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 21);
    assert_eq!(r.fault.fault_addr2, 0);
    assert_eq!(r.fault.fault_inst, 0, "zero tail address, zero inst");

    // An access fault on the guest table read of an implicit
    // fetch takes the implicit load class, not the fetch
    // class of the original access.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.pl2_fault_addrs.push(G_ROOT_HPA);
    h.send_i(i_req(1, 0x1000));
    let r = h.wait_i(1);
    assert_eq!(r.fault, 5, "implicit load access fault class");
    assert_eq!(r.fault_addr2, 0);
    assert_eq!(r.fault_inst, 0);
}

// ---------------------------------------------------------------------
// Spec-alignment slice class (i) item 6, 2026-12-31: the global
// fold. Section 4.2: a global entry matches each address-space
// identity; a combined entry matches its own virtual-machine
// identity only. The combined global bit therefore names the
// virtual-supervisor stage alone, and a global bit on a pointer
// entry makes each leaf under it global.
// ---------------------------------------------------------------------

#[test]
fn combined_global_from_vs_leaf() {
    // VS leaf global, guest leaf not global: the combined
    // entry matches each VS address-space identity under the
    // same virtual-machine identity.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD | PTE_G, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x1234, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x4000_0234, "fault {:#x}", r.fault.fault_code);
    let reads = h.reads();
    let mut q = d_req(2, 0x1234, MMU_CMD_LD);
    q.vsatp = vsatp(4);
    h.send_d(q);
    let r = h.wait_d(2);
    assert_eq!(r.paddr, 0x4000_0234);
    assert!(r.l1_hit, "VS-global combined entry hits under another ASID");
    assert_eq!(h.reads(), reads, "no re-walk under another ASID");
    // The virtual-machine identity still binds the entry.
    let mut q = d_req(3, 0x1234, MMU_CMD_LD);
    q.hgatp = hgatp(6);
    h.send_d(q);
    let r = h.wait_d(3);
    assert_eq!(r.paddr, 0x4000_0234);
    assert!(h.reads() > reads, "VMID change must re-walk");
}

#[test]
fn combined_global_from_vs_pointer() {
    // A global bit on the VS root pointer makes the leaf
    // under it global, with no global bit on either leaf.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    let root_hpa = h.vs_page_hpa[&VS_ROOT_GPA];
    let slot = root_hpa + idx(0x1000, 2) * 8;
    let cur = h.mem[&slot];
    h.mem.insert(slot, cur | PTE_G);
    h.send_d(d_req(1, 0x1234, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x4000_0234, "fault {:#x}", r.fault.fault_code);
    let reads = h.reads();
    let mut q = d_req(2, 0x1234, MMU_CMD_LD);
    q.vsatp = vsatp(4);
    h.send_d(q);
    let r = h.wait_d(2);
    assert!(r.l1_hit, "VS pointer global reaches the combined entry");
    assert_eq!(h.reads(), reads);
}

#[test]
fn pointer_global_accumulates_single_stage() {
    // A global bit on the first-stage root pointer makes
    // each leaf under it global. The second page walks
    // through the walk cache, so the cached pointer carries
    // the global bit too (section 4.7).
    let mut h = Harness::new();
    let flags = PTE_V | PTE_R | PTE_W | PTE_A | PTE_D;
    h.install_single_leaf(0x1000, 0x8000_1000, flags);
    h.install_single_leaf(0x2000, 0x8000_2000, flags);
    h.mem.insert(0x1_0000 + idx(0x1000, 2) * 8, pte(0x110, PTE_V | PTE_G));
    let single = |tag: usize, vaddr: u64, asid: u64| {
        let mut r = TRANSLATE_REQ_EMPTY;
        r.tag = tag;
        r.vaddr = vaddr;
        r.cmd = MMU_CMD_LD;
        r.cur_priv = 1;
        r.satp = (8u64 << 60) | (asid << 44) | 0x10;
        r.hade_m = true;
        r
    };
    h.send_d(single(1, 0x1000, 1));
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x8000_1000, "fault {:#x}", r.fault.fault_code);
    h.send_d(single(2, 0x2000, 1));
    let r = h.wait_d(2);
    assert_eq!(r.paddr, 0x8000_2000, "fault {:#x}", r.fault.fault_code);
    let reads = h.reads();
    h.send_d(single(3, 0x2000, 2));
    let r = h.wait_d(3);
    assert_eq!(r.paddr, 0x8000_2000);
    assert!(r.l1_hit, "pointer-global entry hits under another ASID");
    assert_eq!(h.reads(), reads, "no re-walk under another ASID");
}

#[test]
fn sum_and_mxr_sources_are_per_stage() {
    // Virtual-supervisor SUM is vsstatus.SUM; mstatus.SUM
    // in `sum` names no guest-stage control. A user page
    // in the virtual-supervisor stage faults for a guest
    // supervisor load while vs_sum is clear, whatever sum
    // holds, and stands when vs_sum sets.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, RWUAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    let mut q = d_req(1, 0x1000, MMU_CMD_LD);
    q.sum = true;
    q.vs_sum = false;
    h.send_d(q);
    assert_eq!(h.wait_d(1).fault.fault_code, 13, "mstatus SUM admits no VS user page");
    let mut q = d_req(2, 0x1000, MMU_CMD_LD);
    q.sum = false;
    q.vs_sum = true;
    h.send_d(q);
    assert_eq!(h.wait_d(2).paddr, 0x4000_0000, "vsstatus SUM admits");
    // Hit form under the same controls.
    let mut q = d_req(3, 0x1000, MMU_CMD_LD);
    q.vs_sum = true;
    h.send_d(q);
    let r = h.wait_d(3);
    assert!(r.l1_hit && !r.fault.fault_valid, "combined hit takes vs_sum");
    let mut q = d_req(4, 0x1000, MMU_CMD_LD);
    q.sum = true;
    q.vs_sum = false;
    h.send_d(q);
    assert_eq!(h.wait_d(4).fault.fault_code, 13, "hit denial names VS stage");

    // Virtual-supervisor MXR is mstatus.MXR or vsstatus.MXR;
    // guest MXR is mstatus.MXR alone. VS execute-only with
    // vs_mxr set and mxr clear stands.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A, 0);
    let mut q = d_req(1, 0x1000, MMU_CMD_LD);
    q.mxr = false;
    q.vs_mxr = true;
    h.send_d(q);
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000, "vsstatus MXR admits VS X-only");
    // Guest execute-only with vs_mxr set and mxr clear
    // faults in the guest stage: vs_mxr grants no guest leg.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_X | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    let mut q = d_req(1, 0x1000, MMU_CMD_LD);
    q.mxr = false;
    q.vs_mxr = true;
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 21, "vs_mxr grants no guest X-only leg");
    assert_eq!(r.fault.fault_addr2, 0x40_0000 >> 2);
    // mstatus MXR alone admits both stages (the OR leg).
    let mut q = d_req(2, 0x1000, MMU_CMD_LD);
    q.mxr = true;
    q.vs_mxr = false;
    h.send_d(q);
    assert_eq!(h.wait_d(2).paddr, 0x4000_0000, "mstatus MXR admits guest leg");
}

#[test]
fn cbo_two_stage_read_leg_and_no_dirty() {
    // CBO in two stages: read permission in each stage
    // admits, dirty clear in each stage neither faults
    // nor updates.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_U | PTE_A, 0);
    h.send_d(d_req(1, 0x1000, 3));
    let r = h.wait_d(1);
    assert!(!r.fault.fault_valid, "CBO read legs admit, fault {:#x}", r.fault.fault_code);
    assert_eq!(r.paddr, 0x4000_0000);
    // Guest stage with neither R nor W denies as guest
    // store-class fault.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.send_d(d_req(1, 0x1000, 3));
    assert_eq!(h.wait_d(1).fault.fault_code, 23, "guest CBO denial");
}

#[test]
fn noncanonical_guest_va_page_faults() {
    // The virtual-supervisor stage faults a non-canonical
    // guest virtual address with the page code and a clear
    // tail; no guest tail stands for a VS-stage failure.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(d_req(1, 0x0080_0000_0000, MMU_CMD_LD));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 13);
    assert_eq!(r.fault.fault_addr2, 0);
    assert_eq!(h.reads(), 0, "intake fault reads no table");
}

/// Force-virtualized request from HS privilege (HLV, HLVX,
/// HSV): the effective privilege is virtual-supervisor
/// with SPVP set and virtual-user with SPVP clear (spec
/// section 4.1), never the presenting privilege.
fn hlv_req(tag: usize, vaddr: u64, cmd: u8, spvp: bool) -> TranslateReq {
    let mut r = d_req(tag, vaddr, cmd);
    r.v = false;
    r.force_virt = true;
    r.cur_priv = 1;
    r.spvp = spvp;
    r
}

#[test]
fn hlv_hsv_spvp_effective_privilege() {
    // Supervisor guest page (no user bit): SPVP clear is a
    // virtual-user access and page-faults; SPVP set grants.
    // The filled entry then faults the SPVP-clear form on
    // the hit path with the same page code.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(hlv_req(1, 0x1000, MMU_CMD_LD, false));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 13, "SPVP-clear HLV on supervisor page");
    assert_eq!(r.fault.fault_addr2, 0);
    h.send_d(hlv_req(2, 0x1000, MMU_CMD_LD, true));
    assert_eq!(h.wait_d(2).paddr, 0x4000_0000, "SPVP-set HLV grants");
    h.send_d(hlv_req(3, 0x1000, MMU_CMD_LD, false));
    let r = h.wait_d(3);
    assert_eq!(r.fault.fault_code, 13, "SPVP-clear HLV hit faults");
    assert!(r.l1_hit);
    // HSV is the store class at the same effective privilege.
    h.send_d(hlv_req(4, 0x1000, MMU_CMD_ST, false));
    assert_eq!(h.wait_d(4).fault.fault_code, 15, "SPVP-clear HSV");
    h.send_d(hlv_req(5, 0x1000, MMU_CMD_ST, true));
    assert_eq!(h.wait_d(5).paddr, 0x4000_0000, "SPVP-set HSV grants");

    // User guest page: SPVP clear grants; SPVP set needs
    // the virtual-supervisor SUM control.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, RWUAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    h.send_d(hlv_req(1, 0x1000, MMU_CMD_LD, false));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000, "SPVP-clear HLV on user page");
    h.send_d(hlv_req(2, 0x1000, MMU_CMD_LD, true));
    assert_eq!(h.wait_d(2).fault.fault_code, 13, "SPVP-set HLV needs vs SUM");
    let mut q = hlv_req(3, 0x1000, MMU_CMD_LD, true);
    q.vs_sum = true;
    h.send_d(q);
    assert_eq!(h.wait_d(3).paddr, 0x4000_0000, "vs SUM admits SPVP-set HLV");

    // A bare virtual-supervisor root skips its stage, so
    // no SUM control gates the guest user page: the
    // SPVP-set form grants on the walk and on the hit.
    let mut h = Harness::new();
    h.install_g_leaf(0x1000, 0x4000_0000, RWUAD, 0);
    let mut q = hlv_req(1, 0x1000, MMU_CMD_LD, true);
    q.vsatp = 0;
    h.send_d(q);
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000, "bare VS stage HLV walk");
    let mut q = hlv_req(2, 0x1000, MMU_CMD_LD, true);
    q.vsatp = 0;
    h.send_d(q);
    let r = h.wait_d(2);
    assert_eq!(r.paddr, 0x4000_0000, "bare VS stage HLV hit grants");
    assert!(r.l1_hit);
}

#[test]
fn hlvx_execute_permission_each_stage() {
    // Execute-only guest page in both stages: the
    // load-execute class grants, the load class faults.
    // The accessed bit updates; the dirty bit does not.
    let mut h = Harness::new();
    let leaf_gpa = h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_U, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.send_d(hlv_req(1, 0x1000, MMU_CMD_LD_X, false));
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x4000_0000, "HLVX execute-only grants, fault {:#x}", r.fault.fault_code);
    let leaf_hpa = h.vs_page_hpa[&(leaf_gpa & !0xFFF)] + (leaf_gpa & 0xFFF);
    let leaf = h.mem[&leaf_hpa];
    assert!(leaf & PTE_A != 0, "HLVX sets accessed");
    assert!(leaf & PTE_D == 0, "HLVX sets no dirty");
    h.send_d(hlv_req(2, 0x1000, MMU_CMD_LD, false));
    assert_eq!(h.wait_d(2).fault.fault_code, 13, "HLV needs read on execute-only page");

    // Read without execute in the virtual-supervisor
    // stage: load page fault, clear tail. The
    // make-executable-readable controls do not admit it.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_U | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD | PTE_X, 0);
    let mut q = hlv_req(1, 0x1000, MMU_CMD_LD_X, false);
    q.mxr = true;
    q.vs_mxr = true;
    h.send_d(q);
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 13, "HLVX needs VS execute");
    assert_eq!(r.fault.fault_addr2, 0);

    // Execute in the virtual-supervisor stage, read only
    // in the guest stage: guest load page fault with the
    // guest tail, on the walk and again from the entry a
    // granted load filled (guest denial re-walks).
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_U | PTE_A, 0);
    h.send_d(hlv_req(1, 0x1000, MMU_CMD_LD, false));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000, "HLV grants and fills");
    h.send_d(hlv_req(2, 0x1000, MMU_CMD_LD_X, false));
    let r = h.wait_d(2);
    assert_eq!(r.fault.fault_code, 21, "HLVX needs guest execute");
    assert_eq!(r.fault.fault_addr2, 0x40_0000 >> 2);
    assert_eq!(r.fault.fault_inst, 0);

    // SPVP-set HLVX on a user execute page takes the
    // virtual-supervisor SUM control like a load.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.send_d(hlv_req(1, 0x1000, MMU_CMD_LD_X, true));
    assert_eq!(h.wait_d(1).fault.fault_code, 13, "SPVP-set HLVX needs vs SUM");
    let mut q = hlv_req(2, 0x1000, MMU_CMD_LD_X, true);
    q.vs_sum = true;
    h.send_d(q);
    assert_eq!(h.wait_d(2).paddr, 0x4000_0000, "vs SUM admits SPVP-set HLVX");
    let mut q = hlv_req(3, 0x1000, MMU_CMD_LD_X, true);
    q.vs_sum = true;
    h.send_d(q);
    let r = h.wait_d(3);
    assert_eq!(r.paddr, 0x4000_0000, "HLVX hit grants with vs SUM");
    assert!(r.l1_hit);
}

#[test]
fn hlvx_pma_fetch_leg_check_on() {
    // Section 4.11: load-execute takes the fetch leg of
    // the platform access check and faults with code 5
    // outside main memory. The guest leaf below grants
    // execute in each stage and lands in the device
    // range, which a plain load may read: the load
    // stands, the load-execute faults on the walk, and
    // the same fault answers from the entry the load
    // filled. Main memory grants the load-execute.
    let mut h = Harness::new();
    h.dut.borrow_mut().pma_check_en = true;
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x1000_0000, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A, 0);
    h.send_d(hlv_req(1, 0x1000, MMU_CMD_LD, false));
    let r = h.wait_d(1);
    assert_eq!(r.paddr, 0x1000_0000, "HLV reads the device range, fault {:#x} addr2 {:#x}", r.fault.fault_code, r.fault.fault_addr2);
    h.send_d(hlv_req(2, 0x1000, MMU_CMD_LD_X, false));
    let r = h.wait_d(2);
    assert_eq!(r.fault.fault_code, 5, "HLVX fetch leg faults outside main memory");
    assert_eq!(r.fault.fault_addr, 0x1000);
    assert_eq!(r.fault.fault_addr2, 0, "access fault tail is zero");
    assert_eq!(r.fault.fault_inst, 0);

    // Walk form with no prior fill: the fault is the
    // walk answer, not a hit answer.
    let mut h = Harness::new();
    h.dut.borrow_mut().pma_check_en = true;
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x1000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.send_d(hlv_req(1, 0x1000, MMU_CMD_LD_X, false));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 5, "HLVX walk fetch leg faults");
    assert!(!r.l1_hit, "walk fault source");

    // Main memory: the fetch leg grants, walk and hit.
    let mut h = Harness::new();
    h.dut.borrow_mut().pma_check_en = true;
    h.install_vs_leaf(0x1000, 0x40_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.install_g_leaf(0x40_0000, 0x8000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    h.send_d(hlv_req(1, 0x1000, MMU_CMD_LD_X, false));
    assert_eq!(h.wait_d(1).paddr, 0x8000_0000, "HLVX in main memory grants");
    h.send_d(hlv_req(2, 0x1000, MMU_CMD_LD_X, false));
    let r = h.wait_d(2);
    assert_eq!(r.paddr, 0x8000_0000, "HLVX hit in main memory grants");
    assert!(r.l1_hit);
}

#[test]
fn mpv_modified_access_virtualized() {
    // Machine privilege, modified privilege set, MPV set:
    // an ordinary access walks the guest roots at the
    // modified privilege and never the first-stage root.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, RWUAD, 0);
    let mpv_req = |tag: usize, cmd: u8, mpp: u8| {
        let mut r = d_req(tag, 0x1000, cmd);
        r.v = false;
        r.cur_priv = 3;
        r.mprv = true;
        r.mpv = true;
        r.mpp = mpp;
        r
    };
    h.send_d(mpv_req(1, MMU_CMD_LD, 1));
    assert_eq!(h.wait_d(1).paddr, 0x4000_0000, "MPV at VS grants supervisor page");
    h.send_d(mpv_req(2, MMU_CMD_LD, 0));
    assert_eq!(h.wait_d(2).fault.fault_code, 13, "MPV at VU faults supervisor page");
    // MPV with a machine modified privilege is ignored:
    // the access identity-translates.
    h.send_d(mpv_req(3, MMU_CMD_LD, 3));
    assert_eq!(h.wait_d(3).paddr, 0x1000, "MPV ignored at machine MPP");
    // MPV clear keeps the first-stage regime: the
    // single-stage tables answer, not the guest tables.
    h.install_single_leaf(0x1000, 0x8000_0000, VS_RWAD);
    let mut q = mpv_req(4, MMU_CMD_LD, 1);
    q.mpv = false;
    h.send_d(q);
    assert_eq!(h.wait_d(4).paddr, 0x8000_0000, "MPV clear walks first stage");

    // A guest-stage denial under MPV is a guest fault in
    // the access class with the guest tail.
    let mut h = Harness::new();
    h.install_vs_leaf(0x1000, 0x40_0000, VS_RWAD, 0);
    h.install_g_leaf(0x40_0000, 0x4000_0000, PTE_V | PTE_R | PTE_U | PTE_A | PTE_D, 0);
    h.send_d(mpv_req(1, MMU_CMD_ST, 1));
    let r = h.wait_d(1);
    assert_eq!(r.fault.fault_code, 23, "MPV store guest denial");
    assert_eq!(r.fault.fault_addr2, 0x40_0000 >> 2);
}

/// Bare virtual-supervisor root, fetch form (spec
/// section 4.10): the skipped stage names no privilege,
/// so a guest user execute page grants at virtual-user
/// privilege on the walk and on the combined-entry hit.
#[test]
fn bare_vs_stage_fetch_guest_user_page() {
    let mut h = Harness::new();
    h.install_g_leaf(0x1000, 0x4000_0000, PTE_V | PTE_X | PTE_U | PTE_A, 0);
    let mut q = i_req(1, 0x1234);
    q.vsatp = 0;
    h.send_i(q);
    let r = h.wait_i(1);
    assert_eq!(r.fault, 0, "bare VS fetch walk grants");
    assert_eq!(r.paddr, 0x4000_0234);
    q.txn_id = 2;
    h.send_i(q);
    let r = h.wait_i(2);
    assert_eq!(r.fault, 0, "bare VS fetch hit grants");
    assert_eq!(r.paddr, 0x4000_0234);
}
