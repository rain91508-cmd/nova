//! UVM-style block verification environment for `ICacheV2CL`
//! (ratchet-verify), against `docs/spec/block/ICache_Block_Spec.md`.
//!
//! Methodology: hw-dev `uvm-verify` (spec is the contract, testplan
//! from spec, reference model first and independent of DUT internals,
//! directed then constrained-random, coverage closure bins hit or
//! waived with reason, divergence is a finding) + Ratchet
//! `ratchet-uvm-verify` (agents with sequencer/driver per input port,
//! tap monitors feeding analysis ports, tagged/in-order scoreboards,
//! functional coverage with crosses/transitions/illegal bins,
//! reactive ITLB/memory peer sequences, seed regression).
//!
//! Configurations (spec section 2, conditional on
//! `maxFetchReqPerCycle`): single form LANES=1, NumBanks=1, TWB=4,
//! ring=36; dual form LANES=2, NumBanks=4, TWB=8, ring=40. Both use
//! NumSets=4, Assoc=2, CacheLineWidth=64, NumMissEntries=4,
//! MaxWaiters=8. Alternate-geometry directed runs (Assoc=4, NumBanks=2)
//! check parameterisation beyond the two parity forms.
//!
//! Tests named `spec_*` assert spec text where the DUT is expected to
//! diverge; they are kept red as defect evidence and reconciled in
//! `docs/records/verification_2026-12-29-icache-uvm.md`. The
//! parked-translated epoch-void divergence found by this environment
//! is fixed in the DUT (small spec-vs-code change); its directed
//! scenario is part of the flush/epoch tests and passes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use nova::cl::icache_v2::{FLUSH_TXN_ID, FetchReqLanes, ICacheV2CL};
use nova::cl::pl2_cache::IcPrefetchPush;
use nova::cl::types::{
    FETCH_TO_ICACHE_REQ_EMPTY, FLUSH_INVALIDATE_ALL, FLUSH_INVALIDATE_BY_RANGE,
    FLUSH_INVALIDATE_BY_VA, FetchToICacheReq, ICACHE_FAULT_INSTR_ACCESS,
    ICACHE_FAULT_INSTR_PAGE_FAULT, ICACHE_FAULT_NONE, ICACHE_FLUSH_REQ_EMPTY, ICacheFlushAck,
    ICacheCheckStatus, ICacheFlushReq, ICacheLineRef, ICacheMaskSetReq, ICacheMaskSetResp,
    ICacheMemReq, ICacheMemResp, ICacheToFetchResp, ITLB_ACCESS_EXECUTE, IcInvAck, IcInvReq,
    ITLB_PERM_FULL, ITLB_PERM_R, ITLB_PERM_W, ITLB_PERM_X, ITLBReq, ITLBResp, MMU_FENCE_SFENCE_VMA,
    MMUFence, MMUFenceScope,
};
use ratchet::{
    Bits, Caller, CompHandle, ExternalId, Pending, PendingBatch, Sim, TapReceiver, bind,
    cl_component, cl_impl,
};
use ratchet_verify::prelude::*;

// Spec section 2 parity geometry; FT_SIZE=32 (BACv2 shared parameter).
const FT: usize = 32;
const LINE: usize = 64;
const PAGE: u64 = 4096;

type Single = ICacheV2CL<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>;
type Dual = ICacheV2CL<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>;
type DualBanks2 = ICacheV2CL<4, 2, 64, 4, 8, 8, 40, 2, 2, 4>;
type AltAssoc = ICacheV2CL<8, 4, 64, 4, 8, 4, 36, 1, 1, 16>;

#[derive(Clone, Copy, Debug)]
struct Config {
    name: &'static str,
    lanes: usize,
    banks: usize,
    twb: usize,
    ring: usize,
    sets: usize,
    assoc: usize,
    line: usize,
    mshrs: usize,
    waiters: usize,
}
const CFG_SINGLE: Config = Config {
    name: "single",
    lanes: 1,
    banks: 1,
    twb: 4,
    ring: 36,
    sets: 4,
    assoc: 2,
    line: 64,
    mshrs: 4,
    waiters: 8,
};
const CFG_DUAL: Config = Config {
    name: "dual",
    lanes: 2,
    banks: 4,
    twb: 8,
    ring: 40,
    sets: 4,
    assoc: 2,
    line: 64,
    mshrs: 4,
    waiters: 8,
};
const CFG_DUAL_B2: Config = Config {
    name: "dual",
    lanes: 2,
    banks: 2,
    twb: 8,
    ring: 40,
    sets: 4,
    assoc: 2,
    line: 64,
    mshrs: 4,
    waiters: 8,
};
const CFG_ALT: Config = Config {
    name: "single",
    lanes: 1,
    banks: 1,
    twb: 4,
    ring: 36,
    sets: 8,
    assoc: 4,
    line: 64,
    mshrs: 4,
    waiters: 8,
};

fn bank_of(cfg: &Config, vaddr: u64) -> usize {
    // Spec section 2: window chunk index modulo NumBanks.
    ((vaddr / FT as u64) as usize) % cfg.banks
}
fn set_of(cfg: &Config, vaddr: u64) -> usize {
    ((vaddr >> cfg.line.trailing_zeros()) as usize) & (cfg.sets - 1)
}
fn ptag_of(cfg: &Config, paddr: u64) -> u64 {
    paddr >> (cfg.line.trailing_zeros() + cfg.sets.trailing_zeros())
}
fn line_base(cfg: &Config, addr: u64) -> u64 {
    addr & !((cfg.line as u64) - 1)
}

/// Testbench memory contents: deterministic line bytes per physical
/// line. This is environment input data, shared by the memory peer
/// (which supplies it) and the reference model (which predicts the
/// window a waiter must receive); it is not DUT state.
fn line_data(pa_line: u64) -> Bits<512> {
    let mut out = Bits::<512>::ZERO;
    for i in 0..64u64 {
        let b = ((pa_line >> 6) as u8)
            .wrapping_mul(37)
            .wrapping_add((i as u8).wrapping_mul(11))
            .wrapping_add(0x5a);
        out = out | (Bits::<512>::from_u64(b as u64) << ((i as usize) * 8));
    }
    out
}
fn window_of(data: Bits<512>, vaddr: u64, size: usize, line: usize) -> Bits<512> {
    let off = (vaddr as usize) & (line - 1);
    let shifted = data >> (off * 8);
    if size * 8 >= 512 {
        shifted
    } else {
        shifted & (Bits::<512>::ONES >> (512 - size * 8))
    }
}

// ---------------------------------------------------------------- sinks
macro_rules! sink {
    ($name:ident, $msg:ty, $empty:expr) => {
        #[cl_component]
        struct $name {
            #[state(default = false)]
            pub stall: bool,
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
            #[callee(rdy = !self.stall)]
            pub fn recv(&mut self, _msg: $msg) {
                self.q.push(_msg);
            }
            #[commit]
            pub fn commit(&mut self) {
                for _m in self.q.drain() {
                    self.len += 1;
                }
            }
        }
    };
}
sink!(RespSink, ICacheToFetchResp, ICACHE_TO_FETCH_RESP_EMPTY);
sink!(MemSink, ICacheMemReq, ICACHE_MEM_REQ_EMPTY);
sink!(ItlbSink, ITLBReq, ITLB_REQ_EMPTY);
sink!(AckSink, ICacheFlushAck, ICACHE_FLUSH_ACK_EMPTY);
sink!(IcAckSink, IcInvAck, IC_INV_ACK_EMPTY);
sink!(RevokeSink, ICacheLineRef, ICACHE_LINE_REF_EMPTY);

#[cl_component]
struct FenceSink {
    #[state(default = 0)]
    pub busy: u32,
    /// Cycles the fence stays busy after acceptance (walk drain +
    /// sweep model, spec 4.7); set by the scenario before the flush.
    #[state(default = 4)]
    pub delay: u32,
    #[state(default = 0)]
    pub len: usize,
    #[pending]
    pub q: Pending<MMUFence>,
}
impl FenceSink {
    fn construct() -> Self {
        Self::cl_new()
    }
}
#[cl_impl]
impl FenceSink {
    #[callee(rdy = self.busy == 0)]
    pub fn recv(&mut self, msg: MMUFence) {
        self.q.set(msg);
    }
    #[commit]
    pub fn commit(&mut self) {
        if self.q.try_consume().is_some() {
            self.len += 1;
            self.busy = self.delay;
        } else if self.busy > 0 {
            self.busy -= 1;
        }
    }
}

// ---------------------------------------------------------------- coverage
const OP_BINS: &[&str] = &[
    "hit_lo",
    "hit_hi",
    "hit_narrow",
    "hit_synonym",
    "miss_alloc",
    "coalesce_same_line",
    "coalesce_synonym",
    "coalesce_width_separate",
    "waiter_full_park",
    "mshr_full_backpressure",
    "twb_full_backpressure",
    "bank_conflict",
    "dual_hit",
    "dual_miss_park",
    "dual_same_line_coalesce",
    "shared_translation",
    "dual_translation",
    "reversed_translation",
    "late_translation",
    "parked_retry_alloc",
    "skid",
    "replacement_merge",
    "evict_plru",
    "stored_victim",
    "fill_resident_guard",
    "mem_error",
    "translation_fault",
    "guest_fault_tail",
    "perm_fault",
    "perm_fresh_resident",
    "flush_all",
    "flush_va",
    "flush_va_fault",
    "flush_range",
    "flush_range_fault_page",
    "flush_empty_range",
    "flush_fence",
    "epoch_stale_fill",
    "epoch_void_retranslate",
    "epoch_parked_translated",
    "ring_order_stall",
    "ring_dual_delivery",
    "reserved_txn_refused",
    "mem_req_backpressure",
    "itlb_req_backpressure",
    "context_latched",
    "random_sequential",
    "random_burst",
    "shared_pair_epoch_retranslate",
    "dual_check_only",
    "check_only_fault",
    "ic_inv_pending_fill",
    "ic_inv_stalled_ring",
    "retry_bound",
    "capture_line_ref_validity",
    "prefetch_install",
    "prefetch_resident_refresh",
    "prefetch_suppressed",
];
const ILLEGAL_BINS: &[&str] = &[
    "fault_data_nonzero",
    "data_resp_fault_fields",
    "mem_req_shape",
    "resp_unknown_or_duplicate",
    "resp_reserved_txn",
    "itlb_access_type",
    "mem_req_duplicate_mshr",
];

fn cov(name: &str, labels: &[&str]) -> Coverpoint<String> {
    let mut c = Coverpoint::new(name);
    for l in labels {
        let s = l.to_string();
        c = c.bin(l, move |v: &String| *v == s);
    }
    c
}

struct Coverage {
    op: Coverpoint<String>,
    config: Coverpoint<String>,
    outcome: Coverpoint<String>,
    cross: NCross,
    outcome_trans: Transitions,
}
impl Coverage {
    fn new() -> Self {
        let mut op = cov("icache_op", OP_BINS);
        for l in ILLEGAL_BINS {
            let s = l.to_string();
            op = op.illegal(l, move |v: &String| *v == s);
        }
        let outcomes = ["hit", "miss", "coalesce", "fault", "parked"];
        // Reachable outcome transitions. Waived (record): hit->coalesce,
        // hit->parked, fault->coalesce -- a coalesce/parked response is
        // always preceded in ring order by its allocator/fill response,
        // so those adjacencies cannot occur (spec 4.5 ring order).
        let mut trans = Transitions::new("icache_outcome_transitions", &outcomes);
        for (from, to) in [
            ("hit", "hit"),
            ("hit", "miss"),
            ("hit", "fault"),
            ("miss", "hit"),
            ("miss", "miss"),
            ("miss", "coalesce"),
            ("miss", "fault"),
            ("miss", "parked"),
            ("coalesce", "hit"),
            ("coalesce", "miss"),
            ("coalesce", "coalesce"),
            ("coalesce", "fault"),
            ("coalesce", "parked"),
            ("fault", "hit"),
            ("fault", "miss"),
            ("fault", "fault"),
            ("fault", "parked"),
            ("parked", "hit"),
            ("parked", "miss"),
            ("parked", "coalesce"),
            ("parked", "fault"),
            ("parked", "parked"),
        ] {
            trans = trans.transition(from, to);
        }
        Coverage {
            op,
            config: cov("icache_config", &["single", "dual"]),
            outcome: cov("icache_outcome", &outcomes),
            cross: NCross::new("icache_config_x_outcome")
                .axis("config", &["single", "dual"])
                .axis("outcome", &outcomes),
            outcome_trans: trans,
        }
    }
    fn sample_op(&mut self, label: &str) -> Result<(), String> {
        self.op.sample(&label.to_string()).map(|_| ())
    }
    fn sample_outcome(&mut self, config: &str, outcome: &str) {
        let _ = self.config.sample(&config.to_string());
        let _ = self.outcome.sample(&outcome.to_string());
        let _ = self.cross.sample_labels(&[config, outcome]);
        let _ = self.outcome_trans.sample_label(outcome);
    }
    fn unhit(&self) -> Vec<String> {
        let mut u = self.op.unhit_labels();
        for (name, cp) in [("config", &self.config), ("outcome", &self.outcome)] {
            for l in cp.unhit_labels() {
                u.push(format!("{name}:{l}"));
            }
        }
        if self.cross.percent() < 100.0 {
            u.push(format!(
                "cross {:.1}% unhit {:?}",
                self.cross.percent(),
                self.cross.unhit_labels()
            ));
        }
        for l in self.outcome_trans.unhit_labels() {
            u.push(format!("outcome_trans:{l}"));
        }
        u
    }
    fn report_lines(&self) -> Vec<String> {
        vec![
            self.op.report_line(),
            self.config.report_line(),
            self.outcome.report_line(),
            self.cross.report_line(),
            self.outcome_trans.report_line(),
        ]
    }
    fn merge(&mut self, other: &Coverage) {
        self.op.merge(&other.op).expect("op merge");
        self.config.merge(&other.config).expect("config merge");
        self.outcome.merge(&other.outcome).expect("outcome merge");
        self.cross.merge(&other.cross).expect("cross merge");
        self.outcome_trans
            .merge(&other.outcome_trans)
            .expect("trans merge");
    }
}

// ---------------------------------------------------------------- peer model
#[derive(Clone, Copy)]
struct MapEntry {
    /// Exact virtual address, or page base when `page` is set.
    vaddr: u64,
    page: bool,
    /// Physical address (exact) or physical page base (page entries).
    paddr: u64,
    fault: u16,
    perm: u8,
    fault_addr2: u64,
    fault_inst: u64,
    /// When set, the entry applies only under this satp context.
    satp: Option<u64>,
}
fn map_exact(vaddr: u64, paddr: u64) -> MapEntry {
    MapEntry {
        vaddr,
        page: false,
        paddr,
        fault: 0,
        perm: ITLB_PERM_FULL,
        fault_addr2: 0,
        fault_inst: 0,
        satp: None,
    }
}
fn map_page(vpage: u64, ppage: u64) -> MapEntry {
    MapEntry {
        vaddr: vpage,
        page: true,
        paddr: ppage,
        fault: 0,
        perm: ITLB_PERM_FULL,
        fault_addr2: 0,
        fault_inst: 0,
        satp: None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PeerMode {
    Manual,
    Auto,
}

struct Peer {
    mode: PeerMode,
    map: Vec<MapEntry>,
    /// Physical lines whose memory fetch errors.
    mem_error_lines: HashSet<u64>,
    /// Explicit memory contents override per physical line.
    mem_override: HashMap<u64, Bits<512>>,
    itlb_delay: u64,
    itlb_delay_extra: u64,
    mem_delay: u64,
    mem_delay_extra: u64,
    reorder: bool,
    hold_txns: HashSet<u16>,
    rng: Rng,
}
impl Peer {
    fn new(seed: u64) -> Self {
        Peer {
            mode: PeerMode::Manual,
            map: Vec::new(),
            mem_error_lines: HashSet::new(),
            mem_override: HashMap::new(),
            itlb_delay: 0,
            itlb_delay_extra: 0,
            mem_delay: 0,
            mem_delay_extra: 0,
            reorder: false,
            hold_txns: HashSet::new(),
            rng: Rng::new(seed ^ 0x1cab_1e5),
        }
    }
    fn translate(&self, req: &ITLBReq) -> ITLBResp {
        // Exact entry first, then page entry, then identity
        // (zero-root identity translation, spec 4.7, neighbour side).
        let mut page_hit: Option<&MapEntry> = None;
        for e in &self.map {
            if e.satp.is_some() && e.satp != Some(req.satp) {
                continue;
            }
            if !e.page && e.vaddr == req.vaddr {
                return Self::resp(req, e, e.paddr);
            }
            if e.page && e.vaddr == (req.vaddr & !(PAGE - 1)) {
                page_hit = Some(e);
            }
        }
        if let Some(e) = page_hit {
            let pa = e.paddr | (req.vaddr & (PAGE - 1));
            return Self::resp(req, e, pa);
        }
        ITLBResp {
            valid: true,
            txn_id: req.txn_id,
            paddr: req.vaddr,
            perm: ITLB_PERM_FULL,
            fault: ICACHE_FAULT_NONE,
            fault_addr: 0,
            fault_addr2: 0,
            fault_inst: 0,
        }
    }
    fn resp(req: &ITLBReq, e: &MapEntry, paddr: u64) -> ITLBResp {
        ITLBResp {
            valid: true,
            txn_id: req.txn_id,
            paddr,
            perm: e.perm,
            fault: e.fault,
            fault_addr: if e.fault != 0 { req.vaddr } else { 0 },
            fault_addr2: e.fault_addr2,
            fault_inst: e.fault_inst,
        }
    }
    fn mem_data(&self, pa_line: u64) -> Bits<512> {
        self.mem_override
            .get(&pa_line)
            .copied()
            .unwrap_or_else(|| line_data(pa_line))
    }
}

// ---------------------------------------------------------------- reference model
/// Spec-derived resident-line model (sections 0, 4.1, 4.5, 4.6, 4.7).
/// Independent of DUT internals: sets/ways/tags/replacement are
/// modelled from the spec text, never read from the DUT.
struct RefModel {
    cfg: Config,
    ways: Vec<Vec<Option<(u64, u64, Bits<512>)>>>, // (ptag, pa_line, data)
    repl: Vec<u32>,
}
impl RefModel {
    fn new(cfg: Config) -> Self {
        RefModel {
            cfg,
            ways: vec![vec![None; cfg.assoc]; cfg.sets],
            repl: vec![0; cfg.sets],
        }
    }
    fn lookup(&self, vaddr: u64, paddr: u64) -> Option<(usize, Bits<512>)> {
        let set = set_of(&self.cfg, vaddr);
        let ptag = ptag_of(&self.cfg, paddr);
        for (w, e) in self.ways[set].iter().enumerate() {
            if let Some((t, _, data)) = e {
                if *t == ptag {
                    return Some((w, *data));
                }
            }
        }
        None
    }
    fn resident(&self, vaddr: u64, paddr: u64) -> bool {
        self.lookup(vaddr, paddr).is_some()
    }
    /// Tree-PLRU victim (spec 4.6): walk tree bits, 0 left, 1 right.
    fn victim(&self, set: usize) -> usize {
        let levels = self.cfg.assoc.trailing_zeros();
        let mut node = 0usize;
        for _ in 0..levels {
            let bit = ((self.repl[set] >> node) & 1) as usize;
            node = node * 2 + 1 + bit;
        }
        node - (self.cfg.assoc - 1)
    }
    fn touch(&mut self, set: usize, way: usize) {
        // Point tree bits away from the accessed way (spec 4.6).
        let levels = self.cfg.assoc.trailing_zeros();
        let mut node = 0usize;
        for lvl in 0..levels {
            let shift = levels - 1 - lvl;
            let bit = (way >> shift) & 1;
            if bit == 0 {
                self.repl[set] |= 1u32 << node;
            } else {
                self.repl[set] &= !(1u32 << node);
            }
            node = node * 2 + 1 + bit;
        }
    }
    fn hit_touch(&mut self, vaddr: u64, paddr: u64) {
        if let Some((w, _)) = self.lookup(vaddr, paddr) {
            let set = set_of(&self.cfg, vaddr);
            self.touch(set, w);
        }
    }
    /// Install a filled line. A resident tag takes no second way
    /// (spec 4.5 fill guard); the stored victim way is used when the
    /// scenario captured it at allocation (spec 4.4).
    fn install(&mut self, vaddr: u64, paddr: u64, data: Bits<512>, victim: Option<usize>) {
        if self.resident(vaddr, paddr) {
            return;
        }
        let set = set_of(&self.cfg, vaddr);
        let way = victim.unwrap_or_else(|| self.victim(set));
        self.ways[set][way] = Some((ptag_of(&self.cfg, paddr), line_base(&self.cfg, paddr), data));
        self.touch(set, way);
    }
    fn invalidate_all(&mut self) {
        for set in self.ways.iter_mut() {
            for w in set.iter_mut() {
                *w = None;
            }
        }
    }
    fn invalidate_va(&mut self, vaddr: u64, paddr: u64) {
        let set = set_of(&self.cfg, vaddr);
        let ptag = ptag_of(&self.cfg, paddr);
        for w in self.ways[set].iter_mut() {
            if let Some((t, _, _)) = w {
                if *t == ptag {
                    *w = None;
                }
            }
        }
    }
    /// Range invalidation (spec 4.7 form 2): exactly the lines that
    /// intersect [lo, hi), page by page through `translate_page`
    /// (None = fault page, skipped).
    fn invalidate_range(&mut self, lo: u64, hi: u64, translate_page: impl Fn(u64) -> Option<u64>) {
        if hi <= lo {
            return;
        }
        let mut page = lo & !(PAGE - 1);
        while page < hi {
            if let Some(ppage) = translate_page(page) {
                let plo = lo.max(page);
                let phi = hi.min(page + PAGE);
                let mut va = line_base(&self.cfg, plo);
                while va < phi {
                    let pa = ppage | (va & (PAGE - 1));
                    self.invalidate_va(va, pa);
                    va += self.cfg.line as u64;
                }
            }
            page += PAGE;
        }
    }
}

// ---------------------------------------------------------------- shared state
type RespVal = (Bits<512>, u16, u64, u64, u64); // data, fault, addr, addr2, inst
type MemVal = (u64, usize, usize); // paddr, size, tid
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ItlbVal {
    txn_id: u16,
    vaddr: u64,
    tid: usize,
    access_type: u8,
    cur_priv: u8,
    satp: u64,
    mxr: bool,
    sum: bool,
    v: bool,
    force_virt: bool,
    vsatp: u64,
    hgatp: u64,
    hade_m: bool,
    hade_h: bool,
    menvcfg_pbmt: bool,
    henvcfg_pbmt: bool,
}
fn itlb_val(r: &ITLBReq) -> ItlbVal {
    ItlbVal {
        txn_id: r.txn_id,
        vaddr: r.vaddr,
        tid: r.tid,
        access_type: r.access_type,
        cur_priv: r.cur_priv,
        satp: r.satp,
        mxr: r.mxr,
        sum: r.sum,
        v: r.v,
        force_virt: r.force_virt,
        vsatp: r.vsatp,
        hgatp: r.hgatp,
        hade_m: r.hade_m,
        hade_h: r.hade_h,
        menvcfg_pbmt: r.menvcfg_pbmt,
        henvcfg_pbmt: r.henvcfg_pbmt,
    }
}

struct ExpectInfo {
    outcome: &'static str,
    accept_cycle: u64,
}

struct Shared {
    cfg: Config,
    resp_board: RefCell<TaggedScoreboard<u16, RespVal>>,
    mem_board: RefCell<Scoreboard<MemVal>>,
    itlb_board: RefCell<Scoreboard<ItlbVal>>,
    ack_board: RefCell<Scoreboard<bool>>,
    fence_board: RefCell<Scoreboard<MMUFence>>,
    coverage: RefCell<Coverage>,
    peer: RefCell<Peer>,
    // Monitor logs: (cycle, item[, lane/ret]).
    fetch_log: RefCell<Vec<(u64, FetchReqLanes, usize)>>,
    resp_log: RefCell<Vec<(u64, ICacheToFetchResp)>>,
    mem_log: RefCell<Vec<(u64, ICacheMemReq)>>,
    itlb_log: RefCell<Vec<(u64, usize, ITLBReq)>>,
    ack_log: RefCell<Vec<u64>>,
    ic_inv_ack_log: RefCell<Vec<(u64, IcInvAck)>>,
    revoke_log: RefCell<Vec<(u64, ICacheLineRef)>>,
    fence_log: RefCell<Vec<(u64, MMUFence)>>,
    itlb_resp_log: RefCell<Vec<(u64, usize, ITLBResp)>>,
    mem_resp_log: RefCell<Vec<(u64, ICacheMemResp)>>,
    accepted: RefCell<HashMap<u16, (u64, FetchToICacheReq)>>,
    responded: RefCell<HashSet<u16>>,
    expectations: RefCell<HashMap<u16, ExpectInfo>>,
    mem_outstanding: RefCell<HashSet<usize>>,
    require_closure: Cell<bool>,
    /// Burst mode: mem-req count/order is not predicted (coalesce/
    /// evict/re-miss), so the in-order mem board is relaxed; shape
    /// and duplicate-mshr illegal bins still sample.
    relax_mem_board: Cell<bool>,
}
impl Shared {
    fn new(cfg: Config, seed: u64) -> Rc<Self> {
        Rc::new(Shared {
            cfg,
            resp_board: RefCell::new(TaggedScoreboard::new("icache_fetch_resp")),
            mem_board: RefCell::new(Scoreboard::new("icache_mem_req")),
            itlb_board: RefCell::new(Scoreboard::new("icache_itlb_req")),
            ack_board: RefCell::new(Scoreboard::new("icache_flush_ack")),
            fence_board: RefCell::new(Scoreboard::new("icache_mmu_fence")),
            coverage: RefCell::new(Coverage::new()),
            peer: RefCell::new(Peer::new(seed)),
            fetch_log: RefCell::new(Vec::new()),
            resp_log: RefCell::new(Vec::new()),
            mem_log: RefCell::new(Vec::new()),
            itlb_log: RefCell::new(Vec::new()),
            ack_log: RefCell::new(Vec::new()),
            ic_inv_ack_log: RefCell::new(Vec::new()),
            revoke_log: RefCell::new(Vec::new()),
            fence_log: RefCell::new(Vec::new()),
            itlb_resp_log: RefCell::new(Vec::new()),
            mem_resp_log: RefCell::new(Vec::new()),
            accepted: RefCell::new(HashMap::new()),
            responded: RefCell::new(HashSet::new()),
            expectations: RefCell::new(HashMap::new()),
            mem_outstanding: RefCell::new(HashSet::new()),
            require_closure: Cell::new(false),
            relax_mem_board: Cell::new(false),
        })
    }
    fn op(&self, label: &str) {
        let _ = self.coverage.borrow_mut().sample_op(label);
    }
    fn illegal(&self, ctx: &Ctx, label: &str, msg: String) {
        if let Err(l) = self.coverage.borrow_mut().sample_op(label) {
            ctx.error(format!("illegal coverage bin {l}: {msg}"));
        }
    }
}

struct Handles<Dut> {
    shared: Rc<Shared>,
    cfg: Config,
    fetch_seqr: Sequencer<FetchReqLanes, usize>,
    mem_resp_seqr: Sequencer<ICacheMemResp, ()>,
    itlb_resp_seqr: Sequencer<ITLBResp, ()>,
    itlb_resp2_seqr: Sequencer<ITLBResp, ()>,
    flush_seqr: Sequencer<ICacheFlushReq, ()>,
    ic_inv_seqr: Sequencer<IcInvReq, ()>,
    pf_seqr: Sequencer<IcPrefetchPush, ()>,
    mask_seqr: Sequencer<ICacheMaskSetReq, ICacheMaskSetResp>,
    resp_sink: CompHandle<RespSink>,
    mem_sink: CompHandle<MemSink>,
    itlb_sink0: CompHandle<ItlbSink>,
    itlb_sink1: CompHandle<ItlbSink>,
    ack_sink: CompHandle<AckSink>,
    fence_sink: CompHandle<FenceSink>,
    revoke_sink: CompHandle<RevokeSink>,
    dut: CompHandle<Dut>,
    fetch_caller: Caller<FetchReqLanes, usize>,
    flush_caller: Caller<ICacheFlushReq, ()>,
    itlb_resp_caller: Caller<ITLBResp, ()>,
    itlb_resp2_caller: Caller<ITLBResp, ()>,
    twb_free: Caller<(), usize>,
}
impl<Dut> Clone for Handles<Dut> {
    fn clone(&self) -> Self {
        Handles {
            shared: self.shared.clone(),
            cfg: self.cfg,
            fetch_seqr: self.fetch_seqr.clone(),
            mem_resp_seqr: self.mem_resp_seqr.clone(),
            itlb_resp_seqr: self.itlb_resp_seqr.clone(),
            itlb_resp2_seqr: self.itlb_resp2_seqr.clone(),
            flush_seqr: self.flush_seqr.clone(),
            ic_inv_seqr: self.ic_inv_seqr.clone(),
            pf_seqr: self.pf_seqr.clone(),
            mask_seqr: self.mask_seqr.clone(),
            resp_sink: self.resp_sink.clone(),
            mem_sink: self.mem_sink.clone(),
            itlb_sink0: self.itlb_sink0.clone(),
            itlb_sink1: self.itlb_sink1.clone(),
            ack_sink: self.ack_sink.clone(),
            fence_sink: self.fence_sink.clone(),
            revoke_sink: self.revoke_sink.clone(),
            dut: self.dut.clone(),
            fetch_caller: self.fetch_caller.clone(),
            flush_caller: self.flush_caller.clone(),
            itlb_resp_caller: self.itlb_resp_caller.clone(),
            itlb_resp2_caller: self.itlb_resp2_caller.clone(),
            twb_free: self.twb_free.clone(),
        }
    }
}
type Scenario<Dut> = fn(Ctx, Handles<Dut>) -> Pin<Box<dyn Future<Output = ()>>>;

// ---------------------------------------------------------------- agents / env
struct Agent<Req: Clone + 'static, Rsp: 'static, Ret: Clone + 'static> {
    name: &'static str,
    ext: ExternalId,
    caller: Caller<Req, Ret>,
    seqr: Sequencer<Req, Rsp>,
    respond: fn(&Req, &Ret) -> Rsp,
}
impl<Req: Clone + 'static, Rsp: 'static, Ret: Clone + 'static> Component for Agent<Req, Rsp, Ret> {
    fn run(&mut self, ctx: &Ctx) {
        let _mode = AgentMode::from_knob(ctx, "agent_mode");
        spawn_ready_valid_driver(
            ctx,
            self.name,
            self.ext,
            self.caller.clone(),
            self.seqr.port(),
            self.respond,
        );
    }
}

