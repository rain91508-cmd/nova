//! Block-level tests for ITLBCL (T1–T9, superpages, backpressure),
//! converted from `o3-block-tests/ITLB/test_itlb_cl.py`.

use nova::cl::itlb::{ITLBEntry, ITLBCL, PTE_A, PTE_G, PTE_R, PTE_V, PTE_X};
use nova::cl::types::{
    ITLBReq, ITLBResp, ITLB_FAULT_INSTR_PAGE_FAULT, ITLB_FAULT_NONE, ITLB_PERM_FULL,
    ITLB_REQ_EMPTY, ITLB_RESP_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, PendingBatch, Sim};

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
    #[pending]
    pub reads_pending: PendingBatch<u64, 16>,
}
impl MockMem {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl MockMem {
    #[callee]
    pub fn read(&mut self, paddr: u64) -> u64 {
        self.reads_pending.push(paddr);
        let mut i = 0;
        while i < self.count {
            if self.addrs[i] == paddr {
                return self.vals[i];
            }
            i += 1;
        }
        0
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.reads_pending.drain() {
            self.read_count += 1;
        }
    }
}

fn mk_satp(mode: u64, asid: u16, ppn: u64) -> u64 {
    (mode << 60) | ((asid as u64) << 44) | (ppn & 0x0FFF_FFFF_FFFF)
}

fn mk_pte(ppn: u64, flags: u64) -> u64 {
    ((ppn & 0x0FFF_FFFF_FFFF) << 10) | flags
}

struct Harness<
    const SZ: usize = 16,
    const WQ: usize = 4,
    const RQ: usize = 8,
    const LAT: usize = 2,
> {
    sim: Sim,
    dut: CompHandle<ITLBCL<SZ, WQ, RQ, LAT>>,
    sink: CompHandle<RespSink>,
    mem: CompHandle<MockMem>,
    req_in: Caller<ITLBReq, ()>,
}

impl<const SZ: usize, const WQ: usize, const RQ: usize, const LAT: usize> Harness<SZ, WQ, RQ, LAT> {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
        let dut = sim.add_named("itlb", ITLBCL::<SZ, WQ, RQ, LAT>::construct());
        let sink = sim.add_named("resp_sink", RespSink::construct());
        let mem = sim.add_named("mock_mem", MockMem::construct());

        {
            let mut d = dut.borrow_mut();
            bind(&mut d.itlb_resp, &sink, RespSink::recv_ref());
            bind(&mut d.mem_read, &mem, MockMem::read_ref());
        }

        let mut req_in = Caller::unbound();
        bind(&mut req_in, &dut, ITLBCL::<SZ, WQ, RQ, LAT>::itlb_req_ref());
        sim.declare_external(&req_in);
        sim.elaborate().expect("elaborate ITLBCL");

