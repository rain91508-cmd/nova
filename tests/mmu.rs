//! Block-level tests for MMUCL (identity fast path, Sv39 page walk +
//! DTLB/ITLB fill, Svadu A/D CAS, sfence.vma fence generation & sweep,
//! seed invariance, reset, and FST trace).

use nova::cl::mmu::MMUCL;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUFence, MMUFenceScope, MMUPL2Req, MMUPL2Resp,
    TranslateReq, TranslateResult, ITLB_RESP_EMPTY, MMU_CMD_LD,
    MMU_FENCE_SFENCE_VMA, TRANSLATE_REQ_EMPTY, TRANSLATE_RESULT_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

type DUT = MMUCL<8, 4, 8, 8, 4, 2, 4, 8, 4, 2, 4, 2, 2, 7, 1, 1, 1, 2, 1>;

#[cl_component]
struct DRespSink {
    #[state(default = [TRANSLATE_RESULT_EMPTY; 8])]
    pub items: [TranslateResult; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<TranslateResult, 8>,
}
impl DRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl DRespSink {
    #[callee]
    pub fn recv(&mut self, msg: TranslateResult) {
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
struct IRespSink {
    #[state(default = [ITLB_RESP_EMPTY; 8])]
    pub items: [ITLBResp; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<ITLBResp, 8>,
}
impl IRespSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl IRespSink {
    #[callee]
    pub fn recv(&mut self, msg: ITLBResp) {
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
struct Pl2ReqSink {
    #[state(default = [MMUPL2Req { space: 0, paddr: 0, size: 0, id: 0 }; 8])]
    pub items: [MMUPL2Req; 8],
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<MMUPL2Req, 8>,
}
impl Pl2ReqSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl Pl2ReqSink {
    #[callee]
    pub fn recv(&mut self, msg: MMUPL2Req) {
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
struct AdWriteSink {
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: PendingBatch<MMUADWrite, 8>,
}
impl AdWriteSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl AdWriteSink {
    #[callee]
    pub fn recv(&mut self, msg: MMUADWrite) {
        self.q.push(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        for _ in self.q.drain() {
            self.len += 1;
        }
    }
}

struct Harness {
    sim: Sim,
    dut: ratchet::CompHandle<DUT>,
    d_resp: ratchet::CompHandle<DRespSink>,
    pl2_req: ratchet::CompHandle<Pl2ReqSink>,
    d_in: Caller<TranslateReq, ()>,
    i_in: Caller<ITLBReq, ()>,
    fence_in: Caller<MMUFence, ()>,
    pl2_resp_in: Caller<MMUPL2Resp, ()>,
    ad_resp_in: Caller<MMUADResp, ()>,
}

impl Harness {
    fn new(seed: Option<u64>) -> Self {
        let mut sim = Sim::new();
        if let Some(s) = seed {
            sim.set_sched_seed(s);
        }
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

        Harness {
            sim,
            dut,
            d_resp,
            pl2_req,
            d_in,
            i_in,
            fence_in,
            pl2_resp_in,
            ad_resp_in,
        }
    }
}

#[test]
fn test_mmu_bare_identity_and_fence_generation() {
    let mut h = Harness::new(Some(42));
    let di = h.d_in.clone();
    let fi = h.fence_in.clone();

    // Bare (satp=0) M-mode translation -> paddr == vaddr.
    let mut req = TRANSLATE_REQ_EMPTY;
    req.tag = 7;
    req.vaddr = 0x8000_1234;
    req.cur_priv = 3;
    req.satp = 0;
    h.sim.tick_with(|| di.call(req));
    h.sim.tick();
    h.sim.tick();
    assert!(h.d_resp.borrow().len >= 1);
    assert_eq!(h.d_resp.borrow().items[0].paddr, 0x8000_1234);
    assert!(!h.d_resp.borrow().items[0].fault.fault_valid);

    // sfence.vma bumps fence_gen.
    let gen0 = h.dut.borrow().state_fence_gen;
    h.sim.tick_with(|| {
        fi.call(MMUFence {
            form: MMU_FENCE_SFENCE_VMA,
            scope: MMUFenceScope {
                addr: None,
                asid: None,
                vmid: None,
            },
        })
    });
    h.sim.tick();
    assert!(h.dut.borrow().state_fence_gen > gen0);

    // Reset + FST trace smoke.
    let path = std::env::temp_dir().join("nova_mmu_trace.fst");
    h.sim.trace_fst(&path).expect("trace starts");
    h.sim.tick_reset();
    h.sim.trace_finish().expect("trace finish");
    let bytes = std::fs::read(&path).expect("fst readable");
    assert!(bytes.len() > 100);
    let _ = std::fs::remove_file(&path);
    let _ = (&h.i_in, &h.pl2_req, &h.pl2_resp_in, &h.ad_resp_in);
}

#[test]
fn test_mmu_sv39_miss_enqueue_and_walk_issue() {
    let mut h = Harness::new(None);
    let di = h.d_in.clone();

    // Sv39 active (mode=8 << 60), ASID=1, S-mode load to 0x1000.
    let mut req = TRANSLATE_REQ_EMPTY;
    req.tag = 3;
    req.vaddr = 0x1000;
    req.cur_priv = 1;
    req.cmd = MMU_CMD_LD;
    req.satp = (8u64 << 60) | (1u64 << 44) | 0x10;
    h.sim.tick_with(|| di.call(req));
    for _ in 0..4 {
        h.sim.tick();
    }
    assert!(h.pl2_req.borrow().len >= 1);
    assert_eq!(h.pl2_req.borrow().items[0].size, 8);
}


#[test]
fn test_mmu_sv39_reserved_pte_bits_59_60_fault() {
    use nova::cl::mmu::pure::sv39_parse_pte;

    // Valid non-leaf (V=1, R=W=X=0) and leaf (V=1, R=1, W=1, A=1, D=1) PTEs.
    let valid_nleaf: u64 = (0x80001u64 << 10) | 0x01;
    let valid_leaf: u64 = (0x80002u64 << 10) | 0xC7;

    assert_eq!(sv39_parse_pte(valid_nleaf, 2, 0x1000, true, false, 1, true).0, 0); // WALK_TABLE
    assert_eq!(sv39_parse_pte(valid_leaf, 0, 0x1000, true, false, 1, true).0, 1);  // WALK_LEAF

    // Every reserved/N upper bit [63:54] except PBMT [62:61]
    // (including bits 59 and 60) must fault on both non-leaf
    // and leaf PTEs. A nonzero PBMT faults on a non-leaf PTE
    // (MMU spec section 4.8).
    for bit in 54u32..=63u32 {
        let mask = 1u64 << bit;
        assert_eq!(
            sv39_parse_pte(valid_nleaf | mask, 2, 0x1000, true, false, 1, true).0,
            2, // WALK_FAULT
            "non-leaf PTE with bit {bit} set must fault"
        );
        if bit == 61 || bit == 62 {
            continue; // Svpbmt leaf values, checked below.
        }
        assert_eq!(
            sv39_parse_pte(valid_leaf | mask, 0, 0x1000, true, false, 1, true).0,
            2, // WALK_FAULT
            "leaf PTE with bit {bit} set must fault"
        );
    }

    // Svpbmt (section 4.8): leaf PBMT 1 (NC) and 2 (IO)
    // stand and return the value, on the data side and the
    // fetch side alike; reserved 3 faults on leaf and
    // non-leaf entries.
    for (pbmt, is_dside) in [(1u64, true), (2, true), (1, false), (2, false)] {
        let parsed = sv39_parse_pte(
            valid_leaf | (pbmt << 61),
            0,
            0x1000,
            is_dside,
            false,
            1,
            true,
        );
        assert_eq!(parsed.0, 1, "leaf PBMT {pbmt} stands"); // WALK_LEAF
        assert_eq!(parsed.5, pbmt as u8, "leaf PBMT {pbmt} returns");
    }
    assert_eq!(
        sv39_parse_pte(valid_leaf | (3 << 61), 0, 0x1000, true, false, 1, true).0,
        2, // WALK_FAULT
        "leaf PBMT 3 is reserved and faults"
    );
    assert_eq!(
        sv39_parse_pte(valid_nleaf | (3 << 61), 2, 0x1000, true, false, 1, true).0,
        2, // WALK_FAULT
        "non-leaf PBMT 3 is reserved and faults"
    );

    // PBMTE gate (section 4.8): a nonzero leaf value faults
    // while the stage enable is clear, on both sides; value
    // 0 stands; reserved 3 and a nonzero pointer value
    // fault with the enable clear too.
    for pbmt in [1u64, 2] {
        for is_dside in [true, false] {
            assert_eq!(
                sv39_parse_pte(valid_leaf | (pbmt << 61), 0, 0x1000, is_dside, false, 1, false).0,
                2,
                "leaf PBMT {pbmt} faults while PBMTE is clear"
            );
        }
        assert_eq!(
            sv39_parse_pte(valid_nleaf | (pbmt << 61), 2, 0x1000, true, false, 1, false).0,
            2,
            "pointer PBMT {pbmt} faults while PBMTE is clear"
        );
    }
    assert_eq!(
        sv39_parse_pte(valid_leaf, 0, 0x1000, true, false, 1, false).0,
        1,
        "leaf PBMT 0 stands while PBMTE is clear"
    );
    assert_eq!(
        sv39_parse_pte(valid_leaf | (3 << 61), 0, 0x1000, true, false, 1, false).0,
        2,
        "leaf PBMT 3 faults while PBMTE is clear"
    );
}

#[test]
fn test_mmu_svpbmt_two_stage_fold_selects_vs() {
    use nova::cl::mmu::{pure::combine_and_ad, WALK_STATE_EMPTY};

    // Spec section 4.9: a nonzero virtual-supervisor PBMT
    // overrides the guest value; zero takes the guest value.
    // NC against IO must never form the reserved value 3.
    for vs in 0u8..=2 {
        for g in 0u8..=2 {
            let mut w = WALK_STATE_EMPTY;
            w.vs_pbmt = vs;
            w.g_pbmt = g;
            w.vs_a = true;
            w.vs_d = true;
            w.g_a = true;
            w.g_d = true;
            combine_and_ad(&mut w);
            let expected = if vs != 0 { vs } else { g };
            assert_eq!(w.leaf_pbmt, expected, "vs {vs} guest {g}");
            assert_eq!(w.park_kind, 1, "vs {vs} guest {g} parks success");
        }
    }
}