struct Taps {
    fetch: Option<TapReceiver<FetchReqLanes, usize>>,
    resp: Option<TapReceiver<ICacheToFetchResp, ()>>,
    resp2: Option<TapReceiver<ICacheToFetchResp, ()>>,
    mem_req: Option<TapReceiver<ICacheMemReq, ()>>,
    itlb_req0: Option<TapReceiver<ITLBReq, ()>>,
    itlb_req1: Option<TapReceiver<ITLBReq, ()>>,
    ack: Option<TapReceiver<ICacheFlushAck, ()>>,
    fence: Option<TapReceiver<MMUFence, ()>>,
    itlb_resp: Option<TapReceiver<ITLBResp, ()>>,
    itlb_resp2: Option<TapReceiver<ITLBResp, ()>>,
    mem_resp: Option<TapReceiver<ICacheMemResp, ()>>,
    ic_inv_ack: Option<TapReceiver<IcInvAck, ()>>,
    revoke: Option<TapReceiver<ICacheLineRef, ()>>,
}

struct Env<Dut> {
    agents: Vec<Box<dyn Component>>,
    taps: Taps,
    handles: Handles<Dut>,
    scenario: Scenario<Dut>,
}
impl<Dut: 'static> Component for Env<Dut> {
    fn build(&mut self, _ctx: &Ctx, children: &mut Children) {
        for (i, agent) in self.agents.drain(..).enumerate() {
            children.add(&format!("agent{i}"), BoxedComponent(agent));
        }
    }
    fn run(&mut self, ctx: &Ctx) {
        let shared = self.handles.shared.clone();
        macro_rules! monitor {
            ($tap:expr, $name:literal, $msg:ty, $body:expr) => {{
                let ap = AnalysisPort::<$msg>::new();
                let sh = shared.clone();
                let mctx = ctx.clone();
                ap.subscribe(move |m: &$msg| {
                    let f: &dyn Fn(&Rc<Shared>, &Ctx, &$msg) = &$body;
                    f(&sh, &mctx, m);
                });
                spawn_tap_monitor(ctx, $name, $tap.take().expect("tap once"), ap, |ev| {
                    Some((ev.cycle, ev.args, ev.ret))
                });
            }};
        }
        // Input monitor first: accepted-prefix registration precedes
        // any response for the same txn_id (spec 0, 3.1).
        monitor!(
            self.taps.fetch,
            "mon_fetch_req",
            (u64, FetchReqLanes, usize),
            |sh: &Rc<Shared>, c: &Ctx, m: &(u64, FetchReqLanes, usize)| {
                let (cycle, lanes, accepted) = *m;
                if accepted > sh.cfg.lanes || accepted > lanes.count {
                    c.error(format!(
                        "acceptance prefix {accepted} exceeds lanes/count (spec 3.1)"
                    ));
                }
                for i in 0..accepted.min(2) {
                    let req = lanes.reqs[i];
                    if req.txn_id == FLUSH_TXN_ID {
                        sh.illegal(
                            c,
                            "resp_reserved_txn",
                            "reserved txn_id accepted from Fetch (spec 3.1)".into(),
                        );
                    }
                    let mut acc = sh.accepted.borrow_mut();
                    if acc.contains_key(&req.txn_id) && !sh.responded.borrow().contains(&req.txn_id)
                    {
                        c.error(format!(
                            "txn_id {} accepted twice while outstanding (spec 0/3.4 identity)",
                            req.txn_id
                        ));
                    }
                    acc.insert(req.txn_id, (cycle, req));
                }
                sh.fetch_log.borrow_mut().push((cycle, lanes, accepted));
            }
        );
        // F6: one monitor per response lane, same scoreboard body.
        macro_rules! resp_monitor {
            ($tap:expr, $name:literal) => {
                monitor!(
                    $tap,
                    $name,
                    (u64, ICacheToFetchResp, ()),
                    |sh: &Rc<Shared>, c: &Ctx, m: &(u64, ICacheToFetchResp, ())| {
                    let (cycle, r, _) = *m;
                    if r.txn_id == FLUSH_TXN_ID {
                        sh.illegal(
                            c,
                            "resp_reserved_txn",
                            "response carries reserved txn_id (spec 3.1)".into(),
                        );
                    }
                    if !sh.accepted.borrow().contains_key(&r.txn_id)
                        || sh.responded.borrow().contains(&r.txn_id)
                    {
                        sh.illegal(
                            c,
                            "resp_unknown_or_duplicate",
                            format!(
                                "response txn {} unknown or duplicate (spec 0 exactly-once)",
                                r.txn_id
                            ),
                        );
                    }
                    sh.responded.borrow_mut().insert(r.txn_id);
                    if r.fault != 0 && r.data != Bits::<512>::ZERO {
                        sh.illegal(
                            c,
                            "fault_data_nonzero",
                            format!("fault resp txn {} data nonzero (spec 3.2)", r.txn_id),
                        );
                    }
                    if r.fault == 0 && (r.fault_addr != 0 || r.fault_addr2 != 0 || r.fault_inst != 0) {
                        sh.illegal(
                            c,
                            "data_resp_fault_fields",
                            format!("data resp txn {} carries fault fields (spec 3.2)", r.txn_id),
                        );
                    }
                    if let Some(exp) = sh.expectations.borrow().get(&r.txn_id) {
                        if exp.accept_cycle > 0 && cycle < exp.accept_cycle {
                            sh.illegal(
                                c,
                                "resp_unknown_or_duplicate",
                                format!(
                                    "response txn {} cycle {cycle} before accept {}",
                                    r.txn_id, exp.accept_cycle
                                ),
                            );
                        }
                        sh.coverage
                            .borrow_mut()
                            .sample_outcome(sh.cfg.name, exp.outcome);
                    }
                    sh.resp_board.borrow_mut().write_actual(
                        c,
                        r.txn_id,
                        (r.data, r.fault, r.fault_addr, r.fault_addr2, r.fault_inst),
                    );
                    sh.resp_log.borrow_mut().push((cycle, r));
                }
                            );
            };
        }
        resp_monitor!(self.taps.resp, "mon_fetch_resp0");
        resp_monitor!(self.taps.resp2, "mon_fetch_resp1");
        monitor!(
            self.taps.mem_req,
            "mon_mem_req",
            (u64, ICacheMemReq, ()),
            |sh: &Rc<Shared>, c: &Ctx, m: &(u64, ICacheMemReq, ())| {
                let (cycle, r, _) = *m;
                if r.size != sh.cfg.line || r.paddr & ((sh.cfg.line as u64) - 1) != 0 || !r.valid {
                    sh.illegal(
                        c,
                        "mem_req_shape",
                        format!(
                            "mem req pa {:#x} size {} not one whole line (spec 3.3)",
                            r.paddr, r.size
                        ),
                    );
                }
                if !sh.mem_outstanding.borrow_mut().insert(r.mshr_id) {
                    sh.illegal(
                        c,
                        "mem_req_duplicate_mshr",
                        format!(
                            "mem req mshr {} already outstanding (spec 3.3/4.4)",
                            r.mshr_id
                        ),
                    );
                }
                if !sh.relax_mem_board.get() {
                    sh.mem_board
                        .borrow_mut()
                        .write_actual(c, (r.paddr, r.size, r.tid));
                }
                sh.mem_log.borrow_mut().push((cycle, r));
            }
        );
        macro_rules! itlb_monitor {
            ($tap:expr, $name:literal, $lane:expr) => {
                monitor!(
                    $tap,
                    $name,
                    (u64, ITLBReq, ()),
                    |sh: &Rc<Shared>, c: &Ctx, m: &(u64, ITLBReq, ())| {
                        let (cycle, r, _) = *m;
                        if r.access_type != ITLB_ACCESS_EXECUTE || !r.valid {
                            sh.illegal(
                                c,
                                "itlb_access_type",
                                format!(
                                    "itlb req txn {} access {} not execute (spec 3.4)",
                                    r.txn_id, r.access_type
                                ),
                            );
                        }
                        sh.itlb_board.borrow_mut().write_actual(c, itlb_val(&r));
                        sh.itlb_log.borrow_mut().push((cycle, $lane, r));
                    }
                )
            };
        }
        itlb_monitor!(self.taps.itlb_req0, "mon_itlb_req0", 0usize);
        itlb_monitor!(self.taps.itlb_req1, "mon_itlb_req1", 1usize);
        monitor!(
            self.taps.ack,
            "mon_flush_ack",
            (u64, ICacheFlushAck, ()),
            |sh: &Rc<Shared>, c: &Ctx, m: &(u64, ICacheFlushAck, ())| {
                sh.ack_board.borrow_mut().write_actual(c, m.1.flush_ack);
                sh.ack_log.borrow_mut().push(m.0);
            }
        );
        monitor!(
            self.taps.fence,
            "mon_mmu_fence",
            (u64, MMUFence, ()),
            |sh: &Rc<Shared>, c: &Ctx, m: &(u64, MMUFence, ())| {
                sh.fence_board.borrow_mut().write_actual(c, m.1);
                sh.fence_log.borrow_mut().push((m.0, m.1));
            }
        );
        macro_rules! itlb_resp_monitor {
            ($tap:expr, $name:literal, $lane:expr) => {
                monitor!($tap, $name, (u64, ITLBResp, ()), |sh: &Rc<Shared>,
                                                            _c: &Ctx,
                                                            m: &(
                    u64,
                    ITLBResp,
                    ()
                )| {
                    sh.itlb_resp_log.borrow_mut().push((m.0, $lane, m.1));
                })
            };
        }
        itlb_resp_monitor!(self.taps.itlb_resp, "mon_itlb_resp0", 0usize);
        itlb_resp_monitor!(self.taps.itlb_resp2, "mon_itlb_resp1", 1usize);
        monitor!(
            self.taps.mem_resp,
            "mon_mem_resp",
            (u64, ICacheMemResp, ()),
            |sh: &Rc<Shared>, _c: &Ctx, m: &(u64, ICacheMemResp, ())| {
                sh.mem_outstanding.borrow_mut().remove(&m.1.mshr_id);
                sh.mem_resp_log.borrow_mut().push((m.0, m.1));
            }
        );

        monitor!(
            self.taps.ic_inv_ack,
            "mon_ic_inv_ack",
            (u64, IcInvAck, ()),
            |sh: &Rc<Shared>, _c: &Ctx, m: &(u64, IcInvAck, ())| {
                sh.ic_inv_ack_log.borrow_mut().push((m.0, m.1));
            }
        );
        if self.taps.revoke.is_some() {
        monitor!(
            self.taps.revoke,
            "mon_trace_revoke",
            (u64, ICacheLineRef, ()),
            |sh: &Rc<Shared>, _c: &Ctx, m: &(u64, ICacheLineRef, ())| {
                sh.revoke_log.borrow_mut().push((m.0, m.1));
            }
        );
        }

        spawn_peers(ctx, &self.handles);
        let _ops = ctx.knob_u64("ops", 60);
        let scenario = self.scenario;
        let handles = self.handles.clone();
        let vctx = ctx.clone();
        ctx.spawn("virtual_sequence", async move {
            let _guard = vctx.raise_objection("virtual sequence");
            scenario(vctx.clone(), handles).await;
        });
    }
    fn check(&mut self, ctx: &Ctx) {
        let sh = &self.handles.shared;
        sh.resp_board.borrow_mut().check(ctx);
        sh.mem_board.borrow().check(ctx);
        sh.itlb_board.borrow().check(ctx);
        sh.ack_board.borrow().check(ctx);
        sh.fence_board.borrow().check(ctx);
        if sh.require_closure.get() {
            let unhit = sh.coverage.borrow().unhit();
            if !unhit.is_empty() {
                ctx.error(format!("coverage not closed, unhit: {}", unhit.join(", ")));
            }
        }
    }
    fn report(&mut self, ctx: &Ctx) {
        let cov = self.handles.shared.coverage.borrow();
        for line in cov.report_lines() {
            ctx.info(line);
        }
    }
}

struct BoxedComponent(Box<dyn Component>);
impl Component for BoxedComponent {
    fn build(&mut self, ctx: &Ctx, children: &mut Children) {
        self.0.build(ctx, children)
    }
    fn connect(&mut self, ctx: &Ctx) {
        self.0.connect(ctx)
    }
    fn runtime_phase(&mut self, ctx: &Ctx, phase: RuntimePhase) {
        self.0.runtime_phase(ctx, phase)
    }
    fn run(&mut self, ctx: &Ctx) {
        self.0.run(ctx)
    }
    fn extract(&mut self, ctx: &Ctx) {
        self.0.extract(ctx)
    }
    fn check(&mut self, ctx: &Ctx) {
        self.0.check(ctx)
    }
    fn report(&mut self, ctx: &Ctx) {
        self.0.report(ctx)
    }
}