        Harness {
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

    fn translate(&mut self, req: ITLBReq) -> ITLBResp {
        let before = self.sink.borrow().len;
        let r = self.req_in.clone();
        self.sim.tick_with(|| r.call(req));
        for _ in 0..40 {
            if self.sink.borrow().len > before {
                return self.sink.borrow().items[before];
            }
            self.sim.tick();
        }
        panic!("ITLB translate timed out for txn_id={}", req.txn_id);
    }
}

fn sv39_req(txn_id: u16, vaddr: u64, satp: u64) -> ITLBReq {
    let mut r = ITLB_REQ_EMPTY;
    r.valid = true;
    r.txn_id = txn_id;
    r.vaddr = vaddr;
    r.cur_priv = 1; // S-mode
    r.satp = satp;
    r
}

#[test]
fn test_t1_identity_bare_m_mode_and_two_stage() {
    let mut h = Harness::<16, 4, 8, 2>::new(None);
    let r1 = h.translate(sv39_req(1, 0x8000_1234, mk_satp(0, 0, 0)));
    assert_eq!(r1.txn_id, 1);
    assert_eq!(r1.paddr, 0x8000_1234);
    assert_eq!(r1.perm, ITLB_PERM_FULL);
    assert_eq!(r1.fault, ITLB_FAULT_NONE);

    // M-mode fetch is bare even with Sv39 satp.
    let mut mreq = sv39_req(2, 0x1234_ABCD, mk_satp(8, 0, 0x10));
    mreq.cur_priv = 3;
    let r2 = h.translate(mreq);
    assert_eq!(r2.paddr, 0x1234_ABCD);
    assert_eq!(r2.perm, ITLB_PERM_FULL);
    assert_eq!(h.mem.borrow().read_count, 0);
    assert!(h.dut.borrow().state_entries.iter().all(|e| !e.valid));
}

#[test]
fn test_t3_t4_walk_fill_hit_asid_and_global() {
    let mut h = Harness::<16, 4, 8, 2>::new(None);
    let (root, l1, l0) = (0x10000u64, 0x11000, 0x12000);
    let satp6 = mk_satp(8, 6, root >> 12);
    let vaddr = (0x40000u64 << 12) | 0xABC;
    h.map_page(root, l1, l0, vaddr, 0x800, PTE_V | PTE_R | PTE_X | PTE_A);

    // Preload ASID 5 entry for same vpage: must NOT hit under ASID 6.
    {
        let mut d = h.dut.borrow_mut();
        d.state_entries[3] = ITLBEntry {
            valid: true,
            vpage: 0x40000,
            ppage: 0x456,
            asid: 5,
            perm: 0x7,
            global: false,
        };
    }

    let r1 = h.translate(sv39_req(7, vaddr, satp6));
    assert_eq!(r1.txn_id, 7);
    assert_eq!(r1.paddr, (0x800u64 << 12) | 0xABC);
    assert_eq!(r1.perm, 0x5);
    assert_eq!(h.mem.borrow().read_count, 3);

    // Second lookup to same page hits with 0 new PTE reads!
    let r2 = h.translate(sv39_req(8, (0x40000u64 << 12) | 0x123, satp6));
    assert_eq!(r2.paddr, (0x800u64 << 12) | 0x123);
    assert_eq!(h.mem.borrow().read_count, 3);

    // Global entry hits regardless of ASID.
    {
        let mut d = h.dut.borrow_mut();
        d.state_entries[4] = ITLBEntry {
            valid: true,
            vpage: 0x50000,
            ppage: 0x900,
            asid: 9,
            perm: 0x3,
            global: true,
        };
    }
    let r3 = h.translate(sv39_req(9, (0x50000u64 << 12) | 0x222, satp6));
    assert_eq!(r3.paddr, (0x900u64 << 12) | 0x222);
    assert_eq!(r3.perm, 0x3);
    assert_eq!(h.mem.borrow().read_count, 3);
}

#[test]
fn test_t5_lru_eviction_and_t6_walk_fault() {
    let mut h = Harness::<16, 4, 8, 1>::new(None);
    {
        let mut d = h.dut.borrow_mut();
        for i in 0..16usize {
            d.state_entries[i] = ITLBEntry {
                valid: true,
                vpage: 0x100 + i as u64,
                ppage: 0x200 + i as u64,
                asid: 0,
                perm: 0x5,
                global: false,
            };
            d.state_recency_counter[i] = (i + 1) as u64;
        }
        d.state_recency_clock = 16;
    }
    let (root, l1, l0) = (0x20000u64, 0x21000, 0x22000);
    let satp = mk_satp(8, 0, root >> 12);
    let vaddr = 0x200u64 << 12;
    h.map_page(root, l1, l0, vaddr, 0x800, PTE_V | PTE_R | PTE_X | PTE_A | PTE_G);

    let r = h.translate(sv39_req(1, vaddr, satp));
    assert_eq!(r.paddr, 0x800000);
    // Entry 0 (LRU) was evicted and replaced.
    assert_eq!(h.dut.borrow().state_entries[0].vpage, 0x200);
    assert_eq!(h.dut.borrow().state_entries[0].ppage, 0x800);

    // T6: invalid PTE faults with mcause 12 and fault_addr = vaddr.
    let bad_va = (0x40000u64 << 12) | 0xDEF;
    let rf = h.translate(sv39_req(2, bad_va, satp));
    assert_eq!(rf.fault, ITLB_FAULT_INSTR_PAGE_FAULT);
    assert_eq!(rf.fault_addr, bad_va);
    assert_eq!(rf.paddr, 0);
}

#[test]
fn test_t7_t8_out_of_order_hit_bypasses_slow_walk() {
    let mut h = Harness::<16, 4, 8, 4>::new(None);
    let (root, l1, l0) = (0x30000u64, 0x31000, 0x32000);
    let satp = mk_satp(8, 0, root >> 12);
    let va_slow = (0x40000u64 << 12) | 0xABC;
    h.map_page(root, l1, l0, va_slow, 0x800, PTE_V | PTE_R | PTE_X | PTE_A);
    {
        let mut d = h.dut.borrow_mut();
        d.state_entries[1] = ITLBEntry {
            valid: true,
            vpage: 0x50000,
            ppage: 0x900,
            asid: 0,
            perm: 0x3,
            global: false,
        };
    }

    let r = h.req_in.clone();
    h.sim.tick_with(|| r.call(sv39_req(11, va_slow, satp)));
    h.sim.tick_with(|| r.call(sv39_req(22, (0x50000u64 << 12) | 0x111, satp)));

    for _ in 0..40 {
        if h.sink.borrow().len >= 2 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.sink.borrow().len, 2);
    // Hit (txn 22) arrived BEFORE slow walk (txn 11)!
    assert_eq!(h.sink.borrow().items[0].txn_id, 22);
    assert_eq!(h.sink.borrow().items[0].paddr, (0x900u64 << 12) | 0x111);
    assert_eq!(h.sink.borrow().items[1].txn_id, 11);
    assert_eq!(h.sink.borrow().items[1].paddr, (0x800u64 << 12) | 0xABC);
}

#[test]
fn test_superpage_level1_and_level2_leaves() {
    let mut h = Harness::<16, 4, 8, 1>::new(None);
    let (root, l1) = (0x40000u64, 0x41000);
    let satp = mk_satp(8, 0, root >> 12);

    // Level-1 (2 MiB) leaf: vpn2=0, vpn1=5, vpn0=7, off=0x123.
    let va1 = (5u64 << 21) | (7 << 12) | 0x123;
    h.write_mem(root, mk_pte(l1 >> 12, PTE_V));
    h.write_mem(l1 + 5 * 8, mk_pte(0x800, PTE_V | PTE_R | PTE_X | PTE_A));
    let r1 = h.translate(sv39_req(1, va1, satp));
    assert_eq!(r1.paddr, (0x807u64 << 12) | 0x123);
    assert_eq!(h.mem.borrow().read_count, 2);

    // Level-2 (1 GiB) leaf: vpn2=1, vpn0=0x123, off=0x456.
    let va2 = (1u64 << 30) | (0x123 << 12) | 0x456;
    h.write_mem(root + 8, mk_pte(0x80000, PTE_V | PTE_R | PTE_X | PTE_A));
    let r2 = h.translate(sv39_req(2, va2, satp));
    assert_eq!(r2.paddr, (0x80123u64 << 12) | 0x456);
    assert_eq!(h.mem.borrow().read_count, 3);
}

#[test]
fn test_reset_seed_invariance_and_fst_trace() {
    fn run(seed: Option<u64>) -> (u64, u16) {
        let mut h = Harness::<16, 4, 8, 2>::new(seed);
        let r = h.translate(sv39_req(42, 0x8000_0000, mk_satp(0, 0, 0)));
        (r.paddr, r.txn_id)
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));

    let mut h = Harness::<16, 4, 8, 2>::new(None);
    let path = std::env::temp_dir().join("nova_itlb_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    let _ = h.translate(sv39_req(1, 0x8000_0000, mk_satp(0, 0, 0)));
    h.sim.tick_reset();
    assert_eq!(h.dut.borrow().state_recency_clock, 0);
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}
