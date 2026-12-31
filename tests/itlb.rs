//! Block-level tests for the standalone ITLB form (MMU spec
//! sections 3.7 and 4.15): regime and privilege before hit,
//! superpage fill at native size, memory handshake, and
//! backpressure.

use nova::cl::itlb::{
    ITLBEntry, ItlbMemReq, ItlbMemResp, ITLBCL, PTE_A, PTE_G, PTE_R, PTE_U, PTE_V, PTE_X,
};
use nova::cl::types::{
    ITLBReq, ITLBResp, ITLB_FAULT_INSTR_PAGE_FAULT, ITLB_FAULT_NONE, ITLB_PERM_FULL,
    ITLB_REQ_EMPTY, ITLB_RESP_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, CompHandle, Pending, PendingBatch, Sim};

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

struct Harness<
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
    Harness<SZ, WQ, RQ, WAYS>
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
        bind(&mut req_in, &dut, ITLBCL::<SZ, WQ, RQ, WAYS>::itlb_req_ref());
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
fn test_t1_identity_bare_and_m_mode() {
    let mut h = Harness::<16, 8, 8, 4>::new(None);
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
fn test_bare_and_privilege_checks_precede_hit() {
    let mut h = Harness::<16, 8, 8, 4>::new(None);
    let (root, l1, l0) = (0x10000u64, 0x11000, 0x12000);
    let satp = mk_satp(8, 0, root >> 12);
    let vaddr = (0x40000u64 << 12) | 0xABC;
    // Supervisor page: S fetch fills and hits.
    h.map_page(root, l1, l0, vaddr, 0x800, PTE_V | PTE_R | PTE_X | PTE_A);
    let r1 = h.translate(sv39_req(1, vaddr, satp));
    assert_eq!(r1.paddr, (0x800u64 << 12) | 0xABC);
    assert_eq!(h.mem.borrow().read_count, 3);

    // Bare request to the same address identity-translates; the
    // cached entry never answers it.
    let r2 = h.translate(sv39_req(2, vaddr, mk_satp(0, 0, 0)));
    assert_eq!(r2.paddr, vaddr);
    assert_eq!(r2.perm, ITLB_PERM_FULL);

    // Machine-mode fetch identity-translates too.
    let mut mreq = sv39_req(3, vaddr, satp);
    mreq.cur_priv = 3;
    let r3 = h.translate(mreq);
    assert_eq!(r3.paddr, vaddr);
    assert_eq!(r3.perm, ITLB_PERM_FULL);

    // User fetch to the cached supervisor page faults on the
    // allow bit, with no walk.
    let mut ureq = sv39_req(4, vaddr, satp);
    ureq.cur_priv = 0;
    let r4 = h.translate(ureq);
    assert_eq!(r4.fault, ITLB_FAULT_INSTR_PAGE_FAULT);
    assert_eq!(r4.fault_addr, vaddr);
    assert_eq!(h.mem.borrow().read_count, 3);

    // User page: U fetch fills; S fetch then faults on the hit.
    let uaddr = (0x41000u64 << 12) | 0x123;
    h.map_page(root, l1, l0, uaddr, 0x900, PTE_V | PTE_R | PTE_X | PTE_A | PTE_U);
    let mut ureq2 = sv39_req(5, uaddr, satp);
    ureq2.cur_priv = 0;
    let r5 = h.translate(ureq2);
    assert_eq!(r5.paddr, (0x900u64 << 12) | 0x123);
    let reads = h.mem.borrow().read_count;
    let r6 = h.translate(sv39_req(6, uaddr, satp));
    assert_eq!(r6.fault, ITLB_FAULT_INSTR_PAGE_FAULT);
    assert_eq!(h.mem.borrow().read_count, reads);
}

#[test]
fn test_t3_t4_walk_fill_hit_asid_and_global() {
    let mut h = Harness::<16, 8, 8, 4>::new(None);
    let (root, l1, l0) = (0x10000u64, 0x11000, 0x12000);
    let satp6 = mk_satp(8, 6, root >> 12);
    let vaddr = (0x40000u64 << 12) | 0xABC;
    h.map_page(root, l1, l0, vaddr, 0x800, PTE_V | PTE_R | PTE_X | PTE_A);

    // Preload ASID 5 entry for same vpage: must NOT hit under ASID 6.
    h.preload(entry(0x40000, 0x456, 5, 0x7, false, false), 0);

    let r1 = h.translate(sv39_req(7, vaddr, satp6));
    assert_eq!(r1.txn_id, 7);
    assert_eq!(r1.paddr, (0x800u64 << 12) | 0xABC);
    assert_eq!(r1.perm, 0x5);
    assert_eq!(h.mem.borrow().read_count, 3);

    // Second lookup to same page hits with 0 new PTE reads.
    let r2 = h.translate(sv39_req(8, (0x40000u64 << 12) | 0x123, satp6));
    assert_eq!(r2.paddr, (0x800u64 << 12) | 0x123);
    assert_eq!(h.mem.borrow().read_count, 3);

    // Global entry hits regardless of ASID.
    h.preload(entry(0x50000, 0x900, 9, 0x3, true, false), 1);
    let r3 = h.translate(sv39_req(9, (0x50000u64 << 12) | 0x222, satp6));
    assert_eq!(r3.paddr, (0x900u64 << 12) | 0x222);
    assert_eq!(r3.perm, 0x3);
    assert_eq!(h.mem.borrow().read_count, 3);
}

#[test]
fn test_plru_victim_and_walk_fault() {
    let mut h = Harness::<16, 8, 8, 4>::new(None);
    // Fill every set; tree bits zero make way 0 the victim.
    for i in 0..16u64 {
        let set = (i % 4) as usize;
        let way = (i / 4) as usize;
        h.dut.borrow_mut().state_entries[set * 4 + way] =
            entry(0x100 + i, 0x200 + i, 0, 0x5, false, false);
    }
    let (root, l1, l0) = (0x20000u64, 0x21000, 0x22000);
    let satp = mk_satp(8, 0, root >> 12);
    let vaddr = 0x200u64 << 12; // set 0
    h.map_page(root, l1, l0, vaddr, 0x800, PTE_V | PTE_R | PTE_X | PTE_A | PTE_G);

    let r = h.translate(sv39_req(1, vaddr, satp));
    assert_eq!(r.paddr, 0x800000);
    // Way 0 of set 0 was the pseudo-LRU victim.
    assert_eq!(h.dut.borrow().state_entries[0].vbase, 0x200 << 12);
    assert_eq!(h.dut.borrow().state_entries[0].pbase, 0x800 << 12);

    // Invalid PTE faults with code 12 and fault_addr = vaddr.
    let bad_va = (0x40000u64 << 12) | 0xDEF;
    let rf = h.translate(sv39_req(2, bad_va, satp));
    assert_eq!(rf.fault, ITLB_FAULT_INSTR_PAGE_FAULT);
    assert_eq!(rf.fault_addr, bad_va);
    assert_eq!(rf.paddr, 0);
}

#[test]
fn test_hit_bypasses_pending_walk() {
    let mut h = Harness::<16, 8, 8, 4>::new(None);
    h.mem.borrow_mut().resp_delay = 4;
    let (root, l1, l0) = (0x30000u64, 0x31000, 0x32000);
    let satp = mk_satp(8, 0, root >> 12);
    let va_slow = (0x40000u64 << 12) | 0xABC;
    h.map_page(root, l1, l0, va_slow, 0x800, PTE_V | PTE_R | PTE_X | PTE_A);
    h.preload(entry(0x50000, 0x900, 0, 0x3, false, false), 0);

    let r = h.req_in.clone();
    h.sim.tick_with(|| r.call(sv39_req(11, va_slow, satp)));
    h.sim.tick_with(|| r.call(sv39_req(22, (0x50000u64 << 12) | 0x111, satp)));

    for _ in 0..60 {
        if h.sink.borrow().len >= 2 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.sink.borrow().len, 2);
    // Hit (txn 22) arrived before the slow walk (txn 11).
    assert_eq!(h.sink.borrow().items[0].txn_id, 22);
    assert_eq!(h.sink.borrow().items[0].paddr, (0x900u64 << 12) | 0x111);
    assert_eq!(h.sink.borrow().items[1].txn_id, 11);
    assert_eq!(h.sink.borrow().items[1].paddr, (0x800u64 << 12) | 0xABC);
}

#[test]
fn test_superpage_native_size_and_dedup() {
    let mut h = Harness::<16, 8, 8, 4>::new(None);
    let (root, l1) = (0x40000u64, 0x41000);
    let satp = mk_satp(8, 0, root >> 12);

    // Level-1 (2 MiB) leaf: vpn2=0, vpn1=5.
    let va1 = (5u64 << 21) | (7 << 12) | 0x123;
    h.write_mem(root, mk_pte(l1 >> 12, PTE_V));
    h.write_mem(l1 + 5 * 8, mk_pte(0x800, PTE_V | PTE_R | PTE_X | PTE_A));
    let r1 = h.translate(sv39_req(1, va1, satp));
    assert_eq!(r1.paddr, (0x807u64 << 12) | 0x123);
    assert_eq!(h.mem.borrow().read_count, 2);

    // Another subpage of the same 2 MiB page hits the native
    // entry with no new walk, from a different set.
    let va1b = (5u64 << 21) | (9 << 12) | 0x456;
    let r1b = h.translate(sv39_req(2, va1b, satp));
    assert_eq!(r1b.paddr, (0x809u64 << 12) | 0x456);
    assert_eq!(h.mem.borrow().read_count, 2);

    // Level-2 (1 GiB) leaf: vpn2=1.
    let va2 = (1u64 << 30) | (0x123 << 12) | 0x456;
    h.write_mem(root + 8, mk_pte(0x80000, PTE_V | PTE_R | PTE_X | PTE_A));
    let r2 = h.translate(sv39_req(3, va2, satp));
    assert_eq!(r2.paddr, (0x80123u64 << 12) | 0x456);
    assert_eq!(h.mem.borrow().read_count, 3);
    let va2b = (1u64 << 30) | (0x124 << 12) | 0x789;
    let r2b = h.translate(sv39_req(4, va2b, satp));
    assert_eq!(r2b.paddr, (0x80124u64 << 12) | 0x789);
    assert_eq!(h.mem.borrow().read_count, 3);
}

#[test]
fn test_memory_handshake_stall_and_read_fault() {
    let mut h = Harness::<16, 8, 8, 4>::new(None);
    let (root, l1, l0) = (0x50000u64, 0x51000, 0x52000);
    let satp = mk_satp(8, 0, root >> 12);
    let vaddr = (0x40000u64 << 12) | 0xABC;
    h.map_page(root, l1, l0, vaddr, 0x800, PTE_V | PTE_R | PTE_X | PTE_A);

    // The read stalls while the memory is not ready, then the
    // walk completes. No read drops and none duplicates.
    h.mem.borrow_mut().stall_req = true;
    let r = h.req_in.clone();
    h.sim.tick_with(|| r.call(sv39_req(1, vaddr, satp)));
    for _ in 0..6 {
        h.sim.tick();
    }
    assert_eq!(h.mem.borrow().read_count, 0);
    assert_eq!(h.sink.borrow().len, 0);
    h.mem.borrow_mut().stall_req = false;
    for _ in 0..60 {
        if h.sink.borrow().len >= 1 {
            break;
        }
        h.sim.tick();
    }
    assert_eq!(h.sink.borrow().len, 1);
    assert_eq!(h.sink.borrow().items[0].paddr, (0x800u64 << 12) | 0xABC);
    assert_eq!(h.mem.borrow().read_count, 3);

    // A page-table read fault answers with the access code.
    h.mem.borrow_mut().resp_fault = 1;
    let bad = (0x41000u64 << 12) | 0x123;
    h.map_page(root, l1, l0, bad, 0x900, PTE_V | PTE_R | PTE_X | PTE_A);
    let rf = h.translate(sv39_req(2, bad, satp));
    assert_eq!(rf.fault, 1);
    assert_eq!(rf.fault_addr, bad);
}

#[test]
fn test_reset_seed_invariance_and_fst_trace() {
    fn run(seed: Option<u64>) -> (u64, u16) {
        let mut h = Harness::<16, 8, 8, 4>::new(seed);
        let r = h.translate(sv39_req(42, 0x8000_0000, mk_satp(0, 0, 0)));
        (r.paddr, r.txn_id)
    }
    assert_eq!(run(None), run(Some(42)));
    assert_eq!(run(None), run(Some(7)));

    let mut h = Harness::<16, 8, 8, 4>::new(None);
    let path = std::env::temp_dir().join("nova_itlb_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    let _ = h.translate(sv39_req(1, 0x8000_0000, mk_satp(0, 0, 0)));
    h.sim.tick_reset();
    assert!(h.dut.borrow().state_plru.iter().all(|b| *b == 0));
    assert!(h.dut.borrow().state_entries.iter().all(|e| !e.valid));
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
}

/// PBMTE gate on the standalone form (spec sections 4.8 and
/// 4.15): a nonzero fetch leaf PBMT faults while
/// menvcfg.PBMTE is clear, stands while it is set, and a
/// hit under a later clear re-walks and faults. The entry
/// stands through the fault: a set enable hits again with
/// no new table reads.
#[test]
fn test_pbmte_gate_fetch_leaf_and_hit() {
    let mut h = Harness::<16, 8, 8, 4>::new(None);
    let (root, l1, l0) = (0x10000u64, 0x11000, 0x12000);
    let satp = mk_satp(8, 0, root >> 12);
    let vaddr = (0x40000u64 << 12) | 0xABC;
    // Leaf PBMT 1 (NC) in bits 62:61.
    h.map_page(
        root,
        l1,
        l0,
        vaddr,
        0x800,
        PTE_V | PTE_R | PTE_X | PTE_A | (1u64 << 61),
    );
    let mut clear = sv39_req(1, vaddr, satp);
    clear.menvcfg_pbmt = false;
    let r1 = h.translate(clear);
    assert_eq!(r1.fault, ITLB_FAULT_INSTR_PAGE_FAULT, "clear gate faults");
    // Set gate: the walk stands and fills.
    let r2 = h.translate(sv39_req(2, vaddr, satp));
    assert_eq!(r2.fault, ITLB_FAULT_NONE);
    assert_eq!(r2.paddr, (0x800u64 << 12) | 0xABC);
    let reads = h.mem.borrow().read_count;
    // Hit stands while the gate stands, no new reads.
    let r3 = h.translate(sv39_req(3, vaddr, satp));
    assert_eq!(r3.fault, ITLB_FAULT_NONE);
    assert_eq!(h.mem.borrow().read_count, reads, "hit walks nothing");
    // Clear again: the held entry is a miss and the walk
    // faults; table reads prove the re-walk.
    let mut clear2 = sv39_req(4, vaddr, satp);
    clear2.menvcfg_pbmt = false;
    let r4 = h.translate(clear2);
    assert_eq!(r4.fault, ITLB_FAULT_INSTR_PAGE_FAULT, "hit under clear faults");
    assert!(h.mem.borrow().read_count > reads, "hit under clear re-walks");
    // The entry stands: a set gate hits with no new reads.
    let reads = h.mem.borrow().read_count;
    let r5 = h.translate(sv39_req(5, vaddr, satp));
    assert_eq!(r5.fault, ITLB_FAULT_NONE);
    assert_eq!(h.mem.borrow().read_count, reads, "entry survives the fault");
}

/// Reserved PTE bits 59 and 60 fault on the standalone
/// form, as on the composed form (MMU spec section 4.8).
/// The fault fills nothing: a second request walks again.
#[test]
fn test_reserved_bits_59_60_fault() {
    for bit in [59u32, 60] {
        let mut h = Harness::<16, 8, 8, 4>::new(None);
        let (root, l1, l0) = (0x10000u64, 0x11000, 0x12000);
        let satp = mk_satp(8, 0, root >> 12);
        let vaddr = (0x40000u64 << 12) | 0xABC;
        h.map_page(
            root,
            l1,
            l0,
            vaddr,
            0x800,
            PTE_V | PTE_R | PTE_X | PTE_A | (1u64 << bit),
        );
        let r1 = h.translate(sv39_req(1, vaddr, satp));
        assert_eq!(r1.fault, ITLB_FAULT_INSTR_PAGE_FAULT, "bit {bit} leaf");
        assert_eq!(r1.fault_addr, vaddr);
        let reads = h.mem.borrow().read_count;
        let r2 = h.translate(sv39_req(2, vaddr, satp));
        assert_eq!(r2.fault, ITLB_FAULT_INSTR_PAGE_FAULT, "bit {bit} again");
        assert!(h.mem.borrow().read_count > reads, "bit {bit} fills nothing");
    }
    // A pointer entry with bit 60 faults the same way.
    let mut h = Harness::<16, 8, 8, 4>::new(None);
    let (root, l1, l0) = (0x10000u64, 0x11000, 0x12000);
    let satp = mk_satp(8, 0, root >> 12);
    h.map_page(root, l1, l0, 0x1000, 0x800, PTE_V | PTE_R | PTE_X | PTE_A);
    h.write_mem(root, mk_pte(l1 >> 12, PTE_V | (1u64 << 60)));
    let r = h.translate(sv39_req(1, 0x1000, satp));
    assert_eq!(r.fault, ITLB_FAULT_INSTR_PAGE_FAULT, "bit 60 pointer");
}