/// Reactive ITLB and memory peers. In manual mode they only track
/// cursors (the virtual sequence drives responses for exact timing);
/// in auto mode they answer from the peer map/memory with configured
/// delay, hold and reordering. Reactive: no objection held.
fn spawn_peers<Dut: 'static>(ctx: &Ctx, handles: &Handles<Dut>) {
    let sh = handles.shared.clone();
    let seqr0 = handles.itlb_resp_seqr.clone();
    let seqr1 = handles.itlb_resp2_seqr.clone();
    let pctx = ctx.clone();
    ctx.spawn("itlb_peer", async move {
        let mut cursor = 0usize;
        let mut pending: Vec<(u64, usize, ITLBReq)> = Vec::new();
        loop {
            {
                let log = sh.itlb_log.borrow();
                while cursor < log.len() {
                    let (cycle, lane, req) = log[cursor];
                    cursor += 1;
                    let mut peer = sh.peer.borrow_mut();
                    if peer.mode == PeerMode::Auto {
                        let bound = peer.itlb_delay_extra;
                        let extra = if bound > 0 {
                            peer.rng.below(bound + 1)
                        } else {
                            0
                        };
                        pending.push((cycle + peer.itlb_delay + extra, lane, req));
                    }
                }
            }
            let now = pctx.cycle();
            let mut due: Vec<(usize, ITLBReq)> = Vec::new();
            pending.retain(|(ready, lane, req)| {
                let held = sh.peer.borrow().hold_txns.contains(&req.txn_id);
                if *ready <= now && !held && sh.peer.borrow().mode == PeerMode::Auto {
                    due.push((*lane, *req));
                    false
                } else {
                    true
                }
            });
            if sh.peer.borrow().reorder && due.len() > 1 {
                due.reverse();
            }
            for (lane, req) in due {
                let resp = sh.peer.borrow().translate(&req);
                let seqr = if lane == 0 {
                    seqr0.clone()
                } else {
                    seqr1.clone()
                };
                send_item_reactive(&pctx, &seqr, resp);
            }
            pctx.next_cycle().await;
        }
    });
    let sh = handles.shared.clone();
    let seqr = handles.mem_resp_seqr.clone();
    let pctx = ctx.clone();
    ctx.spawn("mem_peer", async move {
        let mut cursor = 0usize;
        let mut pending: Vec<(u64, ICacheMemReq)> = Vec::new();
        loop {
            {
                let log = sh.mem_log.borrow();
                while cursor < log.len() {
                    let (cycle, req) = log[cursor];
                    cursor += 1;
                    let mut peer = sh.peer.borrow_mut();
                    if peer.mode == PeerMode::Auto {
                        let bound = peer.mem_delay_extra;
                        let extra = if bound > 0 {
                            peer.rng.below(bound + 1)
                        } else {
                            0
                        };
                        pending.push((cycle + peer.mem_delay + extra, req));
                    }
                }
            }
            let now = pctx.cycle();
            let mut due: Vec<ICacheMemReq> = Vec::new();
            pending.retain(|(ready, req)| {
                if *ready <= now && sh.peer.borrow().mode == PeerMode::Auto {
                    due.push(*req);
                    false
                } else {
                    true
                }
            });
            if sh.peer.borrow().reorder && due.len() > 1 {
                due.reverse();
            }
            for req in due {
                let (data, error) = {
                    let peer = sh.peer.borrow();
                    (
                        peer.mem_data(req.paddr),
                        peer.mem_error_lines.contains(&req.paddr),
                    )
                };
                let resp = ICacheMemResp {
                    valid: true,
                    data,
                    mshr_id: req.mshr_id,
                    error,
                };
                send_item_reactive(&pctx, &seqr, resp);
            }
            pctx.next_cycle().await;
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn run_scenario<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const LINE_BYTES: usize,
    const NUM_MSHRS: usize,
    const MAX_WAITERS: usize,
    const TWB_SIZE: usize,
    const RESP_DEPTH: usize,
    const LANES: usize,
    const NUM_BANKS: usize,
    const BANK_SETS: usize,
>(
    name: &str,
    seed: u64,
    cfg: Config,
    scenario: Scenario<
        ICacheV2CL<
            NUM_SETS,
            ASSOC,
            LINE_BYTES,
            NUM_MSHRS,
            MAX_WAITERS,
            TWB_SIZE,
            RESP_DEPTH,
            LANES,
            NUM_BANKS,
            BANK_SETS,
        >,
    >,
) -> (TestResult, Rc<Shared>) {
    type Dut<
        const A: usize,
        const B: usize,
        const C: usize,
        const D: usize,
        const E: usize,
        const F: usize,
        const G: usize,
        const H: usize,
        const I: usize,
        const J: usize,
    > = ICacheV2CL<A, B, C, D, E, F, G, H, I, J>;
    let mut sim = Sim::new();
    // Trace revocation fanout is live in this environment
    // (ICache spec 4.8b): every scenario runs with a trace
    // consumer present, so generation wrap drains and killing
    // events reserve revocation room.
    let mut dut_comp = Dut::<
        NUM_SETS,
        ASSOC,
        LINE_BYTES,
        NUM_MSHRS,
        MAX_WAITERS,
        TWB_SIZE,
        RESP_DEPTH,
        LANES,
        NUM_BANKS,
        BANK_SETS,
    >::construct();
    // The alt-geometry form has more resident lines than the
    // revocation queue depth. It runs without a trace consumer.
    if NUM_SETS * ASSOC + 4 <= 16 {
        dut_comp.enable_trace_revoke();
    }
    let dut = sim.add_named("icache", dut_comp);
    let resp_sink = sim.add_named("resp_sink", RespSink::construct());
    let mem_sink = sim.add_named("mem_sink", MemSink::construct());
    let itlb_sink0 = sim.add_named("itlb_sink0", ItlbSink::construct());
    let itlb_sink1 = sim.add_named("itlb_sink1", ItlbSink::construct());
    let ack_sink = sim.add_named("ack_sink", AckSink::construct());
    let fence_sink = sim.add_named("fence_sink", FenceSink::construct());
    let ic_ack_sink = sim.add_named("ic_ack_sink", IcAckSink::construct());
    let revoke_sink = sim.add_named("revoke_sink", RevokeSink::construct());
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.icache_to_fetch, &resp_sink, RespSink::recv_ref());
        bind(&mut d.icache_to_fetch2, &resp_sink, RespSink::recv_ref());
        bind(&mut d.mem_req, &mem_sink, MemSink::recv_ref());
        bind(&mut d.itlb_req, &itlb_sink0, ItlbSink::recv_ref());
        bind(&mut d.itlb_req2, &itlb_sink1, ItlbSink::recv_ref());
        bind(&mut d.flush_ack, &ack_sink, AckSink::recv_ref());
        bind(&mut d.mmu_fence, &fence_sink, FenceSink::recv_ref());
        bind(&mut d.ic_inv_ack, &ic_ack_sink, IcAckSink::recv_ref());
        if !d.trace_revoke_out.is_empty() {
            bind(&mut d.trace_revoke_out[0], &revoke_sink, RevokeSink::recv_ref());
            bind(
                &mut d.trace_revoke_builder_out[0],
                &revoke_sink,
                RevokeSink::recv_ref(),
            );
            bind(
                &mut d.trace_revoke_cache_out[0],
                &revoke_sink,
                RevokeSink::recv_ref(),
            );
            bind(
                &mut d.trace_revoke_fetch_out[0],
                &revoke_sink,
                RevokeSink::recv_ref(),
            );
        }
    }
    let mut taps = Taps {
        fetch: None,
        resp: Some(sim.tap(&dut.borrow().icache_to_fetch.clone(), "fetch_resp0")),
        resp2: Some(sim.tap(&dut.borrow().icache_to_fetch2.clone(), "fetch_resp1")),
        mem_req: Some(sim.tap(&dut.borrow().mem_req.clone(), "mem_req")),
        itlb_req0: Some(sim.tap(&dut.borrow().itlb_req.clone(), "itlb_req0")),
        itlb_req1: Some(sim.tap(&dut.borrow().itlb_req2.clone(), "itlb_req1")),
        ack: Some(sim.tap(&dut.borrow().flush_ack.clone(), "flush_ack")),
        fence: Some(sim.tap(&dut.borrow().mmu_fence.clone(), "mmu_fence")),
        itlb_resp: None,
        itlb_resp2: None,
        mem_resp: None,
        ic_inv_ack: Some(sim.tap(&dut.borrow().ic_inv_ack.clone(), "ic_inv_ack")),
        revoke: if dut.borrow().trace_revoke_out.is_empty() {
            None
        } else {
            Some(sim.tap(&dut.borrow().trace_revoke_out[0].clone(), "trace_revoke"))
        },
    };
    macro_rules! agent {
        ($name:literal, $req:ty, $rsp:ty, $ret:ty, $callee:ident, $respond:expr) => {{
            let mut caller = Caller::<$req, $ret>::unbound();
            bind(
                &mut caller,
                &dut,
                Dut::<
                    NUM_SETS,
                    ASSOC,
                    LINE_BYTES,
                    NUM_MSHRS,
                    MAX_WAITERS,
                    TWB_SIZE,
                    RESP_DEPTH,
                    LANES,
                    NUM_BANKS,
                    BANK_SETS,
                >::$callee(),
            );
            let ext = sim.declare_external(&caller);
            let seqr = Sequencer::<$req, $rsp>::new($name);
            let tap = sim.tap(&caller, $name);
            let agent = Agent {
                name: $name,
                ext,
                caller: caller.clone(),
                seqr: seqr.clone(),
                respond: $respond,
            };
            (seqr, caller, Box::new(agent) as Box<dyn Component>, tap)
        }};
    }
    let (fetch_seqr, fetch_caller, a1, tap_fetch) = agent!(
        "fetch_driver",
        FetchReqLanes,
        usize,
        usize,
        icache_from_fetch_ref,
        |_: &FetchReqLanes, ret: &usize| *ret
    );
    let (mem_resp_seqr, _mc, a2, tap_mem_resp) = agent!(
        "mem_resp_driver",
        ICacheMemResp,
        (),
        (),
        mem_resp_ref,
        |_: &ICacheMemResp, _: &()| ()
    );
    let (itlb_resp_seqr, itlb_resp_caller, a3, tap_itlb_resp) = agent!(
        "itlb_resp_driver",
        ITLBResp,
        (),
        (),
        itlb_resp_ref,
        |_: &ITLBResp, _: &()| ()
    );
    let (itlb_resp2_seqr, itlb_resp2_caller, a4, tap_itlb_resp2) = agent!(
        "itlb_resp2_driver",
        ITLBResp,
        (),
        (),
        itlb_resp2_ref,
        |_: &ITLBResp, _: &()| ()
    );
    let (flush_seqr, flush_caller, a5, tap_flush) = agent!(
        "flush_driver",
        ICacheFlushReq,
        (),
        (),
        flush_req_ref,
        |_: &ICacheFlushReq, _: &()| ()
    );
    let _ = tap_flush;
    let (ic_inv_seqr, _ic, a6, _tap_ic_inv) = agent!(
        "ic_inv_driver",
        IcInvReq,
        (),
        (),
        ic_inv_req_ref,
        |_: &IcInvReq, _: &()| ()
    );
    let (pf_seqr, _pf, a7, _tap_pf) = agent!(
        "prefetch_driver",
        IcPrefetchPush,
        (),
        (),
        ic_prefetch_push_ref,
        |_: &IcPrefetchPush, _: &()| ()
    );
    let (mask_seqr, _mk, a8, _tap_mask) = agent!(
        "mask_driver",
        ICacheMaskSetReq,
        ICacheMaskSetResp,
        ICacheMaskSetResp,
        set_trace_mask_ref,
        |_: &ICacheMaskSetReq, ret: &ICacheMaskSetResp| *ret
    );
    taps.fetch = Some(tap_fetch);
    taps.mem_resp = Some(tap_mem_resp);
    taps.itlb_resp = Some(tap_itlb_resp);
    taps.itlb_resp2 = Some(tap_itlb_resp2);
    let mut twb_free = Caller::<(), usize>::unbound();
    bind(
        &mut twb_free,
        &dut,
        Dut::<
            NUM_SETS,
            ASSOC,
            LINE_BYTES,
            NUM_MSHRS,
            MAX_WAITERS,
            TWB_SIZE,
            RESP_DEPTH,
            LANES,
            NUM_BANKS,
            BANK_SETS,
        >::twb_free_query_ref(),
    );
    sim.declare_external(&twb_free);
    sim.elaborate().expect("elaborate ICache UVM env");

    let shared = Shared::new(cfg, seed);
    let handles = Handles {
        shared: shared.clone(),
        cfg,
        fetch_seqr,
        mem_resp_seqr,
        itlb_resp_seqr,
        itlb_resp2_seqr,
        flush_seqr,
        ic_inv_seqr,
        pf_seqr,
        mask_seqr,
        resp_sink,
        mem_sink,
        itlb_sink0,
        itlb_sink1,
        ack_sink,
        fence_sink,
        revoke_sink,
        dut,
        fetch_caller,
        flush_caller,
        itlb_resp_caller,
        itlb_resp2_caller,
        twb_free,
    };
    let env = Env {
        agents: vec![a1, a2, a3, a4, a5, a6, a7, a8],
        taps,
        handles,
        scenario,
    };
    let result = run_test(
        name,
        &mut sim,
        env,
        RunConfig::new()
            .seed(seed)
            .timeout_cycles(20_000)
            .drain_cycles(40),
    );
    (result, shared)
}

// ---------------------------------------------------------------- sequence helpers
fn check(ctx: &Ctx, cond: bool, msg: String) {
    if !cond {
        ctx.error(msg);
    }
}
async fn wait_until(ctx: &Ctx, label: &str, timeout: u64, mut pred: impl FnMut() -> bool) -> bool {
    for _ in 0..timeout {
        if pred() {
            return true;
        }
        ctx.next_cycle().await;
    }
    if pred() {
        return true;
    }
    ctx.error(format!("timeout waiting for {label}"));
    false
}
async fn wait_cycles(ctx: &Ctx, n: u64) {
    for _ in 0..n {
        ctx.next_cycle().await;
    }
}

fn req(txn: u16, vaddr: u64, size: usize) -> FetchToICacheReq {
    let mut r = FETCH_TO_ICACHE_REQ_EMPTY;
    r.valid = true;
    r.txn_id = txn;
    r.vaddr = vaddr;
    r.size = size;
    r
}
fn req_ctx(txn: u16, vaddr: u64, size: usize, tid: usize, satp: u64) -> FetchToICacheReq {
    let mut r = req(txn, vaddr, size);
    r.tid = tid;
    r.satp = satp;
    r
}
fn lanes2(a: FetchToICacheReq, b: FetchToICacheReq) -> FetchReqLanes {
    FetchReqLanes {
        reqs: [a, b],
        count: 2,
    }
}
fn flush_req(form: u8, vaddr: u64, vaddr_end: u64) -> ICacheFlushReq {
    let mut r = ICACHE_FLUSH_REQ_EMPTY;
    r.valid = true;
    r.flush_type = form;
    r.vaddr = vaddr;
    r.vaddr_end = vaddr_end;
    r
}
fn itlb_resp(txn: u16, paddr: u64, perm: u8, fault: u16, fault_addr: u64) -> ITLBResp {
    ITLBResp {
        valid: true,
        txn_id: txn,
        paddr,
        perm,
        fault,
        fault_addr,
        fault_addr2: 0,
        fault_inst: 0,
    }
}

/// Expected translation request for a fetch request (spec 3.4:
/// context copied, execute access, txn identity preserved).
fn expect_itlb<Dut>(ctx: &Ctx, h: &Handles<Dut>, r: &FetchToICacheReq) {
    h.shared.itlb_board.borrow_mut().write_expected(
        ctx,
        itlb_val(&ITLBReq {
            valid: true,
            txn_id: r.txn_id,
            vaddr: r.vaddr,
            tid: r.tid,
            access_type: ITLB_ACCESS_EXECUTE,
            cur_priv: r.cur_priv,
            satp: r.satp,
            mxr: r.mxr,
            sum: r.sum,
            v: r.v,
            force_virt: r.force_virt,
            vsatp: r.vsatp,
            hgatp: r.hgatp,
            hade_m: r.hade_m,
            hade_h: r.hade_h,
            menvcfg_pbmt: r.menvcfg_pbmt,
            henvcfg_pbmt: r.henvcfg_pbmt,
        }),
    );
}
fn expect_itlb_flush<Dut>(ctx: &Ctx, h: &Handles<Dut>, f: &ICacheFlushReq, vaddr: u64) {
    let r = ITLBReq {
        valid: true,
        txn_id: FLUSH_TXN_ID,
        vaddr,
        tid: f.tid,
        access_type: ITLB_ACCESS_EXECUTE,
        cur_priv: f.cur_priv,
        satp: f.satp,
        mxr: f.mxr,
        sum: f.sum,
        v: f.v,
        force_virt: f.force_virt,
        vsatp: f.vsatp,
        hgatp: f.hgatp,
        hade_m: f.hade_m,
        hade_h: f.hade_h,
        menvcfg_pbmt: f.menvcfg_pbmt,
        henvcfg_pbmt: f.henvcfg_pbmt,
    };
    h.shared
        .itlb_board
        .borrow_mut()
        .write_expected(ctx, itlb_val(&r));
}
fn expect_mem<Dut>(ctx: &Ctx, h: &Handles<Dut>, pa_line: u64, tid: usize) {
    h.shared
        .mem_board
        .borrow_mut()
        .write_expected(ctx, (pa_line, h.cfg.line, tid));
}
fn expect_ack<Dut>(ctx: &Ctx, h: &Handles<Dut>) {
    h.shared.ack_board.borrow_mut().write_expected(ctx, true);
}
fn expect_fence<Dut>(ctx: &Ctx, h: &Handles<Dut>, fence: MMUFence) {
    h.shared.fence_board.borrow_mut().write_expected(ctx, fence);
}
/// Register a data-response expectation. `data` is the full line;
/// the scoreboard value is the requested window (spec 0/3.2).
fn expect_data<Dut>(
    ctx: &Ctx,
    h: &Handles<Dut>,
    txn: u16,
    vaddr: u64,
    size: usize,
    line: Bits<512>,
    outcome: &'static str,
) {
    let accept_cycle = h
        .shared
        .accepted
        .borrow()
        .get(&txn)
        .map(|(c, _)| *c)
        .unwrap_or(0);
    h.shared.expectations.borrow_mut().insert(
        txn,
        ExpectInfo {
            outcome,
            accept_cycle,
        },
    );
    let win = window_of(line, vaddr, size, h.cfg.line);
    h.shared
        .resp_board
        .borrow_mut()
        .write_expected(ctx, txn, (win, 0, 0, 0, 0));
}
fn expect_fault<Dut>(
    ctx: &Ctx,
    h: &Handles<Dut>,
    txn: u16,
    fault: u16,
    addr: u64,
    addr2: u64,
    inst: u64,
) {
    let accept_cycle = h
        .shared
        .accepted
        .borrow()
        .get(&txn)
        .map(|(c, _)| *c)
        .unwrap_or(0);
    h.shared.expectations.borrow_mut().insert(
        txn,
        ExpectInfo {
            outcome: "fault",
            accept_cycle,
        },
    );
    h.shared.resp_board.borrow_mut().write_expected(
        ctx,
        txn,
        (Bits::<512>::ZERO, fault, addr, addr2, inst),
    );
}

/// Send one item and await driver acceptance (`Ctx::send_one`).
/// Acceptance is combinational in the presenting cycle; return
/// after the tick that applies it, so DUT state checks after a
/// present observe the accepted item.
async fn send_item<Req: Clone + 'static, Rsp: Clone + 'static>(
    ctx: &Ctx,
    seqr: &Sequencer<Req, Rsp>,
    req: Req,
) -> Rsp {
    let rsp = ctx.send_one(seqr, req).await;
    ctx.next_cycle().await;
    rsp
}
fn send_item_reactive<Req: Clone + 'static, Rsp: Clone + 'static>(
    ctx: &Ctx,
    seqr: &Sequencer<Req, Rsp>,
    req: Req,
) {
    ctx.start_reactive_sequence(
        "reactive_item",
        seq_fn(move |mut s: SeqCtx<Req, Rsp>| async move {
            let id = s.finish_item(req);
            let _ = s.get_response(id).await;
        }),
        seqr.clone(),
    );
}

async fn present<Dut>(ctx: &Ctx, h: &Handles<Dut>, lanes: FetchReqLanes) -> usize {
    send_item(ctx, &h.fetch_seqr, lanes).await
}
async fn present1<Dut>(ctx: &Ctx, h: &Handles<Dut>, r: FetchToICacheReq) -> usize {
    present(ctx, h, FetchReqLanes::single(r)).await
}
/// Present without blocking the virtual sequence (backpressure
/// probes): returns a completion flag + accepted count cell.
fn present_async<Dut>(
    ctx: &Ctx,
    h: &Handles<Dut>,
    lanes: FetchReqLanes,
) -> (Rc<Cell<bool>>, Rc<Cell<usize>>) {
    let done = Rc::new(Cell::new(false));
    let acc = Rc::new(Cell::new(usize::MAX));
    let (d2, a2) = (done.clone(), acc.clone());
    let seqr = h.fetch_seqr.clone();
    let sctx = ctx.clone();
    ctx.spawn("present_async", async move {
        let _guard = sctx.raise_objection("present_async");
        let n = send_item(&sctx, &seqr, lanes).await;
        a2.set(n);
        d2.set(true);
    });
    (done, acc)
}
async fn answer_itlb<Dut>(ctx: &Ctx, h: &Handles<Dut>, lane: usize, resp: ITLBResp) {
    if lane == 0 {
        send_item(ctx, &h.itlb_resp_seqr, resp).await;
    } else {
        send_item(ctx, &h.itlb_resp2_seqr, resp).await;
    }
}
/// Answer two translation lanes in the same cycle (both items queued
/// before the tick, drivers call in that tick).
async fn answer_itlb_both<Dut>(ctx: &Ctx, h: &Handles<Dut>, r0: ITLBResp, r1: ITLBResp) {
    let done = Rc::new(Cell::new(0usize));
    for (lane, resp) in [(0usize, r0), (1usize, r1)] {
        let seqr = if lane == 0 {
            h.itlb_resp_seqr.clone()
        } else {
            h.itlb_resp2_seqr.clone()
        };
        let d = done.clone();
        let sctx = ctx.clone();
        ctx.spawn("answer_itlb_lane", async move {
            let _guard = sctx.raise_objection("answer_itlb_lane");
            send_item(&sctx, &seqr, resp).await;
            d.set(d.get() + 1);
        });
    }
    wait_until(ctx, "both itlb answers delivered", 50, || done.get() == 2).await;
}
async fn answer_mem<Dut>(
    ctx: &Ctx,
    h: &Handles<Dut>,
    mshr_id: usize,
    data: Bits<512>,
    error: bool,
) {
    send_item(
        ctx,
        &h.mem_resp_seqr,
        ICacheMemResp {
            valid: true,
            data,
            mshr_id,
            error,
        },
    )
    .await;
}
async fn send_flush<Dut>(ctx: &Ctx, h: &Handles<Dut>, r: ICacheFlushReq) {
    send_item(ctx, &h.flush_seqr, r).await;
}

fn check_req(txn: u16, vaddr: u64) -> FetchToICacheReq {
    let mut r = req(txn, vaddr, 32);
    r.check_only = true;
    r
}
/// Check-only expectation: no data, no fault fields (spec 4.8b).
/// The scenario checks status and line reference on the response.
fn expect_check<Dut>(ctx: &Ctx, h: &Handles<Dut>, txn: u16, outcome: &'static str) {
    let accept_cycle = h
        .shared
        .accepted
        .borrow()
        .get(&txn)
        .map(|(c, _)| *c)
        .unwrap_or(0);
    h.shared.expectations.borrow_mut().insert(
        txn,
        ExpectInfo {
            outcome,
            accept_cycle,
        },
    );
    h.shared
        .resp_board
        .borrow_mut()
        .write_expected(ctx, txn, (Bits::<512>::ZERO, 0, 0, 0, 0));
}
async fn send_ic_inv<Dut>(ctx: &Ctx, h: &Handles<Dut>, line_addr: u64, snoop_id: u16) {
    send_item(
        ctx,
        &h.ic_inv_seqr,
        IcInvReq {
            space: 0,
            line_addr,
            snoop_id,
        },
    )
    .await;
}
async fn send_pf<Dut>(ctx: &Ctx, h: &Handles<Dut>, line_addr: u64, byte: u8, epoch: u64) {
    send_item(
        ctx,
        &h.pf_seqr,
        IcPrefetchPush {
            space: 0,
            line_addr,
            line_data: [byte; 64],
            epoch,
        },
    )
    .await;
}
async fn send_mask<Dut>(
    ctx: &Ctx,
    h: &Handles<Dut>,
    line_ref: ICacheLineRef,
    window_half: u8,
    granule: u8,
) -> bool {
    let resp = send_item(
        ctx,
        &h.mask_seqr,
        ICacheMaskSetReq {
            valid: true,
            line_ref,
            window_half,
            granule,
        },
    )
    .await;
    resp.valid && resp.accepted
}
fn ic_inv_ack_count<Dut>(h: &Handles<Dut>) -> usize {
    h.shared.ic_inv_ack_log.borrow().len()
}
async fn wait_ic_inv_ack<Dut>(ctx: &Ctx, h: &Handles<Dut>, n: usize) -> bool {
    let sh = h.shared.clone();
    wait_until(ctx, &format!("ic_inv ack count {n}"), 200, || {
        sh.ic_inv_ack_log.borrow().len() >= n
    })
    .await
}

fn resp_for<Dut>(h: &Handles<Dut>, txn: u16) -> Option<(u64, ICacheToFetchResp)> {
    h.shared
        .resp_log
        .borrow()
        .iter()
        .find(|(_, r)| r.txn_id == txn)
        .copied()
}
async fn wait_resp<Dut>(ctx: &Ctx, h: &Handles<Dut>, txn: u16) -> Option<(u64, ICacheToFetchResp)> {
    let sh = h.shared.clone();
    wait_until(ctx, &format!("fetch resp txn {txn}"), 200, || {
        sh.resp_log.borrow().iter().any(|(_, r)| r.txn_id == txn)
    })
    .await;
    resp_for(h, txn)
}
async fn wait_mem_count<Dut>(ctx: &Ctx, h: &Handles<Dut>, n: usize) -> bool {
    let sh = h.shared.clone();
    wait_until(ctx, &format!("mem req count {n}"), 200, || {
        sh.mem_log.borrow().len() >= n
    })
    .await
}
async fn wait_itlb_count<Dut>(ctx: &Ctx, h: &Handles<Dut>, n: usize) -> bool {
    let sh = h.shared.clone();
    wait_until(ctx, &format!("itlb req count {n}"), 200, || {
        sh.itlb_log.borrow().len() >= n
    })
    .await
}
async fn wait_ack_count<Dut>(ctx: &Ctx, h: &Handles<Dut>, n: usize) -> bool {
    let sh = h.shared.clone();
    wait_until(ctx, &format!("flush ack count {n}"), 400, || {
        sh.ack_log.borrow().len() >= n
    })
    .await
}
fn mem_count<Dut>(h: &Handles<Dut>) -> usize {
    h.shared.mem_log.borrow().len()
}
fn itlb_count<Dut>(h: &Handles<Dut>) -> usize {
    h.shared.itlb_log.borrow().len()
}
fn resp_count<Dut>(h: &Handles<Dut>) -> usize {
    h.shared.resp_log.borrow().len()
}
fn ack_count<Dut>(h: &Handles<Dut>) -> usize {
    h.shared.ack_log.borrow().len()
}
fn last_mem<Dut>(h: &Handles<Dut>) -> (u64, ICacheMemReq) {
    *h.shared.mem_log.borrow().last().expect("mem req present")
}
fn accept_cycle<Dut>(h: &Handles<Dut>, txn: u16) -> u64 {
    h.shared
        .accepted
        .borrow()
        .get(&txn)
        .map(|(c, _)| *c)
        .unwrap_or(u64::MAX)
}

/// Sequential model-driven fetch under auto peers: predicts
/// hit/miss/fault from the reference model + peer map, registers
/// scoreboard expectations, waits for the response, updates the
/// model (hit touch / fill install). Returns the outcome class.
/// Caller sets peer mode Auto before use.
async fn fetch_auto<Dut>(
    ctx: &Ctx,
    h: &Handles<Dut>,
    model: &mut RefModel,
    r: FetchToICacheReq,
) -> &'static str {
    let treq = ITLBReq {
        valid: true,
        txn_id: r.txn_id,
        vaddr: r.vaddr,
        tid: r.tid,
        access_type: ITLB_ACCESS_EXECUTE,
        cur_priv: r.cur_priv,
        satp: r.satp,
        mxr: r.mxr,
        sum: r.sum,
        v: r.v,
        force_virt: r.force_virt,
        vsatp: r.vsatp,
        hgatp: r.hgatp,
        hade_m: r.hade_m,
        hade_h: r.hade_h,
        menvcfg_pbmt: r.menvcfg_pbmt,
        henvcfg_pbmt: r.henvcfg_pbmt,
    };
    let tresp = h.shared.peer.borrow().translate(&treq);
    expect_itlb(ctx, h, &r);
    let acc = present1(ctx, h, r).await;
    check(
        ctx,
        acc == 1,
        format!("fetch_auto txn {} accepted {acc}, want 1", r.txn_id),
    );
    if tresp.fault != 0 {
        expect_fault(
            ctx,
            h,
            r.txn_id,
            tresp.fault,
            tresp.fault_addr,
            tresp.fault_addr2,
            tresp.fault_inst,
        );
        wait_resp(ctx, h, r.txn_id).await;
        return "fault";
    }
    if tresp.perm & ITLB_PERM_X == 0 {
        expect_fault(ctx, h, r.txn_id, ICACHE_FAULT_INSTR_ACCESS, r.vaddr, 0, 0);
        wait_resp(ctx, h, r.txn_id).await;
        return "fault";
    }
    let pa = tresp.paddr;
    if let Some((_, data)) = model.lookup(r.vaddr, pa) {
        expect_data(ctx, h, r.txn_id, r.vaddr, r.size, data, "hit");
        wait_resp(ctx, h, r.txn_id).await;
        model.hit_touch(r.vaddr, pa);
        "hit"
    } else {
        let pa_line = line_base(&h.cfg, pa);
        let (data, error) = {
            let peer = h.shared.peer.borrow();
            (
                peer.mem_data(pa_line),
                peer.mem_error_lines.contains(&pa_line),
            )
        };
        expect_mem(ctx, h, pa_line, r.tid);
        if error {
            expect_fault(ctx, h, r.txn_id, ICACHE_FAULT_INSTR_ACCESS, r.vaddr, 0, 0);
            wait_resp(ctx, h, r.txn_id).await;
            "fault"
        } else {
            expect_data(ctx, h, r.txn_id, r.vaddr, r.size, data, "miss");
            wait_resp(ctx, h, r.txn_id).await;
            model.install(r.vaddr, pa, data, None);
            "miss"
        }
    }
}

/// Sequential flush under auto peers with model update. `pages`
/// lists (vpage, Option<ppage>) translations the flush will issue
/// (form 1: one entry at the request vaddr; form 2: one per page;
/// form 0 / empty range: none).
async fn flush_auto<Dut>(
    ctx: &Ctx,
    h: &Handles<Dut>,
    model: &mut RefModel,
    r: ICacheFlushReq,
    translations: &[(u64, Option<u64>)],
) {
    for (va, _) in translations {
        expect_itlb_flush(ctx, h, &r, *va);
    }
    expect_ack(ctx, h);
    let acks = ack_count(h);
    send_flush(ctx, h, r).await;
    wait_ack_count(ctx, h, acks + 1).await;
    match r.flush_type {
        FLUSH_INVALIDATE_ALL => model.invalidate_all(),
        FLUSH_INVALIDATE_BY_VA => {
            if let Some((_, Some(pa))) = translations.first() {
                model.invalidate_va(r.vaddr, *pa);
            }
        }
        _ => {
            let map: HashMap<u64, Option<u64>> = translations.iter().copied().collect();
            model.invalidate_range(r.vaddr, r.vaddr_end, |page| {
                map.get(&page).copied().flatten()
            });
        }
    }
}


