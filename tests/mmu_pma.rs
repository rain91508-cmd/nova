//! MMU PMA classification directed tests (LSQ Block sections
//! 2.5 and 5.2, MMU spec section 3.2). The MMU classifies the
//! physical address of each data success response against the
//! construction-time PMA region table. Expected values come
//! from the Block section 5.1 encoding, never the DUT:
//! cacheable Memory 0, PBMT NC Memory 1 (`memoryPbmtNc`),
//! non-cacheable Memory 2 (`memoryPbmtIo`), PBMT NC Device
//! 5 (`devicePbmtNc`), Device 7 (`deviceIo`). The Svpbmt
//! cases stamp the leaf or pointer PBMT through harness
//! knobs (MMU spec section 4.8).
//!
//! Harness form follows `tests/mmu_b64.rs`. The page table
//! responder takes the leaf physical page number from the
//! harness, so each request names its target physical address
//! directly. Each case uses a fresh virtual page, so the walk
//! answers; the repeat case names the same virtual page, so
//! the last-page entry or the data TLB answers.

use nova::cl::lsq_v2::types::{pure as lsq_pure, PmaRegion, PmaTable, PMA_TABLE_PLATFORM};
use nova::cl::o3_cpu::O3Cpu;
use nova::cl::mmu::MMUCL;
use nova::cl::tlbi_controller::TidSinkCL;
use nova::cl::types::{
    ITLBReq, ITLBResp, MMUADResp, MMUADWrite, MMUPL2Req, MMUPL2Resp, TranslateReq,
    TranslateResult, ITLB_REQ_EMPTY, ITLB_RESP_EMPTY, MMU_CMD_LD, TRANSLATE_REQ_EMPTY,
    TRANSLATE_RESULT_EMPTY,
};
use ratchet::{bind, cl_component, cl_impl, Caller, PendingBatch, Sim};

const SATP_ASID1: u64 = (8u64 << 60) | (1u64 << 44) | 0x10;
const PTE_V: u64 = 0x01;
const PTE_R: u64 = 0x02;
const PTE_W: u64 = 0x04;
const PTE_X: u64 = 0x08;
const PTE_A: u64 = 0x40;
const PTE_D: u64 = 0x80;
const LEAF_FLAGS: u64 = PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D;

const MEM_CACHEABLE: u8 = 0;
const MEM_PBMT_NC: u8 = 1;
const MEM_NC: u8 = 2;
const MEM_PBMT_IO: u8 = 2;
const MEM_DEVICE_PBMT_NC: u8 = 5;
const MEM_DEVICE: u8 = 7;

const DEVICE_BASE: u64 = 0x4000_0000;
const DEVICE_SIZE: u64 = 0x1000_0000;
const NC_BASE: u64 = 0x6000_0000;
const NC_SIZE: u64 = 0x1000_0000;

fn pte(ppn: u64, flags: u64) -> u64 {
    (ppn << 10) | flags
}

/// Ordered table, last match wins (Block section 2.5): the
/// full-space cacheable region first, then the Device range,
/// then the non-cacheable Memory range.
fn injected_table() -> PmaTable {
    PmaTable::from_slice(&[
        PmaRegion {
            valid: true,
            base: 0,
            size: 0,
            is_device_region: false,
            cacheable: true,
        },
        PmaRegion {
            valid: true,
            base: DEVICE_BASE,
            size: DEVICE_SIZE,
            is_device_region: true,
            cacheable: false,
        },
        PmaRegion {
            valid: true,
            base: NC_BASE,
            size: NC_SIZE,
            is_device_region: false,
            cacheable: false,
        },
    ])
}

macro_rules! sink {
    ($name:ident, $msg:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = [$empty; 64])]
            pub items: [$msg; 64],
            #[state(default = 0)]
            pub len: usize,
            #[pending]
            pub q: PendingBatch<$msg, 16>,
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