// ---------------------------------------------------------------- directed: trace / prefetch / ic_inv
/// Finding 7 single-form scenarios: capture line-reference
/// validity, prefetch install/refresh/suppression (spec 4.8c),
/// and physical invalidation against a pending fill and a
/// stalled ring response (spec 4.8b).
fn trace_single<Dut: 'static>(ctx: Ctx, h: Handles<Dut>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;

        // Capture validity: a fill waiter and a hit carry the
        // live reference. A check miss, a translation fault, and
        // a permission fault carry no usable reference, so none
        // of them can authorize trace capture (spec 4.8b).
        let r = req(1, 0x1000, 32);
        expect_itlb(&ctx, &h, &r);
        expect_mem(&ctx, &h, 0x1000, 0);
        present1(&ctx, &h, r).await;
        expect_data(&ctx, &h, 1, 0x1000, 32, line_data(0x1000), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(1, 0x1000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 1).await;
        let (_, mr) = last_mem(&h);
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x1000), false).await;
        let (_, fill_resp) = wait_resp(&ctx, &h, 1).await.expect("fill resp");
        check(
            &ctx,
            fill_resp.line_ref.valid && fill_resp.line_ref_usable,
            "fill waiter carries a live line reference".into(),
        );
        let live_ref = fill_resp.line_ref;

        let r = req(2, 0x1000, 32);
        expect_itlb(&ctx, &h, &r);
        present1(&ctx, &h, r).await;
        expect_data(&ctx, &h, 2, 0x1000, 32, line_data(0x1000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(2, 0x1000, ITLB_PERM_FULL, 0, 0)).await;
        let (_, hit_resp) = wait_resp(&ctx, &h, 2).await.expect("hit resp");
        check(
            &ctx,
            hit_resp.line_ref == live_ref && hit_resp.line_ref_usable,
            "hit carries the resident line reference".into(),
        );

        let mem_before = mem_count(&h);
        let r = check_req(3, 0x2000);
        expect_itlb(&ctx, &h, &r);
        present1(&ctx, &h, r).await;
        expect_check(&ctx, &h, 3, "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(3, 0x2000, ITLB_PERM_FULL, 0, 0)).await;
        let (_, chk) = wait_resp(&ctx, &h, 3).await.expect("check miss resp");
        check(
            &ctx,
            chk.check_status == ICacheCheckStatus::CheckMiss
                && !chk.line_ref.valid
                && !chk.line_ref_usable
                && chk.data == Bits::<512>::ZERO,
            "check miss carries no reference and no data".into(),
        );
        check(
            &ctx,
            mem_count(&h) == mem_before,
            "check miss allocates no miss entry".into(),
        );

        let r = check_req(4, 0x3000);
        expect_itlb(&ctx, &h, &r);
        present1(&ctx, &h, r).await;
        expect_fault(&ctx, &h, 4, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x3000, 0, 0);
        answer_itlb(
            &ctx,
            &h,
            0,
            itlb_resp(4, 0x3000, 0, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x3000),
        )
        .await;
        let (_, flt) = wait_resp(&ctx, &h, 4).await.expect("check fault resp");
        check(
            &ctx,
            flt.check_status == ICacheCheckStatus::Fault
                && !flt.line_ref.valid
                && !flt.line_ref_usable,
            "check fault carries no reference".into(),
        );

        let r = check_req(5, 0x1000);
        expect_itlb(&ctx, &h, &r);
        present1(&ctx, &h, r).await;
        expect_fault(&ctx, &h, 5, ICACHE_FAULT_INSTR_ACCESS, 0x1000, 0, 0);
        answer_itlb(&ctx, &h, 0, itlb_resp(5, 0x1000, ITLB_PERM_R, 0, 0)).await;
        let (_, perm) = wait_resp(&ctx, &h, 5).await.expect("perm fault resp");
        check(
            &ctx,
            !perm.line_ref.valid && !perm.line_ref_usable,
            "permission fault on a resident line carries no reference".into(),
        );
        h.shared.op("capture_line_ref_validity");

        // Prefetch install, resident refresh, stale suppression
        // (spec 4.8c).
        let epoch = 0; // reset epoch, no flush yet in this scenario
        send_pf(&ctx, &h, 0x2000, 0x22, epoch).await;
        wait_cycles(&ctx, 2).await;
        let r = check_req(6, 0x2000);
        expect_itlb(&ctx, &h, &r);
        present1(&ctx, &h, r).await;
        expect_check(&ctx, &h, 6, "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(6, 0x2000, ITLB_PERM_FULL, 0, 0)).await;
        let (_, pf_chk) = wait_resp(&ctx, &h, 6).await.expect("prefetch check resp");
        check(
            &ctx,
            pf_chk.check_status == ICacheCheckStatus::CheckHit
                && pf_chk.line_ref.valid
                && pf_chk.line_ref_usable,
            "prefetch install is resident with a live reference".into(),
        );
        h.shared.op("prefetch_install");
        check(
            &ctx,
            send_mask(&ctx, &h, pf_chk.line_ref, 0, 0).await,
            "mask-set on the prefetch reference is accepted".into(),
        );
        let revokes_before = h.shared.revoke_log.borrow().len();
        send_pf(&ctx, &h, 0x2000, 0x33, epoch).await;
        wait_cycles(&ctx, 2).await;
        check(
            &ctx,
            h.shared.revoke_log.borrow().len() == revokes_before,
            "resident refresh sends no revocation".into(),
        );
        let r = check_req(7, 0x2000);
        expect_itlb(&ctx, &h, &r);
        present1(&ctx, &h, r).await;
        expect_check(&ctx, &h, 7, "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(7, 0x2000, ITLB_PERM_FULL, 0, 0)).await;
        let (_, refr) = wait_resp(&ctx, &h, 7).await.expect("refresh check resp");
        check(
            &ctx,
            refr.line_ref == pf_chk.line_ref && refr.trace_mask != 0,
            "resident refresh keeps generation and trace mask".into(),
        );
        h.shared.op("prefetch_resident_refresh");

        send_pf(&ctx, &h, 0x4000, 0x44, epoch.wrapping_add(1)).await;
        wait_cycles(&ctx, 2).await;
        let r = check_req(8, 0x4000);
        expect_itlb(&ctx, &h, &r);
        present1(&ctx, &h, r).await;
        expect_check(&ctx, &h, 8, "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(8, 0x4000, ITLB_PERM_FULL, 0, 0)).await;
        let (_, stale) = wait_resp(&ctx, &h, 8).await.expect("stale pf check resp");
        check(
            &ctx,
            stale.check_status == ICacheCheckStatus::CheckMiss,
            "stale-epoch prefetch installs nothing".into(),
        );
        h.shared.op("prefetch_suppressed");

        // Physical invalidation against a pending fill: the ack
        // waits for the fill, the waiter gets data with no
        // usable reference, and the line does not install.
        let r = req(9, 0x6000, 32);
        expect_itlb(&ctx, &h, &r);
        expect_mem(&ctx, &h, 0x6000, 0);
        present1(&ctx, &h, r).await;
        expect_data(&ctx, &h, 9, 0x6000, 32, line_data(0x6000), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(9, 0x6000, ITLB_PERM_FULL, 0, 0)).await;
        let mem_before = mem_count(&h);
        wait_mem_count(&ctx, &h, mem_before).await;
        let (_, mr) = last_mem(&h);
        let acks_before = ic_inv_ack_count(&h);
        send_ic_inv(&ctx, &h, 0x6000, 9).await;
        wait_cycles(&ctx, 3).await;
        check(
            &ctx,
            ic_inv_ack_count(&h) == acks_before,
            "ic_inv ack waits for the pending fill".into(),
        );
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x6000), false).await;
        let (_, waiter) = wait_resp(&ctx, &h, 9).await.expect("pending fill resp");
        check(
            &ctx,
            !waiter.line_ref.valid && !waiter.line_ref_usable,
            "suppressed fill waiter carries no usable reference".into(),
        );
        wait_ic_inv_ack(&ctx, &h, acks_before + 1).await;
        check(
            &ctx,
            h.shared.ic_inv_ack_log.borrow().last().map(|a| a.1.snoop_id) == Some(9),
            "ic_inv ack names the snoop".into(),
        );
        let r = check_req(10, 0x6000);
        expect_itlb(&ctx, &h, &r);
        present1(&ctx, &h, r).await;
        expect_check(&ctx, &h, 10, "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(10, 0x6000, ITLB_PERM_FULL, 0, 0)).await;
        let (_, after) = wait_resp(&ctx, &h, 10).await.expect("post ic_inv check");
        check(
            &ctx,
            after.check_status == ICacheCheckStatus::CheckMiss,
            "pending fill does not install after ic_inv".into(),
        );
        h.shared.op("ic_inv_pending_fill");

        // Physical invalidation against a stalled ring response:
        // data and reference stay stable, usability clears, and
        // the referenced line revokes.
        check(
            &ctx,
            send_mask(&ctx, &h, live_ref, 0, 0).await,
            "mask-set on the resident reference is accepted".into(),
        );
        h.resp_sink.borrow_mut().stall = true;
        let r = req(11, 0x1000, 32);
        expect_itlb(&ctx, &h, &r);
        present1(&ctx, &h, r).await;
        expect_data(&ctx, &h, 11, 0x1000, 32, line_data(0x1000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(11, 0x1000, ITLB_PERM_FULL, 0, 0)).await;
        wait_cycles(&ctx, 3).await;
        check(
            &ctx,
            resp_for(&h, 11).is_none(),
            "response held in the stalled ring".into(),
        );
        let acks_before = ic_inv_ack_count(&h);
        send_ic_inv(&ctx, &h, 0x1000, 10).await;
        wait_ic_inv_ack(&ctx, &h, acks_before + 1).await;
        wait_cycles(&ctx, 2).await;
        h.resp_sink.borrow_mut().stall = false;
        let (_, held) = wait_resp(&ctx, &h, 11).await.expect("held resp");
        check(
            &ctx,
            h.shared
                .revoke_log
                .borrow()
                .iter()
                .any(|(_, r)| *r == live_ref),
            format!("stalled-ring line revokes its reference: live {live_ref:?} log {:?} sink_len {} held_mask {}", h.shared.revoke_log.borrow(), h.revoke_sink.borrow().len, held.trace_mask),
        );
        check(
            &ctx,
            held.line_ref == live_ref && !held.line_ref_usable,
            "held response keeps its reference, marked unusable".into(),
        );
        h.shared.op("ic_inv_stalled_ring");
    })
}

/// Finding 7 dual-form scenarios: dual and fault check-only,
/// shared-pair epoch retranslation as separate lane requests
/// (spec 4.8a), and the parked-retry bound (spec 4.3).
fn trace_dual(ctx: Ctx, h: Handles<Dual>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        fetch_auto(&ctx, &h, &mut model, req(1, 0x1000, 32)).await;
        fetch_auto(&ctx, &h, &mut model, req(2, 0x2000, 32)).await;
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;

        // Dual check-only: both lanes check-hit, no data, no
        // miss allocation, live references on both lanes.
        let (a, b) = (check_req(3, 0x1000), check_req(4, 0x2020));
        expect_itlb(&ctx, &h, &a);
        expect_itlb(&ctx, &h, &b);
        let mem_before = mem_count(&h);
        check(
            &ctx,
            present(&ctx, &h, lanes2(a, b)).await == 2,
            "dual check pair accepted".into(),
        );
        expect_check(&ctx, &h, 3, "hit");
        expect_check(&ctx, &h, 4, "hit");
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(3, 0x1000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(4, 0x2020, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        for txn in [3u16, 4] {
            let (_, resp) = wait_resp(&ctx, &h, txn).await.expect("dual check resp");
            check(
                &ctx,
                resp.check_status == ICacheCheckStatus::CheckHit
                    && resp.line_ref.valid
                    && resp.line_ref_usable
                    && resp.data == Bits::<512>::ZERO,
                format!("dual check lane txn {txn} check-hit with live reference"),
            );
        }
        check(
            &ctx,
            mem_count(&h) == mem_before,
            "dual check allocates no miss entry".into(),
        );
        h.shared.op("dual_check_only");
        h.shared.op("capture_line_ref_validity");

        // Dual check fault plus check miss: the fault lane gets
        // its own fault address and no reference. The miss lane
        // check-misses and allocates nothing.
        let (a, b) = (check_req(5, 0x3000), check_req(6, 0x4020));
        expect_itlb(&ctx, &h, &a);
        expect_itlb(&ctx, &h, &b);
        present(&ctx, &h, lanes2(a, b)).await;
        expect_fault(&ctx, &h, 5, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x3000, 0, 0);
        expect_check(&ctx, &h, 6, "miss");
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(5, 0x3000, 0, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x3000),
            itlb_resp(6, 0x4020, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        let (_, flt) = wait_resp(&ctx, &h, 5).await.expect("dual check fault");
        let (_, miss) = wait_resp(&ctx, &h, 6).await.expect("dual check miss");
        check(
            &ctx,
            flt.check_status == ICacheCheckStatus::Fault
                && flt.fault_addr == 0x3000
                && !flt.line_ref.valid
                && !flt.line_ref_usable,
            "dual check fault lane carries no reference".into(),
        );
        check(
            &ctx,
            miss.check_status == ICacheCheckStatus::CheckMiss
                && !miss.line_ref.valid
                && !miss.line_ref_usable,
            "dual check miss lane carries no reference".into(),
        );
        check(
            &ctx,
            mem_count(&h) == mem_before,
            "fault and miss checks allocate no miss entry".into(),
        );
        h.shared.op("check_only_fault");

        // Shared-pair epoch retranslation: a same-page pair
        // shares one translation. A flush voids it. The stale
        // shared answer retranslates as separate lane requests.
        let (a, b) = (req(7, 0x5000, 32), req(8, 0x5020, 32));
        expect_itlb(&ctx, &h, &a);
        let itlb_before = itlb_count(&h);
        check(
            &ctx,
            present(&ctx, &h, lanes2(a, b)).await == 2,
            "shared pair accepted".into(),
        );
        wait_itlb_count(&ctx, &h, itlb_before + 1).await;
        wait_cycles(&ctx, 2).await;
        check(
            &ctx,
            itlb_count(&h) == itlb_before + 1,
            "shared pair issues one translation before the flush".into(),
        );
        expect_ack(&ctx, &h);
        let acks = ack_count(&h);
        send_flush(&ctx, &h, flush_req(FLUSH_INVALIDATE_ALL, 0, 0)).await;
        wait_ack_count(&ctx, &h, acks + 1).await;
        model.invalidate_all();
        // Retranslation expectations register before the stale
        // answer, in lane order.
        expect_itlb(&ctx, &h, &a);
        expect_itlb(&ctx, &h, &b);
        answer_itlb(&ctx, &h, 0, itlb_resp(7, 0x5000, ITLB_PERM_FULL, 0, 0)).await;
        wait_itlb_count(&ctx, &h, itlb_before + 3).await;
        {
            let log = h.shared.itlb_log.borrow();
            let first = log[itlb_before + 1];
            let second = log[itlb_before + 2];
            check(
                &ctx,
                first.1 == 0 && first.2.txn_id == 7 && second.1 == 1 && second.2.txn_id == 8,
                format!(
                    "shared pair retranslates as separate lanes: ({},{}) ({},{})",
                    first.1, first.2.txn_id, second.1, second.2.txn_id
                ),
            );
        }
        expect_mem(&ctx, &h, 0x5000, 0);
        expect_data(&ctx, &h, 7, 0x5000, 32, line_data(0x5000), "miss");
        expect_data(&ctx, &h, 8, 0x5020, 32, line_data(0x5000), "coalesce");
        let mem_before = mem_count(&h);
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(7, 0x5000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(8, 0x5020, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        wait_mem_count(&ctx, &h, mem_before + 1).await;
        let (_, mr) = last_mem(&h);
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x5000), false).await;
        let (_, ra) = wait_resp(&ctx, &h, 7).await.expect("retranslated older");
        let (_, rb) = wait_resp(&ctx, &h, 8).await.expect("retranslated younger");
        check(
            &ctx,
            ra.line_ref.valid
                && ra.line_ref_usable
                && rb.line_ref == ra.line_ref
                && rb.line_ref_usable,
            "retranslated pair fills with one live reference".into(),
        );
        model.install(0x5000, 0x5000, line_data(0x5000), None);
        h.shared.op("shared_pair_epoch_retranslate");

        // Parked-retry bound: the younger different-line miss
        // parks translated. New hit work on its bank does not
        // starve it. Its allocation lands within the park-slot
        // bound of its translation answer (spec 4.3).
        let (a, b) = (req(9, 0x6000, 32), req(10, 0x7020, 32));
        expect_itlb(&ctx, &h, &a);
        expect_itlb(&ctx, &h, &b);
        expect_mem(&ctx, &h, 0x6000, 0);
        expect_mem(&ctx, &h, 0x7000, 0);
        present(&ctx, &h, lanes2(a, b)).await;
        expect_data(&ctx, &h, 9, 0x6000, 32, line_data(0x6000), "miss");
        expect_data(&ctx, &h, 10, 0x7020, 32, line_data(0x7000), "parked");
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(9, 0x6000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(10, 0x7020, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        // New hit work on the parked request bank.
        let hb = req(12, 0x5020, 32);
        expect_itlb(&ctx, &h, &hb);
        present1(&ctx, &h, hb).await;
        expect_data(&ctx, &h, 12, 0x5020, 32, line_data(0x5000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(12, 0x5020, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 12).await;
        let mem_before = mem_count(&h);
        wait_mem_count(&ctx, &h, mem_before).await;
        let young_answer = h
            .shared
            .itlb_resp_log
            .borrow()
            .iter()
            .find(|(_, _, r)| r.txn_id == 10)
            .map(|(c, _, _)| *c)
            .unwrap_or(0);
        let young_mem = h
            .shared
            .mem_log
            .borrow()
            .iter()
            .find(|(_, r)| r.paddr == 0x7000)
            .map(|(c, _)| *c);
        check(
            &ctx,
            young_mem.is_some_and(|c| c <= young_answer + h.cfg.twb as u64),
            format!(
                "parked retry allocates within the park-slot bound: answer {young_answer} mem {young_mem:?} bound {}",
                h.cfg.twb
            ),
        );
        // Drain both miss entries.
        let mems: Vec<ICacheMemReq> = h
            .shared
            .mem_log
            .borrow()
            .iter()
            .filter(|(_, r)| r.paddr == 0x6000 || r.paddr == 0x7000)
            .map(|(_, r)| *r)
            .collect();
        check(&ctx, mems.len() == 2, "both dual misses allocate".into());
        for mr in mems {
            answer_mem(&ctx, &h, mr.mshr_id, line_data(mr.paddr), false).await;
        }
        wait_resp(&ctx, &h, 9).await;
        wait_resp(&ctx, &h, 10).await;
        h.shared.op("retry_bound");
    })
}

// ---------------------------------------------------------------- directed: core
fn core<Dut: 'static>(ctx: Ctx, h: Handles<Dut>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        // Miss, low window; memory fetch one cycle after allocation
        // (spec 4.1/4.4/5), fill answers waiter in the fill cycle.
        let r1 = req(1, 0x1000, 32);
        expect_itlb(&ctx, &h, &r1);
        expect_mem(&ctx, &h, 0x5000, 0);
        check(
            &ctx,
            present1(&ctx, &h, r1).await == 1,
            "core txn1 accepted".into(),
        );
        wait_itlb_count(&ctx, &h, 1).await;
        check(
            &ctx,
            resp_count(&h) == 0,
            "no response before translation (spec 4.1)".into(),
        );
        expect_data(&ctx, &h, 1, 0x1000, 32, line_data(0x5000), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(1, 0x5000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 1).await;
        let (mem_cycle, mr) = last_mem(&h);
        let ans_cycle = h
            .shared
            .itlb_resp_log
            .borrow()
            .last()
            .map(|(c, _, _)| *c)
            .unwrap_or(0);
        check(
            &ctx,
            mem_cycle == ans_cycle + 1,
            format!("mem fetch cycle {mem_cycle} != alloc+1 {}", ans_cycle + 1),
        );
        check(
            &ctx,
            mr.paddr == 0x5000 && mr.size == LINE && mr.tid == 0,
            "mem req fields (spec 3.3)".into(),
        );
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x5000), false).await;
        let (resp_cycle, _) = wait_resp(&ctx, &h, 1).await.expect("txn1 resp");
        let fill_cycle = h
            .shared
            .mem_resp_log
            .borrow()
            .last()
            .map(|(c, _)| *c)
            .unwrap_or(0);
        check(
            &ctx,
            resp_cycle == fill_cycle,
            "fill answers waiter in fill cycle (spec 4.5)".into(),
        );
        model.install(0x1000, 0x5000, line_data(0x5000), None);
        h.shared.op("miss_alloc");
        h.shared.op("hit_lo");

        // Hit, high window, one-cycle latency (spec 5).
        let r2 = req(2, 0x1020, 32);
        expect_itlb(&ctx, &h, &r2);
        check(
            &ctx,
            present1(&ctx, &h, r2).await == 1,
            "core txn2 accepted".into(),
        );
        expect_data(&ctx, &h, 2, 0x1020, 32, line_data(0x5000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(2, 0x5020, ITLB_PERM_FULL, 0, 0)).await;
        let (rc, _) = wait_resp(&ctx, &h, 2).await.expect("txn2 resp");
        let ans = h
            .shared
            .itlb_resp_log
            .borrow()
            .last()
            .map(|(c, _, _)| *c)
            .unwrap_or(0);
        check(
            &ctx,
            rc == ans && rc > accept_cycle(&h, 2),
            format!(
                "hit resolves in translation-response cycle: resp {rc} answer {ans} accept {}",
                accept_cycle(&h, 2)
            ),
        );
        check(&ctx, mem_count(&h) == 1, "hit issues no mem fetch".into());
        model.hit_touch(0x1020, 0x5020);
        h.shared.op("hit_hi");

        // Narrow hit window.
        let r3 = req(3, 0x1010, 16);
        expect_itlb(&ctx, &h, &r3);
        present1(&ctx, &h, r3).await;
        expect_data(&ctx, &h, 3, 0x1010, 16, line_data(0x5000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(3, 0x5010, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 3).await;
        h.shared.op("hit_narrow");

        // Synonym: second virtual name of the resident physical line
        // hits (VIPT, physical tag; spec 0/4.4).
        let r4 = req(4, 0x9000, 32);
        expect_itlb(&ctx, &h, &r4);
        present1(&ctx, &h, r4).await;
        expect_data(&ctx, &h, 4, 0x9000, 32, line_data(0x5000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(4, 0x5000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 4).await;
        check(
            &ctx,
            mem_count(&h) == 1,
            "synonym hit issues no mem fetch".into(),
        );
        h.shared.op("hit_synonym");

        // Remap same VA to a different PA: tag mismatch misses.
        let r5 = req(5, 0x1000, 32);
        expect_itlb(&ctx, &h, &r5);
        expect_mem(&ctx, &h, 0x6000, 0);
        present1(&ctx, &h, r5).await;
        expect_data(&ctx, &h, 5, 0x1000, 32, line_data(0x6000), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(5, 0x6000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 2).await;
        let (_, mr) = last_mem(&h);
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x6000), false).await;
        wait_resp(&ctx, &h, 5).await;
        model.install(0x1000, 0x6000, line_data(0x6000), None);

        // Permission from fresh translation only (spec 0/4.1): no X
        // faults even though the line is resident; restoring X hits
        // with no mem fetch (no permission in tag).
        let r6 = req(6, 0x1000, 32);
        expect_itlb(&ctx, &h, &r6);
        present1(&ctx, &h, r6).await;
        expect_fault(&ctx, &h, 6, ICACHE_FAULT_INSTR_ACCESS, 0x1000, 0, 0);
        answer_itlb(
            &ctx,
            &h,
            0,
            itlb_resp(6, 0x6000, ITLB_PERM_R | ITLB_PERM_W, 0, 0),
        )
        .await;
        wait_resp(&ctx, &h, 6).await;
        check(
            &ctx,
            mem_count(&h) == 2,
            "perm fault issues no mem fetch / set read".into(),
        );
        h.shared.op("perm_fault");
        let r7 = req(7, 0x1000, 32);
        expect_itlb(&ctx, &h, &r7);
        present1(&ctx, &h, r7).await;
        expect_data(&ctx, &h, 7, 0x1000, 32, line_data(0x6000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(7, 0x6000, ITLB_PERM_X, 0, 0)).await;
        wait_resp(&ctx, &h, 7).await;
        check(
            &ctx,
            mem_count(&h) == 2,
            "perm restored hits resident line".into(),
        );
        h.shared.op("perm_fresh_resident");

        // Translation fault with guest tail pass-through (spec 3.2).
        let r8 = req(8, 0x2000, 32);
        expect_itlb(&ctx, &h, &r8);
        present1(&ctx, &h, r8).await;
        expect_fault(
            &ctx,
            &h,
            8,
            ICACHE_FAULT_INSTR_PAGE_FAULT,
            0x2000,
            0xdead,
            0x1234,
        );
        let mut fr = itlb_resp(8, 0, 0, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x2000);
        fr.fault_addr2 = 0xdead;
        fr.fault_inst = 0x1234;
        answer_itlb(&ctx, &h, 0, fr).await;
        wait_resp(&ctx, &h, 8).await;
        check(
            &ctx,
            mem_count(&h) == 2,
            "translation fault issues no mem fetch".into(),
        );
        h.shared.op("translation_fault");
        h.shared.op("guest_fault_tail");

        // Coalescing: second waiter on the outstanding miss, own
        // window, one mem fetch, waiter order (spec 4.4/4.5).
        let r9 = req(9, 0x1040, 32);
        expect_itlb(&ctx, &h, &r9);
        expect_mem(&ctx, &h, 0x7000, 0);
        present1(&ctx, &h, r9).await;
        expect_data(&ctx, &h, 9, 0x1040, 32, line_data(0x7000), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(9, 0x7000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 3).await;
        let (_, mr9) = last_mem(&h);
        let r10 = req(10, 0x1060, 32);
        expect_itlb(&ctx, &h, &r10);
        present1(&ctx, &h, r10).await;
        expect_data(&ctx, &h, 10, 0x1060, 32, line_data(0x7000), "coalesce");
        answer_itlb(&ctx, &h, 0, itlb_resp(10, 0x7020, ITLB_PERM_FULL, 0, 0)).await;
        wait_cycles(&ctx, 3).await;
        check(
            &ctx,
            mem_count(&h) == 3,
            "coalesced waiter issues no second mem fetch".into(),
        );
        answer_mem(&ctx, &h, mr9.mshr_id, line_data(0x7000), false).await;
        let (c9, _) = wait_resp(&ctx, &h, 9).await.expect("txn9");
        let (c10, _) = wait_resp(&ctx, &h, 10).await.expect("txn10");
        check(
            &ctx,
            c10 >= c9 && c10 - c9 == if h.cfg.lanes == 1 { 1 } else { 0 },
            format!("waiter delivery cycles {c9}->{c10} lanes {}", h.cfg.lanes),
        );
        model.install(0x1040, 0x7000, line_data(0x7000), None);
        h.shared.op("coalesce_same_line");

        // Synonym coalescing: two virtual names, one fill.
        let r11 = req(11, 0x1140, 32);
        expect_itlb(&ctx, &h, &r11);
        expect_mem(&ctx, &h, 0x8000, 0);
        present1(&ctx, &h, r11).await;
        expect_data(&ctx, &h, 11, 0x1140, 32, line_data(0x8000), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(11, 0x8000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 4).await;
        let (_, mr11) = last_mem(&h);
        let r12 = req(12, 0x9140, 32);
        expect_itlb(&ctx, &h, &r12);
        present1(&ctx, &h, r12).await;
        expect_data(&ctx, &h, 12, 0x9140, 32, line_data(0x8000), "coalesce");
        answer_itlb(&ctx, &h, 0, itlb_resp(12, 0x8000, ITLB_PERM_FULL, 0, 0)).await;
        wait_cycles(&ctx, 2).await;
        check(&ctx, mem_count(&h) == 4, "synonym waiter coalesces".into());
        answer_mem(&ctx, &h, mr11.mshr_id, line_data(0x8000), false).await;
        wait_resp(&ctx, &h, 11).await;
        wait_resp(&ctx, &h, 12).await;
        model.install(0x1140, 0x8000, line_data(0x8000), None);
        h.shared.op("coalesce_synonym");

        // Width is part of the coalescing key (spec 4.4): a narrower
        // request does not join the wider entry; it allocates its
        // own miss for the same line. The second fill takes no
        // second way (resident guard, spec 4.5).
        let r13 = req(13, 0x1080, 32);
        expect_itlb(&ctx, &h, &r13);
        expect_mem(&ctx, &h, 0x9000, 0);
        present1(&ctx, &h, r13).await;
        expect_data(&ctx, &h, 13, 0x1080, 32, line_data(0x9000), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(13, 0x9000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 5).await;
        let (_, mr13) = last_mem(&h);
        let r14 = req(14, 0x1090, 16);
        expect_itlb(&ctx, &h, &r14);
        expect_mem(&ctx, &h, 0x9000, 0);
        present1(&ctx, &h, r14).await;
        expect_data(&ctx, &h, 14, 0x1090, 16, line_data(0x9000), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(14, 0x9010, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 6).await;
        let (_, mr14) = last_mem(&h);
        check(
            &ctx,
            mr14.mshr_id != mr13.mshr_id,
            "width-separate miss has own entry".into(),
        );
        answer_mem(&ctx, &h, mr13.mshr_id, line_data(0x9000), false).await;
        wait_resp(&ctx, &h, 13).await;
        model.install(0x1080, 0x9000, line_data(0x9000), None);
        answer_mem(&ctx, &h, mr14.mshr_id, line_data(0x9000), false).await;
        wait_resp(&ctx, &h, 14).await;
        model.install(0x1090, 0x9010, line_data(0x9000), None);
        h.shared.op("coalesce_width_separate");
        h.shared.op("fill_resident_guard");

        // Memory error answers every waiter, installs nothing.
        let r17 = req(17, 0x10c0, 32);
        expect_itlb(&ctx, &h, &r17);
        expect_mem(&ctx, &h, 0xa000, 0);
        present1(&ctx, &h, r17).await;
        expect_fault(&ctx, &h, 17, ICACHE_FAULT_INSTR_ACCESS, 0x10c0, 0, 0);
        answer_itlb(&ctx, &h, 0, itlb_resp(17, 0xa000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 7).await;
        let (_, mr17) = last_mem(&h);
        let r18 = req(18, 0x10e0, 32);
        expect_itlb(&ctx, &h, &r18);
        present1(&ctx, &h, r18).await;
        expect_fault(&ctx, &h, 18, ICACHE_FAULT_INSTR_ACCESS, 0x10e0, 0, 0);
        answer_itlb(&ctx, &h, 0, itlb_resp(18, 0xa020, ITLB_PERM_FULL, 0, 0)).await;
        wait_cycles(&ctx, 2).await;
        answer_mem(&ctx, &h, mr17.mshr_id, Bits::<512>::ZERO, true).await;
        wait_resp(&ctx, &h, 17).await;
        wait_resp(&ctx, &h, 18).await;
        h.shared.op("mem_error");
        // Refetch misses again (error installed no line).
        let r19 = req(19, 0x10c0, 32);
        expect_itlb(&ctx, &h, &r19);
        expect_mem(&ctx, &h, 0xa000, 0);
        present1(&ctx, &h, r19).await;
        expect_data(&ctx, &h, 19, 0x10c0, 32, line_data(0xa000), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(19, 0xa000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 8).await;
        let (_, mr19) = last_mem(&h);
        answer_mem(&ctx, &h, mr19.mshr_id, line_data(0xa000), false).await;
        wait_resp(&ctx, &h, 19).await;
        model.install(0x10c0, 0xa000, line_data(0xa000), None);

        // Reserved txn_id is never accepted (spec 3.1): no
        // translation, no response.
        let itlb_before = itlb_count(&h);
        let resp_before = resp_count(&h);
        let acc = present1(&ctx, &h, req(FLUSH_TXN_ID, 0x1000, 32)).await;
        check(
            &ctx,
            acc == 0,
            format!("reserved txn accepted {acc}, want 0"),
        );
        wait_cycles(&ctx, 3).await;
        check(
            &ctx,
            itlb_count(&h) == itlb_before && resp_count(&h) == resp_before,
            "reserved txn starts no translation and gets no response".into(),
        );
        h.shared.op("reserved_txn_refused");

        // Full VM context copied to the translation request (3.1/3.4).
        let mut r21 = req_ctx(21, 0x1000, 32, 2, 0x1234);
        r21.cur_priv = 1;
        r21.mxr = true;
        r21.sum = true;
        r21.v = true;
        r21.force_virt = true;
        r21.vsatp = 0x5678;
        r21.hgatp = 0x9abc;
        r21.hade_m = true;
        r21.hade_h = true;
        expect_itlb(&ctx, &h, &r21);
        present1(&ctx, &h, r21).await;
        expect_data(&ctx, &h, 21, 0x1000, 32, line_data(0x6000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(21, 0x6000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 21).await;
        h.shared.op("context_latched");

        // Late translation parks, then re-looks-up fresh (spec 4.3).
        let r22 = req(22, 0x1000, 32);
        expect_itlb(&ctx, &h, &r22);
        present1(&ctx, &h, r22).await;
        wait_cycles(&ctx, 4).await;
        check(
            &ctx,
            resp_for(&h, 22).is_none(),
            "parked request not answered before translation".into(),
        );
        expect_data(&ctx, &h, 22, 0x1000, 32, line_data(0x6000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(22, 0x6000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 22).await;
        h.shared.op("late_translation");
    })
}

// ---------------------------------------------------------------- directed: dual form
fn dual_directed(ctx: Ctx, h: Handles<Dual>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        fetch_auto(&ctx, &h, &mut model, req(1, 0x1000, 32)).await;
        fetch_auto(&ctx, &h, &mut model, req(2, 0x2000, 32)).await;
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;

        // Dual hit, different banks/pages: two translations, two
        // resolutions, two responses in one cycle (spec 3.1/3.4/4.1/5).
        let (r3, r4) = (req(3, 0x1000, 32), req(4, 0x2020, 32));
        expect_itlb(&ctx, &h, &r3);
        expect_itlb(&ctx, &h, &r4);
        let itlb_before = itlb_count(&h);
        check(
            &ctx,
            present(&ctx, &h, lanes2(r3, r4)).await == 2,
            "dual pair accepted 2".into(),
        );
        wait_itlb_count(&ctx, &h, itlb_before + 2).await;
        {
            let log = h.shared.itlb_log.borrow();
            let a = log[itlb_before];
            let b = log[itlb_before + 1];
            check(
                &ctx,
                a.0 == b.0 && a.1 == 0 && b.1 == 1,
                "dual itlb issue same cycle lane order".into(),
            );
        }
        expect_data(&ctx, &h, 3, 0x1000, 32, line_data(0x1000), "hit");
        expect_data(&ctx, &h, 4, 0x2020, 32, line_data(0x2000), "hit");
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(3, 0x1000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(4, 0x2020, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        let (c3, _) = wait_resp(&ctx, &h, 3).await.expect("txn3");
        let (c4, _) = wait_resp(&ctx, &h, 4).await.expect("txn4");
        let ans = h
            .shared
            .itlb_resp_log
            .borrow()
            .last()
            .map(|(c, _, _)| *c)
            .unwrap_or(0);
        check(
            &ctx,
            c3 == c4 && c3 == ans,
            format!("dual hit resp cycles {c3} {c4} answer {ans}"),
        );
        model.hit_touch(0x1000, 0x1000);
        model.hit_touch(0x2020, 0x2020);
        h.shared.op("dual_hit");
        h.shared.op("dual_translation");

        // Bank conflict: older lane wins, younger unaccepted and
        // retained by Fetch, counter increments (spec 3.1/4.8).
        let (r5, r6) = (req(5, 0x1000, 32), req(6, 0x1080, 32));
        check(
            &ctx,
            bank_of(&h.cfg, 0x1000) == bank_of(&h.cfg, 0x1080),
            "bank conflict setup".into(),
        );
        expect_itlb(&ctx, &h, &r5);
        let acc = present(&ctx, &h, lanes2(r5, r6)).await;
        check(
            &ctx,
            acc == 1,
            format!("bank conflict accepted {acc}, want 1 (prefix)"),
        );
        check(
            &ctx,
            h.dut.borrow().state_bank_conflict_count == 1,
            "bank conflict counter".into(),
        );
        expect_data(&ctx, &h, 5, 0x1000, 32, line_data(0x1000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(5, 0x1000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 5).await;
        // Re-present younger: no duplication, resolves as a miss.
        expect_itlb(&ctx, &h, &r6);
        expect_mem(&ctx, &h, 0x1080, 0);
        check(
            &ctx,
            present1(&ctx, &h, r6).await == 1,
            "younger re-presented accepted".into(),
        );
        expect_data(&ctx, &h, 6, 0x1080, 32, line_data(0x1080), "miss");
        answer_itlb(&ctx, &h, 0, itlb_resp(6, 0x1080, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 3).await;
        let (_, mr) = last_mem(&h);
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x1080), false).await;
        wait_resp(&ctx, &h, 6).await;
        model.install(0x1080, 0x1080, line_data(0x1080), None);
        h.shared.op("bank_conflict");

        // Same-page same-context pair shares one translation; the
        // shared response serves both, younger coalesces (3.4/4.4).
        let (r7, r8) = (req(7, 0x3000, 32), req(8, 0x3020, 32));
        expect_itlb(&ctx, &h, &r7);
        expect_mem(&ctx, &h, 0x3000, 0);
        let itlb_before = itlb_count(&h);
        check(
            &ctx,
            present(&ctx, &h, lanes2(r7, r8)).await == 2,
            "shared pair accepted".into(),
        );
        wait_cycles(&ctx, 2).await;
        check(
            &ctx,
            itlb_count(&h) == itlb_before + 1,
            "same-page pair shares one translation".into(),
        );
        expect_data(&ctx, &h, 7, 0x3000, 32, line_data(0x3000), "miss");
        expect_data(&ctx, &h, 8, 0x3020, 32, line_data(0x3000), "coalesce");
        answer_itlb(&ctx, &h, 0, itlb_resp(7, 0x3000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 4).await;
        let (_, mr) = last_mem(&h);
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x3000), false).await;
        wait_resp(&ctx, &h, 7).await;
        wait_resp(&ctx, &h, 8).await;
        model.install(0x3000, 0x3000, line_data(0x3000), None);
        let rf63 = req(63, 0x2020, 32);
        expect_itlb(&ctx, &h, &rf63);
        present1(&ctx, &h, rf63).await;
        expect_fault(&ctx, &h, 63, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x2020, 0, 0);
        answer_itlb(
            &ctx,
            &h,
            0,
            itlb_resp(63, 0x2020, 0, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x2020),
        )
        .await;
        wait_resp(&ctx, &h, 63).await;
        h.shared.op("shared_translation");
        h.shared.op("dual_same_line_coalesce");

        // Same page, different context: two translations.
        let (r9, r10) = (
            req_ctx(9, 0x1000, 32, 0, 0x111),
            req_ctx(10, 0x1020, 32, 0, 0x222),
        );
        expect_itlb(&ctx, &h, &r9);
        expect_itlb(&ctx, &h, &r10);
        let itlb_before = itlb_count(&h);
        present(&ctx, &h, lanes2(r9, r10)).await;
        wait_itlb_count(&ctx, &h, itlb_before + 2).await;
        expect_data(&ctx, &h, 9, 0x1000, 32, line_data(0x1000), "hit");
        expect_data(&ctx, &h, 10, 0x1020, 32, line_data(0x1000), "hit");
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(9, 0x1000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(10, 0x1020, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        wait_resp(&ctx, &h, 9).await;
        wait_resp(&ctx, &h, 10).await;

        // Dual miss, different lines: one allocation, older first;
        // younger parks and retries next cycle (spec 4.1/4.3).
        let (r11, r12) = (req(11, 0x4000, 32), req(12, 0x5020, 32));
        expect_itlb(&ctx, &h, &r11);
        expect_itlb(&ctx, &h, &r12);
        expect_mem(&ctx, &h, 0x4000, 0);
        expect_mem(&ctx, &h, 0x5000, 0);
        present(&ctx, &h, lanes2(r11, r12)).await;
        expect_data(&ctx, &h, 11, 0x4000, 32, line_data(0x4000), "miss");
        expect_data(&ctx, &h, 12, 0x5020, 32, line_data(0x5000), "parked");
        let mem_before = h.shared.mem_log.borrow().len();
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(11, 0x4000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(12, 0x5020, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        wait_mem_count(&ctx, &h, mem_before + 2).await;
        let (mc11, mr11) = h.shared.mem_log.borrow()[mem_before];
        check(
            &ctx,
            mr11.paddr == 0x4000,
            "older miss allocates first".into(),
        );
        let (mc12, mr12) = h.shared.mem_log.borrow()[mem_before + 1];
        check(
            &ctx,
            mr12.paddr == 0x5000 && mc12 > mc11,
            "younger parked miss retries and allocates".into(),
        );
        // A later request coalesces onto the parked younger entry.
        let rc60 = req(60, 0x5000, 32);
        expect_itlb(&ctx, &h, &rc60);
        present1(&ctx, &h, rc60).await;
        expect_data(&ctx, &h, 60, 0x5000, 32, line_data(0x5000), "coalesce");
        answer_itlb(&ctx, &h, 0, itlb_resp(60, 0x5000, ITLB_PERM_FULL, 0, 0)).await;
        // Reversed memory replies: younger fill answers first.
        answer_mem(&ctx, &h, mr12.mshr_id, line_data(0x5000), false).await;
        wait_resp(&ctx, &h, 12).await;
        wait_resp(&ctx, &h, 60).await;
        check(
            &ctx,
            resp_for(&h, 11).is_none(),
            "older waiter not answered by younger fill".into(),
        );
        let rh64 = req(64, 0x5000, 32);
        expect_itlb(&ctx, &h, &rh64);
        present1(&ctx, &h, rh64).await;
        expect_data(&ctx, &h, 64, 0x5000, 32, line_data(0x5000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(64, 0x5000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 64).await;
        answer_mem(&ctx, &h, mr11.mshr_id, line_data(0x4000), false).await;
        wait_resp(&ctx, &h, 11).await;
        model.install(0x4000, 0x4000, line_data(0x4000), None);
        model.install(0x5020, 0x5000, line_data(0x5000), None);
        h.shared.op("dual_miss_park");
        h.shared.op("parked_retry_alloc");

        // Reversed translation replies across cycles: younger
        // resolves/allocates first, older follows (out-of-order
        // responses, spec 0/3.4).
        let (r13, r14) = (req(13, 0x6000, 32), req(14, 0x7020, 32));
        expect_itlb(&ctx, &h, &r13);
        expect_itlb(&ctx, &h, &r14);
        expect_mem(&ctx, &h, 0x7000, 0);
        expect_mem(&ctx, &h, 0x6000, 0);
        present(&ctx, &h, lanes2(r13, r14)).await;
        expect_data(&ctx, &h, 13, 0x6000, 32, line_data(0x6000), "miss");
        expect_data(&ctx, &h, 14, 0x7020, 32, line_data(0x7000), "miss");
        answer_itlb(&ctx, &h, 1, itlb_resp(14, 0x7020, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 7).await;
        let (_, mr14) = last_mem(&h);
        check(
            &ctx,
            mr14.paddr == 0x7000,
            "reversed reply allocates younger first".into(),
        );
        answer_itlb(&ctx, &h, 0, itlb_resp(13, 0x6000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, 8).await;
        let (_, mr13) = last_mem(&h);
        answer_mem(&ctx, &h, mr13.mshr_id, line_data(0x6000), false).await;
        wait_resp(&ctx, &h, 13).await;
        answer_mem(&ctx, &h, mr14.mshr_id, line_data(0x7000), false).await;
        wait_resp(&ctx, &h, 14).await;
        model.install(0x6000, 0x6000, line_data(0x6000), None);
        model.install(0x7020, 0x7000, line_data(0x7000), None);
        h.shared.op("reversed_translation");

        // Same-cycle reversed lane assignment: lane 0 carries the
        // younger txn, lane 1 the older; older still allocates
        // first (age order, spec 4.1).
        let (r15, r16) = (req(15, 0x8000, 32), req(16, 0x9020, 32));
        expect_itlb(&ctx, &h, &r15);
        expect_itlb(&ctx, &h, &r16);
        expect_mem(&ctx, &h, 0x8000, 0);
        expect_mem(&ctx, &h, 0x9000, 0);
        present(&ctx, &h, lanes2(r15, r16)).await;
        expect_data(&ctx, &h, 15, 0x8000, 32, line_data(0x8000), "miss");
        expect_data(&ctx, &h, 16, 0x9020, 32, line_data(0x9000), "parked");
        let mem_before = h.shared.mem_log.borrow().len();
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(16, 0x9020, ITLB_PERM_FULL, 0, 0),
            itlb_resp(15, 0x8000, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        wait_mem_count(&ctx, &h, mem_before + 2).await;
        let (_, mr15) = h.shared.mem_log.borrow()[mem_before];
        check(
            &ctx,
            mr15.paddr == 0x8000,
            "older allocates first under reversed lanes".into(),
        );
        let (_, mr16) = h.shared.mem_log.borrow()[mem_before + 1];
        answer_mem(&ctx, &h, mr15.mshr_id, line_data(0x8000), false).await;
        wait_resp(&ctx, &h, 15).await;
        answer_mem(&ctx, &h, mr16.mshr_id, line_data(0x9000), false).await;
        wait_resp(&ctx, &h, 16).await;
        model.install(0x8000, 0x8000, line_data(0x8000), None);
        model.install(0x9020, 0x9000, line_data(0x9000), None);

        // Dual fault mix: hit + translation fault same cycle.
        let (r17, r18) = (req(17, 0x9000, 32), req(18, 0x2020, 32));
        expect_itlb(&ctx, &h, &r17);
        expect_itlb(&ctx, &h, &r18);
        present(&ctx, &h, lanes2(r17, r18)).await;
        expect_data(&ctx, &h, 17, 0x9000, 32, line_data(0x9000), "hit");
        expect_fault(&ctx, &h, 18, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x2020, 0, 0);
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(17, 0x9000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(18, 0, 0, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x2020),
        )
        .await;
        wait_resp(&ctx, &h, 17).await;
        wait_resp(&ctx, &h, 18).await;

        // Shared translation fault serves both lanes. Fault address
        // per lane is the lane's own vaddr in the DUT; spec 3.2
        // pass-through wording is mapped partial in the record.
        let (r19, r20) = (req(19, 0x8000, 32), req(20, 0x8020, 32));
        expect_itlb(&ctx, &h, &r19);
        present(&ctx, &h, lanes2(r19, r20)).await;
        expect_fault(&ctx, &h, 19, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x8000, 0, 0);
        expect_fault(&ctx, &h, 20, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x8020, 0, 0);
        answer_itlb(
            &ctx,
            &h,
            0,
            itlb_resp(19, 0, 0, ICACHE_FAULT_INSTR_PAGE_FAULT, 0x8000),
        )
        .await;
        wait_resp(&ctx, &h, 19).await;
        wait_resp(&ctx, &h, 20).await;

        // Shared permission fault serves both lanes.
        let (r21, r22) = (req(21, 0x8000, 32), req(22, 0x8020, 32));
        expect_itlb(&ctx, &h, &r21);
        present(&ctx, &h, lanes2(r21, r22)).await;
        expect_fault(&ctx, &h, 21, ICACHE_FAULT_INSTR_ACCESS, 0x8000, 0, 0);
        expect_fault(&ctx, &h, 22, ICACHE_FAULT_INSTR_ACCESS, 0x8020, 0, 0);
        answer_itlb(&ctx, &h, 0, itlb_resp(21, 0x8000, ITLB_PERM_R, 0, 0)).await;
        wait_resp(&ctx, &h, 21).await;
        wait_resp(&ctx, &h, 22).await;
        // Fault response followed by a parked miss response.
        let (r61, r62) = (req(61, 0xd000, 32), req(62, 0xe020, 32));
        expect_itlb(&ctx, &h, &r61);
        expect_itlb(&ctx, &h, &r62);
        expect_mem(&ctx, &h, 0xd000, 0);
        expect_mem(&ctx, &h, 0xe000, 0);
        present(&ctx, &h, lanes2(r61, r62)).await;
        expect_data(&ctx, &h, 61, 0xd000, 32, line_data(0xd000), "miss");
        expect_data(&ctx, &h, 62, 0xe020, 32, line_data(0xe000), "parked");
        let mem_before = mem_count(&h);
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(61, 0xd000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(62, 0xe020, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        wait_mem_count(&ctx, &h, mem_before + 2).await;
        let mrs: Vec<ICacheMemReq> = h.shared.mem_log.borrow()[mem_before..]
            .iter()
            .map(|(_, r)| *r)
            .collect();
        for mr in mrs.iter().rev() {
            answer_mem(&ctx, &h, mr.mshr_id, line_data(mr.paddr), false).await;
        }
        wait_resp(&ctx, &h, 62).await;
        wait_resp(&ctx, &h, 61).await;

        // Same-set dual hit replacement merge, older first (4.6):
        // A=0x1000 way0, B=0x1100 way1 (set 0); pair hit A lo +
        // B hi merges away-from-A then away-from-B, so the next
        // fill into set 0 evicts A, not B.
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_ALL, 0, 0),
            &[],
        )
        .await;
        fetch_auto(&ctx, &h, &mut model, req(29, 0x1000, 32)).await;
        fetch_auto(&ctx, &h, &mut model, req(23, 0x1100, 32)).await;
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;
        let (r24, r25) = (req(24, 0x1000, 32), req(25, 0x1120, 32));
        expect_itlb(&ctx, &h, &r24); // same page/context: shared
        present(&ctx, &h, lanes2(r24, r25)).await;
        expect_data(&ctx, &h, 24, 0x1000, 32, line_data(0x1000), "hit");
        expect_data(&ctx, &h, 25, 0x1120, 32, line_data(0x1100), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(24, 0x1000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 24).await;
        wait_resp(&ctx, &h, 25).await;
        model.hit_touch(0x1000, 0x1000);
        model.hit_touch(0x1120, 0x1120);
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        let out26 = fetch_auto(&ctx, &h, &mut model, req(26, 0x1200, 32)).await;
        check(&ctx, out26 == "miss", "set0 third line misses".into());
        let out27 = fetch_auto(&ctx, &h, &mut model, req(27, 0x1120, 32)).await;
        check(
            &ctx,
            out27 == "hit",
            format!("replacement merge: B survives, got {out27}"),
        );
        let out28 = fetch_auto(&ctx, &h, &mut model, req(28, 0x1000, 32)).await;
        check(
            &ctx,
            out28 == "miss",
            format!("replacement merge: A evicted, got {out28}"),
        );
        h.shared.op("replacement_merge");
        h.shared.op("evict_plru");

        // Parked priority (spec 4.3): a parked translated entry
        // allocates before a newer pair resolves.
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;
        let (ra, rb) = (req(30, 0x9000, 32), req(31, 0xa020, 32));
        let (rc, rd) = (req(32, 0xb020, 32), req(33, 0xc000, 32));
        let re = req(34, 0x1000, 32);
        for r in [&ra, &rb, &rc, &rd, &re] {
            expect_itlb(&ctx, &h, r);
        }
        for pa in [0x9000u64, 0xa000, 0xb000, 0xc000] {
            expect_mem(&ctx, &h, pa, 0);
        }
        present(&ctx, &h, lanes2(ra, rb)).await;
        present(&ctx, &h, lanes2(rc, rd)).await;
        present1(&ctx, &h, re).await;
        expect_data(&ctx, &h, 30, 0x9000, 32, line_data(0x9000), "miss");
        expect_data(&ctx, &h, 31, 0xa020, 32, line_data(0xa000), "parked");
        expect_data(&ctx, &h, 32, 0xb020, 32, line_data(0xb000), "parked");
        expect_data(&ctx, &h, 33, 0xc000, 32, line_data(0xc000), "parked");
        expect_data(&ctx, &h, 34, 0x1000, 32, line_data(0x1000), "hit");
        let mem_before = mem_count(&h);
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(30, 0x9000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(31, 0xa020, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        wait_mem_count(&ctx, &h, mem_before + 1).await;
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(32, 0xb020, ITLB_PERM_FULL, 0, 0),
            itlb_resp(33, 0xc000, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        wait_mem_count(&ctx, &h, mem_before + 2).await;
        answer_itlb(&ctx, &h, 0, itlb_resp(34, 0x1000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 34).await;
        wait_mem_count(&ctx, &h, mem_before + 4).await;
        // Fill all four misses in mem-req order.
        let mrs: Vec<ICacheMemReq> = h.shared.mem_log.borrow()[mem_before..]
            .iter()
            .map(|(_, r)| *r)
            .collect();
        for mr in mrs {
            answer_mem(&ctx, &h, mr.mshr_id, line_data(mr.paddr), false).await;
        }
        for txn in [30u16, 31, 32, 33] {
            wait_resp(&ctx, &h, txn).await;
        }

        // TWB capacity 8 in the dual form (spec 2/4.3/4.8): eight
        // held translations fill the TWB; ready falls.
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_ALL, 0, 0),
            &[],
        )
        .await;
        let mut txn = 40u16;
        for i in 0..8u64 {
            fetch_auto(&ctx, &h, &mut model, req(txn, 0x1000 + i * 0x40, 32)).await;
            txn += 1;
        }
        {
            let mut peer = h.shared.peer.borrow_mut();
            for t in 50..58u16 {
                peer.hold_txns.insert(t);
            }
        }
        for i in 0..8u64 {
            let r = req(50 + i as u16, 0x1000 + i * 0x40, 32);
            expect_itlb(&ctx, &h, &r);
            expect_data(&ctx, &h, r.txn_id, r.vaddr, 32, line_data(r.vaddr), "hit");
            check(
                &ctx,
                present1(&ctx, &h, r).await == 1,
                format!("TWB slot {} accepted", i),
            );
        }
        wait_cycles(&ctx, 2).await;
        check(&ctx, h.twb_free.call(()) == 0, "dual TWB full at 8".into());
        check(
            &ctx,
            !h.fetch_caller.rdy(),
            "fetch ready falls at full TWB (spec 4.8)".into(),
        );
        h.shared.peer.borrow_mut().hold_txns.clear();
        for t in 50..58u16 {
            wait_resp(&ctx, &h, t).await;
        }
        h.shared.op("twb_full_backpressure");
        check(
            &ctx,
            h.cfg.twb == 8
                && h.cfg.ring == 40
                && h.cfg.banks == 4
                && h.cfg.mshrs == 4
                && h.cfg.waiters == 8,
            "dual sizing TWB8 ring40 banks4".into(),
        );
    })
}

// ---------------------------------------------------------------- directed: flush / epoch
fn flush_epoch<Dut: 'static>(ctx: Ctx, h: Handles<Dut>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        let mut txn = 1u16;
        for va in [0x1000u64, 0x1040, 0x1080, 0x10c0] {
            fetch_auto(&ctx, &h, &mut model, req(txn, va, 32)).await;
            txn += 1;
        }
        // Form 0: invalidate every line (spec 4.7).
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_ALL, 0, 0),
            &[],
        )
        .await;
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x1000, 32)).await;
        txn += 1;
        check(
            &ctx,
            out == "miss",
            "flush all invalidates resident line".into(),
        );
        h.shared.op("flush_all");
        for va in [0x1040u64, 0x1080, 0x10c0] {
            fetch_auto(&ctx, &h, &mut model, req(txn, va, 32)).await;
            txn += 1;
        }
        // Form 1: invalidate by VA, tag must match in the set.
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_BY_VA, 0x1040, 0),
            &[(0x1040, Some(0x1040))],
        )
        .await;
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x1040, 32)).await;
        txn += 1;
        check(
            &ctx,
            out == "miss",
            "flush by VA invalidates named line".into(),
        );
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x1080, 32)).await;
        txn += 1;
        check(&ctx, out == "hit", "flush by VA leaves other lines".into());
        h.shared.op("flush_va");
        // Form 1 translation fault: ack, no invalidation.
        {
            let mut e = map_exact(0x2000, 0);
            e.fault = ICACHE_FAULT_INSTR_PAGE_FAULT;
            e.perm = 0;
            h.shared.peer.borrow_mut().map.push(e);
        }
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_BY_VA, 0x2000, 0),
            &[(0x2000, None)],
        )
        .await;
        h.shared.peer.borrow_mut().map.retain(|e| e.vaddr != 0x2000);
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x1080, 32)).await;
        txn += 1;
        check(
            &ctx,
            out == "hit",
            "flush VA fault invalidates nothing".into(),
        );
        h.shared.op("flush_va_fault");

        // Form 2: exactly the intersecting lines invalidate.
        for va in [0x2100u64, 0x2140, 0x2180, 0x21c0, 0x2200] {
            fetch_auto(&ctx, &h, &mut model, req(txn, va, 32)).await;
            txn += 1;
        }
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_BY_RANGE, 0x2140, 0x21c0),
            &[(0x2000, Some(0x2000))],
        )
        .await;
        for (va, want) in [
            (0x2140u64, "miss"),
            (0x2180, "miss"),
            (0x2100, "hit"),
            (0x21c0, "hit"),
        ] {
            let out = fetch_auto(&ctx, &h, &mut model, req(txn, va, 32)).await;
            txn += 1;
            check(
                &ctx,
                out == want,
                format!("range flush va {va:#x} outcome {out} want {want}"),
            );
        }
        h.shared.op("flush_range");

        // Form 2 fault page skipped, later page still invalidates.
        for va in [0x3100u64, 0x4100] {
            fetch_auto(&ctx, &h, &mut model, req(txn, va, 32)).await;
            txn += 1;
        }
        {
            let mut e = map_page(0x3000, 0);
            e.fault = ICACHE_FAULT_INSTR_PAGE_FAULT;
            e.perm = 0;
            h.shared.peer.borrow_mut().map.push(e);
        }
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_BY_RANGE, 0x3100, 0x4200),
            &[(0x3000, None), (0x4000, Some(0x4000))],
        )
        .await;
        h.shared.peer.borrow_mut().map.retain(|e| e.vaddr != 0x3000);
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x3100, 32)).await;
        txn += 1;
        check(&ctx, out == "hit", "range fault page line survives".into());
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x4100, 32)).await;
        txn += 1;
        check(&ctx, out == "miss", "range later page invalidates".into());
        h.shared.op("flush_range_fault_page");

        // Empty range is a no-op invalidation, still acks.
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_BY_RANGE, 0x5000, 0x5000),
            &[],
        )
        .await;
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x3100, 32)).await;
        txn += 1;
        check(&ctx, out == "hit", "empty range invalidates nothing".into());
        h.shared.op("flush_empty_range");

        // Form 0 with fence: ack waits fence completion (4.7).
        let fence = MMUFence {
            form: MMU_FENCE_SFENCE_VMA,
            scope: MMUFenceScope {
                addr: Some(0x5000),
                asid: Some(7),
                vmid: None,
            },
        };
        h.fence_sink.borrow_mut().delay = 6;
        let mut fr = flush_req(FLUSH_INVALIDATE_ALL, 0, 0);
        fr.fence_form = fence.form + 1;
        fr.fence_scope_addr = fence.scope.addr;
        fr.fence_scope_asid = fence.scope.asid;
        fr.fence_scope_vmid = fence.scope.vmid;
        expect_fence(&ctx, &h, fence);
        expect_ack(&ctx, &h);
        let acks = ack_count(&h);
        let fences = h.shared.fence_log.borrow().len();
        send_flush(&ctx, &h, fr).await;
        let sh = h.shared.clone();
        wait_until(&ctx, "fence issued", 100, || {
            sh.fence_log.borrow().len() > fences
        })
        .await;
        wait_cycles(&ctx, 3).await;
        check(
            &ctx,
            ack_count(&h) == acks,
            "ack waits for fence completion".into(),
        );
        wait_ack_count(&ctx, &h, acks + 1).await;
        model.invalidate_all();
        h.shared.op("flush_fence");

        // Form 1 carries no fence (spec 4.7). A fence form on a
        // by-VA or range flush asserts at intake; the directed
        // should-panic tests in icache_v2 cover that leg.
        fetch_auto(&ctx, &h, &mut model, req(txn, 0x1000, 32)).await;
        txn += 1;
        let fences = h.shared.fence_log.borrow().len();
        let fr = flush_req(FLUSH_INVALIDATE_BY_VA, 0x1000, 0);
        check(&ctx, fr.fence_form == 0, "form 1 fence form is none".into());
        flush_auto(&ctx, &h, &mut model, fr, &[(0x1000, Some(0x1000))]).await;
        check(
            &ctx,
            h.shared.fence_log.borrow().len() == fences,
            "form 1 issues no fence".into(),
        );
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x1000, 32)).await;
        check(
            &ctx,
            out == "miss",
            "form 1 invalidates by VA".into(),
        );

        // Epoch stale fill: answers waiters with pre-fence bytes,
        // installs nothing; ack waits miss-entry drain; fetch
        // acceptance blocked during flush ownership (4.7/4.8).
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;
        let r = req(100, 0x6000, 32);
        expect_itlb(&ctx, &h, &r);
        expect_mem(&ctx, &h, 0x6000, 0);
        present1(&ctx, &h, r).await;
        expect_data(&ctx, &h, 100, 0x6000, 32, line_data(0x6000), "miss");
        let mem_before = mem_count(&h);
        answer_itlb(&ctx, &h, 0, itlb_resp(100, 0x6000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, mem_before + 1).await;
        let (_, mr) = last_mem(&h);
        expect_ack(&ctx, &h);
        let acks = ack_count(&h);
        send_flush(&ctx, &h, flush_req(FLUSH_INVALIDATE_ALL, 0, 0)).await;
        wait_cycles(&ctx, 3).await;
        check(
            &ctx,
            ack_count(&h) == acks,
            "ack waits miss-entry drain".into(),
        );
        check(
            &ctx,
            !h.fetch_caller.rdy(),
            "no fetch acceptance during flush ownership".into(),
        );
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x6000), false).await;
        wait_resp(&ctx, &h, 100).await;
        wait_ack_count(&ctx, &h, acks + 1).await;
        model.invalidate_all();
        h.shared.op("epoch_stale_fill");
        // Refetch must miss: stale fill installed nothing, and no
        // coalescing onto the pre-flush entry.
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        let out = fetch_auto(&ctx, &h, &mut model, req(101, 0x6000, 32)).await;
        check(
            &ctx,
            out == "miss",
            "stale-epoch fill installs nothing".into(),
        );

        // Epoch void of an awaiting translation: stale answer is
        // void on arrival, request retranslates with latched
        // context after flush idle (spec 4.3).
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;
        let r = req_ctx(102, 0x7000, 32, 1, 0xabc);
        expect_itlb(&ctx, &h, &r);
        expect_itlb(&ctx, &h, &r); // retranslation, same latched context
        expect_mem(&ctx, &h, 0x7100, 1);
        present1(&ctx, &h, r).await;
        let itlb_before = itlb_count(&h);
        wait_itlb_count(&ctx, &h, itlb_before).await;
        expect_ack(&ctx, &h);
        let acks = ack_count(&h);
        send_flush(&ctx, &h, flush_req(FLUSH_INVALIDATE_ALL, 0, 0)).await;
        wait_ack_count(&ctx, &h, acks + 1).await;
        model.invalidate_all();
        expect_data(&ctx, &h, 102, 0x7000, 32, line_data(0x7100), "parked");
        answer_itlb(&ctx, &h, 0, itlb_resp(102, 0x7000, ITLB_PERM_FULL, 0, 0)).await;
        wait_itlb_count(&ctx, &h, itlb_before + 1).await;
        check(
            &ctx,
            resp_for(&h, 102).is_none(),
            "void translation does not resolve request".into(),
        );
        let mem_before = mem_count(&h);
        answer_itlb(&ctx, &h, 0, itlb_resp(102, 0x7100, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, mem_before + 1).await;
        let (_, mr) = last_mem(&h);
        check(
            &ctx,
            mr.paddr == 0x7100 && mr.tid == 1,
            "retranslation uses fresh PA, allocator tid".into(),
        );
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x7100), false).await;
        wait_resp(&ctx, &h, 102).await;
        model.install(0x7000, 0x7100, line_data(0x7100), None);
        h.shared.op("epoch_void_retranslate");
        h.shared.op("context_latched");

        // Epoch void of a parked translated entry (spec 4.3: held
        // translation void, retranslate after flush idle; parked
        // request never lost). Regression for the fix in this
        // verification: the entry previously stayed parked forever.
        if h.cfg.lanes == 2 {
            // Fill three miss entries first so the younger pair
            // member parks translated and cannot retry-allocate
            // before the flush is accepted.
            let mut mrs = Vec::new();
            for (txn, va) in [(105u16, 0x6000u64), (106, 0x7000), (107, 0x8000)] {
                let r = req(txn, va, 32);
                expect_itlb(&ctx, &h, &r);
                expect_mem(&ctx, &h, va, 0);
                present1(&ctx, &h, r).await;
                expect_data(&ctx, &h, txn, va, 32, line_data(va), "miss");
                let mem_before = mem_count(&h);
                answer_itlb(&ctx, &h, 0, itlb_resp(txn, va, ITLB_PERM_FULL, 0, 0)).await;
                wait_mem_count(&ctx, &h, mem_before + 1).await;
                mrs.push(last_mem(&h).1);
            }
            let (ra, rb) = (req(110, 0x9000, 32), req(111, 0xa020, 32));
            expect_itlb(&ctx, &h, &ra);
            expect_itlb(&ctx, &h, &rb);
            expect_itlb(&ctx, &h, &rb); // retranslation after epoch void
            expect_mem(&ctx, &h, 0x9000, 0);
            expect_mem(&ctx, &h, 0xa000, 0);
            present(&ctx, &h, lanes2(ra, rb)).await;
            expect_data(&ctx, &h, 110, 0x9000, 32, line_data(0x9000), "miss");
            expect_data(&ctx, &h, 111, 0xa020, 32, line_data(0xa000), "parked");
            let mem_before = mem_count(&h);
            answer_itlb_both(
                &ctx,
                &h,
                itlb_resp(110, 0x9000, ITLB_PERM_FULL, 0, 0),
                itlb_resp(111, 0xa020, ITLB_PERM_FULL, 0, 0),
            )
            .await;
            wait_mem_count(&ctx, &h, mem_before + 1).await;
            let (_, mra) = h.shared.mem_log.borrow()[mem_before];
            check(
                &ctx,
                mra.paddr == 0x9000,
                "older allocates last miss entry".into(),
            );
            wait_cycles(&ctx, 2).await;
            check(
                &ctx,
                mem_count(&h) == mem_before + 1,
                "younger parked translated, no allocation".into(),
            );
            expect_ack(&ctx, &h);
            let acks = ack_count(&h);
            let itlb_before = itlb_count(&h);
            send_flush(&ctx, &h, flush_req(FLUSH_INVALIDATE_ALL, 0, 0)).await;
            wait_cycles(&ctx, 2).await;
            for mr in mrs.iter().chain([&mra]) {
                answer_mem(&ctx, &h, mr.mshr_id, line_data(mr.paddr), false).await;
            }
            for t in [105u16, 106, 107, 110] {
                wait_resp(&ctx, &h, t).await;
            }
            wait_ack_count(&ctx, &h, acks + 1).await;
            // Parked entry must retranslate, not stay parked.
            wait_itlb_count(&ctx, &h, itlb_before + 1).await;
            let mem_before = mem_count(&h);
            answer_itlb(&ctx, &h, 0, itlb_resp(111, 0xa020, ITLB_PERM_FULL, 0, 0)).await;
            wait_mem_count(&ctx, &h, mem_before + 1).await;
            let (_, mrb) = last_mem(&h);
            answer_mem(&ctx, &h, mrb.mshr_id, line_data(0xa000), false).await;
            wait_resp(&ctx, &h, 111).await;
        } else {
            // Single form: fill all miss entries, park the fifth
            // translated request, flush, drain, retranslate.
            let vas = [0xb000u64, 0xb040, 0xb080, 0xb0c0, 0xb100];
            let mut mrs = Vec::new();
            // Present A..D (TWB full), resolve A (allocates, frees
            // a TWB slot), present E, then resolve B..E: B..D take
            // the remaining miss entries, E parks translated.
            for (i, va) in vas[..4].iter().enumerate() {
                let r = req(110 + i as u16, *va, 32);
                expect_itlb(&ctx, &h, &r);
                expect_mem(&ctx, &h, *va, 0);
                present1(&ctx, &h, r).await;
                expect_data(&ctx, &h, r.txn_id, *va, 32, line_data(*va), "miss");
            }
            let mem_before = mem_count(&h);
            answer_itlb(&ctx, &h, 0, itlb_resp(110, vas[0], ITLB_PERM_FULL, 0, 0)).await;
            wait_mem_count(&ctx, &h, mem_before + 1).await;
            mrs.push(last_mem(&h).1);
            let r = req(114, vas[4], 32);
            expect_itlb(&ctx, &h, &r);
            expect_itlb(&ctx, &h, &r); // retranslation
            expect_mem(&ctx, &h, vas[4], 0);
            present1(&ctx, &h, r).await;
            expect_data(&ctx, &h, 114, vas[4], 32, line_data(vas[4]), "parked");
            for i in 1..5usize {
                let mem_before = mem_count(&h);
                answer_itlb(
                    &ctx,
                    &h,
                    0,
                    itlb_resp(110 + i as u16, vas[i], ITLB_PERM_FULL, 0, 0),
                )
                .await;
                if i < 4 {
                    wait_mem_count(&ctx, &h, mem_before + 1).await;
                    mrs.push(last_mem(&h).1);
                }
            }
            wait_cycles(&ctx, 3).await;
            expect_ack(&ctx, &h);
            let acks = ack_count(&h);
            let itlb_before = itlb_count(&h);
            send_flush(&ctx, &h, flush_req(FLUSH_INVALIDATE_ALL, 0, 0)).await;
            wait_cycles(&ctx, 2).await;
            for mr in &mrs {
                answer_mem(&ctx, &h, mr.mshr_id, line_data(mr.paddr), false).await;
            }
            for i in 0..4u16 {
                wait_resp(&ctx, &h, 110 + i).await;
            }
            wait_ack_count(&ctx, &h, acks + 1).await;
            wait_itlb_count(&ctx, &h, itlb_before + 1).await;
            let mem_before = mem_count(&h);
            answer_itlb(&ctx, &h, 0, itlb_resp(114, 0xb100, ITLB_PERM_FULL, 0, 0)).await;
            wait_mem_count(&ctx, &h, mem_before + 1).await;
            let (_, mr) = last_mem(&h);
            answer_mem(&ctx, &h, mr.mshr_id, line_data(0xb100), false).await;
            wait_resp(&ctx, &h, 114).await;
        }
        model.invalidate_all();
        h.shared.op("epoch_parked_translated");

        // One flush waits in the port; ready falls while it waits
        // (spec 3.5). Second flush executes after the first ack.
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        h.fence_sink.borrow_mut().delay = 8;
        let mut fr = flush_req(FLUSH_INVALIDATE_ALL, 0, 0);
        fr.fence_form = fence.form + 1;
        fr.fence_scope_addr = fence.scope.addr;
        fr.fence_scope_asid = fence.scope.asid;
        fr.fence_scope_vmid = fence.scope.vmid;
        expect_fence(&ctx, &h, fence);
        expect_ack(&ctx, &h);
        expect_ack(&ctx, &h);
        let fr2 = flush_req(FLUSH_INVALIDATE_BY_VA, 0x1000, 0);
        expect_itlb_flush(&ctx, &h, &fr2, 0x1000);
        let acks = ack_count(&h);
        send_flush(&ctx, &h, fr).await;
        wait_cycles(&ctx, 2).await;
        send_flush(&ctx, &h, fr2).await;
        check(
            &ctx,
            !h.flush_caller.rdy(),
            "flush ready falls while one flush waits (spec 3.5)".into(),
        );
        wait_ack_count(&ctx, &h, acks + 2).await;
        model.invalidate_all();
    })
}

// ---------------------------------------------------------------- directed: backpressure / ring
fn backpressure<Dut: 'static>(ctx: Ctx, h: Handles<Dut>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        // TWB-full backpressure, single form (dual form TWB=8 is
        // covered in dual_directed).
        if h.cfg.lanes == 1 {
            h.shared.peer.borrow_mut().mode = PeerMode::Auto;
            for i in 0..4u64 {
                fetch_auto(
                    &ctx,
                    &h,
                    &mut model,
                    req(1 + i as u16, 0x1000 + i * 0x40, 32),
                )
                .await;
            }
            {
                let mut peer = h.shared.peer.borrow_mut();
                for t in 10..14u16 {
                    peer.hold_txns.insert(t);
                }
            }
            for i in 0..4u64 {
                let r = req(10 + i as u16, 0x1000 + i * 0x40, 32);
                expect_itlb(&ctx, &h, &r);
                expect_data(&ctx, &h, r.txn_id, r.vaddr, 32, line_data(r.vaddr), "hit");
                present1(&ctx, &h, r).await;
            }
            wait_cycles(&ctx, 2).await;
            check(
                &ctx,
                h.twb_free.call(()) == 0,
                "single TWB full at 4".into(),
            );
            check(
                &ctx,
                !h.fetch_caller.rdy(),
                "fetch ready falls at full TWB".into(),
            );
            h.shared.peer.borrow_mut().hold_txns.clear();
            for t in 10..14u16 {
                wait_resp(&ctx, &h, t).await;
            }
            h.shared.op("twb_full_backpressure");
            flush_auto(
                &ctx,
                &h,
                &mut model,
                flush_req(FLUSH_INVALIDATE_ALL, 0, 0),
                &[],
            )
            .await;
        }

        // Full miss entries deassert ready (spec 4.8); a held
        // presentation accepts after a fill frees an entry.
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;
        let mut mrs = Vec::new();
        for i in 0..4u64 {
            let va = 0x1000 + i * 0x40;
            let r = req(20 + i as u16, va, 32);
            expect_itlb(&ctx, &h, &r);
            expect_mem(&ctx, &h, va, 0);
            present1(&ctx, &h, r).await;
            expect_data(&ctx, &h, r.txn_id, va, 32, line_data(va), "miss");
            let mem_before = mem_count(&h);
            answer_itlb(&ctx, &h, 0, itlb_resp(r.txn_id, va, ITLB_PERM_FULL, 0, 0)).await;
            wait_mem_count(&ctx, &h, mem_before + 1).await;
            mrs.push(last_mem(&h).1);
        }
        wait_cycles(&ctx, 1).await;
        check(
            &ctx,
            !h.fetch_caller.rdy(),
            "fetch ready falls at full miss entries".into(),
        );
        let held = req(24, 0x1020, 32);
        expect_itlb(&ctx, &h, &held);
        expect_data(&ctx, &h, 24, 0x1020, 32, line_data(0x1000), "hit");
        let (done, acc) = present_async(&ctx, &h, FetchReqLanes::single(held));
        wait_cycles(&ctx, 3).await;
        check(
            &ctx,
            !done.get(),
            "held presentation not accepted while miss entries full".into(),
        );
        answer_mem(&ctx, &h, mrs[0].mshr_id, line_data(0x1000), false).await;
        wait_resp(&ctx, &h, 20).await;
        model.install(0x1000, 0x1000, line_data(0x1000), None);
        wait_until(&ctx, "held presentation accepted after fill", 50, || {
            done.get()
        })
        .await;
        check(
            &ctx,
            acc.get() == 1,
            "held presentation accepted after entry frees".into(),
        );
        answer_itlb(&ctx, &h, 0, itlb_resp(24, 0x1020, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 24).await;
        for (i, mr) in mrs.iter().enumerate().skip(1) {
            answer_mem(&ctx, &h, mr.mshr_id, line_data(mr.paddr), false).await;
            wait_resp(&ctx, &h, 20 + i as u16).await;
            model.install(mr.paddr, mr.paddr, line_data(mr.paddr), None);
        }
        h.shared.op("mshr_full_backpressure");

        // Waiter-full: ninth request on one line parks, ready
        // falls, retry hits after the fill (spec 4.3/4.4/4.8).
        let r = req(30, 0x2000, 32);
        expect_itlb(&ctx, &h, &r);
        expect_mem(&ctx, &h, 0x2000, 0);
        present1(&ctx, &h, r).await;
        expect_data(&ctx, &h, 30, 0x2000, 32, line_data(0x2000), "miss");
        let mem_before = mem_count(&h);
        answer_itlb(&ctx, &h, 0, itlb_resp(30, 0x2000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, mem_before + 1).await;
        let (_, mr) = last_mem(&h);
        for i in 0..7u16 {
            let va = if i % 2 == 0 { 0x2020 } else { 0x2000 };
            let w = req(31 + i, va, 32);
            expect_itlb(&ctx, &h, &w);
            present1(&ctx, &h, w).await;
            expect_data(&ctx, &h, w.txn_id, va, 32, line_data(0x2000), "coalesce");
            answer_itlb(&ctx, &h, 0, itlb_resp(w.txn_id, va, ITLB_PERM_FULL, 0, 0)).await;
            wait_cycles(&ctx, 1).await;
        }
        // Full waiter list alone deasserts no ready level: an
        // unrelated hit proceeds before any coalesce attempt
        // parks (spec 4.8, F5).
        check(
            &ctx,
            h.fetch_caller.rdy(),
            "ready stays up at full waiter list".into(),
        );
        let unrelated = req(90, 0x1000, 32);
        expect_itlb(&ctx, &h, &unrelated);
        expect_data(
            &ctx,
            &h,
            90,
            0x1000,
            32,
            line_data(0x1000),
            "hit",
        );
        check(
            &ctx,
            present1(&ctx, &h, unrelated).await == 1,
            "unrelated request accepted at full waiter list".into(),
        );
        answer_itlb(&ctx, &h, 0, itlb_resp(90, 0x1000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 90).await;
        let ninth = req(38, 0x2000, 32);
        expect_itlb(&ctx, &h, &ninth);
        present1(&ctx, &h, ninth).await;
        expect_data(&ctx, &h, 38, 0x2000, 32, line_data(0x2000), "parked");
        answer_itlb(&ctx, &h, 0, itlb_resp(38, 0x2000, ITLB_PERM_FULL, 0, 0)).await;
        wait_cycles(&ctx, 3).await;
        check(
            &ctx,
            resp_for(&h, 38).is_none(),
            "waiter-full request parks, not lost".into(),
        );
        check(
            &ctx,
            !h.fetch_caller.rdy(),
            "fetch ready falls while waiter-full request parks".into(),
        );
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x2000), false).await;
        for t in 30..39u16 {
            wait_resp(&ctx, &h, t).await;
        }
        model.install(0x2000, 0x2000, line_data(0x2000), None);
        h.shared.op("waiter_full_park");
        let rh39 = req(39, 0x2000, 32);
        expect_itlb(&ctx, &h, &rh39);
        present1(&ctx, &h, rh39).await;
        expect_data(&ctx, &h, 39, 0x2000, 32, line_data(0x2000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(39, 0x2000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 39).await;

        // Memory-port backpressure: fetch waits for readiness, is
        // never dropped, issues exactly once (spec 4.4).
        h.mem_sink.borrow_mut().stall = true;
        let r = req(40, 0x3000, 32);
        expect_itlb(&ctx, &h, &r);
        expect_mem(&ctx, &h, 0x3000, 0);
        present1(&ctx, &h, r).await;
        expect_data(&ctx, &h, 40, 0x3000, 32, line_data(0x3000), "miss");
        let mem_before = mem_count(&h);
        answer_itlb(&ctx, &h, 0, itlb_resp(40, 0x3000, ITLB_PERM_FULL, 0, 0)).await;
        wait_cycles(&ctx, 4).await;
        check(
            &ctx,
            mem_count(&h) == mem_before,
            "mem fetch waits for memory readiness".into(),
        );
        h.mem_sink.borrow_mut().stall = false;
        wait_mem_count(&ctx, &h, mem_before + 1).await;
        wait_cycles(&ctx, 3).await;
        check(
            &ctx,
            mem_count(&h) == mem_before + 1,
            "mem fetch issues exactly once".into(),
        );
        let (_, mr) = last_mem(&h);
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x3000), false).await;
        wait_resp(&ctx, &h, 40).await;
        model.install(0x3000, 0x3000, line_data(0x3000), None);
        h.shared.op("mem_req_backpressure");

        // Translation-port backpressure: accepted request waits for
        // the neighbour port, then issues (spec 3.4). Dual form:
        // younger lane parks untranslated while lane 1 is stalled.
        if h.cfg.lanes == 2 {
            h.itlb_sink0.borrow_mut().stall = true;
            h.itlb_sink1.borrow_mut().stall = true;
            let (ra, rb) = (req(41, 0x2000, 32), req(42, 0x1060, 32));
            expect_itlb(&ctx, &h, &ra);
            expect_itlb(&ctx, &h, &rb);
            let itlb_before = itlb_count(&h);
            check(
                &ctx,
                present(&ctx, &h, lanes2(ra, rb)).await == 2,
                "pair accepted under itlb stall".into(),
            );
            wait_cycles(&ctx, 3).await;
            check(
                &ctx,
                itlb_count(&h) == itlb_before,
                "translations wait for neighbour ports".into(),
            );
            h.itlb_sink0.borrow_mut().stall = false;
            h.itlb_sink1.borrow_mut().stall = false;
            wait_itlb_count(&ctx, &h, itlb_before + 2).await;
            expect_data(&ctx, &h, 41, 0x2000, 32, line_data(0x2000), "hit");
            expect_data(&ctx, &h, 42, 0x1060, 32, line_data(0x1040), "hit");
            answer_itlb_both(
                &ctx,
                &h,
                itlb_resp(41, 0x2000, ITLB_PERM_FULL, 0, 0),
                itlb_resp(42, 0x1060, ITLB_PERM_FULL, 0, 0),
            )
            .await;
            wait_resp(&ctx, &h, 41).await;
            wait_resp(&ctx, &h, 42).await;
        } else {
            h.itlb_sink0.borrow_mut().stall = true;
            let r = req(41, 0x2000, 32);
            expect_itlb(&ctx, &h, &r);
            let itlb_before = itlb_count(&h);
            check(
                &ctx,
                present1(&ctx, &h, r).await == 1,
                "accepted under itlb stall".into(),
            );
            wait_cycles(&ctx, 3).await;
            check(
                &ctx,
                itlb_count(&h) == itlb_before,
                "translation waits for neighbour port".into(),
            );
            h.itlb_sink0.borrow_mut().stall = false;
            wait_itlb_count(&ctx, &h, itlb_before + 1).await;
            expect_data(&ctx, &h, 41, 0x2000, 32, line_data(0x2000), "hit");
            answer_itlb(&ctx, &h, 0, itlb_resp(41, 0x2000, ITLB_PERM_FULL, 0, 0)).await;
            wait_resp(&ctx, &h, 41).await;
        }
        h.shared.op("itlb_req_backpressure");

        // Response ring order under Fetch backpressure (spec 4.5):
        // generated responses queue in generation order; delivery
        // is up to LANES per cycle, ring head first.
        h.resp_sink.borrow_mut().stall = true;
        let resp_before = resp_count(&h);
        for i in 0..3u16 {
            let r = req(50 + i, 0x4000 + (i as u64) * 0x1000, 32);
            expect_itlb(&ctx, &h, &r);
            present1(&ctx, &h, r).await;
            expect_fault(
                &ctx,
                &h,
                r.txn_id,
                ICACHE_FAULT_INSTR_PAGE_FAULT,
                r.vaddr,
                0,
                0,
            );
            answer_itlb(
                &ctx,
                &h,
                0,
                itlb_resp(r.txn_id, 0, 0, ICACHE_FAULT_INSTR_PAGE_FAULT, r.vaddr),
            )
            .await;
            wait_cycles(&ctx, 2).await;
        }
        check(
            &ctx,
            resp_count(&h) == resp_before,
            "responses queue in ring while Fetch not ready".into(),
        );
        h.resp_sink.borrow_mut().stall = false;
        for t in 50..53u16 {
            wait_resp(&ctx, &h, t).await;
        }
        {
            let log = h.shared.resp_log.borrow();
            let tail: Vec<(u64, u16)> = log[resp_before..]
                .iter()
                .map(|(c, r)| (*c, r.txn_id))
                .collect();
            check(
                &ctx,
                tail.iter().map(|(_, t)| *t).collect::<Vec<_>>() == vec![50, 51, 52],
                format!("ring order preserved: {tail:?}"),
            );
            if h.cfg.lanes == 1 {
                check(
                    &ctx,
                    tail[1].0 == tail[0].0 + 1 && tail[2].0 == tail[1].0 + 1,
                    format!("single delivery one per cycle: {tail:?}"),
                );
            } else {
                check(
                    &ctx,
                    tail[1].0 == tail[0].0 && tail[2].0 == tail[0].0 + 1,
                    format!("dual delivery two then one: {tail:?}"),
                );
                h.shared.op("ring_dual_delivery");
            }
        }
        h.shared.op("ring_order_stall");

        // Fill answers precede a same-cycle resolution answer in
        // the ring (spec 4.5).
        let r = req(60, 0x8000, 32);
        expect_itlb(&ctx, &h, &r);
        expect_mem(&ctx, &h, 0x8000, 0);
        present1(&ctx, &h, r).await;
        expect_data(&ctx, &h, 60, 0x8000, 32, line_data(0x8000), "miss");
        let mem_before = mem_count(&h);
        answer_itlb(&ctx, &h, 0, itlb_resp(60, 0x8000, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, mem_before + 1).await;
        let (_, mr) = last_mem(&h);
        let hit = req(61, 0x2000, 32);
        expect_itlb(&ctx, &h, &hit);
        present1(&ctx, &h, hit).await;
        expect_data(&ctx, &h, 61, 0x2000, 32, line_data(0x2000), "hit");
        h.resp_sink.borrow_mut().stall = true;
        let resp_before = resp_count(&h);
        // Deliver mem fill + hit translation in the same cycle.
        let done = Rc::new(Cell::new(0usize));
        {
            let seqr = h.mem_resp_seqr.clone();
            let d = done.clone();
            let sctx = ctx.clone();
            ctx.spawn("fill_same_cycle", async move {
                let _g = sctx.raise_objection("fill_same_cycle");
                send_item(
                    &sctx,
                    &seqr,
                    ICacheMemResp {
                        valid: true,
                        data: line_data(0x8000),
                        mshr_id: mr.mshr_id,
                        error: false,
                    },
                )
                .await;
                d.set(d.get() + 1);
            });
            let seqr = h.itlb_resp_seqr.clone();
            let d = done.clone();
            let sctx = ctx.clone();
            ctx.spawn("hit_same_cycle", async move {
                let _g = sctx.raise_objection("hit_same_cycle");
                send_item(&sctx, &seqr, itlb_resp(61, 0x2000, ITLB_PERM_FULL, 0, 0)).await;
                d.set(d.get() + 1);
            });
        }
        wait_until(&ctx, "same-cycle fill+hit delivered", 50, || {
            done.get() == 2
        })
        .await;
        wait_cycles(&ctx, 2).await;
        check(
            &ctx,
            resp_count(&h) == resp_before,
            "both responses queued behind stall".into(),
        );
        h.resp_sink.borrow_mut().stall = false;
        wait_resp(&ctx, &h, 60).await;
        wait_resp(&ctx, &h, 61).await;
        {
            let log = h.shared.resp_log.borrow();
            let tail: Vec<u16> = log[resp_before..].iter().map(|(_, r)| r.txn_id).collect();
            check(
                &ctx,
                tail == vec![60, 61],
                format!("fill answer precedes resolution answer: {tail:?}"),
            );
        }
        model.install(0x8000, 0x8000, line_data(0x8000), None);

        // Resolution skid, single form (spec 4.3): a parked
        // translated entry resolves first; a new translation
        // response arriving behind it skids exactly one cycle.
        if h.cfg.lanes == 1 {
            let mut mrs = Vec::new();
            for (txn, va) in [(70u16, 0x9000u64), (71, 0xa000), (72, 0xb000)] {
                let r = req(txn, va, 32);
                expect_itlb(&ctx, &h, &r);
                expect_mem(&ctx, &h, va, 0);
                present1(&ctx, &h, r).await;
                expect_data(&ctx, &h, txn, va, 32, line_data(va), "miss");
                let mem_before = mem_count(&h);
                answer_itlb(&ctx, &h, 0, itlb_resp(txn, va, ITLB_PERM_FULL, 0, 0)).await;
                wait_mem_count(&ctx, &h, mem_before + 1).await;
                mrs.push(last_mem(&h).1);
            }
            let (rd, re, rf) = (
                req(73, 0xc000, 32),
                req(74, 0xd000, 32),
                req(75, 0x8000, 32),
            );
            for r in [&rd, &re, &rf] {
                expect_itlb(&ctx, &h, r);
            }
            expect_mem(&ctx, &h, 0xc000, 0);
            expect_mem(&ctx, &h, 0xd000, 0);
            present1(&ctx, &h, rd).await;
            present1(&ctx, &h, re).await;
            present1(&ctx, &h, rf).await;
            expect_data(&ctx, &h, 73, 0xc000, 32, line_data(0xc000), "miss");
            expect_data(&ctx, &h, 74, 0xd000, 32, line_data(0xd000), "parked");
            expect_data(&ctx, &h, 75, 0x8000, 32, line_data(0x8000), "hit");
            let mem_before = mem_count(&h);
            answer_itlb(&ctx, &h, 0, itlb_resp(73, 0xc000, ITLB_PERM_FULL, 0, 0)).await;
            wait_mem_count(&ctx, &h, mem_before + 1).await;
            mrs.push(last_mem(&h).1);
            answer_itlb(&ctx, &h, 0, itlb_resp(74, 0xd000, ITLB_PERM_FULL, 0, 0)).await;
            wait_cycles(&ctx, 2).await;
            check(
                &ctx,
                resp_for(&h, 74).is_none(),
                "skid setup: entry parked translated".into(),
            );
            answer_itlb(&ctx, &h, 0, itlb_resp(75, 0x8000, ITLB_PERM_FULL, 0, 0)).await;
            let ans = h
                .shared
                .itlb_resp_log
                .borrow()
                .last()
                .map(|(c, _, _)| *c)
                .unwrap_or(0);
            let (rc, _) = wait_resp(&ctx, &h, 75).await.expect("skid resp");
            check(
                &ctx,
                rc == ans + 1,
                format!("skid adds one cycle: resp {rc} answer {ans}"),
            );
            h.shared.op("skid");
            let mem_before = mem_count(&h);
            for mr in mrs {
                answer_mem(&ctx, &h, mr.mshr_id, line_data(mr.paddr), false).await;
            }
            wait_mem_count(&ctx, &h, mem_before + 1).await;
            let (_, mr) = last_mem(&h);
            check(
                &ctx,
                mr.paddr == 0xd000,
                "parked entry allocates after drain".into(),
            );
            answer_mem(&ctx, &h, mr.mshr_id, line_data(0xd000), false).await;
            for t in 70..75u16 {
                wait_resp(&ctx, &h, t).await;
            }
        }
    })
}