// Spec section 2 default geometry, parameter order as in
// tests/mmu_b64.rs; trailing parameters keep their defaults.
type DUT = MMUCL<64, 16, 32, 256, 8, 4, 8, 16, 4, 8, 4, 2, 2, 7>;

struct Harness {
    sim: Sim,
    d_resp: ratchet::CompHandle<DRespSink>,
    i_resp: ratchet::CompHandle<IRespSink>,
    pl2_req: ratchet::CompHandle<Pl2ReqSink>,
    ad_wr: ratchet::CompHandle<AdWriteSink>,
    d_in: Caller<TranslateReq, ()>,
    i_in: Caller<ITLBReq, ()>,
    pl2_resp_in: Caller<MMUPL2Resp, ()>,
    ad_resp_in: Caller<MMUADResp, ()>,
    leaf_ppn: u64,
    leaf_pbmt: u64,
    pointer_pbmt: u64,
    /// PBMTE presentation knobs. The request defaults set
    /// both bits; a case clears a knob to name the gate.
    menvcfg_pbmt: bool,
    henvcfg_pbmt: bool,
    pl2_answered: usize,
    ad_answered: usize,
    sent: usize,
}

impl Harness {
    /// `table` None keeps the construction default table.
    fn new(table: Option<PmaTable>) -> Self {
        let mut sim = Sim::new();
        let dut = sim.add_named("mmu", DUT::construct());
        let d_resp = sim.add_named("d_resp", DRespSink::construct());
        let i_resp = sim.add_named("i_resp", IRespSink::construct());
        let pl2_req = sim.add_named("pl2_req", Pl2ReqSink::construct());
        let ad_wr = sim.add_named("ad_wr", AdWriteSink::construct());
        let tlbi_sink = sim.add_named("tlbi_sink", TidSinkCL::construct());
        {
            let mut d = dut.borrow_mut();
            if let Some(t) = table {
                d.pma_regions = t;
            }
            bind(&mut d.translate_result, &d_resp, DRespSink::recv_ref());
            bind(&mut d.itlb_resp, &i_resp, IRespSink::recv_ref());
            bind(&mut d.itlb_resp2, &i_resp, IRespSink::recv_ref());
            bind(&mut d.mmu_pl2_req, &pl2_req, Pl2ReqSink::recv_ref());
            bind(&mut d.mmu_pl2_ad_write, &ad_wr, AdWriteSink::recv_ref());
            bind(
                &mut d.mmu_tlbi_sweep_done,
                &tlbi_sink,
                TidSinkCL::recv_ref(),
            );
        }
        let mut d_in = Caller::unbound();
        let mut i_in = Caller::unbound();
        let mut pl2_resp_in = Caller::unbound();
        let mut ad_resp_in = Caller::unbound();
        bind(&mut d_in, &dut, DUT::translate_req_ref());
        bind(&mut i_in, &dut, DUT::itlb_req_ref());
        bind(&mut pl2_resp_in, &dut, DUT::mmu_pl2_resp_ref());
        bind(&mut ad_resp_in, &dut, DUT::mmu_pl2_ad_resp_ref());
        sim.declare_external(&d_in);
        sim.declare_external(&i_in);
        sim.declare_external(&pl2_resp_in);
        sim.declare_external(&ad_resp_in);
        sim.elaborate().expect("elaborate MMUCL");
        Harness {
            sim,
            d_resp,
            i_resp,
            pl2_req,
            ad_wr,
            d_in,
            i_in,
            pl2_resp_in,
            ad_resp_in,
            leaf_ppn: 0,
            leaf_pbmt: 0,
            pointer_pbmt: 0,
            menvcfg_pbmt: true,
            henvcfg_pbmt: true,
            pl2_answered: 0,
            ad_answered: 0,
            sent: 0,
        }
    }