// ---------------------------------------------------------------- directed: replacement
fn replacement<Dut: 'static>(ctx: Ctx, h: Handles<Dut>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        // Tree-PLRU sequence, Assoc=2 (spec 4.6).
        let seq = [
            (1u16, 0x1000u64, "miss"),
            (2, 0x1100, "miss"),
            (3, 0x1000, "hit"),
            (4, 0x1200, "miss"),
            (5, 0x1000, "hit"),
            (6, 0x1100, "miss"),
        ];
        for (txn, va, want) in seq {
            let out = fetch_auto(&ctx, &h, &mut model, req(txn, va, 32)).await;
            check(
                &ctx,
                out == want,
                format!("PLRU va {va:#x} outcome {out} want {want}"),
            );
        }
        h.shared.op("evict_plru");

        // Stored victim: victim chosen at allocation, fill does not
        // re-determine it after an intervening hit moves the tree
        // (spec 4.4/4.5).
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_ALL, 0, 0),
            &[],
        )
        .await;
        fetch_auto(&ctx, &h, &mut model, req(10, 0x2000, 32)).await; // X way0
        fetch_auto(&ctx, &h, &mut model, req(11, 0x2100, 32)).await; // Y way1
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;
        let set = set_of(&h.cfg, 0x2200);
        let victim_at_alloc = model.victim(set);
        let r = req(12, 0x2200, 32);
        expect_itlb(&ctx, &h, &r);
        expect_mem(&ctx, &h, 0x2200, 0);
        present1(&ctx, &h, r).await;
        expect_data(&ctx, &h, 12, 0x2200, 32, line_data(0x2200), "miss");
        let mem_before = mem_count(&h);
        answer_itlb(&ctx, &h, 0, itlb_resp(12, 0x2200, ITLB_PERM_FULL, 0, 0)).await;
        wait_mem_count(&ctx, &h, mem_before + 1).await;
        let (_, mr) = last_mem(&h);
        // Intervening hit on X moves the tree away from X.
        let hit = req(13, 0x2000, 32);
        expect_itlb(&ctx, &h, &hit);
        present1(&ctx, &h, hit).await;
        expect_data(&ctx, &h, 13, 0x2000, 32, line_data(0x2000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(13, 0x2000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 13).await;
        model.hit_touch(0x2000, 0x2000);
        check(
            &ctx,
            model.victim(set) != victim_at_alloc,
            "intervening hit moved fill-time victim".into(),
        );
        answer_mem(&ctx, &h, mr.mshr_id, line_data(0x2200), false).await;
        wait_resp(&ctx, &h, 12).await;
        model.install(0x2200, 0x2200, line_data(0x2200), Some(victim_at_alloc));
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        let out = fetch_auto(&ctx, &h, &mut model, req(14, 0x2100, 32)).await;
        check(
            &ctx,
            out == "hit",
            format!("stored victim: Y survives, got {out}"),
        );
        let out = fetch_auto(&ctx, &h, &mut model, req(15, 0x2000, 32)).await;
        check(
            &ctx,
            out == "miss",
            format!("stored victim: X evicted, got {out}"),
        );
        h.shared.op("stored_victim");

        // Two in-flight misses in one set take the same stored
        // victim; the later fill overwrites the earlier line
        // (allocation-time victim, no reservation in spec 4.4).
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_ALL, 0, 0),
            &[],
        )
        .await;
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;
        let mut mrs = Vec::new();
        for (txn, va) in [(20u16, 0x3000u64), (21, 0x3100)] {
            let r = req(txn, va, 32);
            expect_itlb(&ctx, &h, &r);
            expect_mem(&ctx, &h, va, 0);
            present1(&ctx, &h, r).await;
            expect_data(&ctx, &h, txn, va, 32, line_data(va), "miss");
            let mem_before = mem_count(&h);
            answer_itlb(&ctx, &h, 0, itlb_resp(txn, va, ITLB_PERM_FULL, 0, 0)).await;
            wait_mem_count(&ctx, &h, mem_before + 1).await;
            mrs.push(last_mem(&h).1);
        }
        let victim = model.victim(set_of(&h.cfg, 0x3000));
        for (mr, va) in mrs.iter().zip([0x3000u64, 0x3100]) {
            answer_mem(&ctx, &h, mr.mshr_id, line_data(va), false).await;
            model.install(va, va, line_data(va), Some(victim));
        }
        wait_resp(&ctx, &h, 20).await;
        wait_resp(&ctx, &h, 21).await;
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        let out = fetch_auto(&ctx, &h, &mut model, req(22, 0x3100, 32)).await;
        check(
            &ctx,
            out == "hit",
            format!("second fill resident, got {out}"),
        );
        let out = fetch_auto(&ctx, &h, &mut model, req(23, 0x3000, 32)).await;
        check(
            &ctx,
            out == "miss",
            format!("first fill overwritten, got {out}"),
        );

        // No invalid-way preference in spec 4.6: the tree victim
        // is taken even when another way is invalid.
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_ALL, 0, 0),
            &[],
        )
        .await;
        fetch_auto(&ctx, &h, &mut model, req(30, 0x4000, 32)).await; // A way0
        fetch_auto(&ctx, &h, &mut model, req(31, 0x4100, 32)).await; // B way1
        fetch_auto(&ctx, &h, &mut model, req(32, 0x4000, 32)).await; // hit A, victim=B
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_BY_VA, 0x4000, 0),
            &[(0x4000, Some(0x4000))],
        )
        .await;
        fetch_auto(&ctx, &h, &mut model, req(33, 0x4200, 32)).await; // C takes tree victim (B)
        let out = fetch_auto(&ctx, &h, &mut model, req(34, 0x4200, 32)).await;
        check(&ctx, out == "hit", format!("C resident, got {out}"));
        let out = fetch_auto(&ctx, &h, &mut model, req(35, 0x4100, 32)).await;
        check(
            &ctx,
            out == "miss",
            format!("B evicted despite invalid way, got {out}"),
        );
    })
}

// ---------------------------------------------------------------- constrained-random
fn random_sequential<Dut: 'static>(ctx: Ctx, h: Handles<Dut>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        let mut rng = ctx.rng("icache_random_sequential");
        {
            let mut peer = h.shared.peer.borrow_mut();
            peer.mode = PeerMode::Auto;
            peer.itlb_delay = 1;
            peer.mem_delay = 2;
            peer.map.push(map_page(0x2000, 0x12000));
            peer.map.push(map_page(0x3000, 0x13000));
            let mut perm_page = map_page(0x5000, 0x5000);
            perm_page.perm = ITLB_PERM_R;
            peer.map.push(perm_page);
            let mut fault_page = map_page(0x6000, 0);
            fault_page.fault = ICACHE_FAULT_INSTR_PAGE_FAULT;
            fault_page.perm = 0;
            peer.map.push(fault_page);
        }
        let pool: Vec<u64> = (1..=6u64)
            .flat_map(|page| {
                [0x00u64, 0x40, 0x80, 0xc0, 0x100, 0x140]
                    .iter()
                    .map(move |off| page * 0x1000 + off)
            })
            .collect();
        let ops = ctx.knob_u64("ops", 60);
        let mut txn = 1u16;
        let mut fetches = 0usize;
        for _ in 0..ops {
            let choice = rng.dist(&[(70u64, 0u8), (5, 1), (10, 2), (5, 3), (5, 4), (5, 5)]);
            match choice {
                0 => {
                    let base = *rng.pick(&pool);
                    let size = *rng.pick(&[32usize, 32, 32, 16]);
                    let va = base
                        + if size == 32 {
                            *rng.pick(&[0u64, 32])
                        } else {
                            *rng.pick(&[0u64, 16, 32, 48])
                        };
                    let tid = rng.below(2) as usize;
                    let satp = *rng.pick(&[0u64, 0xabc]);
                    fetch_auto(&ctx, &h, &mut model, req_ctx(txn, va, size, tid, satp)).await;
                    txn = txn.wrapping_add(1);
                    if txn == FLUSH_TXN_ID {
                        txn = 1;
                    }
                    fetches += 1;
                }
                1 => {
                    flush_auto(
                        &ctx,
                        &h,
                        &mut model,
                        flush_req(FLUSH_INVALIDATE_ALL, 0, 0),
                        &[],
                    )
                    .await;
                }
                2 => {
                    let va = *rng.pick(&pool);
                    let fr = flush_req(FLUSH_INVALIDATE_BY_VA, va, 0);
                    let tresp = h.shared.peer.borrow().translate(&ITLBReq {
                        valid: true,
                        txn_id: FLUSH_TXN_ID,
                        vaddr: va,
                        tid: 0,
                        access_type: ITLB_ACCESS_EXECUTE,
                        cur_priv: 3,
                        satp: 0,
                        mxr: false,
                        sum: false,
                        v: false,
                        force_virt: false,
                        vsatp: 0,
                        hgatp: 0,
                        hade_m: false,
                        hade_h: false,
                        menvcfg_pbmt: true,
                        henvcfg_pbmt: true,
                    });
                    let pa = if tresp.fault != 0 {
                        None
                    } else {
                        Some(tresp.paddr)
                    };
                    flush_auto(&ctx, &h, &mut model, fr, &[(va, pa)]).await;
                }
                3 => {
                    let lo = *rng.pick(&pool);
                    let hi = lo + *rng.pick(&[0x80u64, 0x100, 0x1000]);
                    let mut translations = Vec::new();
                    let mut page = lo & !(PAGE - 1);
                    while page < hi {
                        let tresp = h.shared.peer.borrow().translate(&ITLBReq {
                            valid: true,
                            txn_id: FLUSH_TXN_ID,
                            vaddr: page,
                            tid: 0,
                            access_type: ITLB_ACCESS_EXECUTE,
                            cur_priv: 3,
                            satp: 0,
                            mxr: false,
                            sum: false,
                            v: false,
                            force_virt: false,
                            vsatp: 0,
                            hgatp: 0,
                            hade_m: false,
                            hade_h: false,
                            menvcfg_pbmt: true,
                            henvcfg_pbmt: true,
                        });
                        translations.push((
                            page,
                            if tresp.fault != 0 {
                                None
                            } else {
                                Some(tresp.paddr & !(PAGE - 1))
                            },
                        ));
                        page += PAGE;
                    }
                    flush_auto(
                        &ctx,
                        &h,
                        &mut model,
                        flush_req(FLUSH_INVALIDATE_BY_RANGE, lo, hi),
                        &translations,
                    )
                    .await;
                }
                4 => {
                    // Remap page 3 between two physical pages.
                    let mut peer = h.shared.peer.borrow_mut();
                    for e in peer.map.iter_mut() {
                        if e.page && e.vaddr == 0x3000 {
                            e.paddr = if e.paddr == 0x13000 { 0x23000 } else { 0x13000 };
                        }
                    }
                }
                _ => {
                    // Toggle execute permission on page 5 and the
                    // memory-error line in page 4.
                    let mut peer = h.shared.peer.borrow_mut();
                    for e in peer.map.iter_mut() {
                        if e.page && e.vaddr == 0x5000 {
                            e.perm = if e.perm & ITLB_PERM_X != 0 {
                                ITLB_PERM_R
                            } else {
                                ITLB_PERM_FULL
                            };
                        }
                    }
                    if !peer.mem_error_lines.remove(&0x4000) {
                        peer.mem_error_lines.insert(0x4000);
                    }
                }
            }
        }
        check(
            &ctx,
            resp_count(&h) == fetches,
            format!(
                "random sequential exactly-once: {} resps for {fetches} fetches",
                resp_count(&h)
            ),
        );
        h.shared.op("random_sequential");
    })
}

fn random_burst<Dut: 'static>(ctx: Ctx, h: Handles<Dut>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        let mut rng = ctx.rng("icache_random_burst");
        {
            let mut peer = h.shared.peer.borrow_mut();
            peer.mode = PeerMode::Auto;
            peer.itlb_delay = 0;
            peer.itlb_delay_extra = 2;
            peer.mem_delay = 1;
            peer.mem_delay_extra = 2;
            peer.reorder = true;
            peer.map.push(map_page(0x2000, 0x12000));
            let mut perm_page = map_page(0x5000, 0x5000);
            perm_page.perm = ITLB_PERM_R;
            peer.map.push(perm_page);
            let mut fault_page = map_page(0x6000, 0);
            fault_page.fault = ICACHE_FAULT_INSTR_PAGE_FAULT;
            fault_page.perm = 0;
            peer.map.push(fault_page);
            peer.mem_error_lines.insert(0x4000);
        }
        h.shared.relax_mem_board.set(true);
        let pool: Vec<u64> = (1..=6u64)
            .flat_map(|page| {
                [0x00u64, 0x40, 0x80, 0xc0]
                    .iter()
                    .map(move |off| page * 0x1000 + off)
            })
            .collect();
        let mut txn = 1u16;
        let mut total = 0usize;
        for batch in 0..6 {
            if batch % 2 == 1 {
                h.resp_sink.borrow_mut().stall = true;
            }
            let mut batch_txns = Vec::new();
            let mut n = 0;
            while n < 8 {
                if h.cfg.lanes == 2 && n + 1 < 8 && rng.bool_pct(60) {
                    // Pair in different banks (acceptance prefix = 2
                    // once capacity allows; driver holds otherwise).
                    let va = *rng.pick(&pool) + *rng.pick(&[0u64, 32]);
                    let mut vb = *rng.pick(&pool) + *rng.pick(&[0u64, 32]);
                    let mut guard = 0;
                    while bank_of(&h.cfg, vb) == bank_of(&h.cfg, va) && guard < 16 {
                        vb = *rng.pick(&pool) + *rng.pick(&[0u64, 32]);
                        guard += 1;
                    }
                    if bank_of(&h.cfg, vb) == bank_of(&h.cfg, va) {
                        continue;
                    }
                    let ra = req(txn, va, 32);
                    let rb = req(txn + 1, vb, 32);
                    let shared = (va >> 12) == (vb >> 12);
                    expect_itlb(&ctx, &h, &ra);
                    if !shared {
                        expect_itlb(&ctx, &h, &rb);
                    }
                    for r in [ra, rb] {
                        register_burst_expectation(&ctx, &h, &r);
                        batch_txns.push(r.txn_id);
                    }
                    let acc = present(&ctx, &h, lanes2(ra, rb)).await;
                    check(
                        &ctx,
                        acc >= 1,
                        "burst pair accepted at least older lane".into(),
                    );
                    if acc == 1 {
                        // Partial acceptance: Fetch retains the
                        // younger lane and re-presents it (spec 3.1).
                        if shared {
                            expect_itlb(&ctx, &h, &rb);
                        }
                        check(
                            &ctx,
                            present1(&ctx, &h, rb).await == 1,
                            "burst younger re-presented".into(),
                        );
                    }
                    txn += 2;
                    n += 2;
                } else {
                    let va = *rng.pick(&pool) + *rng.pick(&[0u64, 32]);
                    let r = req(txn, va, 32);
                    expect_itlb(&ctx, &h, &r);
                    register_burst_expectation(&ctx, &h, &r);
                    batch_txns.push(r.txn_id);
                    check(
                        &ctx,
                        present1(&ctx, &h, r).await == 1,
                        "burst single accepted".into(),
                    );
                    txn += 1;
                    n += 1;
                }
            }
            total += batch_txns.len();
            if batch % 2 == 1 {
                wait_cycles(&ctx, 6).await;
                h.resp_sink.borrow_mut().stall = false;
            }
            for t in &batch_txns {
                wait_resp(&ctx, &h, *t).await;
            }
        }
        check(
            &ctx,
            resp_count(&h) == total,
            format!(
                "burst exactly-once: {} resps for {total} requests",
                resp_count(&h)
            ),
        );
        h.shared.op("random_burst");
        // Quiesce, then one strict model-driven fetch proves the
        // cache is still coherent after the burst.
        h.shared.relax_mem_board.set(false);
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_ALL, 0, 0),
            &[],
        )
        .await;
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x1000, 32)).await;
        check(
            &ctx,
            out == "miss",
            "post-burst flush+refetch misses".into(),
        );
    })
}

/// Burst expectation: data/fault from translation + memory contents
/// only; hit/miss/coalesce outcome is not predicted under concurrency.
fn register_burst_expectation<Dut>(ctx: &Ctx, h: &Handles<Dut>, r: &FetchToICacheReq) {
    let treq = ITLBReq {
        valid: true,
        txn_id: r.txn_id,
        vaddr: r.vaddr,
        tid: r.tid,
        access_type: ITLB_ACCESS_EXECUTE,
        cur_priv: r.cur_priv,
        satp: r.satp,
        mxr: r.mxr,
        sum: r.sum,
        v: r.v,
        force_virt: r.force_virt,
        vsatp: r.vsatp,
        hgatp: r.hgatp,
        hade_m: r.hade_m,
        hade_h: r.hade_h,
        menvcfg_pbmt: r.menvcfg_pbmt,
        henvcfg_pbmt: r.henvcfg_pbmt,
    };
    let tresp = h.shared.peer.borrow().translate(&treq);
    if tresp.fault != 0 {
        expect_fault(
            ctx,
            h,
            r.txn_id,
            tresp.fault,
            tresp.fault_addr,
            tresp.fault_addr2,
            tresp.fault_inst,
        );
    } else if tresp.perm & ITLB_PERM_X == 0 {
        expect_fault(ctx, h, r.txn_id, ICACHE_FAULT_INSTR_ACCESS, r.vaddr, 0, 0);
    } else {
        let pa_line = line_base(&h.cfg, tresp.paddr);
        let (data, error) = {
            let peer = h.shared.peer.borrow();
            (
                peer.mem_data(pa_line),
                peer.mem_error_lines.contains(&pa_line),
            )
        };
        if error {
            // A resident line would hit despite the error line;
            // burst pool page 4 is never filled successfully, but a
            // same-batch fill cannot install it either (error), so
            // every page-4 request faults.
            expect_fault(ctx, h, r.txn_id, ICACHE_FAULT_INSTR_ACCESS, r.vaddr, 0, 0);
        } else {
            expect_data(ctx, h, r.txn_id, r.vaddr, r.size, data, "miss");
        }
    }
}

// ---------------------------------------------------------------- alternate geometry
fn alt_geometry<Dut: 'static>(ctx: Ctx, h: Handles<Dut>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        // Assoc=4, NumSets=8: five lines in set 0 evict by tree PLRU.
        let mut txn = 1u16;
        for va in [0x1000u64, 0x1200, 0x1400, 0x1600, 0x1800] {
            let out = fetch_auto(&ctx, &h, &mut model, req(txn, va, 32)).await;
            check(&ctx, out == "miss", format!("alt fill {va:#x} {out}"));
            txn += 1;
        }
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x1800, 32)).await;
        txn += 1;
        check(&ctx, out == "hit", "alt newest line resident".into());
        flush_auto(
            &ctx,
            &h,
            &mut model,
            flush_req(FLUSH_INVALIDATE_BY_VA, 0x1800, 0),
            &[(0x1800, Some(0x1800))],
        )
        .await;
        let out = fetch_auto(&ctx, &h, &mut model, req(txn, 0x1800, 32)).await;
        check(&ctx, out == "miss", "alt flush by VA".into());
    })
}

fn dual_banks2(ctx: Ctx, h: Handles<DualBanks2>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        fetch_auto(&ctx, &h, &mut model, req(1, 0x1000, 32)).await;
        fetch_auto(&ctx, &h, &mut model, req(2, 0x2000, 32)).await;
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;
        // NumBanks=2: chunk parity selects the bank.
        check(
            &ctx,
            bank_of(&h.cfg, 0x1000) != bank_of(&h.cfg, 0x1020),
            "banks2 diff bank setup".into(),
        );
        check(
            &ctx,
            bank_of(&h.cfg, 0x1000) == bank_of(&h.cfg, 0x1040),
            "banks2 same bank setup".into(),
        );
        let (ra, rb) = (req(3, 0x1000, 32), req(4, 0x1020, 32));
        expect_itlb(&ctx, &h, &ra);
        check(
            &ctx,
            present(&ctx, &h, lanes2(ra, rb)).await == 2,
            "banks2 pair accepted".into(),
        );
        expect_data(&ctx, &h, 3, 0x1000, 32, line_data(0x1000), "hit");
        expect_data(&ctx, &h, 4, 0x1020, 32, line_data(0x1000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(3, 0x1000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 3).await;
        wait_resp(&ctx, &h, 4).await;
        let (rc, rd) = (req(5, 0x1000, 32), req(6, 0x1040, 32));
        expect_itlb(&ctx, &h, &rc);
        check(
            &ctx,
            present(&ctx, &h, lanes2(rc, rd)).await == 1,
            "banks2 conflict accepts older only".into(),
        );
        expect_data(&ctx, &h, 5, 0x1000, 32, line_data(0x1000), "hit");
        answer_itlb(&ctx, &h, 0, itlb_resp(5, 0x1000, ITLB_PERM_FULL, 0, 0)).await;
        wait_resp(&ctx, &h, 5).await;
    })
}

// ---------------------------------------------------------------- spec divergences (red probes)
/// Spec 4.1/4.3: two lanes in one bank never resolve in one cycle;
/// the older resolves first, the younger stays parked. Two singles
/// accepted in different cycles to the same bank whose translation
/// responses arrive in one cycle must not both resolve that cycle.
fn spec_dual_same_bank_resolution(ctx: Ctx, h: Handles<Dual>) -> Pin<Box<dyn Future<Output = ()>>> {
    Box::pin(async move {
        let mut model = RefModel::new(h.cfg);
        h.shared.peer.borrow_mut().mode = PeerMode::Auto;
        fetch_auto(&ctx, &h, &mut model, req(1, 0x1000, 32)).await;
        fetch_auto(&ctx, &h, &mut model, req(2, 0x1080, 32)).await;
        h.shared.peer.borrow_mut().mode = PeerMode::Manual;
        check(
            &ctx,
            bank_of(&h.cfg, 0x1000) == bank_of(&h.cfg, 0x1080),
            "same-bank setup".into(),
        );
        let (ra, rb) = (req(3, 0x1000, 32), req(4, 0x1080, 32));
        expect_itlb(&ctx, &h, &ra);
        expect_itlb(&ctx, &h, &rb);
        present1(&ctx, &h, ra).await;
        present1(&ctx, &h, rb).await;
        expect_data(&ctx, &h, 3, 0x1000, 32, line_data(0x1000), "hit");
        expect_data(&ctx, &h, 4, 0x1080, 32, line_data(0x1080), "parked");
        answer_itlb_both(
            &ctx,
            &h,
            itlb_resp(3, 0x1000, ITLB_PERM_FULL, 0, 0),
            itlb_resp(4, 0x1080, ITLB_PERM_FULL, 0, 0),
        )
        .await;
        let (ca, _) = wait_resp(&ctx, &h, 3).await.expect("older resp");
        let (cb, _) = wait_resp(&ctx, &h, 4).await.expect("younger resp");
        check(
            &ctx,
            cb == ca + 1,
            format!(
                "spec 4.1 same-bank resolutions must serialize: older cycle {ca}, younger cycle {cb}"
            ),
        );
    })
}

// ---------------------------------------------------------------- mini harness (bare Sim)
struct Mini<Dut> {
    sim: Sim,
    dut: CompHandle<Dut>,
    resp_sink: CompHandle<RespSink>,
    resp_sink2: CompHandle<RespSink>,
    fetch_in: Caller<FetchReqLanes, usize>,
    mem_in: Caller<ICacheMemResp, ()>,
    itlb_in: Caller<ITLBResp, ()>,
    itlb2_in: Caller<ITLBResp, ()>,
    flush_in: Caller<ICacheFlushReq, ()>,
    resp_tap: TapReceiver<ICacheToFetchResp, ()>,
    resp2_tap: TapReceiver<ICacheToFetchResp, ()>,
    mem_tap: TapReceiver<ICacheMemReq, ()>,
    itlb_tap: TapReceiver<ITLBReq, ()>,
    ack_tap: TapReceiver<ICacheFlushAck, ()>,
    resps: Vec<ICacheToFetchResp>,
    mems: Vec<ICacheMemReq>,
    itlbs: Vec<ITLBReq>,
    acks: usize,
}
#[allow(clippy::too_many_arguments)]
fn mini<
    const NUM_SETS: usize,
    const ASSOC: usize,
    const LINE_BYTES: usize,
    const NUM_MSHRS: usize,
    const MAX_WAITERS: usize,
    const TWB_SIZE: usize,
    const RESP_DEPTH: usize,
    const LANES: usize,
    const NUM_BANKS: usize,
    const BANK_SETS: usize,
>() -> Mini<
    ICacheV2CL<
        NUM_SETS,
        ASSOC,
        LINE_BYTES,
        NUM_MSHRS,
        MAX_WAITERS,
        TWB_SIZE,
        RESP_DEPTH,
        LANES,
        NUM_BANKS,
        BANK_SETS,
    >,
> {
    type Dut<
        const A: usize,
        const B: usize,
        const C: usize,
        const D: usize,
        const E: usize,
        const F: usize,
        const G: usize,
        const H: usize,
        const I: usize,
        const J: usize,
    > = ICacheV2CL<A, B, C, D, E, F, G, H, I, J>;
    let mut sim = Sim::new();
    let dut = sim.add_named(
        "icache",
        Dut::<
            NUM_SETS,
            ASSOC,
            LINE_BYTES,
            NUM_MSHRS,
            MAX_WAITERS,
            TWB_SIZE,
            RESP_DEPTH,
            LANES,
            NUM_BANKS,
            BANK_SETS,
        >::construct(),
    );
    let resp_sink = sim.add_named("resp_sink", RespSink::construct());
    let resp_sink2 = sim.add_named("resp_sink2", RespSink::construct());
    let mem_sink = sim.add_named("mem_sink", MemSink::construct());
    let itlb_sink = sim.add_named("itlb_sink", ItlbSink::construct());
    let ack_sink = sim.add_named("ack_sink", AckSink::construct());
    let fence_sink = sim.add_named("fence_sink", FenceSink::construct());
    let ic_ack_sink = sim.add_named("ic_ack_sink", IcAckSink::construct());
    {
        let mut d = dut.borrow_mut();
        bind(&mut d.ic_inv_ack, &ic_ack_sink, IcAckSink::recv_ref());
        bind(&mut d.icache_to_fetch, &resp_sink, RespSink::recv_ref());
        bind(&mut d.icache_to_fetch2, &resp_sink2, RespSink::recv_ref());
        bind(&mut d.mem_req, &mem_sink, MemSink::recv_ref());
        bind(&mut d.itlb_req, &itlb_sink, ItlbSink::recv_ref());
        bind(&mut d.itlb_req2, &itlb_sink, ItlbSink::recv_ref());
        bind(&mut d.flush_ack, &ack_sink, AckSink::recv_ref());
        bind(&mut d.mmu_fence, &fence_sink, FenceSink::recv_ref());
    }
    let resp_tap = sim.tap(&dut.borrow().icache_to_fetch.clone(), "resp0");
    let resp2_tap = sim.tap(&dut.borrow().icache_to_fetch2.clone(), "resp1");
    let mem_tap = sim.tap(&dut.borrow().mem_req.clone(), "mem");
    let itlb_tap = sim.tap(&dut.borrow().itlb_req.clone(), "itlb");
    let ack_tap = sim.tap(&dut.borrow().flush_ack.clone(), "ack");
    macro_rules! ext {
        ($req:ty, $ret:ty, $callee:ident) => {{
            let mut caller = Caller::<$req, $ret>::unbound();
            bind(
                &mut caller,
                &dut,
                Dut::<
                    NUM_SETS,
                    ASSOC,
                    LINE_BYTES,
                    NUM_MSHRS,
                    MAX_WAITERS,
                    TWB_SIZE,
                    RESP_DEPTH,
                    LANES,
                    NUM_BANKS,
                    BANK_SETS,
                >::$callee(),
            );
            sim.declare_external(&caller);
            caller
        }};
    }
    let fetch_in = ext!(FetchReqLanes, usize, icache_from_fetch_ref);
    let mem_in = ext!(ICacheMemResp, (), mem_resp_ref);
    let itlb_in = ext!(ITLBResp, (), itlb_resp_ref);
    let itlb2_in = ext!(ITLBResp, (), itlb_resp2_ref);
    let flush_in = ext!(ICacheFlushReq, (), flush_req_ref);
    sim.elaborate().expect("elaborate mini ICache");
    Mini {
        sim,
        dut,
        resp_sink,
        resp_sink2,
        fetch_in,
        mem_in,
        itlb_in,
        itlb2_in,
        flush_in,
        resp_tap,
        resp2_tap,
        mem_tap,
        itlb_tap,
        ack_tap,
        resps: Vec::new(),
        mems: Vec::new(),
        itlbs: Vec::new(),
        acks: 0,
    }
}
impl<Dut> Mini<Dut> {
    fn drain(&mut self) {
        // Merge per-lane taps in (cycle, lane) order = ring order.
        let mut evs: Vec<(u64, usize, ICacheToFetchResp)> = Vec::new();
        while let Some(ev) = self.resp_tap.try_recv() {
            evs.push((ev.cycle, 0, ev.args));
        }
        while let Some(ev) = self.resp2_tap.try_recv() {
            evs.push((ev.cycle, 1, ev.args));
        }
        evs.sort_by_key(|e| (e.0, e.1));
        for (_, _, r) in evs {
            self.resps.push(r);
        }
        while let Some(ev) = self.mem_tap.try_recv() {
            self.mems.push(ev.args);
        }
        while let Some(ev) = self.itlb_tap.try_recv() {
            self.itlbs.push(ev.args);
        }
        while self.ack_tap.try_recv().is_some() {
            self.acks += 1;
        }
    }
    fn tick(&mut self) {
        self.sim.tick();
        self.drain();
    }
    fn present(&mut self, lanes: FetchReqLanes) -> usize {
        let f = self.fetch_in.clone();
        let acc = Rc::new(Cell::new(usize::MAX));
        let a2 = acc.clone();
        self.sim.tick_with(|| a2.set(f.call(lanes)));
        self.drain();
        acc.get()
    }
    fn answer_itlb(&mut self, resp: ITLBResp) {
        let c = self.itlb_in.clone();
        self.sim.tick_with(|| c.call(resp));
        self.drain();
    }
    fn answer_mem(&mut self, mshr_id: usize, data: Bits<512>, error: bool) {
        let c = self.mem_in.clone();
        self.sim.tick_with(|| {
            c.call(ICacheMemResp {
                valid: true,
                data,
                mshr_id,
                error,
            })
        });
        self.drain();
    }
    fn flush(&mut self, r: ICacheFlushReq) {
        let c = self.flush_in.clone();
        self.sim.tick_with(|| c.call(r));
        self.drain();
    }


    fn present_try(&mut self, lanes: FetchReqLanes) -> usize {
        let f = self.fetch_in.clone();
        let acc = Rc::new(Cell::new(usize::MAX));
        let a2 = acc.clone();
        self.sim.tick_with(|| a2.set(f.try_call(lanes).unwrap_or(0)));
        self.drain();
        acc.get()
    }
    /// One tick driving fetch presentation and a translation
    /// response together (spec 5.8 just-accepted exception, and
    /// the 4.3a TWB slot-reuse edge in the other order).
    fn present_and_answer(&mut self, lanes: FetchReqLanes, resp: ITLBResp) -> usize {
        let f = self.fetch_in.clone();
        let c = self.itlb_in.clone();
        let acc = Rc::new(Cell::new(usize::MAX));
        let a2 = acc.clone();
        self.sim.tick_with(|| {
            a2.set(f.try_call(lanes).unwrap_or(0));
            c.call(resp);
        });
        self.drain();
        acc.get()
    }
    fn answer_and_present(&mut self, resp: ITLBResp, lanes: FetchReqLanes) -> usize {
        let f = self.fetch_in.clone();
        let c = self.itlb_in.clone();
        let acc = Rc::new(Cell::new(usize::MAX));
        let a2 = acc.clone();
        self.sim.tick_with(|| {
            c.call(resp);
            a2.set(f.try_call(lanes).unwrap_or(0));
        });
        self.drain();
        acc.get()
    }
    /// One tick driving a fill response and a flush together
    /// (spec 5.9 flush wins over a same-cycle fill).
    fn mem_and_flush(&mut self, mshr_id: usize, data: Bits<512>, r: ICacheFlushReq) {
        let c = self.mem_in.clone();
        let f = self.flush_in.clone();
        self.sim.tick_with(|| {
            c.call(ICacheMemResp { valid: true, data, mshr_id, error: false });
            f.call(r);
        });
        self.drain();
    }
    /// Fill one identity-mapped line through a miss.
    fn fill_line(&mut self, txn: u16, va: u64) {
        assert_eq!(self.present(FetchReqLanes::single(req(txn, va, 32))), 1);
        self.answer_itlb(itlb_resp(txn, va, ITLB_PERM_FULL, 0, 0));
        for _ in 0..4 {
            if !self.mems.is_empty() {
                break;
            }
            self.tick();
        }
        let mr = *self.mems.last().expect("mem req");
        self.answer_mem(mr.mshr_id, line_data(va & !63), false);
        self.tick();
        assert!(
            self.resps.iter().any(|r| r.txn_id == txn),
            "fill resp txn {txn}"
        );
    }
}
fn mini_single() -> Mini<Single> {
    mini::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>()
}
fn mini_dual() -> Mini<Dual> {
    mini::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>()
}