    fn pte_for(&self, paddr: u64) -> u64 {
        if paddr >= 0x12000 {
            pte(self.leaf_ppn, LEAF_FLAGS) | (self.leaf_pbmt << 61)
        } else if paddr >= 0x11000 {
            pte(0x12, PTE_V) | (self.pointer_pbmt << 61)
        } else {
            pte(0x11, PTE_V) | (self.pointer_pbmt << 61)
        }
    }

    fn tick(&mut self) {
        let mut pl2_resps = Vec::new();
        {
            let sink = self.pl2_req.borrow();
            while self.pl2_answered < sink.len {
                let r = sink.items[self.pl2_answered];
                pl2_resps.push(MMUPL2Resp {
                    id: r.id,
                    data: self.pte_for(r.paddr),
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
                ad_resps.push(MMUADResp {
                    id: w.id,
                    success: true,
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

    fn send(&mut self, req: TranslateReq) -> TranslateResult {
        self.sent += 1;
        let n = self.sent;
        let di = self.d_in.clone();
        self.sim.tick_with(|| di.call(req));
        for _ in 0..400 {
            if self.d_resp.borrow().len >= n {
                return self.d_resp.borrow().items[n - 1];
            }
            self.tick();
        }
        panic!("timeout waiting for D response {n}");
    }

    fn send_i(&mut self, req: ITLBReq) -> ITLBResp {
        let before = self.i_resp.borrow().len;
        let ii = self.i_in.clone();
        self.sim.tick_with(|| ii.call(req));
        for _ in 0..400 {
            if self.i_resp.borrow().len > before {
                return self.i_resp.borrow().items[before];
            }
            self.tick();
        }
        panic!("timeout waiting for I response");
    }

    /// Fetch-translate one virtual page under the standing
    /// leaf PBMT and PBMTE knobs, without success asserts.
    fn fetch_raw(&mut self, va_page: u64, target_pa: u64) -> ITLBResp {
        self.leaf_ppn = target_pa >> 12;
        let mut r = ITLB_REQ_EMPTY;
        r.txn_id = va_page as u16;
        r.vaddr = 0x10_0000 + va_page * 0x1000 + (target_pa & 0xFFF);
        r.cur_priv = 1;
        r.satp = SATP_ASID1;
        r.hade_m = true;
        r.menvcfg_pbmt = self.menvcfg_pbmt;
        r.henvcfg_pbmt = self.henvcfg_pbmt;
        self.send_i(r)
    }

    /// Translate virtual page `va_page` (page index from a
    /// fixed base) to `target_pa`; the leaf page number and
    /// the in-page offset name the physical address exactly.
    fn translate_to(&mut self, va_page: u64, target_pa: u64) -> TranslateResult {
        self.leaf_ppn = target_pa >> 12;
        let mut r = TRANSLATE_REQ_EMPTY;
        r.tag = va_page as usize;
        r.vaddr = 0x10_0000 + va_page * 0x1000 + (target_pa & 0xFFF);
        r.cmd = MMU_CMD_LD;
        r.cur_priv = 1;
        r.satp = SATP_ASID1;
        r.hade_m = true;
        r.menvcfg_pbmt = self.menvcfg_pbmt;
        r.henvcfg_pbmt = self.henvcfg_pbmt;
        r.tlb_hint = va_page;
        let resp = self.send(r);
        assert!(!resp.fault.fault_valid, "walk to {target_pa:#x} faults");
        assert_eq!(resp.paddr, target_pa, "physical address");
        resp
    }

    /// Translate without the success asserts, for fault
    /// cases. The leaf and pointer PBMT knobs stand as set.
    fn translate_raw(&mut self, va_page: u64, target_pa: u64) -> TranslateResult {
        self.leaf_ppn = target_pa >> 12;
        let mut r = TRANSLATE_REQ_EMPTY;
        r.tag = va_page as usize;
        r.vaddr = 0x10_0000 + va_page * 0x1000 + (target_pa & 0xFFF);
        r.cmd = MMU_CMD_LD;
        r.cur_priv = 1;
        r.satp = SATP_ASID1;
        r.hade_m = true;
        r.menvcfg_pbmt = self.menvcfg_pbmt;
        r.henvcfg_pbmt = self.henvcfg_pbmt;
        r.tlb_hint = va_page;
        self.send(r)
    }

    /// Bare identity request: no page table entry stands
    /// behind the answer.
    fn identity(&mut self, addr: u64) -> TranslateResult {
        let mut r = TRANSLATE_REQ_EMPTY;
        r.tag = 900;
        r.vaddr = addr;
        r.cmd = MMU_CMD_LD;
        r.cur_priv = 1;
        r.satp = 0;
        r.hade_m = true;
        r.menvcfg_pbmt = self.menvcfg_pbmt;
        r.henvcfg_pbmt = self.henvcfg_pbmt;
        let resp = self.send(r);
        assert!(!resp.fault.fault_valid, "identity {addr:#x} faults");
        assert_eq!(resp.paddr, addr, "identity physical address");
        resp
    }
}

#[test]
fn device_walk_then_hit_classifies_device() {
    let mut h = Harness::new(Some(injected_table()));
    let walk = h.translate_to(1, DEVICE_BASE + 0x40);
    assert!(!walk.l1_hit, "first answer comes from the walk");
    assert_eq!(walk.memory_type, MEM_DEVICE, "walk answer");
    let hit = h.translate_to(1, DEVICE_BASE + 0x40);
    assert!(hit.l1_hit, "repeat answer is a data TLB hit");
    assert_eq!(hit.memory_type, MEM_DEVICE, "hit answer");
}

#[test]
fn nc_memory_and_normal_memory_classify() {
    let mut h = Harness::new(Some(injected_table()));
    let nc = h.translate_to(1, NC_BASE + 0x40);
    assert_eq!(nc.memory_type, MEM_NC, "non-cacheable Memory range");
    let normal = h.translate_to(2, 0x8000_0040);
    assert_eq!(normal.memory_type, MEM_CACHEABLE, "cacheable Memory");
}

#[test]
fn device_range_boundaries_classify() {
    let mut h = Harness::new(Some(injected_table()));
    let cases = [
        (DEVICE_BASE - 4, MEM_CACHEABLE),
        (DEVICE_BASE, MEM_DEVICE),
        (DEVICE_BASE + DEVICE_SIZE - 4, MEM_DEVICE),
        (DEVICE_BASE + DEVICE_SIZE, MEM_CACHEABLE),
    ];
    for (i, (pa, expected)) in cases.iter().enumerate() {
        let resp = h.translate_to(i as u64 + 1, *pa);
        assert_eq!(resp.memory_type, *expected, "boundary {pa:#x}");
    }
}

#[test]
fn identity_bare_classifies_by_table_alone() {
    let mut h = Harness::new(Some(injected_table()));
    let dev = h.identity(DEVICE_BASE + 0x40);
    assert_eq!(dev.memory_type, MEM_DEVICE, "identity into Device range");
    let nc = h.identity(NC_BASE + 0x40);
    assert_eq!(nc.memory_type, MEM_NC, "identity into NC range");
    let normal = h.identity(0x8000_0040);
    assert_eq!(normal.memory_type, MEM_CACHEABLE, "identity into Memory");
}

#[test]
fn default_table_is_all_cacheable() {
    let mut h = Harness::new(None);
    let walk = h.translate_to(1, DEVICE_BASE + 0x40);
    assert_eq!(walk.memory_type, MEM_CACHEABLE, "default table walk");
    let ident = h.identity(DEVICE_BASE + 0x40);
    assert_eq!(ident.memory_type, MEM_CACHEABLE, "default table identity");
}

#[test]
#[should_panic(expected = "empty PMA region")]
fn from_slice_refuses_empty_range() {
    let _ = PmaTable::from_slice(&[PmaRegion {
        valid: true,
        base: 0x1000,
        size: 0,
        is_device_region: false,
        cacheable: true,
    }]);
}

#[test]
#[should_panic(expected = "overflows")]
fn from_slice_refuses_overflowing_range() {
    let _ = PmaTable::from_slice(&[PmaRegion {
        valid: true,
        base: u64::MAX - 0xFFF,
        size: 0x2000,
        is_device_region: true,
        cacheable: false,
    }]);
}

/// The legal forms the refusals must not catch: the
/// full-space region and overlapping regions with the last
/// match winning (Block section 2.5).
#[test]
fn from_slice_legal_forms_stand() {
    let t = injected_table();
    assert_eq!(
        lsq_pure::classify_mem_type(&t, 0x8000_0000, 0),
        MEM_CACHEABLE
    );
    assert_eq!(
        lsq_pure::classify_mem_type(&t, DEVICE_BASE + 0x40, 0),
        MEM_DEVICE
    );
    assert_eq!(lsq_pure::classify_mem_type(&t, NC_BASE + 0x40, 0), MEM_NC);
}

/// Svpbmt matrix (MMU spec section 4.8, LSQ Block section
/// 5.2): leaf PBMT 1 (NC) and 2 (IO) against cacheable
/// Memory, Device, and non-cacheable Memory regions. A
/// nonzero PBMT overrides the region cacheable bit; the
/// device bit of the region stands. Expected values are
/// the Block section 5.1 encodings.
#[test]
fn svpbmt_leaf_matrix_classifies() {
    let cases: [(u64, u64, u8, &str); 6] = [
        (1, 0x8000_0040, MEM_PBMT_NC, "NC over cacheable Memory"),
        (1, DEVICE_BASE + 0x40, MEM_DEVICE_PBMT_NC, "NC over Device"),
        (1, NC_BASE + 0x40, MEM_PBMT_NC, "NC over NC Memory"),
        (2, 0x8000_0040, MEM_PBMT_IO, "IO over cacheable Memory"),
        (2, DEVICE_BASE + 0x40, MEM_DEVICE, "IO over Device"),
        (2, NC_BASE + 0x40, MEM_PBMT_IO, "IO over NC Memory"),
    ];
    for (i, (pbmt, pa, expected, label)) in cases.iter().enumerate() {
        let mut h = Harness::new(Some(injected_table()));
        h.leaf_pbmt = *pbmt;
        let walk = h.translate_to(1, *pa);
        assert!(!walk.l1_hit, "{label}: first answer walks");
        assert_eq!(walk.memory_type, *expected, "{label}: walk answer");
        let _ = i;
    }
}

/// The filled entry holds the leaf PBMT: the repeat answer
/// from the last-page entry or the data TLB classifies with
/// the same value as the walk answer.
#[test]
fn svpbmt_hit_answer_keeps_leaf_value() {
    let mut h = Harness::new(Some(injected_table()));
    h.leaf_pbmt = 1;
    let walk = h.translate_to(1, 0x8000_0040);
    assert_eq!(walk.memory_type, MEM_PBMT_NC, "walk answer");
    let hit = h.translate_to(1, 0x8000_0040);
    assert!(hit.l1_hit, "repeat answer is a hit");
    assert_eq!(hit.memory_type, MEM_PBMT_NC, "hit answer");
}

/// Reserved leaf PBMT 3 faults with the load page-fault
/// code and fills nothing: the repeat access faults again.
#[test]
fn svpbmt_reserved_leaf_faults() {
    let mut h = Harness::new(Some(injected_table()));
    h.leaf_pbmt = 3;
    let resp = h.translate_raw(1, 0x8000_0040);
    assert!(resp.fault.fault_valid, "reserved PBMT faults");
    assert_eq!(resp.fault.fault_code, 13, "load page fault");
    let again = h.translate_raw(1, 0x8000_0040);
    assert!(again.fault.fault_valid, "no fill stands after the fault");
    assert_eq!(again.fault.fault_code, 13, "repeat load page fault");
}

/// A nonzero PBMT on a pointer entry faults, at the root
/// and middle levels alike (the harness stamps both).
#[test]
fn svpbmt_pointer_nonzero_faults() {
    for pbmt in [1u64, 2, 3] {
        let mut h = Harness::new(Some(injected_table()));
        h.pointer_pbmt = pbmt;
        let resp = h.translate_raw(1, 0x8000_0040);
        assert!(resp.fault.fault_valid, "pointer PBMT {pbmt} faults");
        assert_eq!(resp.fault.fault_code, 13, "load page fault");
    }
}

/// PBMTE matrix, first stage (MMU spec section 4.8): leaf
/// PBMT 0 stands with the gate set or clear, 1 and 2 stand
/// set and fault 13 clear, reserved 3 faults in each case.
/// The hypervisor bit names no first-stage gate: a clear
/// henvcfg knob with the machine bit set still stands.
#[test]
fn pbmte_first_stage_matrix() {
    for pbmt in [0u64, 1, 2, 3] {
        for menv in [true, false] {
            let mut h = Harness::new(Some(injected_table()));
            h.leaf_pbmt = pbmt;
            h.menvcfg_pbmt = menv;
            let resp = h.translate_raw(1, 0x8000_0040);
            let stands = pbmt == 0 || (menv && pbmt != 3);
            assert_eq!(
                !resp.fault.fault_valid,
                stands,
                "pbmt {pbmt} menvcfg_pbmt {menv}"
            );
            if !stands {
                assert_eq!(resp.fault.fault_code, 13, "load page fault");
            }
        }
    }
    let mut h = Harness::new(Some(injected_table()));
    h.leaf_pbmt = 1;
    h.henvcfg_pbmt = false;
    let resp = h.translate_raw(1, 0x8000_0040);
    assert!(!resp.fault.fault_valid, "henvcfg bit gates no first stage");
    assert_eq!(resp.memory_type, MEM_PBMT_NC);
}

/// Pointer PBMT faults with the gate clear too: the gate
/// never rescues a pointer value (section 4.8).
#[test]
fn pbmte_pointer_faults_gate_clear() {
    for pbmt in [1u64, 2, 3] {
        let mut h = Harness::new(Some(injected_table()));
        h.pointer_pbmt = pbmt;
        h.menvcfg_pbmt = false;
        let resp = h.translate_raw(1, 0x8000_0040);
        assert!(resp.fault.fault_valid, "pointer PBMT {pbmt} faults");
        assert_eq!(resp.fault.fault_code, 13, "load page fault");
    }
}

/// Hit under a later clear (section 4.8): the filled entry
/// is a miss, the walk faults 13 with l1_hit clear, and
/// the entry stands through the fault so a set gate hits
/// again. No fence stands between the presentations.
#[test]
fn pbmte_hit_under_clear_rewalks_and_faults() {
    let mut h = Harness::new(Some(injected_table()));
    h.leaf_pbmt = 1;
    let walk = h.translate_to(1, 0x8000_0040);
    assert_eq!(walk.memory_type, MEM_PBMT_NC);
    let hit = h.translate_to(1, 0x8000_0040);
    assert!(hit.l1_hit, "hit stands while the gate stands");
    h.menvcfg_pbmt = false;
    let refused = h.translate_raw(1, 0x8000_0040);
    assert!(refused.fault.fault_valid, "hit under clear faults");
    assert_eq!(refused.fault.fault_code, 13, "load page fault");
    assert!(!refused.l1_hit, "the fault answers from the walk");
    h.menvcfg_pbmt = true;
    let again = h.translate_to(1, 0x8000_0040);
    assert!(again.l1_hit, "entry stands through the fault");
    assert_eq!(again.memory_type, MEM_PBMT_NC);
}

/// Fetch gate (section 4.8): a nonzero fetch leaf PBMT
/// faults 12 while menvcfg.PBMTE is clear and stands set;
/// a hit under a later clear faults 12 from the re-walk.
#[test]
fn pbmte_fetch_leaf_and_hit() {
    let mut h = Harness::new(Some(injected_table()));
    h.leaf_pbmt = 1;
    h.menvcfg_pbmt = false;
    let refused = h.fetch_raw(1, 0x8000_0040);
    assert_eq!(refused.fault, 12, "fetch leaf faults gate clear");
    h.menvcfg_pbmt = true;
    let walk = h.fetch_raw(1, 0x8000_0040);
    assert_eq!(walk.fault, 0, "fetch leaf stands gate set");
    assert_eq!(walk.paddr, 0x8000_0040);
    let hit = h.fetch_raw(1, 0x8000_0040);
    assert_eq!(hit.fault, 0, "fetch hit stands gate set");
    h.menvcfg_pbmt = false;
    let refused_hit = h.fetch_raw(1, 0x8000_0040);
    assert_eq!(refused_hit.fault, 12, "fetch hit under clear faults");
}


/// Platform table (Block section 2.5): the Sail region
/// list `config/nova_rv64.sail.json` (`memory.regions`)
/// plus the full-space cacheable coverage tail first.
/// Expected values are the Block section 5.1 encodings:
/// device ranges classify 7, main memory and each
/// address outside the platform regions classify 0.
#[test]
fn platform_table_classifies_sail_regions() {
    let t = PMA_TABLE_PLATFORM;
    let cases = [
        (0x0, MEM_CACHEABLE, "tail below the device tree"),
        (0x0ffc, MEM_CACHEABLE, "tail below the device tree"),
        (0x1000, MEM_DEVICE, "device tree base"),
        (0x1ffc, MEM_DEVICE, "device tree end"),
        (0x2000, MEM_CACHEABLE, "tail past the device tree"),
        (0x01ff_ffff, MEM_CACHEABLE, "tail below MMIO"),
        (0x0200_0000, MEM_DEVICE, "MMIO base, CLINT"),
        (0x0c00_0000, MEM_DEVICE, "interrupt generator"),
        (0x11ff_ffff, MEM_DEVICE, "MMIO end"),
        (0x1200_0000, MEM_CACHEABLE, "tail past MMIO"),
        (0x7fff_ffff, MEM_CACHEABLE, "tail below main memory"),
        (0x8000_0000, MEM_CACHEABLE, "main memory base"),
        (0xffff_ffff, MEM_CACHEABLE, "main memory end"),
        (0x1_0000_0000, MEM_CACHEABLE, "tail past main memory"),
    ];
    for (pa, expected, what) in cases {
        assert_eq!(
            lsq_pure::classify_mem_type(&t, pa, 0),
            expected,
            "{what} at {pa:#x}"
        );
    }
}

/// Composed injection (Block section 2.5, MMU spec
/// section 3.2): `O3Cpu::build` installs the platform
/// table in the composed MMU, so an MMIO address
/// classifies device and a main-memory address
/// classifies cacheable with no testbench injection.
/// The standalone construction default stays
/// all-cacheable (`default_table_is_all_cacheable`).
#[test]
fn composed_build_injects_platform_table() {
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let mut sim = Sim::new();
            let cpu: O3Cpu<1, 32, 16, 16> = O3Cpu::build(&mut sim, "pma_cpu", 1, false);
            let table = cpu.mmu.borrow().pma_regions;
            assert_eq!(table, PMA_TABLE_PLATFORM, "composed table");
            assert_eq!(
                lsq_pure::classify_mem_type(&table, 0x0200_0000, 0),
                MEM_DEVICE,
                "composed MMIO classifies device"
            );
            assert_eq!(
                lsq_pure::classify_mem_type(&table, 0x8000_0000, 0),
                MEM_CACHEABLE,
                "composed main memory classifies cacheable"
            );
            assert!(
                !cpu.mmu.borrow().pma_check_en,
                "access check stays off composed"
            );
        })
        .expect("spawn composed PMA test thread");
    handle.join().expect("composed PMA test thread panicked");
}