/// Exact-cycle timing legs (spec 4.1a, 4.3a, 4.4e, 4.7j, 5.1,
/// 5.2, 5.3, 5.6, 5.7, 5.8, 5.9): each Mini method is one tick,
/// so tick counting is the cycle assertion. Internal read
/// absence (4.1a set read, 4.4e refill read) and the 4.4f/5.10
/// FO4 budget have no observable leg; the record states those
/// structural/unverified-by-model.
#[test]
fn exact_cycle_timing_legs() {
    // 5.1/4.1a: cycle 0 accept + translation issue, no response;
    // cycle 1 nominal answer, hit response same cycle.
    let mut m = mini_single();
    m.fill_line(1, 0x1000);
    let (nr, ni) = (m.resps.len(), m.itlbs.len());
    assert_eq!(m.present(FetchReqLanes::single(req(2, 0x1000, 32))), 1);
    assert_eq!(m.itlbs.len(), ni + 1, "5.1 translation issues in accept cycle");
    assert_eq!(m.resps.len(), nr, "5.1 no response in accept cycle");
    m.answer_itlb(itlb_resp(2, 0x1000, ITLB_PERM_FULL, 0, 0));
    assert_eq!(m.resps.len(), nr + 1, "5.1 hit latency one cycle");
    assert_eq!(m.resps[nr].txn_id, 2);
    // 4.1a fault leg: fault answer responds same cycle, no mem
    // fetch, replacement/tag state bit-identical (no set-read
    // side effect is observable).
    let repl = m.dut.borrow().state_repl_bits;
    let valid = m.dut.borrow().state_tag_valid;
    let nm = m.mems.len();
    assert_eq!(m.present(FetchReqLanes::single(req(3, 0x1000, 32))), 1);
    m.answer_itlb(itlb_resp(3, 0x1000, 0, 12, 0x1000));
    assert_eq!(m.resps.last().unwrap().fault, 12, "4.1a fault same cycle");
    assert_eq!(m.mems.len(), nm, "4.1a fault allocates no miss");
    assert_eq!(m.dut.borrow().state_repl_bits, repl, "4.1a repl untouched");
    assert_eq!(m.dut.borrow().state_tag_valid, valid, "4.1a tags untouched");
    // 5.3: late translation hides; response in the answer cycle
    // even when the answer is many cycles after acceptance.
    assert_eq!(m.present(FetchReqLanes::single(req(4, 0x1000, 32))), 1);
    for _ in 0..4 { m.tick(); }
    let nr = m.resps.len();
    m.answer_itlb(itlb_resp(4, 0x1000, ITLB_PERM_FULL, 0, 0));
    assert_eq!(m.resps.len(), nr + 1, "5.3 no serial translation cycle");

    // 5.8(i): same-cycle translation response resolves a
    // just-accepted request in the accept cycle itself.
    let mut m = mini_single();
    m.fill_line(1, 0x1000);
    let nr = m.resps.len();
    let acc = m.present_and_answer(
        FetchReqLanes::single(req(2, 0x1000, 32)),
        itlb_resp(2, 0x1000, ITLB_PERM_FULL, 0, 0),
    );
    assert_eq!(acc, 1);
    assert_eq!(m.resps.len(), nr + 1, "5.8 just-accepted resolves same cycle");
    assert!(m.dut.borrow().state_twb.iter().all(|e| !e.valid), "5.8 TWB empty after");

    // 5.2/4.4e: miss allocates in the answer cycle, memory fetch
    // issues exactly one cycle after allocation, victim is stored
    // at allocation, fill response in the memory-response cycle.
    let mut m = mini_single();
    assert_eq!(m.present(FetchReqLanes::single(req(1, 0x2000, 32))), 1);
    m.answer_itlb(itlb_resp(1, 0x2000, ITLB_PERM_FULL, 0, 0));
        m.tick();
    assert_eq!(m.mems.len(), 1, "5.2 mem fetch allocation+1");
    let mid = m.mems[0].mshr_id;
    // State reads lag the delta commit by one tick in Mini; the
    // stored victim is read here, before any fill can move it.
    let victim = m.dut.borrow().state_mshr[mid].victim;
    assert!(m.dut.borrow().state_mshr[mid].valid, "4.4e entry allocated");
    for _ in 0..3 { m.tick(); }
    assert!(m.resps.is_empty(), "5.2 silence while memory latency runs");
    m.answer_mem(mid, line_data(0x2000), false);
    assert_eq!(m.resps.len(), 1, "5.8 fill response in mem-response cycle");
    m.tick();
    {
        let d = m.dut.borrow();
        let mut found = false;
        for bank in d.state_tag_valid.iter() {
            for set in bank.iter() {
                if set[victim] { found = true; }
            }
        }
        assert!(found, "4.4e fill installs in stored victim way {victim}");
    }

    // 4.3a: TWB slot frees at the resolution edge; no same-cycle
    // reuse. Four held translations fill TWB=4; answering one and
    // presenting a fifth in the same cycle refuses the fifth;
    // the next cycle accepts it.
    let mut m = mini_single();
    m.fill_line(1, 0x1000);
    for t in 2..=5u16 {
        assert_eq!(m.present(FetchReqLanes::single(req(t, 0x1000, 32))), 1, "held {t}");
    }
    assert_eq!(m.present_try(FetchReqLanes::single(req(6, 0x1000, 32))), 0, "TWB full refuses");
    let epoch = m.dut.borrow().state_flush_epoch;
    assert!(m.dut.borrow().state_twb.iter().filter(|e| e.valid)
        .all(|e| e.epoch == epoch), "4.3a TWB records accept epoch");
    let acc = m.answer_and_present(
        itlb_resp(2, 0x1000, ITLB_PERM_FULL, 0, 0),
        FetchReqLanes::single(req(6, 0x1000, 32)),
    );
    assert_eq!(acc, 0, "4.3a no same-cycle TWB slot reuse");
    assert_eq!(m.present(FetchReqLanes::single(req(6, 0x1000, 32))), 1,
        "4.3a slot reusable next cycle");

    // 4.7j/5.3 flush leg: work starts the cycle after acceptance.
    // Form 0: line still valid after the accept tick, invalid
    // after the next, ack one tick later.
    let mut m = mini_single();
    m.fill_line(1, 0x1000);
    let any_valid = |m: &Mini<Single>| m.dut.borrow().state_tag_valid.iter()
        .any(|b| b.iter().any(|s| s.iter().any(|v| *v)));
    assert!(any_valid(&m));
    m.flush(flush_req(FLUSH_INVALIDATE_ALL, 0, 0));
    assert!(any_valid(&m), "4.7j no invalidation in flush accept cycle");
    assert_eq!(m.acks, 0);
    m.tick();
    assert_eq!(m.acks, 0, "4.7j apply cycle accept+1, ack not yet");
    m.tick();
    assert_eq!(m.acks, 1, "4.7j ack exact cycle accept+2");
    assert!(!any_valid(&m), "4.7j invalidation applied (state read lags one tick)");
    // Form 1: flush translation issues in accept+1, not accept.
    let mut m = mini_single();
    m.fill_line(1, 0x1000);
    let ni = m.itlbs.len();
    m.flush(flush_req(FLUSH_INVALIDATE_BY_VA, 0x1000, 0));
    assert_eq!(m.itlbs.len(), ni, "4.7j form1 no translation in accept cycle");
    m.tick();
    assert_eq!(m.itlbs.len(), ni + 1, "4.7j form1 translation accept+1");
    assert_eq!(m.itlbs[ni].txn_id, FLUSH_TXN_ID);

    // 5.8(iii)+5.9: miss outstanding, flush applies, ack withheld
    // on drain; fill in the DONE state answers the waiter and
    // acks in that same cycle; the line is not resident after
    // (flush wins, stale fill installs nothing).
    let mut m = mini_single();
    assert_eq!(m.present(FetchReqLanes::single(req(1, 0x2000, 32))), 1);
    m.answer_itlb(itlb_resp(1, 0x2000, ITLB_PERM_FULL, 0, 0));
    m.tick();
    let mid = m.mems[0].mshr_id;
    m.flush(flush_req(FLUSH_INVALIDATE_ALL, 0, 0));
    m.tick();
    assert_eq!(m.acks, 0, "ack withheld while miss drains");
    m.answer_mem(mid, line_data(0x2000), false);
    assert_eq!(m.resps.len(), 1, "5.9 waiter answered in fill cycle");
    assert_eq!(m.acks, 1, "5.8 ack counts same-cycle miss free");
    assert!(!any_valid(&m), "5.9 stale fill installs nothing");

    // 5.9 same-tick fill+flush acceptance: waiter answered that
    // cycle, resident line survives the accept cycle, flush
    // invalidation applies the next cycle and wins at the edge.
    let mut m = mini_single();
    m.fill_line(1, 0x1000);
    assert_eq!(m.present(FetchReqLanes::single(req(2, 0x2000, 32))), 1);
    m.answer_itlb(itlb_resp(2, 0x2000, ITLB_PERM_FULL, 0, 0));
    m.tick();
    let mid = m.mems.last().unwrap().mshr_id;
    let nr = m.resps.len();
    m.mem_and_flush(mid, line_data(0x2000), flush_req(FLUSH_INVALIDATE_ALL, 0, 0));
    assert_eq!(m.resps.len(), nr + 1, "5.9 fill answers in coincidence cycle");
    assert!(any_valid(&m), "5.9 flush work not in accept cycle");
    m.tick();
    assert_eq!(m.acks, 0, "5.9 apply cycle, ack not yet");
    m.tick();
    assert_eq!(m.acks, 1, "5.9 ack exact cycle");
    assert!(!any_valid(&m), "5.9 flush wins over same-cycle fill at edge");

    // 4.8b: check-only against a pending miss returns check miss
    // in its answer cycle, joins no miss entry, allocates none;
    // the fill later answers only the data waiter.
    let mut m = mini_single();
    assert_eq!(m.present(FetchReqLanes::single(req(1, 0x2000, 32))), 1);
    m.answer_itlb(itlb_resp(1, 0x2000, ITLB_PERM_FULL, 0, 0));
    m.tick();
    assert_eq!(m.mems.len(), 1);
    let mid = m.mems[0].mshr_id;
    assert_eq!(m.present(FetchReqLanes::single(check_req(2, 0x2000))), 1);
    m.answer_itlb(itlb_resp(2, 0x2000, ITLB_PERM_FULL, 0, 0));
    assert_eq!(m.resps.len(), 1, "check-only answers in answer cycle");
    assert_eq!(m.resps[0].check_status, ICacheCheckStatus::CheckMiss);
    assert_eq!(m.mems.len(), 1, "check-only allocates/joins no miss");
    m.answer_mem(mid, line_data(0x2000), false);
    assert_eq!(m.resps.len(), 2, "fill answers data waiter only");
    assert_eq!(m.resps[1].txn_id, 1);

    // 5.6/5.7 fill-before-lookup coincidence: a request whose
    // translation answer lands in the fill cycle for its line
    // skips the freed miss entry, parks, and hits next cycle
    // with no second memory fetch (no same-cycle visibility of
    // the installed line).
    let mut m = mini_single();
    assert_eq!(m.present(FetchReqLanes::single(req(1, 0x2000, 32))), 1);
    m.answer_itlb(itlb_resp(1, 0x2000, ITLB_PERM_FULL, 0, 0));
    m.tick();
    let mid = m.mems[0].mshr_id;
    assert_eq!(m.present(FetchReqLanes::single(req(2, 0x2020, 32))), 1);
    // Same tick: fill response + translation answer for txn2.
    {
        let c = m.mem_in.clone();
        let i = m.itlb_in.clone();
        m.sim.tick_with(|| {
            c.call(ICacheMemResp { valid: true, data: line_data(0x2000), mshr_id: mid, error: false });
            i.call(itlb_resp(2, 0x2020, ITLB_PERM_FULL, 0, 0));
        });
        m.drain();
    }
    assert_eq!(m.resps.len(), 1, "5.7 only fill waiter answers in fill cycle");
    assert_eq!(m.resps[0].txn_id, 1);
    m.tick();
    assert_eq!(m.resps.len(), 2, "5.6 parked retry hits next cycle");
    assert_eq!(m.resps[1].txn_id, 2);
    assert_eq!(m.mems.len(), 1, "5.6 no duplicate miss allocation");
}

/// F6: per-lane response ready. Lane-1 sink stalled: lane 0
/// delivers, lane 1 response holds in ring order and delivers
/// after the stall clears. Shared-translation fault: younger
/// lane fault address is its own vaddr.
#[test]
fn f6_per_lane_resp_ready_partial_and_shared_fault_own_vaddr() {
    let mut m = mini_dual();
    m.fill_line(1, 0x1000);
    let base = m.resps.len();
    m.resp_sink2.borrow_mut().stall = true;
    assert!(!m.dut.borrow().icache_to_fetch2.rdy(), "lane1 ready low");
    let acc = m.present(FetchReqLanes {
        reqs: [req(2, 0x1000, 32), req(3, 0x1020, 32)],
        count: 2,
    });
    assert_eq!(acc, 2, "pair accepted");
    m.answer_itlb(itlb_resp(2, 0x1000, ITLB_PERM_FULL, 0, 0));
    // Same cycle: lane 0 delivers, lane 1 holds (next cycle the
    // held response is ring head and would send on lane 0).
    let got: Vec<u16> = m.resps[base..].iter().map(|r| r.txn_id).collect();
    assert_eq!(got, vec![2], "lane 0 only while lane 1 not ready");
    m.resp_sink2.borrow_mut().stall = false;
    m.tick();
    m.tick();
    let got: Vec<u16> = m.resps[base..].iter().map(|r| r.txn_id).collect();
    assert_eq!(got, vec![2, 3], "lane 1 delivers after ready, order kept");

    // Shared translation fault on a same-page pair.
    let base = m.resps.len();
    let acc = m.present(FetchReqLanes {
        reqs: [req(4, 0x3000, 32), req(5, 0x3020, 32)],
        count: 2,
    });
    assert_eq!(acc, 2, "fault pair accepted");
    m.answer_itlb(itlb_resp(4, 0x3000, 0, 12, 0x3000));
    m.tick();
    let pair = &m.resps[base..];
    assert_eq!(pair.len(), 2, "both lanes fault-respond");
    assert_eq!((pair[0].txn_id, pair[0].fault_addr), (4, 0x3000));
    assert_eq!(
        (pair[1].txn_id, pair[1].fault_addr),
        (5, 0x3020),
        "younger shared fault address is own vaddr"
    );
}

// ---------------------------------------------------------------- tests
#[test]
fn uvm_core_single() {
    let (result, _s) =
        run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>("icache_core_single", 1, CFG_SINGLE, core);
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_core_dual() {
    let (result, _s) =
        run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>("icache_core_dual", 1, CFG_DUAL, core);
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_dual_directed() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
        "icache_dual_directed",
        2,
        CFG_DUAL,
        dual_directed,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_trace_single() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
        "icache_trace_single",
        7,
        CFG_SINGLE,
        trace_single,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_trace_dual() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
        "icache_trace_dual",
        7,
        CFG_DUAL,
        trace_dual,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_flush_epoch_single() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
        "icache_flush_single",
        3,
        CFG_SINGLE,
        flush_epoch,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_flush_epoch_dual() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
        "icache_flush_dual",
        3,
        CFG_DUAL,
        flush_epoch,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_backpressure_single() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
        "icache_backpressure_single",
        4,
        CFG_SINGLE,
        backpressure,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_backpressure_dual() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
        "icache_backpressure_dual",
        4,
        CFG_DUAL,
        backpressure,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_replacement() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
        "icache_replacement",
        5,
        CFG_SINGLE,
        replacement,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_alt_geometry() {
    let (result, _s) = run_scenario::<8, 4, 64, 4, 8, 4, 36, 1, 1, 16>(
        "icache_alt_geometry",
        6,
        CFG_ALT,
        alt_geometry,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_dual_banks2() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 2, 4>(
        "icache_dual_banks2",
        6,
        CFG_DUAL_B2,
        dual_banks2,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn uvm_random_sequential_single() {
    for seed in 1..=8u64 {
        let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
            &format!("icache_random_seq_single_s{seed}"),
            seed,
            CFG_SINGLE,
            random_sequential,
        );
        assert!(result.passed, "seed {seed}: {}", result.report);
    }
}
#[test]
fn uvm_random_sequential_dual() {
    for seed in 1..=8u64 {
        let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
            &format!("icache_random_seq_dual_s{seed}"),
            seed,
            CFG_DUAL,
            random_sequential,
        );
        assert!(result.passed, "seed {seed}: {}", result.report);
    }
}
#[test]
fn uvm_random_burst_single() {
    for seed in 1..=4u64 {
        let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
            &format!("icache_random_burst_single_s{seed}"),
            seed,
            CFG_SINGLE,
            random_burst,
        );
        assert!(result.passed, "seed {seed}: {}", result.report);
    }
}
#[test]
fn uvm_random_burst_dual() {
    for seed in 1..=4u64 {
        let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
            &format!("icache_random_burst_dual_s{seed}"),
            seed,
            CFG_DUAL,
            random_burst,
        );
        assert!(result.passed, "seed {seed}: {}", result.report);
    }
}
#[test]
fn uvm_coverage_closure() {
    let mut merged = Coverage::new();
    let runs: Vec<(TestResult, Rc<Shared>)> = vec![
        run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>("closure_core_single", 1, CFG_SINGLE, core),
        run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>("closure_core_dual", 1, CFG_DUAL, core),
        run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>("closure_dual", 2, CFG_DUAL, dual_directed),
        run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
            "closure_flush_single",
            3,
            CFG_SINGLE,
            flush_epoch,
        ),
        run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
            "closure_flush_dual",
            3,
            CFG_DUAL,
            flush_epoch,
        ),
        run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
            "closure_bp_single",
            4,
            CFG_SINGLE,
            backpressure,
        ),
        run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
            "closure_bp_dual",
            4,
            CFG_DUAL,
            backpressure,
        ),
        run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>("closure_repl", 5, CFG_SINGLE, replacement),
        run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
            "closure_random_seq",
            1,
            CFG_SINGLE,
            random_sequential,
        ),
        run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
            "closure_random_burst",
            1,
            CFG_DUAL,
            random_burst,
        ),
        run_scenario::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>(
            "closure_trace_single",
            7,
            CFG_SINGLE,
            trace_single,
        ),
        run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
            "closure_trace_dual",
            7,
            CFG_DUAL,
            trace_dual,
        ),
    ];
    for (result, shared) in &runs {
        assert!(result.passed, "{}", result.report);
        merged.merge(&shared.coverage.borrow());
    }
    let unhit = merged.unhit();
    assert!(
        unhit.is_empty(),
        "coverage not closed, unhit: {}\n{}",
        unhit.join(", "),
        merged.report_lines().join("\n")
    );
}

#[test]
fn construction_refusals_and_valid_forms() {
    // Valid forms construct (spec 2 constraints satisfied).
    let _ = Single::construct();
    let _ = Dual::construct();
    let _ = DualBanks2::construct();
    let _ = AltAssoc::construct();
    let _ = ICacheV2CL::<1, 1, 64, 1, 1, 1, 2, 1, 1, 2>::construct();
    let _ = ICacheV2CL::<8, 4, 32, 2, 4, 2, 10, 1, 1, 8>::construct();
    // Each spec 2 refusal panics at construction.
    macro_rules! refused {
        ($ty:ty) => {
            assert!(
                std::panic::catch_unwind(|| {
                    let _ = <$ty>::construct();
                })
                .is_err(),
                "construction must refuse {}",
                stringify!($ty)
            );
        };
    }
    refused!(ICacheV2CL<3, 2, 64, 4, 8, 4, 36, 1, 1, 6>); // NumSets not pow2
    refused!(ICacheV2CL<4, 3, 64, 4, 8, 4, 36, 1, 1, 8>); // Assoc not pow2
    refused!(ICacheV2CL<4, 2, 48, 4, 8, 4, 36, 1, 1, 8>); // CacheLineWidth not pow2
    refused!(ICacheV2CL<4, 2, 16, 4, 8, 4, 36, 1, 1, 2>); // FT_SIZE > CacheLineWidth
    refused!(ICacheV2CL<128, 2, 64, 4, 8, 4, 36, 1, 1, 256>); // geometry > page offset
    refused!(ICacheV2CL<4, 2, 64, 0, 8, 4, 36, 1, 1, 8>); // NumMissEntries < 1
    refused!(ICacheV2CL<4, 2, 64, 4, 0, 4, 36, 1, 1, 8>); // MaxWaiters < 1
    refused!(ICacheV2CL<4, 2, 64, 4, 8, 0, 32, 1, 1, 8>); // TWBSize < 1
    refused!(ICacheV2CL<4, 2, 64, 4, 8, 4, 35, 1, 1, 8>); // ResponseDepth < formula
    refused!(ICacheV2CL<4, 2, 64, 4, 8, 8, 40, 3, 4, 2>); // LANES outside {1,2}
    refused!(ICacheV2CL<4, 2, 64, 4, 8, 8, 40, 2, 3, 2>); // NumBanks not pow2
    refused!(ICacheV2CL<4, 2, 64, 4, 8, 8, 40, 2, 16, 1>); // NumBanks above cap formula
    refused!(ICacheV2CL<4, 2, 64, 4, 8, 8, 40, 2, 4, 3>); // BANK_SETS mismatch
}

/// Spec 2 (F3, human-ruled narrow-to-implemented-caps
/// 2026-12-30): each parameter range ends at its implemented
/// cap. Construction refuses a value beyond a cap and accepts
/// the cap value. Widths (PageOffsetWidth 12, AddrWidth 64,
/// FaultWidth 16, TxnIdWidth 16) are fixed and are not
/// construction inputs, so no construction probe names them.
#[test]
fn config_parameter_caps_refuse_beyond_and_accept_at_caps() {
    macro_rules! refused {
        ($ty:ty) => {
            assert!(
                std::panic::catch_unwind(|| {
                    let _ = <$ty>::construct();
                })
                .is_err(),
                "construction must refuse {}",
                stringify!($ty)
            );
        };
    }
    // CacheLineWidth in [FT_SIZE, 64]: 128 refused, 64 and 32
    // accepted.
    refused!(ICacheV2CL<1, 2, 128, 4, 8, 4, 36, 1, 1, 4>);
    let _ = ICacheV2CL::<4, 2, 64, 4, 8, 4, 36, 1, 1, 8>::construct();
    let _ = ICacheV2CL::<8, 4, 32, 2, 4, 2, 10, 1, 1, 8>::construct();
    // MaxWaiters at most 8: 16 refused, 8 accepted above.
    refused!(ICacheV2CL<4, 2, 64, 4, 16, 4, 68, 1, 1, 8>);
    // Assoc at most 32 (tree-PLRU bits): 64 refused, 32 accepted.
    refused!(ICacheV2CL<4, 64, 64, 4, 8, 4, 36, 1, 1, 8>);
    let _ = ICacheV2CL::<4, 32, 64, 4, 8, 4, 36, 1, 1, 8>::construct();
    // NumMissEntries is a power of two: 3 refused, 8 accepted.
    refused!(ICacheV2CL<4, 2, 64, 3, 8, 4, 28, 1, 1, 8>);
    let _ = ICacheV2CL::<4, 2, 64, 8, 8, 4, 68, 1, 1, 8>::construct();
    // NumBanks at most NumSets*CacheLineWidth/FT_SIZE: at
    // CacheLineWidth 32 the cap is NumSets, so 8 banks at 4 sets
    // is refused and 4 banks accepted; at CacheLineWidth 64 the
    // cap is 2*NumSets and 8 banks at 4 sets is accepted.
    refused!(ICacheV2CL<4, 2, 32, 4, 8, 8, 40, 2, 8, 1>);
    let _ = ICacheV2CL::<4, 2, 32, 4, 8, 8, 40, 2, 4, 1>::construct();
    let _ = ICacheV2CL::<4, 2, 64, 4, 8, 8, 40, 2, 8, 1>::construct();
}

#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_size_not_pow2_asserts() {
    let mut m = mini_single();
    m.present(FetchReqLanes::single(req(1, 0x1000, 3)));
}
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_size_zero_asserts() {
    let mut m = mini_single();
    m.present(FetchReqLanes::single(req(1, 0x1000, 0)));
}
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_misaligned_asserts() {
    let mut m = mini_single();
    m.present(FetchReqLanes::single(req(1, 0x1008, 32)));
}
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_duplicate_lane_txn_asserts() {
    let mut m = mini_dual();
    m.present(lanes2(req(7, 0x1000, 32), req(7, 0x2020, 32)));
}
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_lane_count_above_two_asserts() {
    let mut m = mini_dual();
    m.present(FetchReqLanes {
        reqs: [req(1, 0x1000, 32), req(2, 0x2020, 32)],
        count: 3,
    });
}
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_flush_form3_asserts() {
    let mut m = mini_single();
    m.flush(flush_req(3, 0, 0));
}
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_unknown_translation_txn_asserts() {
    let mut m = mini_single();
    m.answer_itlb(itlb_resp(77, 0x1000, ITLB_PERM_FULL, 0, 0));
    m.tick();
}
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_flush_identity_resp_outside_flush_asserts() {
    let mut m = mini_single();
    m.answer_itlb(itlb_resp(FLUSH_TXN_ID, 0x1000, ITLB_PERM_FULL, 0, 0));
    m.tick();
}
/// Spec 3.3/6: a memory response names a live miss entry; a
/// response for no outstanding entry is a protocol violation and
/// must fail an assertion, not be silently dropped.
#[test]
#[should_panic(expected = "protocol violation")]
fn spec_mem_resp_invalid_mshr_asserts() {
    let mut m = mini_single();
    m.answer_mem(0, line_data(0x1000), false);
    m.tick();
    m.tick();
}
/// Spec 3.4/6: exactly one response per translation. A second
/// response for a parked translated entry is a protocol violation,
/// not a re-resolution.
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_duplicate_translation_resp_parked_asserts() {
    let mut m = mini_single();
    // Three misses allocate; the fourth and fifth present while one
    // miss entry is still free, the fourth takes it, and the fifth
    // parks translated with no entry to allocate.
    for (txn, va) in [(1u16, 0x1000u64), (2, 0x2000), (3, 0x3000)] {
        assert_eq!(m.present(FetchReqLanes::single(req(txn, va, 32))), 1);
        m.answer_itlb(itlb_resp(txn, va, ITLB_PERM_FULL, 0, 0));
    }
    assert_eq!(m.present(FetchReqLanes::single(req(4, 0x4000, 32))), 1);
    assert_eq!(m.present(FetchReqLanes::single(req(5, 0x5000, 32))), 1);
    m.answer_itlb(itlb_resp(4, 0x4000, ITLB_PERM_FULL, 0, 0));
    m.answer_itlb(itlb_resp(5, 0x5000, ITLB_PERM_FULL, 0, 0));
    // Parked translated: the duplicate response must assert.
    m.answer_itlb(itlb_resp(5, 0x5000, ITLB_PERM_FULL, 0, 0));
}
/// Spec 3.1/6 and Fetch 4.2: txn_id is globally unique and the
/// ledger slot is retained until the response arrives. Presenting
/// a txn that is still outstanding in the TWB is a violation.
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_duplicate_outstanding_txn_twb_asserts() {
    let mut m = mini_single();
    assert_eq!(m.present(FetchReqLanes::single(req(7, 0x1000, 32))), 1);
    m.present(FetchReqLanes::single(req(7, 0x2000, 32)));
}
/// Same rule while the txn stands in a miss-entry waiter list.
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_duplicate_outstanding_txn_waiter_asserts() {
    let mut m = mini_single();
    assert_eq!(m.present(FetchReqLanes::single(req(7, 0x1000, 32))), 1);
    m.answer_itlb(itlb_resp(7, 0x1000, ITLB_PERM_FULL, 0, 0));
    assert_eq!(m.present(FetchReqLanes::single(req(8, 0x1020, 32))), 1);
    m.answer_itlb(itlb_resp(8, 0x1020, ITLB_PERM_FULL, 0, 0));
    // txn 8 coalesced as a waiter; re-presenting it must assert.
    m.present(FetchReqLanes::single(req(8, 0x2000, 32)));
}
/// Same rule while the response stands in the ring behind a
/// stalled Fetch sink: delivery, not generation, frees the txn.
#[test]
#[should_panic(expected = "protocol violation")]
fn protocol_duplicate_outstanding_txn_ring_asserts() {
    let mut m = mini_single();
    m.resp_sink.borrow_mut().stall = true;
    assert_eq!(m.present(FetchReqLanes::single(req(7, 0x1000, 32))), 1);
    m.answer_itlb(itlb_resp(7, 0x1000, ITLB_PERM_FULL, 0, 0));
    for _ in 0..4 {
        if !m.mems.is_empty() {
            break;
        }
        m.tick();
    }
    let mr = *m.mems.last().expect("mem req");
    m.answer_mem(mr.mshr_id, line_data(0x1000), false);
    m.tick();
    assert!(m.resps.is_empty(), "response held in ring");
    m.present(FetchReqLanes::single(req(7, 0x2000, 32)));
}

#[test]
fn reset_clears_state() {
    // Spec 4.9: reset invalidates tags, clears replacement, frees
    // miss entries, empties park slots, clears flush state.
    let mut m = mini_single();
    m.fill_line(1, 0x1000);
    // Outstanding miss + parked translation at reset.
    assert_eq!(m.present(FetchReqLanes::single(req(2, 0x2000, 32))), 1);
    m.answer_itlb(itlb_resp(2, 0x2000, ITLB_PERM_FULL, 0, 0));
    m.tick();
    assert_eq!(m.mems.len(), 2);
    assert_eq!(m.present(FetchReqLanes::single(req(3, 0x3000, 32))), 1);
    let resps_before = m.resps.len();
    m.sim.tick_reset();
    m.drain();
    {
        let d = m.dut.borrow();
        assert!(
            d.state_tag_valid.iter().flatten().flatten().all(|v| !*v),
            "reset invalidates tags"
        );
        assert!(
            d.state_repl_bits.iter().all(|b| *b == 0),
            "reset clears replacement"
        );
        assert!(
            d.state_mshr.iter().all(|e| !e.valid),
            "reset frees miss entries"
        );
        assert!(
            d.state_twb.iter().all(|e| !e.valid),
            "reset empties park slots"
        );
        assert_eq!(d.state_flush_stage, 0, "reset clears flush state");
        assert_eq!(d.state_resp_count, 0, "reset empties response ring");
    }
    m.tick();
    m.tick();
    assert_eq!(m.resps.len(), resps_before, "reset produces no response");
    assert_eq!(m.acks, 0, "reset produces no flush ack");
    // First fetch after reset misses (resident line gone).
    let mems_before = m.mems.len();
    m.fill_line(4, 0x1000);
    assert_eq!(m.mems.len(), mems_before + 1, "post-reset fetch misses");
}

/// Spec 0/4.5/4.8: no accepted request is lost and the response
/// ring holds ResponseDepth responses. With Fetch ready held low,
/// acceptance must backpressure before the ring overflows; a hit
/// stream must not panic or overwrite queued responses. Kept red:
/// acceptance is not gated on ring space and the ring count
/// assertion fires.
#[test]
fn spec_ring_overflow_backpressure() {
    let mut m = mini_single();
    m.fill_line(1, 0x1000);
    m.resp_sink.borrow_mut().stall = true;
    let mut accepted = 0usize;
    let mut backpressured = false;
    for i in 0..60u16 {
        if !m.fetch_in.rdy() {
            backpressured = true;
            break;
        }
        let txn = 10 + i;
        assert_eq!(m.present(FetchReqLanes::single(req(txn, 0x1000, 32))), 1);
        m.answer_itlb(itlb_resp(txn, 0x1000, ITLB_PERM_FULL, 0, 0));
        m.tick();
        accepted += 1;
    }
    assert!(
        backpressured,
        "acceptance must backpressure before ring overflow (accepted {accepted})"
    );
    assert!(
        m.dut.borrow().state_resp_count <= 36,
        "ring count within ResponseDepth"
    );
    m.resp_sink.borrow_mut().stall = false;
    for _ in 0..80 {
        m.tick();
        if m.resps.len() >= accepted + 1 {
            break;
        }
    }
    assert_eq!(
        m.resps.len(),
        accepted + 1,
        "every queued response delivered exactly once"
    );
}

#[test]
fn spec_dual_same_bank_resolution_must_serialize() {
    let (result, _s) = run_scenario::<4, 2, 64, 4, 8, 8, 40, 2, 4, 2>(
        "spec_dual_same_bank_resolution",
        7,
        CFG_DUAL,
        spec_dual_same_bank_resolution,
    );
    assert!(result.passed, "{}", result.report);
}
#[test]
fn spec_parked_priority_must_not_starve() {
    // Parked miss P (bank 1) vs a stream of new same-bank miss
    // responses arriving on consecutive cycles. Spec 4.3/5:
    // parked resolves before new responses, bounded wait, so P
    // allocates on the first retry cycle, before the new misses.
    let mut m = mini_dual();
    assert_eq!(m.present(lanes2(req(2, 0x9000, 32), req(3, 0xa020, 32))), 2);
    for (txn, va) in [(10u16, 0x3020u64), (11, 0x4020), (12, 0x5020)] {
        assert_eq!(m.present(FetchReqLanes::single(req(txn, va, 32))), 1);
    }
    // Older allocates, P parks translated.
    let (c0, c1) = (m.itlb_in.clone(), m.itlb2_in.clone());
    m.sim.tick_with(|| {
        c0.call(itlb_resp(2, 0x9000, ITLB_PERM_FULL, 0, 0));
        c1.call(itlb_resp(3, 0xa020, ITLB_PERM_FULL, 0, 0));
    });
    m.drain();
    // New same-bank miss responses on consecutive cycles.
    for (txn, va) in [(10u16, 0x3020u64), (11, 0x4020), (12, 0x5020)] {
        m.answer_itlb(itlb_resp(txn, va, ITLB_PERM_FULL, 0, 0));
    }
    m.tick();
    m.tick();
    let mem_paddrs: Vec<u64> = m.mems.iter().map(|r| r.paddr).collect();
    assert_eq!(
        mem_paddrs.get(1),
        Some(&0xa000),
        "spec 4.3 parked miss allocates before new same-bank responses; mem order {mem_paddrs:#x?}"
    );
}
